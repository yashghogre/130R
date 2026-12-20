//! Throwaway terminal view for the Spike 2 car-feel prototype.
//!
//! Plain text HUD plus a small text map, drawn at 60 fps from a reused string
//! buffer. It reads snapshots and feeds canonical actions into `DriveSim`; the
//! real Textmode cell-grid presenter arrives in ticket 08.

use std::io;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use crossterm::cursor;
use crossterm::event;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::queue;
use crossterm::terminal::{Clear, ClearType};
use one30r_core::input::ActionState;
use one30r_core::sim::{DriveSim, DriveSnapshot, SimConfig, TickAccumulator};
use one30r_core::test_track::TestTrack;
use one30r_core::{AeroMode, InputLog, Preset, SteeringCalibration, TICK_MS};

use crate::terminal::TerminalGuard;

/// Time a held key stays active after its last press or repeat event when the
/// terminal does not report key releases, s.
const HOLD_TTL: Duration = Duration::from_millis(250);
const MAP_COLS: usize = 64;
const MAP_ROWS: usize = 10;
/// Session seed for the prototype (stored in the log; the step itself uses no RNG).
const SEED: u64 = 130;
/// Target render cadence, frames per second.
const RENDER_FPS: u64 = 60;
/// Longest frame delta fed to the accumulator, ms (avoids a spiral after a stall).
const MAX_FRAME_GAP_MS: u64 = 100;
/// Steering calibration toggles between X and Y once per press.
const CALIBRATION_KEY: char = '1';
/// World bounds of the stadium test track plus margin, m (map scaling).
const MAP_MIN_X_M: f64 = -140.0;
const MAP_MAX_X_M: f64 = 640.0;
const MAP_MIN_Y_M: f64 = -15.0;
const MAP_MAX_Y_M: f64 = 255.0;
/// Number of centreline samples used to draw the map outline.
const MAP_TRACK_SAMPLES: usize = 520;

/// Options for one interactive drive session.
#[derive(Debug, Clone)]
pub struct DriveOptions {
    pub preset: Preset,
    pub calibration: SteeringCalibration,
    pub substeps: u32,
    pub log_path: Option<PathBuf>,
}

enum KeyRole {
    Hold(u16),
    Edge(u16),
    Quit,
    Ignore,
}

fn key_role(code: KeyCode, preset: Preset) -> KeyRole {
    let advanced = preset == Preset::Advanced;
    match code {
        KeyCode::Char('w') | KeyCode::Char('W') => KeyRole::Hold(ActionState::THROTTLE),
        KeyCode::Char('s') | KeyCode::Char('S') => KeyRole::Hold(ActionState::BRAKE),
        KeyCode::Char('a') | KeyCode::Char('A') => KeyRole::Hold(ActionState::STEER_LEFT),
        KeyCode::Char('d') | KeyCode::Char('D') => KeyRole::Hold(ActionState::STEER_RIGHT),
        KeyCode::Char(' ') => KeyRole::Hold(ActionState::BOOST),
        KeyCode::Char('f') | KeyCode::Char('F') if advanced => {
            KeyRole::Hold(ActionState::HALF_THROTTLE)
        }
        KeyCode::Char('g') | KeyCode::Char('G') if advanced => {
            KeyRole::Hold(ActionState::HALF_BRAKE)
        }
        KeyCode::Char('q') | KeyCode::Char('Q') if advanced => {
            KeyRole::Edge(ActionState::SHIFT_DOWN)
        }
        KeyCode::Char('e') | KeyCode::Char('E') if advanced => KeyRole::Edge(ActionState::SHIFT_UP),
        KeyCode::Char('x') | KeyCode::Char('X') if advanced => {
            KeyRole::Edge(ActionState::AERO_TOGGLE)
        }
        KeyCode::Char('[') if advanced => KeyRole::Edge(ActionState::BIAS_REARWARD),
        KeyCode::Char(']') if advanced => KeyRole::Edge(ActionState::BIAS_FORWARD),
        KeyCode::Char('r') | KeyCode::Char('R') => KeyRole::Edge(ActionState::RESET),
        KeyCode::Char(CALIBRATION_KEY) => KeyRole::Edge(ActionState::CYCLE_CALIBRATION),
        KeyCode::Esc => KeyRole::Quit,
        _ => KeyRole::Ignore,
    }
}

/// Tracks held keys by canonical action bit. Press and Repeat refresh the
/// timestamp; Release clears it immediately (Kitty keyboard protocol). On
/// terminals without key-release reporting the key is held until `HOLD_TTL`
/// after the last press or repeat event.
struct HeldKeys {
    slots: [(u16, Option<Instant>); 7],
}

impl HeldKeys {
    fn new() -> Self {
        Self {
            slots: [
                (ActionState::THROTTLE, None),
                (ActionState::BRAKE, None),
                (ActionState::STEER_LEFT, None),
                (ActionState::STEER_RIGHT, None),
                (ActionState::HALF_THROTTLE, None),
                (ActionState::HALF_BRAKE, None),
                (ActionState::BOOST, None),
            ],
        }
    }

    fn press(&mut self, bit: u16, now: Instant) {
        for (slot_bit, seen) in &mut self.slots {
            if *slot_bit == bit {
                *seen = Some(now);
            }
        }
    }

    fn release(&mut self, bit: u16) {
        for (slot_bit, seen) in &mut self.slots {
            if *slot_bit == bit {
                *seen = None;
            }
        }
    }

    fn apply(&self, now: Instant, actions: ActionState) -> ActionState {
        let mut result = actions;
        for (bit, seen) in &self.slots {
            if let Some(stamp) = seen
                && now.saturating_duration_since(*stamp) < HOLD_TTL
            {
                result = result.with(*bit, true);
            }
        }
        result
    }
}

struct KeyboardEnhancement {
    active: bool,
}

impl KeyboardEnhancement {
    fn enable() -> Self {
        let flags = KeyboardEnhancementFlags::REPORT_EVENT_TYPES
            | KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES;
        let active = crossterm::execute!(io::stdout(), PushKeyboardEnhancementFlags(flags)).is_ok();
        Self { active }
    }
}

impl Drop for KeyboardEnhancement {
    fn drop(&mut self) {
        if self.active {
            let _ = crossterm::execute!(io::stdout(), PopKeyboardEnhancementFlags);
        }
    }
}

/// Runs the interactive terminal drive until Esc or Ctrl-C.
pub fn run(options: &DriveOptions) -> io::Result<()> {
    let (log, snapshot) = drive_ui(options)?;
    if let Some(path) = &options.log_path {
        log.save(path)?;
        println!(
            "130r: saved {} ticks ({} ms) to {}",
            log.tick_count(),
            log.tick_count() as u64 * TICK_MS,
            path.display()
        );
    } else {
        println!(
            "130r: drive ended after {} ticks at {:.0} km/h",
            snapshot.tick, snapshot.speed_kmh
        );
    }
    if let Some(best) = snapshot.best_lap_ms {
        println!(
            "130r: best lap {} ms ({} laps completed)",
            best, snapshot.laps_completed
        );
    }
    Ok(())
}

fn drive_ui(options: &DriveOptions) -> io::Result<(InputLog, DriveSnapshot)> {
    let guard = TerminalGuard::enter()?;
    let keyboard = KeyboardEnhancement::enable();

    let initial_calibration = options.calibration;
    let config = SimConfig {
        preset: options.preset,
        calibration: options.calibration,
        substeps: options.substeps.max(1),
        seed: SEED,
    };
    let mut sim = DriveSim::new(config);
    let track = TestTrack::new();
    let mut held = HeldKeys::new();
    let mut pending_edges = ActionState::default();
    let mut actions_log: Vec<ActionState> = Vec::with_capacity(40_000);
    let mut accumulator = TickAccumulator::new();
    let frame_budget = Duration::from_nanos(1_000_000_000 / RENDER_FPS);
    let max_gap_ns = MAX_FRAME_GAP_MS * 1_000_000;
    let mut last_frame = Instant::now();
    let mut view = View::new();

    loop {
        let frame_start = Instant::now();
        let mut quit = false;

        while event::poll(Duration::ZERO)? {
            match event::read()? {
                Event::Key(key) => {
                    if handle_key(&key, options.preset, &mut held, &mut pending_edges) {
                        quit = true;
                    }
                }
                Event::Resize(_, _) => {}
                _ => {}
            }
        }
        if quit {
            break;
        }

        let now = Instant::now();
        let elapsed_ns = now
            .saturating_duration_since(last_frame)
            .as_nanos()
            .min(u128::from(max_gap_ns)) as u64;
        last_frame = now;
        let due = accumulator.frame(elapsed_ns);
        for _ in 0..due {
            let tick_now = Instant::now();
            let actions = held.apply(tick_now, pending_edges);
            pending_edges = ActionState::default();
            sim.tick(actions);
            actions_log.push(actions);
        }

        view.draw(&sim.snapshot(), &track)?;

        let spent = frame_start.elapsed();
        if spent < frame_budget {
            thread::sleep(frame_budget - spent);
        }
    }

    drop(keyboard);
    drop(guard);

    let log = InputLog {
        preset: options.preset,
        calibration: initial_calibration,
        substeps: options.substeps.max(1),
        seed: SEED,
        actions: actions_log,
    };
    Ok((log, sim.snapshot()))
}

/// Updates held keys and edge pulses; returns true when the player asked to quit.
fn handle_key(
    key: &KeyEvent,
    preset: Preset,
    held: &mut HeldKeys,
    pending_edges: &mut ActionState,
) -> bool {
    if matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        && key.modifiers.contains(KeyModifiers::CONTROL)
    {
        return true;
    }
    let now = Instant::now();
    match key_role(key.code, preset) {
        KeyRole::Quit => return key.kind != KeyEventKind::Release,
        KeyRole::Hold(bit) => {
            if key.kind == KeyEventKind::Release {
                held.release(bit);
            } else {
                held.press(bit, now);
            }
        }
        KeyRole::Edge(bit) => {
            // Pulse once on the initial press; auto-repeat does not re-trigger.
            if key.kind == KeyEventKind::Press {
                *pending_edges = pending_edges.with(bit, true);
            }
        }
        KeyRole::Ignore => {}
    }
    false
}

/// Reusable text view: one string buffer and one fixed map grid, cleared and
/// rewritten each frame without allocating.
struct View {
    buffer: String,
    grid: [[char; MAP_COLS]; MAP_ROWS],
}

impl View {
    fn new() -> Self {
        Self {
            buffer: String::with_capacity(4096),
            grid: [[' '; MAP_COLS]; MAP_ROWS],
        }
    }

    fn draw(&mut self, snapshot: &DriveSnapshot, track: &TestTrack) -> io::Result<()> {
        use std::fmt::Write as _;
        use std::io::Write as _;

        self.buffer.clear();
        let b = &mut self.buffer;
        let _ = write!(
            b,
            " 130R car-feel prototype | {} | steering profile {} | seed {}\r\n",
            snapshot.preset.name(),
            snapshot.calibration.label(),
            SEED
        );
        for _ in 0..78 {
            b.push('-');
        }
        b.push_str("\r\n");

        let _ = write!(
            b,
            " Speed {:5.0} km/h   Gear {:>2}   RPM {:5.0} [",
            snapshot.speed_kmh, snapshot.gear, snapshot.rpm
        );
        push_bar(b, snapshot.rpm / 15_000.0, 14);
        b.push_str("]\r\n");

        let _ = write!(b, " Throttle [");
        push_bar(b, snapshot.throttle, 10);
        let _ = write!(b, "] {:3.0}%   Brake [", snapshot.throttle * 100.0);
        push_bar(b, snapshot.brake, 10);
        let _ = write!(b, "] {:3.0}%\r\n", snapshot.brake * 100.0);

        let aero = match snapshot.aero_mode {
            AeroMode::Corner => "CORNER",
            AeroMode::Straight => "STRAIGHT",
        };
        let _ = write!(b, " Steering [");
        push_bar(b, snapshot.steer_input.abs(), 8);
        let _ = write!(
            b,
            "] {:+.2}   Wheel {:+.1} deg   Aero {:<8} Boost {}   Battery {:3.0}%   Bias {:2.0}/{:2.0}\r\n",
            snapshot.steer_input,
            snapshot.steer_angle.to_degrees(),
            aero,
            if snapshot.boost_active { "ON " } else { "off" },
            snapshot.battery_pct,
            snapshot.brake_bias * 100.0,
            (1.0 - snapshot.brake_bias) * 100.0
        );

        let _ = write!(
            b,
            " Lap {}   Current {}.{:03} s   Last ",
            snapshot.lap,
            snapshot.current_lap_ms / 1000,
            snapshot.current_lap_ms % 1000
        );
        push_lap_opt(b, snapshot.last_lap_ms);
        b.push_str(" s   Best ");
        push_lap_opt(b, snapshot.best_lap_ms);
        let _ = write!(
            b,
            " s   Lateral {:+.2} g   S {:5.0} m   D {:+.1} m\r\n",
            snapshot.lateral_g, snapshot.s, snapshot.d
        );

        b.push_str(" Flags:");
        if snapshot.off_track {
            b.push_str(" OFF TRACK");
        }
        if snapshot.wheelspin {
            b.push_str(" WHEELSPIN");
        }
        if snapshot.front_lock {
            b.push_str(" FRONT LOCK");
        }
        if snapshot.rear_lock {
            b.push_str(" REAR LOCK");
        }
        if snapshot.resets > 0 {
            let _ = write!(b, "  resets {}", snapshot.resets);
        }
        let _ = write!(
            b,
            "   slip angle {:.1} deg\r\n",
            snapshot.max_slip_angle_deg
        );

        // Track map, drawn into the fixed grid.
        for row in &mut self.grid {
            for cell in row.iter_mut() {
                *cell = ' ';
            }
        }
        for step in 0..=MAP_TRACK_SAMPLES {
            let s = step as f64 / MAP_TRACK_SAMPLES as f64 * track.length;
            let (x, y, _) = track.centerline(s);
            let (col, row) = map_cell(x, y);
            self.grid[row][col] = '#';
        }
        let (sx, sy, _) = track.centerline(0.0);
        let (col, row) = map_cell(sx, sy);
        self.grid[row][col] = 'S';
        let (col, row) = map_cell(snapshot.x, snapshot.y);
        self.grid[row][col] = '@';
        for row in &self.grid {
            self.buffer.push(' ');
            for &cell in row.iter() {
                self.buffer.push(cell);
            }
            self.buffer.push_str("\r\n");
        }

        if snapshot.preset == Preset::Advanced {
            self.buffer.push_str(
                " W/S throttle/brake  A/D steer  F/G half pedals  Q/E shift  Space boost  X aero  [ ] bias  R reset\r\n",
            );
        } else {
            self.buffer.push_str(
                " W throttle  S brake  A/D steer  Space boost   (gearbox, aero, energy, TC, ABS are automatic)\r\n",
            );
        }
        let _ = write!(
            self.buffer,
            " [1] switch steering profile X/Y      [Esc] quit      held-key timeout {} ms (Kitty release events where supported)\r\n",
            HOLD_TTL.as_millis()
        );

        let mut out = io::stdout().lock();
        queue!(out, Clear(ClearType::All), cursor::MoveTo(0, 0))?;
        out.write_all(self.buffer.as_bytes())?;
        out.flush()
    }
}

/// Appends a `width`-cell bar (filled part `#`, rest `.`) without allocating.
fn push_bar(buffer: &mut String, value: f64, width: usize) {
    let filled = (value.clamp(0.0, 1.0) * width as f64).round() as usize;
    for i in 0..width {
        buffer.push(if i < filled { '#' } else { '.' });
    }
}

/// Appends a lap time in seconds with milliseconds, or `-.---`.
fn push_lap_opt(buffer: &mut String, ms: Option<u64>) {
    use std::fmt::Write as _;
    match ms {
        Some(ms) => {
            let _ = write!(buffer, "{}.{:03}", ms / 1000, ms % 1000);
        }
        None => buffer.push_str("-.---"),
    }
}

fn map_cell(x: f64, y: f64) -> (usize, usize) {
    let fx = ((x - MAP_MIN_X_M) / (MAP_MAX_X_M - MAP_MIN_X_M)).clamp(0.0, 1.0);
    let fy = ((y - MAP_MIN_Y_M) / (MAP_MAX_Y_M - MAP_MIN_Y_M)).clamp(0.0, 1.0);
    let col = (fx * (MAP_COLS - 1) as f64).round() as usize;
    let row = ((1.0 - fy) * (MAP_ROWS - 1) as f64).round() as usize;
    (col.min(MAP_COLS - 1), row.min(MAP_ROWS - 1))
}
