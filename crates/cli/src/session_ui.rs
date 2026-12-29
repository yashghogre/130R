//! Textmode session view: the main-menu Time Trial session on a chosen shipped
//! circuit with the fixed 500 Hz simulation behind an accumulator, interpolated
//! rendering, HUD, pause and quit confirmation.

use std::env;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal;
use engine::car::{AeroDamage, BRAKE_MIGRATION_MAX, Compound, DIFF_MAX_LEVEL, WeatherPreset};
use engine::input::{Action, ActionState, Bindings, Key, Preset};
use engine::log::{InputLog, TrackId};
use engine::mfd::MfdPage;
use engine::profile::{Camera, DrivingKeys, Profile, Settings};
use engine::qualifying::{QualifyingPhase, QualifyingSnapshot};
use engine::race::{PenaltyKind, RacePhase, RaceSnapshot};
use engine::session::{
    PitPhase, Session, SessionConfig, SessionSnapshot, interpolate_ghost_pose, interpolate_pose,
};
use engine::sim::{DEFAULT_SUBSTEPS, TickAccumulator};
use engine::teams::team_name;
use engine::track::{TrackGeometry, TrackPack};

use crate::audio_out::AudioSession;
use crate::caps::{self, DisplayPath, EnvHints};
use crate::gamepad::{self, PadButton};
use crate::keyboard::{HeldKeys, HoldMode, KeyboardEnhancement};
use crate::paddock;
use crate::textmode::{
    ColourMode, Grid, INK_ACCENT, INK_BAD, INK_DEFAULT, INK_DIM, INK_GHOST, INK_GOOD, INK_LABEL,
    INK_PURPLE, INK_SECTOR, INK_VALUE, INK_WARN, Ink, TrackMap,
};

/// Session seed stored in the input log; no random draw exists yet.
const SEED: u64 = 130;
/// Target render cadence, frames per second.
const RENDER_FPS: u64 = 60;
/// Longest frame delta fed to the accumulator, ms (avoids a spiral after a stall).
const MAX_FRAME_GAP_MS: u64 = 100;
/// Engine speed at which the HUD shows the `SHIFT UP` cue with manual gears,
/// rpm (tuned: 1,000 rpm below the 15,000 rpm rev limit, leaving roughly a
/// tenth of a second to shift before the limiter cuts).
pub const SHIFT_UP_CUE_RPM: f64 = 14_000.0;

/// Active key selection for a session: the scheme and the Driving keys setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Keys {
    pub(crate) preset: Preset,
    pub(crate) driving: DrivingKeys,
}

impl Keys {
    pub(crate) fn new(preset: Preset, driving: DrivingKeys) -> Self {
        Self { preset, driving }
    }
}

/// How the session view exits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionOutcome {
    /// Quit to the main menu.
    QuitToMenu,
    /// Quit the whole game (Ctrl-C).
    QuitApp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PauseState {
    Running,
    Paused,
    ConfirmQuit,
}

/// JSON of a shipped track pack, compiled into the binary so releases need no
/// data files on disk.
fn embedded_track_json(track_id: TrackId) -> Result<&'static str, String> {
    match track_id {
        TrackId::Monza => Ok(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/tracks/monza.json"
        ))),
        TrackId::Buddh => Ok(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/tracks/buddh.json"
        ))),
        TrackId::Cota => Ok(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/tracks/cota.json"
        ))),
        TrackId::Suzuka => Ok(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/tracks/suzuka.json"
        ))),
        TrackId::Monaco => Ok(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/tracks/monaco.json"
        ))),
        TrackId::TestTrack => Err(format!(
            "no embedded track pack for `{}`; set 130R_TRACK_PATH to load a pack file",
            track_id.label()
        )),
    }
}

/// Loads and validates the production pack for `track_id`: the file named by
/// `130R_TRACK_PATH` when set, otherwise the JSON embedded in the binary.
pub fn load_track(track_id: TrackId) -> Result<TrackGeometry, String> {
    let pack = if let Some(path) = env::var_os("130R_TRACK_PATH") {
        TrackPack::load(Path::new(&path)).map_err(|err| err.to_string())?
    } else {
        let json = embedded_track_json(track_id)?;
        let label = format!("embedded {}.json", track_id.label());
        TrackPack::from_json(&label, json).map_err(|err| err.to_string())?
    };
    Ok(TrackGeometry::new(pack))
}

pub(crate) fn circuit_title(track: &TrackGeometry) -> String {
    match track.pack().circuit.as_str() {
        "monza" => "Monza".to_string(),
        "suzuka" => "Suzuka".to_string(),
        "buddh" => "Buddh".to_string(),
        "cota" => "COTA".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        }
    }
}

/// Key label for HUD hints and prompts; arrow keys show as arrow glyphs.
fn key_glyph(key: Key) -> String {
    match key {
        Key::Up => "↑".to_string(),
        Key::Down => "↓".to_string(),
        Key::Left => "←".to_string(),
        Key::Right => "→".to_string(),
        _ => key.label(),
    }
}

pub(crate) fn key_label(bindings: &Bindings, keys: Keys, action: Action) -> String {
    bindings
        .active_key(keys.preset, keys.driving, action)
        .map(key_glyph)
        .unwrap_or_else(|| "-".to_string())
}

/// Name of the control for `action` on the device the player uses: the bound
/// key, or the gamepad button after gamepad input.
pub(crate) fn control_label(bindings: &Bindings, keys: Keys, action: Action) -> String {
    if gamepad::in_use() {
        gamepad::label(action).to_string()
    } else {
        key_label(bindings, keys, action)
    }
}

/// Pause panel under the line that says what is frozen.
pub(crate) fn pause_lines(first: &str, bindings: &Bindings, keys: Keys) -> [String; 4] {
    let resume = control_label(bindings, keys, Action::Pause);
    let quit = if gamepad::in_use() {
        "View   Quit session"
    } else {
        "Q    Quit session"
    };
    [
        first.to_string(),
        String::new(),
        format!("{resume}  Resume"),
        quit.to_string(),
    ]
}

/// Labels of the yes and no answers in the session dialogs.
fn yes_no() -> (&'static str, &'static str) {
    if gamepad::in_use() {
        ("A", "B")
    } else {
        ("Y", "N")
    }
}

/// Quit and leave confirmation panels: what is lost, then both answers.
pub(crate) fn confirm_lines(first: &str, yes: &str, no: &str) -> [String; 4] {
    let (yes_key, no_key) = yes_no();
    [
        first.to_string(),
        String::new(),
        format!("{yes_key}    {yes}"),
        format!("{no_key}    {no}"),
    ]
}

/// Title of the leave confirmation in a live race.
pub(crate) fn leave_title() -> String {
    let (yes, no) = yes_no();
    format!(" Leave race? {yes}/{no} ")
}

/// The leave confirmation as the 3D view's status row.
pub(crate) fn leave_status_line() -> String {
    let (yes, no) = yes_no();
    format!(" Leave race? {yes}/{no}   {yes} leave race   {no} keep racing")
}

fn action_for_key(bindings: &Bindings, keys: Keys, key: Key) -> Option<Action> {
    bindings.active_action(keys.preset, keys.driving, key)
}

fn hold_bit(action: Action) -> Option<u32> {
    match action {
        Action::Throttle => Some(ActionState::THROTTLE),
        Action::Brake => Some(ActionState::BRAKE),
        Action::SteerLeft => Some(ActionState::STEER_LEFT),
        Action::SteerRight => Some(ActionState::STEER_RIGHT),
        Action::HalfThrottle => Some(ActionState::HALF_THROTTLE),
        Action::HalfBrake => Some(ActionState::HALF_BRAKE),
        Action::Boost => Some(ActionState::BOOST),
        _ => None,
    }
}

fn edge_bit(action: Action) -> Option<u32> {
    match action {
        Action::GearUp => Some(ActionState::SHIFT_UP),
        Action::GearDown => Some(ActionState::SHIFT_DOWN),
        Action::ActiveAero => Some(ActionState::AERO_TOGGLE),
        Action::OvertakeMode => Some(ActionState::OVERTAKE_TOGGLE),
        Action::BrakeBiasRearward => Some(ActionState::BIAS_REARWARD),
        Action::BrakeBiasForward => Some(ActionState::BIAS_FORWARD),
        Action::MfdOpen => Some(ActionState::MFD_OPEN),
        Action::MfdNextPage => Some(ActionState::MFD_NEXT_PAGE),
        Action::MfdSelectUp => Some(ActionState::MFD_SELECT_UP),
        Action::MfdSelectDown => Some(ActionState::MFD_SELECT_DOWN),
        Action::MfdAdjustUp => Some(ActionState::MFD_ADJUST_UP),
        Action::MfdAdjustDown => Some(ActionState::MFD_ADJUST_DOWN),
        Action::ResetToTrack => Some(ActionState::RESET),
        Action::PitLimiter => Some(ActionState::PIT_LIMITER),
        _ => None,
    }
}

/// Persists Time Trial records and Ghosts into the Player profile while a
/// session runs. The profile is saved atomically after every new record.
pub(crate) struct RecordKeeper<'a> {
    pub profile: &'a mut Profile,
    pub dir: &'a Path,
}

impl RecordKeeper<'_> {
    /// Checks one completed session tick for a new best valid lap. When it
    /// beats both the session best and the stored record, the record and its
    /// Ghost log prefix are written to the profile and saved atomically.
    pub(crate) fn save_new_best(
        &mut self,
        track_id: TrackId,
        config: &SessionConfig,
        session: &Session,
        actions: &[ActionState],
        seen_best: Option<u64>,
    ) -> Result<Option<u64>, String> {
        let snapshot = session.snapshot();
        let Some(best) = snapshot.best_lap_ms else {
            return Ok(seen_best);
        };
        if seen_best.is_some_and(|previous| best >= previous) {
            return Ok(seen_best);
        }
        // Only a valid lap that just crossed the line sets the session best.
        if snapshot.last_lap_invalid || snapshot.last_lap_ms != Some(best) {
            return Ok(Some(best));
        }
        let Some(sectors) = snapshot.last_sector_times else {
            return Ok(Some(best));
        };
        if self
            .profile
            .records
            .best_lap_ms(track_id, config.weather)
            .is_some_and(|existing| existing <= best)
        {
            return Ok(Some(best));
        }
        let log = InputLog {
            preset: config.preset,
            calibration: config.calibration,
            substeps: config.substeps,
            seed: config.seed,
            track: track_id,
            weather: config.weather,
            compound: config.weather.starting_compound(config.compound),
            actions: actions.to_vec(),
        };
        let stored = self
            .profile
            .records
            .submit_lap(track_id, config.weather, true, best, sectors, &log)
            .map_err(|err| format!("could not store the Time Trial record: {err}"))?;
        if stored {
            self.profile
                .save_to_dir(self.dir)
                .map_err(|err| format!("could not save the Player profile: {err}"))?;
        }
        Ok(Some(best))
    }
}

/// Builds a Time Trial session for `track`, attaching the stored Ghost for
/// this circuit and Weather preset when the Player profile has one.
pub(crate) fn new_time_trial_session(
    track: &TrackGeometry,
    track_id: TrackId,
    config: SessionConfig,
    record: &Option<RecordKeeper<'_>>,
) -> Result<Session, String> {
    let mut session = Session::new(track.clone(), config);
    if let Some(keeper) = record.as_ref()
        && let Some(stored) = keeper.profile.records.get(track_id, config.weather)
    {
        let log = stored.ghost.to_log().map_err(|err| {
            format!(
                "the stored Ghost for {} could not be read: {err}",
                track_id.display_name()
            )
        })?;
        session.attach_ghost(&log).map_err(|err| {
            format!(
                "the stored Ghost for {} could not be loaded: {err}",
                track_id.display_name()
            )
        })?;
    }
    apply_test_start(&mut session);
    Ok(session)
}

/// Runs the interactive Time Trial session on `track_id` until the player
/// confirms quitting to the menu or presses Ctrl-C. Picks the 3D view or
/// Textmode from the terminal's capabilities and the Player profile's display
/// setting. With a `RecordKeeper`, the stored Ghost drives alongside and a new
/// best valid lap replaces the stored record and Ghost.
#[allow(
    clippy::too_many_arguments,
    reason = "a Time Trial run needs the setup choices, bindings, settings and record keeper"
)]
pub fn run(
    track_id: TrackId,
    preset: Preset,
    weather: WeatherPreset,
    compound: Compound,
    team: u8,
    bindings: &Bindings,
    settings: &Settings,
    mut record: Option<RecordKeeper<'_>>,
) -> Result<SessionOutcome, String> {
    let track = load_track(track_id)?;
    let config = SessionConfig {
        preset,
        calibration: settings.steering_response.calibration(),
        substeps: DEFAULT_SUBSTEPS,
        seed: SEED,
        weather,
        compound,
    };
    // Detection runs inside the menu's raw-mode terminal guard so the active
    // Kitty graphics probe can read its reply.
    let hints = EnvHints::from_env();
    // A forced Textmode never needs the active probe.
    let active_probe = settings.display_override != engine::profile::DisplayOverride::Textmode;
    let capability = caps::detect(&hints, active_probe);
    let hold_mode = HoldMode::from_release_reporting(capability.reports_key_release());
    let path = caps::chosen_display(&capability, settings.display_override);
    let keyboard = KeyboardEnhancement::enable();
    let outcome = match path {
        DisplayPath::ThreeDView => {
            match crate::view3d::run(
                &track,
                track_id,
                config,
                team,
                bindings,
                &capability,
                settings,
                &mut record,
            ) {
                crate::view3d::View3dOutcome::Finished(outcome, log) => Ok((outcome, log)),
                crate::view3d::View3dOutcome::RaceFinished(_, _)
                | crate::view3d::View3dOutcome::QualifyingFinished(_, _) => {
                    Err("the 3D view returned a race result for a Time Trial session".to_string())
                }
                crate::view3d::View3dOutcome::FallbackToTextmode => {
                    // Terminal refused every frame medium or no GPU: the same
                    // session rules run in Textmode, gameplay is identical.
                    let session = new_time_trial_session(&track, track_id, config, &record)?;
                    run_loop(
                        &track, track_id, session, config, team, bindings, settings, hold_mode,
                        record,
                    )
                }
            }
        }
        DisplayPath::Textmode { .. } => {
            let _ = settings.camera;
            let session = new_time_trial_session(&track, track_id, config, &record)?;
            run_loop(
                &track, track_id, session, config, team, bindings, settings, hold_mode, record,
            )
        }
    };
    drop(keyboard);
    let (outcome, log) = outcome?;
    if let Some(path) = env::var_os("130R_SESSION_LOG") {
        let path = PathBuf::from(path);
        log.save(&path)
            .map_err(|err| format!("could not save session log {}: {err}", path.display()))?;
    }
    Ok(outcome)
}

const PAUSED_LINE: &str = "Session clock frozen.";
const LOST_LINE: &str = "Your lap times will be lost.";
pub(crate) const QUIT_ANSWER: &str = "Quit to main menu";
pub(crate) const KEEP_DRIVING_ANSWER: &str = "Keep driving";

type LoopExit = Result<(SessionOutcome, InputLog), String>;

/// Debug-build diagnostic hook: when `130R_TEST_PIT_START` is set, starts the
/// session on the pit lane 18 m before the player's box at 45 km/h with heavy
/// Aero damage, so PTY tests can watch the pit HUD, Textmode map and 3D view
/// states in real time.
pub(crate) fn apply_test_start(session: &mut Session) {
    #[cfg(debug_assertions)]
    if std::env::var_os("130R_TEST_PIT_START").is_some() {
        let start = {
            let track = session.track();
            let slot = session.snapshot().pit_box_slot;
            track.pit_box_lane_s_m(slot).map(|box_s| {
                let lane_s = (box_s - 18.0).max(0.0);
                let frame = track.pit_lane_frame(lane_s);
                (frame.x, frame.z, frame.tangent_z.atan2(frame.tangent_x))
            })
        };
        if let Some((x, z, yaw)) = start {
            session.place_car(x, z, yaw, 45.0 / 3.6, 2);
            session.apply_car_impact(20.0);
        }
    }
    #[cfg(not(debug_assertions))]
    let _ = session;
    // Debug-build diagnostic hook: `130R_TEST_LAP_START=1` places the car 30 m
    // before the start/finish line rolling at 45 m/s, so a valid lap completes
    // in under a second and PTY tests can watch the record and Ghost being
    // written to the Player profile. Debug builds only; never shipped.
    #[cfg(debug_assertions)]
    if std::env::var_os("130R_TEST_LAP_START").is_some() {
        let track = session.track();
        let s_m = (track.length_m() - 30.0).max(0.0);
        let frame = track.frame(s_m);
        let yaw = frame.tangent_z.atan2(frame.tangent_x);
        session.place_car(frame.x, frame.z, yaw, 45.0, 6);
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the session loop needs the track, session, config, bindings, settings, team, hold mode and record keeper"
)]
fn run_loop(
    track: &TrackGeometry,
    track_id: TrackId,
    mut session: Session,
    config: SessionConfig,
    team: u8,
    bindings: &Bindings,
    settings: &Settings,
    hold_mode: HoldMode,
    mut record: Option<RecordKeeper<'_>>,
) -> LoopExit {
    let (cols, rows) = terminal::size().unwrap_or((120, 30));
    let keys = Keys::new(config.preset, settings.driving_keys);
    let mut view = View::new(
        track,
        cols as usize,
        rows as usize,
        bindings,
        keys,
        config.weather,
    );
    view.set_title(format!(
        "130R | {} | Time Trial | {} | {}",
        circuit_title(track),
        config.preset.name(),
        team_name(team)
    ));
    let mut state = PauseState::Running;
    let mut held = HeldKeys::new(hold_mode);
    let mut pending = ActionState::default();
    let mut actions_log: Vec<ActionState> = Vec::with_capacity(120_000);
    let mut seen_best = session.snapshot().best_lap_ms;
    let mut accumulator = TickAccumulator::new();
    let frame_budget = Duration::from_nanos(1_000_000_000 / RENDER_FPS);
    let max_gap_ns = MAX_FRAME_GAP_MS * 1_000_000;
    let mut last_frame = Instant::now();
    let mut prev = session.snapshot();
    let mut current = prev;
    let audio = AudioSession::start(settings);
    audio.publish(current);
    gamepad::start_session();

    let outcome = loop {
        let frame_start = Instant::now();
        let mut quit: Option<SessionOutcome> = None;
        while event::poll(Duration::ZERO).map_err(|err| format!("terminal error: {err}"))? {
            match gamepad::read_event().map_err(|err| format!("terminal error: {err}"))? {
                Event::Key(key) => {
                    if key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        quit = Some(SessionOutcome::QuitApp);
                        break;
                    }
                    if let Some(result) = handle_key(
                        &key,
                        &mut state,
                        bindings,
                        keys,
                        &mut held,
                        &mut pending,
                        &mut || {},
                    ) {
                        quit = Some(result);
                        break;
                    }
                }
                Event::Resize(new_cols, new_rows) if new_cols > 0 && new_rows > 0 => {
                    view.resize(track, new_cols as usize, new_rows as usize);
                }
                Event::FocusLost => held.clear(),
                _ => {}
            }
        }
        if quit.is_none() {
            quit = handle_gamepad(
                &mut state,
                None,
                bindings,
                keys,
                &mut held,
                &mut pending,
                &mut || {},
            );
        }
        if let Some(result) = quit {
            break result;
        }
        view.follow_input_device(bindings);

        if state == PauseState::Running {
            session.set_paused(false);
            let now = Instant::now();
            let elapsed_ns = now
                .saturating_duration_since(last_frame)
                .as_nanos()
                .min(u128::from(max_gap_ns)) as u64;
            last_frame = now;
            let due = accumulator.frame(elapsed_ns);
            for _ in 0..due {
                let actions = held.apply(Instant::now(), pending);
                pending = ActionState::default();
                session.tick(actions);
                actions_log.push(actions);
                if let Some(keeper) = record.as_mut() {
                    seen_best = keeper.save_new_best(
                        track_id,
                        &config,
                        &session,
                        &actions_log,
                        seen_best,
                    )?;
                }
            }
            if due > 0 {
                prev = current;
                current = session.snapshot();
            }
            audio.publish(current);
        } else {
            last_frame = Instant::now();
            session.set_paused(true);
            audio.publish(session.snapshot());
        }

        let alpha = if state == PauseState::Running {
            accumulator.alpha()
        } else {
            0.0
        };
        view.render(&prev, &current, alpha, state)
            .map_err(|err| format!("terminal error: {err}"))?;

        let spent = frame_start.elapsed();
        if spent < frame_budget {
            thread::sleep(frame_budget - spent);
        }
    };
    // Quitting stops the audio stream and joins the audio thread cleanly.
    drop(audio);

    let log = InputLog {
        preset: config.preset,
        calibration: config.calibration,
        substeps: config.substeps,
        seed: config.seed,
        track: track_id,
        weather: config.weather,
        compound: config.weather.starting_compound(config.compound),
        actions: actions_log,
    };
    Ok((outcome, log))
}

/// What a key press in a live race asks the loop to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiveKey {
    None,
    /// The player confirmed leaving in the `Leave race? Y/N` dialog.
    Leave,
}

/// Handles one key in a live race. There is no pause: Esc (or the Pause
/// action) opens `Leave race? Y/N`; while the dialog is open the loop keeps
/// ticking and sampling inputs, and only Y leaves (N or Esc closes it). Other
/// keys update held keys and one-shot actions like a solo race.
pub(crate) fn handle_live_key(
    key: &KeyEvent,
    leave_dialog: &mut bool,
    bindings: &Bindings,
    keys: Keys,
    held: &mut HeldKeys,
    pending: &mut ActionState,
    camera_cycle: &mut dyn FnMut(),
) -> LiveKey {
    let pressed = key.kind == KeyEventKind::Press;
    if *leave_dialog {
        if pressed && matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
            return LiveKey::Leave;
        }
        if pressed
            && (matches!(key.code, KeyCode::Char('n') | KeyCode::Char('N'))
                || key.code == KeyCode::Esc)
        {
            *leave_dialog = false;
        }
        return LiveKey::None;
    }
    let core_key = crate::key_from_event(key);
    let action = core_key.and_then(|key| action_for_key(bindings, keys, key));
    if pressed && (key.code == KeyCode::Esc || action == Some(Action::Pause)) {
        *leave_dialog = true;
        held.clear();
        *pending = ActionState::default();
        return LiveKey::None;
    }
    if action == Some(Action::CameraCycle) && pressed {
        camera_cycle();
        return LiveKey::None;
    }
    let Some(action) = action else {
        return LiveKey::None;
    };
    if let Some(bit) = hold_bit(action) {
        if key.kind == KeyEventKind::Release {
            held.release(bit);
        } else {
            held.press(bit, Instant::now());
        }
    } else if let Some(bit) = edge_bit(action)
        && pressed
    {
        *pending = pending.with(bit, true);
    }
    LiveKey::None
}

/// Updates held keys, edge pulses and pause state; returns an outcome when the
/// player confirmed quitting the session.
pub(crate) fn handle_key(
    key: &KeyEvent,
    state: &mut PauseState,
    bindings: &Bindings,
    keys: Keys,
    held: &mut HeldKeys,
    pending: &mut ActionState,
    camera_cycle: &mut dyn FnMut(),
) -> Option<SessionOutcome> {
    let core_key = crate::key_from_event(key);
    let action = core_key.and_then(|key| action_for_key(bindings, keys, key));
    let pressed = key.kind == KeyEventKind::Press;
    match *state {
        PauseState::ConfirmQuit => match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') if pressed => {
                return Some(SessionOutcome::QuitToMenu);
            }
            KeyCode::Char('n') | KeyCode::Char('N') if pressed => *state = PauseState::Paused,
            _ if action == Some(Action::Pause) && pressed => *state = PauseState::Paused,
            _ => {}
        },
        PauseState::Paused => {
            if action == Some(Action::Pause) && pressed {
                *state = PauseState::Running;
                held.clear();
                *pending = ActionState::default();
            } else if matches!(key.code, KeyCode::Char('q') | KeyCode::Char('Q')) && pressed {
                *state = PauseState::ConfirmQuit;
            }
        }
        PauseState::Running => {
            if action == Some(Action::Pause) && pressed {
                *state = PauseState::Paused;
                held.clear();
                *pending = ActionState::default();
                return None;
            }
            if action == Some(Action::CameraCycle) && pressed {
                // Camera state lives only in the view; it never reaches the simulation.
                camera_cycle();
                return None;
            }
            let action = action?;
            if let Some(bit) = hold_bit(action) {
                if key.kind == KeyEventKind::Release {
                    held.release(bit);
                } else {
                    held.press(bit, Instant::now());
                }
            } else if let Some(bit) = edge_bit(action)
                && pressed
            {
                *pending = pending.with(bit, true);
            }
        }
    }
    None
}

/// Applies the pad for one frame: the buttons pressed since the last frame act
/// like the keys of the same action, and `held` takes over the pedals and
/// steering. `leave_dialog` is given in a live race, where Start opens the
/// leave confirmation instead of pausing. Returns an outcome when the player
/// confirmed quitting or leaving.
pub(crate) fn handle_gamepad(
    state: &mut PauseState,
    mut leave_dialog: Option<&mut bool>,
    bindings: &Bindings,
    keys: Keys,
    held: &mut HeldKeys,
    pending: &mut ActionState,
    camera_cycle: &mut dyn FnMut(),
) -> Option<SessionOutcome> {
    for button in gamepad::pressed() {
        if let Some(open) = leave_dialog.as_deref_mut()
            && *open
        {
            match button {
                PadButton::A => return Some(SessionOutcome::QuitToMenu),
                PadButton::B | PadButton::Start => {
                    *open = false;
                    gamepad::drop_buttons();
                }
                _ => {}
            }
            continue;
        }
        match (*state, button) {
            (PauseState::ConfirmQuit, PadButton::A) => return Some(SessionOutcome::QuitToMenu),
            (PauseState::ConfirmQuit, PadButton::B) => *state = PauseState::Paused,
            (PauseState::Paused, PadButton::View) => *state = PauseState::ConfirmQuit,
            (PauseState::Paused, PadButton::Start | PadButton::B) => {
                *state = PauseState::Running;
                *pending = ActionState::default();
                gamepad::drop_buttons();
            }
            (PauseState::ConfirmQuit | PauseState::Paused, _) => {}
            (PauseState::Running, PadButton::Start) => {
                match leave_dialog.as_deref_mut() {
                    Some(open) => *open = true,
                    None => *state = PauseState::Paused,
                }
                held.clear();
                *pending = ActionState::default();
            }
            (PauseState::Running, PadButton::View) => camera_cycle(),
            (PauseState::Running, _) => {
                // Beginner has no gears, aero or MFD: the same rule as its keys.
                let bit = gamepad::action(button)
                    .filter(|&action| {
                        bindings
                            .active_key(keys.preset, keys.driving, action)
                            .is_some()
                    })
                    .and_then(edge_bit);
                if let Some(bit) = bit {
                    *pending = pending.with(bit, true);
                }
            }
        }
    }
    let driving = *state == PauseState::Running && !leave_dialog.is_some_and(|open| *open);
    held.set_gamepad(if driving {
        gamepad::held()
    } else {
        ActionState::default()
    });
    None
}

pub(crate) struct View {
    pub(crate) grid: Grid,
    pub(crate) map: TrackMap,
    pub(crate) colour: ColourMode,
    pub(crate) output: String,
    scratch: String,
    pub(crate) hints: String,
    pub(crate) keys: Keys,
    preset: Preset,
    weather: WeatherPreset,
    title: String,
    link_tag: Option<String>,
    start_guidance: String,
    pause_lines: [String; 4],
    confirm_lines: [String; 4],
    live: bool,
    /// The hints name gamepad buttons instead of keys.
    gamepad_hints: bool,
}

/// Key hint row for a live multiplayer race: no pause (Esc opens the leave
/// confirmation), same driving keys as the scheme and Driving keys setting.
pub(crate) fn live_hints(keys: Keys, bindings: &Bindings) -> String {
    if gamepad::in_use() {
        return gamepad::session_hints(keys.preset, true);
    }
    let mut hints = String::new();
    match keys.preset {
        Preset::Beginner => {
            let _ = write!(
                hints,
                " {} throttle  {} brake  {}/{} steer  {} Boost  Esc leave race  {} camera",
                key_label(bindings, keys, Action::Throttle),
                key_label(bindings, keys, Action::Brake),
                key_label(bindings, keys, Action::SteerLeft),
                key_label(bindings, keys, Action::SteerRight),
                key_label(bindings, keys, Action::Boost),
                key_label(bindings, keys, Action::CameraCycle),
            );
        }
        Preset::Advanced => {
            let _ = write!(
                hints,
                " Esc leave race  {} reset to track  {}/{} half pedals  {}/{} shift  {} aero  {} overtake  {} Boost  {}/{} brake bias  {} MFD  {} limiter",
                key_label(bindings, keys, Action::ResetToTrack),
                key_label(bindings, keys, Action::HalfThrottle),
                key_label(bindings, keys, Action::HalfBrake),
                key_label(bindings, keys, Action::GearDown),
                key_label(bindings, keys, Action::GearUp),
                key_label(bindings, keys, Action::ActiveAero),
                key_label(bindings, keys, Action::OvertakeMode),
                key_label(bindings, keys, Action::Boost),
                key_label(bindings, keys, Action::BrakeBiasRearward),
                key_label(bindings, keys, Action::BrakeBiasForward),
                key_label(bindings, keys, Action::MfdOpen),
                key_label(bindings, keys, Action::PitLimiter),
            );
        }
    }
    hints
}

/// Key hint row for the scheme: Beginner lists only its reduced key set,
/// Advanced lists every 2026 control.
fn hints_for(bindings: &Bindings, keys: Keys) -> String {
    if gamepad::in_use() {
        return gamepad::session_hints(keys.preset, false);
    }
    let mut hints = String::new();
    match keys.preset {
        Preset::Beginner => {
            let _ = write!(
                hints,
                " {} throttle  {} brake  {}/{} steer  {} Boost  {} pause  {} camera",
                key_label(bindings, keys, Action::Throttle),
                key_label(bindings, keys, Action::Brake),
                key_label(bindings, keys, Action::SteerLeft),
                key_label(bindings, keys, Action::SteerRight),
                key_label(bindings, keys, Action::Boost),
                key_label(bindings, keys, Action::Pause),
                key_label(bindings, keys, Action::CameraCycle),
            );
        }
        Preset::Advanced => {
            let _ = write!(
                hints,
                " {} pause  {} reset to track  {}/{} half pedals  {}/{} shift  {} aero  {} overtake  {} Boost  {}/{} brake bias  {} MFD  {} limiter",
                key_label(bindings, keys, Action::Pause),
                key_label(bindings, keys, Action::ResetToTrack),
                key_label(bindings, keys, Action::HalfThrottle),
                key_label(bindings, keys, Action::HalfBrake),
                key_label(bindings, keys, Action::GearDown),
                key_label(bindings, keys, Action::GearUp),
                key_label(bindings, keys, Action::ActiveAero),
                key_label(bindings, keys, Action::OvertakeMode),
                key_label(bindings, keys, Action::Boost),
                key_label(bindings, keys, Action::BrakeBiasRearward),
                key_label(bindings, keys, Action::BrakeBiasForward),
                key_label(bindings, keys, Action::MfdOpen),
                key_label(bindings, keys, Action::PitLimiter),
            );
        }
    }
    hints
}

/// Launch guidance shown during the pre-start window and red lights.
fn start_guidance_for(bindings: &Bindings, keys: Keys) -> String {
    match keys.preset {
        Preset::Beginner => format!(
            "Hold {} throttle - launch assist holds the car and releases it at lights out",
            control_label(bindings, keys, Action::Throttle)
        ),
        Preset::Advanced if gamepad::in_use() => {
            "Hold LT clutch + RT throttle to set revs; release LT at lights out".to_string()
        }
        Preset::Advanced => format!(
            "Hold {} clutch + {} / {} throttle to set revs; release {} at lights out",
            control_label(bindings, keys, Action::Brake),
            control_label(bindings, keys, Action::Throttle),
            control_label(bindings, keys, Action::HalfThrottle),
            control_label(bindings, keys, Action::Brake)
        ),
    }
}

impl View {
    pub(crate) fn new(
        track: &TrackGeometry,
        cols: usize,
        rows: usize,
        bindings: &Bindings,
        keys: Keys,
        weather: WeatherPreset,
    ) -> Self {
        let preset = keys.preset;
        let hints = hints_for(bindings, keys);
        let start_guidance = start_guidance_for(bindings, keys);
        Self {
            grid: Grid::new(cols.max(1), rows.max(1)),
            map: TrackMap::new(
                track,
                cols.max(1),
                rows.max(1),
                preset.assists().racing_line,
                weather,
            ),
            colour: ColourMode::detect(),
            output: String::with_capacity(cols.max(1) * rows.max(1) * 8),
            scratch: String::with_capacity(128),
            hints,
            keys,
            preset,
            weather,
            title: format!(
                "130R | {} | Time Trial | {}",
                circuit_title(track),
                preset.name()
            ),
            link_tag: None,
            start_guidance,
            pause_lines: pause_lines(PAUSED_LINE, bindings, keys),
            confirm_lines: confirm_lines(LOST_LINE, QUIT_ANSWER, KEEP_DRIVING_ANSWER),
            live: false,
            gamepad_hints: gamepad::in_use(),
        }
    }

    /// Shows the key hints of a live race, which has no pause.
    pub(crate) fn set_live(&mut self, bindings: &Bindings) {
        self.live = true;
        self.hints = live_hints(self.keys, bindings);
    }

    /// Rewrites the hints when the player changed between keys and gamepad.
    pub(crate) fn follow_input_device(&mut self, bindings: &Bindings) {
        let gamepad_hints = gamepad::in_use();
        if gamepad_hints == self.gamepad_hints {
            return;
        }
        self.gamepad_hints = gamepad_hints;
        let keys = self.keys;
        self.hints = if self.live {
            live_hints(keys, bindings)
        } else {
            hints_for(bindings, keys)
        };
        self.start_guidance = start_guidance_for(bindings, keys);
        self.pause_lines = pause_lines(PAUSED_LINE, bindings, keys);
        self.confirm_lines = confirm_lines(LOST_LINE, QUIT_ANSWER, KEEP_DRIVING_ANSWER);
    }

    /// Replaces the HUD title row (Quick Race uses a race title).
    pub(crate) fn set_title(&mut self, title: String) {
        self.title = title;
    }

    /// Sets the right-aligned live connection tag on the HUD title row
    /// (`DIRECT 8 ms` / `RELAY 41 ms`); `None` hides it.
    pub(crate) fn set_link_tag(&mut self, tag: Option<String>) {
        self.link_tag = tag;
    }

    /// Draws the Quick Race HUD: the shared telemetry rows with race position,
    /// lap counter, race clock, gap and start/final-lap notices in place of the
    /// Time Trial lap, sector and delta rows.
    pub(crate) fn draw_race_hud(&mut self, race: &RaceSnapshot) {
        self.draw_hud(&race.player);
        let grid = &mut self.grid;
        let scratch = &mut self.scratch;
        for row in [2usize, 3, 4] {
            for col in 0..grid.cols() {
                grid.put(col, row, ' ', INK_DEFAULT, false);
            }
        }
        let player = race.player;
        let Some(me) = race.player_car() else {
            return;
        };
        let lap_shown = (me.laps_completed.saturating_add(1)).clamp(1, race.total_laps.max(1));

        // Row 2: position, lap counter, race clock, last/best lap, gap, tyres.
        let mut col = put_fmt(grid, scratch, 1, 2, INK_LABEL, false, format_args!("POS"));
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            2,
            INK_ACCENT,
            true,
            format_args!("{}/{}", race.player_position, race.cars.len()),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("LAP"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            2,
            INK_ACCENT,
            true,
            format_args!("{}/{}", lap_shown, race.total_laps),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("TIME"),
        );
        scratch.clear();
        write_race_clock(scratch, race.race_time_ms);
        col = grid.put_str(col + 1, 2, scratch, INK_VALUE, true);
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("LAST"),
        );
        scratch.clear();
        write_lap_ms(scratch, player.last_lap_ms);
        col = grid.put_str(col + 1, 2, scratch, INK_VALUE, true);
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("BEST"),
        );
        scratch.clear();
        write_lap_ms(scratch, player.best_lap_ms);
        let best_ink = if player.best_lap_ms.is_some() {
            INK_PURPLE
        } else {
            INK_DIM
        };
        col = grid.put_str(col + 1, 2, scratch, best_ink, true);
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("GAP"),
        );
        scratch.clear();
        let gap_ink = if race.player_position == 1 {
            scratch.push_str("LEADER");
            INK_GOOD
        } else if let Some(gap_ms) = race.player_gap_ahead_ms {
            let _ = write!(scratch, "+{:.3}", gap_ms as f64 / 1000.0);
            INK_VALUE
        } else {
            let rank = (race.player_position.saturating_sub(1)) as usize;
            let laps_down = if rank > 0 {
                let ahead = &race.cars[race.order[rank - 1] as usize];
                ahead
                    .laps_completed
                    .saturating_sub(me.laps_completed)
                    .max(1)
            } else {
                1
            };
            let _ = write!(scratch, "+{laps_down} LAP");
            INK_WARN
        };
        col = grid.put_str(col + 1, 2, scratch, gap_ink, true);
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("TYRE"),
        );
        let tyre_ink = if me.high_wear { INK_WARN } else { INK_VALUE };
        let _ = put_fmt(
            grid,
            scratch,
            col + 1,
            2,
            tyre_ink,
            me.high_wear,
            format_args!("{} {:.0}%", me.compound.label(), me.tyre_wear * 100.0),
        );

        // Row 3: battery, brake bias, Aero damage, weather, sectors and delta.
        let mut col = put_fmt(
            grid,
            scratch,
            1,
            3,
            INK_LABEL,
            false,
            format_args!("BATTERY"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            3,
            INK_VALUE,
            false,
            format_args!("{:>3.0}%", player.battery_pct),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            3,
            INK_LABEL,
            false,
            format_args!("BIAS"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            3,
            INK_VALUE,
            false,
            format_args!(
                "{:>2.0}/{:>2.0}",
                player.brake_bias * 100.0,
                (1.0 - player.brake_bias) * 100.0
            ),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            3,
            INK_LABEL,
            false,
            format_args!("AERO DMG"),
        );
        let damage_ink = if player.aero_damage.is_damaged() {
            INK_BAD
        } else {
            INK_GOOD
        };
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            3,
            damage_ink,
            player.aero_damage.is_damaged(),
            format_args!("{}", damage_label(player.aero_damage)),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            3,
            INK_LABEL,
            false,
            format_args!("WEATHER"),
        );
        let weather_ink = if race.weather.is_wet() {
            INK_SECTOR
        } else {
            INK_VALUE
        };
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            3,
            weather_ink,
            race.weather.is_wet(),
            format_args!("{}", race.weather.label()),
        );
        for (k, slot) in player.sector_times.iter().enumerate() {
            col = put_fmt(
                grid,
                scratch,
                col + 3,
                3,
                INK_LABEL,
                false,
                format_args!("S{}", k + 1),
            );
            scratch.clear();
            write_sector_ms(scratch, *slot);
            col = grid.put_str(col + 1, 3, scratch, INK_VALUE, true);
        }
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            3,
            INK_LABEL,
            false,
            format_args!("DELTA"),
        );
        scratch.clear();
        let delta_ink = match player.delta_ms {
            Some(delta) => {
                let _ = write!(scratch, "{:+.3}", delta / 1000.0);
                if delta <= 0.0 { INK_GOOD } else { INK_BAD }
            }
            None => {
                scratch.push_str("--.---");
                INK_DIM
            }
        };
        let _ = grid.put_str(col + 1, 3, scratch, delta_ink, true);

        // Row 4: flags and race notices. A fresh penalty or warning notice
        // from race control is shown first so it stays visible on a full row.
        let mut col = put_fmt(grid, scratch, 1, 4, INK_LABEL, false, format_args!("FLAGS"));
        let mut any = false;
        if let Some(notice) = race.current_notice() {
            scratch.clear();
            let _ = write!(scratch, " ");
            if notice.time_ms > 0 {
                let _ = write!(scratch, "+{}s ", notice.time_ms / 1000);
            }
            let car = &race.cars[usize::from(notice.car)];
            if !car.is_player {
                let _ = write!(scratch, "{} ", car.name);
            }
            let _ = write!(scratch, "{} ", notice.kind.label());
            let ink = if notice.kind == PenaltyKind::TrackLimitsWarning {
                INK_WARN
            } else {
                INK_BAD
            };
            col = grid.put_str(col + 1, 4, scratch, ink, true);
            any = true;
        }
        col = put_drive_cues(grid, col, 4, &player, &mut any);
        if player.off_track {
            col = grid.put_str(col + 1, 4, " OFF TRACK ", INK_BAD, true);
            any = true;
        }
        if player.wheelspin {
            col = grid.put_str(col + 1, 4, " WHEELSPIN ", INK_WARN, true);
            any = true;
        }
        if player.front_lock {
            col = grid.put_str(col + 1, 4, " FRONT LOCK ", INK_WARN, true);
            any = true;
        }
        if player.rear_lock {
            col = grid.put_str(col + 1, 4, " REAR LOCK ", INK_WARN, true);
            any = true;
        }
        if player.high_wear_warning {
            col = grid.put_str(col + 1, 4, " TYRE WEAR HIGH ", INK_BAD, true);
            any = true;
        }
        if player.aero_damage.is_damaged() {
            col = grid.put_str(col + 1, 4, " AERO DAMAGE ", INK_BAD, true);
            any = true;
        }
        match player.pit_phase {
            PitPhase::OnTrack => {}
            PitPhase::InLane => {
                if player.preset.assists().pit_assist {
                    col = grid.put_str(col + 1, 4, " PIT ASSIST ", INK_ACCENT, true);
                }
                col = grid.put_str(col + 1, 4, " STOP IN PIT BOX ", INK_WARN, true);
                any = true;
            }
            PitPhase::Stopped => {
                scratch.clear();
                let _ = write!(
                    scratch,
                    " PIT STOP {:.1}s ",
                    player.pit_stop_remaining_ms as f64 / 1000.0
                );
                col = grid.put_str(col + 1, 4, scratch, INK_ACCENT, true);
                any = true;
            }
            PitPhase::Released => {
                col = grid.put_str(col + 1, 4, " PIT RELEASE ", INK_GOOD, true);
                any = true;
            }
        }
        if player.launch_bog {
            col = grid.put_str(col + 1, 4, " BOGGED DOWN ", INK_WARN, true);
            any = true;
        }
        if player.launch_wheelspin {
            col = grid.put_str(col + 1, 4, " OVER-REV SPIN ", INK_WARN, true);
            any = true;
        }
        if race.jump_start {
            col = grid.put_str(col + 1, 4, " JUMP START ", INK_BAD, true);
            any = true;
        }
        if race.phase == RacePhase::Racing && race.race_time_ms < 2_000 {
            col = grid.put_str(col + 1, 4, " LIGHTS OUT ", INK_GOOD, true);
            any = true;
        }
        if race.phase == RacePhase::Racing && race.total_laps > 0 && lap_shown == race.total_laps {
            col = grid.put_str(col + 1, 4, " FINAL LAP ", INK_WARN, true);
            any = true;
        }
        if !any {
            col = grid.put_str(col + 1, 4, " OK", INK_GOOD, true);
        }
        if player.preset.assists().racing_line {
            let _ = grid.put_str(col + 1, 4, " RACING LINE ON", INK_GOOD, true);
        }
    }

    /// Draws the Grand Prix Qualifying HUD: the shared telemetry row, the
    /// Qualifying phase (out-lap or flying lap), the lap counter, the running
    /// lap timer, the out-lap time, Tyres, Weather, sector splits and the
    /// invalid-lap warning. Used by the Textmode screen and the 3D view's text
    /// rows.
    pub(crate) fn draw_qualifying_hud(&mut self, qualifying: &QualifyingSnapshot) {
        self.draw_hud(&qualifying.player);
        let grid = &mut self.grid;
        let scratch = &mut self.scratch;
        for row in [2usize, 3, 4] {
            for col in 0..grid.cols() {
                grid.put(col, row, ' ', INK_DEFAULT, false);
            }
        }
        let player = qualifying.player;
        let invalid = player.lap_invalid;
        let (phase_label, phase_ink) = match qualifying.phase {
            QualifyingPhase::OutLap => ("OUT LAP", INK_ACCENT),
            QualifyingPhase::FlyingLap => ("FLYING LAP", INK_ACCENT),
            QualifyingPhase::Finished => ("FINISHED", INK_GOOD),
        };

        // Row 2: phase, lap counter, running lap timer, out-lap time, Tyres, Weather.
        let mut col = put_fmt(grid, scratch, 1, 2, INK_LABEL, false, format_args!("PHASE"));
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            2,
            phase_ink,
            true,
            format_args!("{phase_label}"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("LAP"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            2,
            INK_VALUE,
            true,
            format_args!("{}/2", player.lap.clamp(1, 2)),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("TIME"),
        );
        scratch.clear();
        write_lap_ms(scratch, Some(player.current_lap_ms));
        let timer_ink = if invalid { INK_BAD } else { INK_VALUE };
        col = grid.put_str(col + 1, 2, scratch, timer_ink, true);
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("OUT LAP"),
        );
        scratch.clear();
        if qualifying.phase == QualifyingPhase::OutLap {
            write_lap_ms(scratch, None);
        } else {
            // The completed out-lap is the last completed lap once the line is crossed.
            write_lap_ms(scratch, player.last_lap_ms);
        }
        col = grid.put_str(col + 1, 2, scratch, INK_VALUE, true);
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("TYRE"),
        );
        let tyre_ink = if player.high_wear_warning {
            INK_WARN
        } else {
            INK_VALUE
        };
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            2,
            tyre_ink,
            player.high_wear_warning,
            format_args!(
                "{} {:.0}%",
                player.compound.label(),
                player.tyre_wear * 100.0
            ),
        );
        let weather_col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("WEATHER"),
        );
        let weather_ink = if player.weather.is_wet() {
            INK_SECTOR
        } else {
            INK_VALUE
        };
        let _ = put_fmt(
            grid,
            scratch,
            weather_col + 1,
            2,
            weather_ink,
            player.weather.is_wet(),
            format_args!("{}", player.weather.label()),
        );

        // Row 3: sector splits of the current lap, sector in progress,
        // battery, brake bias and Aero damage.
        let mut col = 1;
        for (k, sector) in player.sector_times.iter().enumerate() {
            col = put_fmt(
                grid,
                scratch,
                col,
                3,
                INK_LABEL,
                false,
                format_args!("S{}", k + 1),
            );
            scratch.clear();
            write_sector_ms(scratch, *sector);
            let ink = match sector {
                Some(_) if invalid => INK_BAD,
                Some(_) => INK_VALUE,
                None => INK_DIM,
            };
            col = grid.put_str(col + 1, 3, scratch, ink, true) + 3;
        }
        col = put_fmt(
            grid,
            scratch,
            col,
            3,
            INK_LABEL,
            false,
            format_args!("SECTOR"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            3,
            INK_VALUE,
            true,
            format_args!("{}/3", player.current_sector),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 4,
            3,
            INK_LABEL,
            false,
            format_args!("BATTERY"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            3,
            INK_VALUE,
            false,
            format_args!("{:>3.0}%", player.battery_pct),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            3,
            INK_LABEL,
            false,
            format_args!("BIAS"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            3,
            INK_VALUE,
            false,
            format_args!(
                "{:>2.0}/{:>2.0}",
                player.brake_bias * 100.0,
                (1.0 - player.brake_bias) * 100.0
            ),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            3,
            INK_LABEL,
            false,
            format_args!("AERO DMG"),
        );
        let damage_ink = if player.aero_damage.is_damaged() {
            INK_BAD
        } else {
            INK_GOOD
        };
        let _ = put_fmt(
            grid,
            scratch,
            col + 1,
            3,
            damage_ink,
            player.aero_damage.is_damaged(),
            format_args!("{}", damage_label(player.aero_damage)),
        );

        // Row 4: phase flags, the invalid-lap warning and driving flags.
        let mut col = put_fmt(grid, scratch, 1, 4, INK_LABEL, false, format_args!("FLAGS"));
        let mut any = false;
        match qualifying.phase {
            QualifyingPhase::OutLap => {
                col = grid.put_str(col + 1, 4, " OUT LAP ", INK_ACCENT, true);
                any = true;
            }
            QualifyingPhase::FlyingLap if invalid => {
                col = grid.put_str(col + 1, 4, " LAP INVALID - NO TIME ", INK_BAD, true);
                any = true;
            }
            QualifyingPhase::FlyingLap => {
                col = grid.put_str(col + 1, 4, " FLYING LAP ", INK_ACCENT, true);
                any = true;
            }
            QualifyingPhase::Finished => {}
        }
        col = put_drive_cues(grid, col, 4, &player, &mut any);
        if player.off_track {
            col = grid.put_str(col + 1, 4, " OFF TRACK ", INK_BAD, true);
            any = true;
        }
        if player.wheelspin {
            col = grid.put_str(col + 1, 4, " WHEELSPIN ", INK_WARN, true);
            any = true;
        }
        if player.front_lock {
            col = grid.put_str(col + 1, 4, " FRONT LOCK ", INK_WARN, true);
            any = true;
        }
        if player.rear_lock {
            col = grid.put_str(col + 1, 4, " REAR LOCK ", INK_WARN, true);
            any = true;
        }
        if player.high_wear_warning {
            col = grid.put_str(col + 1, 4, " TYRE WEAR HIGH ", INK_BAD, true);
            any = true;
        }
        if player.aero_damage.is_damaged() {
            col = grid.put_str(col + 1, 4, " AERO DAMAGE ", INK_BAD, true);
            any = true;
        }
        if !any {
            col = grid.put_str(col + 1, 4, " OK", INK_GOOD, true);
        }
        if player.preset.assists().racing_line {
            let _ = grid.put_str(col + 1, 4, " RACING LINE ON", INK_GOOD, true);
        }
    }

    /// Draws the start HUD rows during the pre-start window and red lights:
    /// the shared telemetry row plus the five light glyphs, launch guidance
    /// and the free-revving engine speed. Used by the Textmode screen and the
    /// 3D view's text rows.
    pub(crate) fn draw_start_hud(&mut self, race: &RaceSnapshot) {
        self.draw_hud(&race.player);
        let grid = &mut self.grid;
        let scratch = &mut self.scratch;
        for row in [2usize, 3, 4] {
            for col in 0..grid.cols() {
                grid.put(col, row, ' ', INK_DEFAULT, false);
            }
        }
        let (label, lit) = match race.phase {
            RacePhase::PreStart => (
                format!(
                    "PRE-START {:.1}s",
                    race.pre_start_remaining_ms as f64 / 1000.0
                ),
                0u8,
            ),
            RacePhase::Lights { lit } => (format!("RED LIGHTS {lit} OF 5"), lit),
            RacePhase::Racing | RacePhase::Finished => return,
        };
        let mut col = put_fmt(grid, scratch, 1, 2, INK_LABEL, false, format_args!("START"));
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            2,
            INK_ACCENT,
            true,
            format_args!("{label}"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 2,
            2,
            INK_LABEL,
            false,
            format_args!("LIGHTS"),
        );
        for i in 0..5usize {
            let is_lit = (i as u8) < lit;
            let glyph = if is_lit { '●' } else { '○' };
            let ink = if is_lit { INK_BAD } else { INK_DIM };
            grid.put(col + 1 + i * 2, 2, glyph, ink, is_lit);
            if i < 4 {
                grid.put(col + 2 + i * 2, 2, ' ', INK_DEFAULT, false);
            }
        }
        let status = if race.launch_band {
            " OPTIMAL"
        } else if race.launch_rpm > engine::race::LAUNCH_OPTIMAL_HIGH_RPM {
            " OVER-REV"
        } else if race.launch_rpm < engine::race::LAUNCH_OPTIMAL_LOW_RPM {
            " LOW REVS"
        } else {
            ""
        };
        let rev_ink = if race.launch_band { INK_GOOD } else { INK_WARN };
        let revs_col = put_fmt(
            grid,
            scratch,
            col + 12,
            2,
            INK_LABEL,
            false,
            format_args!("REVS"),
        );
        scratch.clear();
        let _ = write!(scratch, "{:>5.0} rpm{}", race.launch_rpm, status);
        let _ = grid.put_str(revs_col + 1, 2, scratch, rev_ink, true);
        let _ = put_fmt(
            grid,
            scratch,
            1,
            3,
            INK_VALUE,
            false,
            format_args!("{}", self.start_guidance),
        );
        if race.jump_start {
            let _ = grid.put_str(
                1,
                4,
                " JUMP START - +5s penalty at lights out.",
                INK_BAD,
                true,
            );
        } else {
            let _ = grid.put_str(
                1,
                4,
                " Stay still after the third red light: moving before lights out is a jump start.",
                INK_WARN,
                false,
            );
        }
        let _ = col;
    }

    /// Draws the start-lights panel over the Textmode map during the
    /// pre-start window and the red-lights sequence.
    pub(crate) fn draw_start_banner(&mut self, race: &RaceSnapshot) {
        let (title, lit, rpm_hint) = match race.phase {
            RacePhase::PreStart => (
                format!(
                    " PRE-START  {:.1}s ",
                    race.pre_start_remaining_ms as f64 / 1000.0
                ),
                0u8,
                rev_hint(race),
            ),
            RacePhase::Lights { lit } => (format!(" RED LIGHTS  {lit} OF 5 "), lit, rev_hint(race)),
            RacePhase::Racing | RacePhase::Finished => return,
        };
        let lights_line = " ● ● ● ● ● ".to_string();
        let blank = String::new();
        let lines = vec![
            lights_line.clone(),
            blank,
            self.start_guidance.clone(),
            rpm_hint,
        ];
        draw_panel(&mut self.grid, &title, &lines);
        // Recolour the five light glyphs: lit lights red and bold, others dim.
        let text_width = lines
            .iter()
            .map(|line| line.chars().count())
            .chain(std::iter::once(title.chars().count()))
            .max()
            .unwrap_or(0);
        let width = text_width + 4;
        let height = lines.len() + 2;
        let row_offset = 5usize.min(self.grid.rows().saturating_sub(1));
        let area_rows = self.grid.rows().saturating_sub(row_offset + 1).max(1);
        let top = row_offset + area_rows.saturating_sub(height) / 2;
        let left = self.grid.cols().saturating_sub(width) / 2;
        for i in 0..5usize {
            let character = if (i as u8) < lit { '●' } else { '○' };
            let ink = if (i as u8) < lit { INK_BAD } else { INK_DIM };
            self.grid.put(
                left + 2 + 1 + i * 2,
                top + 1,
                character,
                ink,
                (i as u8) < lit,
            );
        }
    }

    pub(crate) fn resize(&mut self, track: &TrackGeometry, cols: usize, rows: usize) {
        self.grid.resize(cols.max(1), rows.max(1));
        self.map = TrackMap::new(
            track,
            cols.max(1),
            rows.max(1),
            self.preset.assists().racing_line,
            self.weather,
        );
    }

    fn render(
        &mut self,
        prev: &SessionSnapshot,
        current: &SessionSnapshot,
        alpha: f64,
        state: PauseState,
    ) -> io::Result<()> {
        self.grid.clear();
        self.map.blit(&mut self.grid);
        let pose = interpolate_pose(prev, current, alpha);
        // The Ghost is drawn under the player's car in its own icy colour so
        // the player stays readable when the two overlap at the line.
        if let (Some(prev_ghost), Some(current_ghost)) =
            (prev.ghost.as_ref(), current.ghost.as_ref())
        {
            let ghost_pose = interpolate_ghost_pose(prev_ghost, current_ghost, alpha);
            self.map
                .draw_car_with_ink(&mut self.grid, &ghost_pose, INK_GHOST);
        }
        self.map.draw_car(&mut self.grid, &pose);
        self.map.draw_pit_box(&mut self.grid, current);
        self.draw_hud(current);
        let footer = self.grid.rows().saturating_sub(1);
        self.grid.put_str(1, footer, &self.hints, INK_DIM, false);
        if current.mfd.open {
            self.draw_mfd_panel(current);
        }
        match state {
            PauseState::Running => {}
            PauseState::Paused => {
                draw_panel(&mut self.grid, " PAUSED ", &self.pause_lines);
            }
            PauseState::ConfirmQuit => {
                draw_panel(&mut self.grid, " Quit session? ", &self.confirm_lines);
            }
        }
        self.grid.render(self.colour, &mut self.output);
        let mut out = io::stdout().lock();
        out.write_all(self.output.as_bytes())?;
        out.flush()
    }

    /// Draws the session HUD rows (title, speed/gear, laps, sectors, flags)
    /// into the grid. Shared by Textmode and the 3D view's text rows.
    pub(crate) fn draw_hud(&mut self, s: &SessionSnapshot) {
        let grid = &mut self.grid;
        let scratch = &mut self.scratch;

        // Row 0: title, with the live link tag right-aligned when present.
        let tag_w = self
            .link_tag
            .as_ref()
            .map_or(0, |tag| tag.chars().count() + 1);
        let title_w = grid.cols().saturating_sub(1);
        let max_title = if tag_w > 0 && tag_w < title_w {
            title_w - tag_w
        } else {
            title_w
        };
        paddock::put_clipped(grid, 1, 0, max_title, &self.title, INK_ACCENT, true);
        if let Some(tag) = &self.link_tag {
            let width = tag.chars().count();
            if width < grid.cols() {
                paddock::put_clipped(grid, grid.cols() - width, 0, width, tag, INK_VALUE, true);
            }
        }

        // Row 1: speed, gear, RPM, pedals, aero and Boost.
        let mut col = put_fmt(grid, scratch, 1, 1, INK_LABEL, false, format_args!("SPEED"));
        let speed_ink = if s.off_track { INK_WARN } else { INK_VALUE };
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            1,
            speed_ink,
            true,
            format_args!("{:>3.0} km/h", s.speed_kmh),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            1,
            INK_LABEL,
            false,
            format_args!("GEAR"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            1,
            INK_ACCENT,
            true,
            format_args!("{:>2}", gear_label(s.gear)),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            1,
            INK_LABEL,
            false,
            format_args!("RPM"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            1,
            INK_VALUE,
            false,
            format_args!("{:>5.0}", s.rpm),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            1,
            INK_LABEL,
            false,
            format_args!("THR"),
        );
        // Pedal bars show what the car receives: braking assist adds brake and
        // cuts throttle, so the bars move even when no brake key is held.
        let shown_throttle = if s.assist_brake > 0.0 {
            0.0
        } else {
            s.throttle
        };
        col = draw_bar(grid, col + 1, 1, shown_throttle, 8, INK_GOOD);
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            1,
            INK_LABEL,
            false,
            format_args!("BRK"),
        );
        col = draw_bar(grid, col + 1, 1, s.brake.max(s.assist_brake), 6, INK_BAD);
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            1,
            INK_LABEL,
            false,
            format_args!("AERO"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            1,
            INK_VALUE,
            false,
            format_args!("{}", aero_label(s)),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            1,
            INK_LABEL,
            false,
            format_args!("BOOST"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            1,
            if s.boost_active { INK_ACCENT } else { INK_DIM },
            s.boost_active,
            format_args!("{}", if s.boost_active { "ON" } else { "off" }),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            1,
            INK_LABEL,
            false,
            format_args!("OVERTAKE"),
        );
        let (ot_label, ot_ink, ot_bold) = overtake_hud(s);
        let _ = put_fmt(
            grid,
            scratch,
            col + 1,
            1,
            ot_ink,
            ot_bold,
            format_args!("{ot_label}"),
        );

        // Row 2: lap number, current/last/best lap, battery and brake bias.
        let mut col = put_fmt(grid, scratch, 1, 2, INK_LABEL, false, format_args!("LAP"));
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            2,
            INK_VALUE,
            true,
            format_args!("{}", s.lap),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("CURRENT"),
        );
        scratch.clear();
        write_lap_ms(scratch, Some(s.current_lap_ms));
        col = grid.put_str(col + 1, 2, scratch, INK_VALUE, true);
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("LAST"),
        );
        scratch.clear();
        write_lap_ms(scratch, s.last_lap_ms);
        let last_ink = if s.last_lap_invalid {
            INK_BAD
        } else {
            INK_VALUE
        };
        col = grid.put_str(col + 1, 2, scratch, last_ink, s.last_lap_invalid);
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("BEST"),
        );
        scratch.clear();
        write_lap_ms(scratch, s.best_lap_ms);
        let best_ink = if s.best_lap_ms.is_some() {
            INK_PURPLE
        } else {
            INK_DIM
        };
        col = grid.put_str(col + 1, 2, scratch, best_ink, true);
        col = put_fmt(
            grid,
            scratch,
            col + 4,
            2,
            INK_LABEL,
            false,
            format_args!("BATTERY"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            2,
            INK_VALUE,
            false,
            format_args!("{:>3.0}%", s.battery_pct),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("BIAS"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            2,
            INK_VALUE,
            false,
            format_args!(
                "{:>2.0}/{:>2.0}",
                s.brake_bias * 100.0,
                (1.0 - s.brake_bias) * 100.0
            ),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 3,
            2,
            INK_LABEL,
            false,
            format_args!("TYRE"),
        );
        let tyre_ink = if s.high_wear_warning {
            INK_WARN
        } else {
            INK_VALUE
        };
        let _ = put_fmt(
            grid,
            scratch,
            col + 1,
            2,
            tyre_ink,
            s.high_wear_warning,
            format_args!("{} {:.0}%", s.compound.label(), s.tyre_wear * 100.0),
        );

        // Row 3: sector times, live delta and the sector in progress.
        let mut col = 1;
        for k in 0..3 {
            col = put_fmt(
                grid,
                scratch,
                col,
                3,
                INK_LABEL,
                false,
                format_args!("S{}", k + 1),
            );
            scratch.clear();
            write_sector_ms(scratch, s.sector_times[k]);
            let ink = match s.sector_times[k] {
                Some(time) if s.best_sector_times[k] == Some(time) => INK_PURPLE,
                Some(_) => INK_VALUE,
                None => INK_DIM,
            };
            col = grid.put_str(col + 1, 3, scratch, ink, true) + 3;
        }
        col = put_fmt(
            grid,
            scratch,
            col,
            3,
            INK_LABEL,
            false,
            format_args!("DELTA"),
        );
        scratch.clear();
        let delta_ink = match s.delta_ms {
            Some(delta) => {
                let _ = write!(scratch, "{:+.3}", delta / 1000.0);
                if delta <= 0.0 { INK_GOOD } else { INK_BAD }
            }
            None => {
                scratch.push_str("--.---");
                INK_DIM
            }
        };
        col = grid.put_str(col + 1, 3, scratch, delta_ink, true);
        col = put_fmt(
            grid,
            scratch,
            col + 4,
            3,
            INK_LABEL,
            false,
            format_args!("SECTOR"),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 1,
            3,
            INK_VALUE,
            true,
            format_args!("{}/3", s.current_sector),
        );
        col = put_fmt(
            grid,
            scratch,
            col + 4,
            3,
            INK_LABEL,
            false,
            format_args!("WEATHER"),
        );
        let weather_ink = if s.weather.is_wet() {
            INK_SECTOR
        } else {
            INK_VALUE
        };
        let col = put_fmt(
            grid,
            scratch,
            col + 1,
            3,
            weather_ink,
            s.weather.is_wet(),
            format_args!("{}", s.weather.label()),
        );
        // Aero damage state, always visible: None, Front wing, Floor or both.
        let damage_ink = if s.aero_damage.is_damaged() {
            INK_BAD
        } else {
            INK_GOOD
        };
        let damage_col = put_fmt(
            grid,
            scratch,
            col + 4,
            3,
            INK_LABEL,
            false,
            format_args!("AERO DMG"),
        );
        let _ = put_fmt(
            grid,
            scratch,
            damage_col + 1,
            3,
            damage_ink,
            s.aero_damage.is_damaged(),
            format_args!("{}", damage_label(s.aero_damage)),
        );

        // Row 4: grip, damage, pit and off-track flags.
        let mut col = put_fmt(grid, scratch, 1, 4, INK_LABEL, false, format_args!("FLAGS"));
        let mut any = false;
        if s.ghost.is_some() {
            col = grid.put_str(col + 1, 4, " GHOST ", INK_GHOST, true);
            any = true;
        }
        col = put_drive_cues(grid, col, 4, s, &mut any);
        if s.off_track {
            col = grid.put_str(col + 1, 4, " OFF TRACK ", INK_BAD, true);
            any = true;
        }
        if s.lap_invalid {
            col = grid.put_str(col + 1, 4, " LAP INVALID ", INK_BAD, true);
            any = true;
        } else if s.last_lap_invalid {
            col = grid.put_str(col + 1, 4, " LAST LAP INVALID ", INK_WARN, true);
            any = true;
        }
        if s.wheelspin {
            col = grid.put_str(col + 1, 4, " WHEELSPIN ", INK_WARN, true);
            any = true;
        }
        if s.front_lock {
            col = grid.put_str(col + 1, 4, " FRONT LOCK ", INK_WARN, true);
            any = true;
        }
        if s.rear_lock {
            col = grid.put_str(col + 1, 4, " REAR LOCK ", INK_WARN, true);
            any = true;
        }
        if s.resets > 0 {
            col = put_fmt(
                grid,
                scratch,
                col + 1,
                4,
                INK_WARN,
                true,
                format_args!("RESETS {}", s.resets),
            );
            any = true;
        }
        if s.high_wear_warning {
            col = grid.put_str(col + 1, 4, " TYRE WEAR HIGH ", INK_BAD, true);
            any = true;
        }
        if s.aero_damage.is_damaged() {
            col = grid.put_str(col + 1, 4, " AERO DAMAGE ", INK_BAD, true);
            any = true;
        }
        if s.pit_limiter_on {
            col = grid.put_str(col + 1, 4, " PIT LIMITER ON ", INK_ACCENT, true);
            any = true;
        } else if s.pit_phase != PitPhase::OnTrack && !s.preset.assists().pit_assist {
            col = grid.put_str(col + 1, 4, " PIT LIMITER OFF ", INK_WARN, true);
            any = true;
        }
        match s.pit_phase {
            PitPhase::OnTrack => {}
            PitPhase::InLane => {
                if s.preset.assists().pit_assist {
                    col = grid.put_str(col + 1, 4, " PIT ASSIST ", INK_ACCENT, true);
                }
                col = grid.put_str(col + 1, 4, " STOP IN PIT BOX ", INK_WARN, true);
                any = true;
            }
            PitPhase::Stopped => {
                scratch.clear();
                let _ = write!(
                    scratch,
                    " PIT STOP {:.1}s ",
                    s.pit_stop_remaining_ms as f64 / 1000.0
                );
                col = grid.put_str(col + 1, 4, scratch, INK_ACCENT, true);
                any = true;
            }
            PitPhase::Released => {
                col = grid.put_str(col + 1, 4, " PIT RELEASE ", INK_GOOD, true);
                any = true;
            }
        }
        if !any {
            col = grid.put_str(col + 1, 4, " OK", INK_GOOD, true);
        }
        if s.preset.assists().racing_line {
            let _ = grid.put_str(col + 1, 4, " RACING LINE ON", INK_GOOD, true);
        }
    }

    /// Draws the MFD panel over the map in Textmode. The session keeps
    /// running while the panel is open; every value comes from the snapshot.
    pub(crate) fn draw_mfd_panel(&mut self, s: &SessionSnapshot) {
        let page = s.mfd.page;
        let body_lines = match page {
            MfdPage::Brakes => 2,
            MfdPage::Differential => 3,
            MfdPage::Energy => 2,
            MfdPage::Info => 11,
            MfdPage::Pit => 2,
        };
        let width = 58usize.min(self.grid.cols().saturating_sub(2).max(20));
        let height = body_lines + 3;
        let row_offset = 5usize.min(self.grid.rows().saturating_sub(1));
        let area_rows = self.grid.rows().saturating_sub(row_offset + 1).max(1);
        let top = row_offset + area_rows.saturating_sub(height) / 2;
        let left = self.grid.cols().saturating_sub(width) / 2;
        draw_box(&mut self.grid, left, top, width, height);
        let title_col = self
            .grid
            .put_str(left + 2, top, " MFD - ", INK_ACCENT, true);
        let title_col = self
            .grid
            .put_str(title_col, top, page.label(), INK_ACCENT, true);
        let _ = self.grid.put_str(title_col, top, " ", INK_ACCENT, true);
        let inner_left = left + 2;
        let scratch = &mut self.scratch;
        let grid = &mut self.grid;
        let mut row = top + 1;
        match page {
            MfdPage::Brakes => {
                let selected = s.mfd.row == 0;
                draw_mfd_value(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    selected,
                    "Brake bias (front)",
                    format_args!(
                        "{:.0} / {:.0} %",
                        s.brake_bias * 100.0,
                        (1.0 - s.brake_bias) * 100.0
                    ),
                );
                row += 1;
                let selected = s.mfd.row == 1;
                draw_mfd_value(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    selected,
                    "Brake migration",
                    format_args!("{} / {}", s.brake_migration, BRAKE_MIGRATION_MAX),
                );
            }
            MfdPage::Differential => {
                let levels = [
                    ("Entry", s.diff_entry),
                    ("Mid", s.diff_mid),
                    ("Exit", s.diff_exit),
                ];
                for (index, (label, value)) in levels.into_iter().enumerate() {
                    draw_mfd_value(
                        grid,
                        scratch,
                        inner_left,
                        row + index,
                        s.mfd.row == index,
                        label,
                        format_args!("{} / {}", value, DIFF_MAX_LEVEL),
                    );
                }
            }
            MfdPage::Energy => {
                draw_mfd_value(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    s.mfd.row == 0,
                    "Engine map / fuel",
                    format_args!("{}", s.engine_map.label()),
                );
                row += 1;
                draw_mfd_text(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    "Fuel used",
                    format_args!("{:.3} kg", s.fuel_used_kg),
                );
            }
            MfdPage::Info => {
                draw_mfd_text(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    "Active Aero",
                    format_args!("{}", aero_label(s)),
                );
                row += 1;
                draw_mfd_text(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    "Overtake Mode",
                    format_args!("{}", overtake_text(s)),
                );
                row += 1;
                draw_mfd_text(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    "Compound / Tyre wear",
                    format_args!("{} {:.0}%", s.compound.label(), s.tyre_wear * 100.0),
                );
                row += 1;
                draw_mfd_text(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    "Weather",
                    format_args!("{}", s.weather.label()),
                );
                row += 1;
                draw_mfd_text(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    "Aero damage",
                    format_args!("{}", damage_label(s.aero_damage)),
                );
                row += 1;
                draw_mfd_value(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    false,
                    "Brake bias / migration",
                    format_args!(
                        "{:.0}/{:.0} %  mig {}",
                        s.brake_bias * 100.0,
                        (1.0 - s.brake_bias) * 100.0,
                        s.brake_migration
                    ),
                );
                row += 1;
                draw_mfd_value(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    false,
                    "Differential (active)",
                    format_args!(
                        "{}/{}/{}  {}",
                        s.diff_entry,
                        s.diff_mid,
                        s.diff_exit,
                        s.diff_phase.label()
                    ),
                );
                row += 1;
                draw_mfd_text(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    "Engine map",
                    format_args!("{}", s.engine_map.label()),
                );
                row += 1;
                draw_mfd_text(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    "Fuel used",
                    format_args!("{:.3} kg", s.fuel_used_kg),
                );
                row += 1;
                draw_mfd_value(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    false,
                    "Battery",
                    format_args!(
                        "{:.0}%  {:.2}/{:.2} MJ",
                        s.battery_pct,
                        s.battery_j / 1_000_000.0,
                        s.battery_capacity_j / 1_000_000.0
                    ),
                );
                row += 1;
                draw_mfd_text(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    "Power",
                    format_args!("{:.0} kW", s.power_w / 1000.0),
                );
            }
            MfdPage::Pit => {
                draw_mfd_value(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    s.mfd.row == 0,
                    "Pit Compound",
                    format_args!("{}", s.pit_compound.label()),
                );
                row += 1;
                draw_mfd_text(
                    grid,
                    scratch,
                    inner_left,
                    row,
                    "Aero damage",
                    format_args!("{}", damage_label(s.aero_damage)),
                );
            }
        }
        let hint_row = top + 1 + body_lines;
        let _ = grid.put_str(
            inner_left,
            hint_row,
            if self.gamepad_hints {
                "Up close  R3 page  Right stick row/set"
            } else {
                "O close  Tab page  ;/' row  ,/. adjust"
            },
            INK_DIM,
            false,
        );
    }

    /// Draws the two-line MFD summary that fits the 3D view's bottom text rows.
    pub(crate) fn draw_mfd_status(
        &mut self,
        s: &SessionSnapshot,
        status_row: usize,
        hint_row: usize,
    ) {
        let scratch = &mut self.scratch;
        let grid = &mut self.grid;
        let mut col = put_fmt(
            grid,
            scratch,
            1,
            status_row,
            INK_ACCENT,
            true,
            format_args!(" MFD {}", s.mfd.page.label()),
        );
        match s.mfd.page {
            MfdPage::Brakes => {
                col = put_fmt(
                    grid,
                    scratch,
                    col + 2,
                    status_row,
                    if s.mfd.row == 0 {
                        INK_ACCENT
                    } else {
                        INK_VALUE
                    },
                    s.mfd.row == 0,
                    format_args!(
                        "{}Brake bias {:.0}/{:.0}%",
                        if s.mfd.row == 0 { ">" } else { " " },
                        s.brake_bias * 100.0,
                        (1.0 - s.brake_bias) * 100.0
                    ),
                );
                let _ = put_fmt(
                    grid,
                    scratch,
                    col + 3,
                    status_row,
                    if s.mfd.row == 1 {
                        INK_ACCENT
                    } else {
                        INK_VALUE
                    },
                    s.mfd.row == 1,
                    format_args!(
                        "{}Brake migration {}/{}",
                        if s.mfd.row == 1 { ">" } else { " " },
                        s.brake_migration,
                        BRAKE_MIGRATION_MAX
                    ),
                );
            }
            MfdPage::Differential => {
                let levels = [
                    ("Entry", s.diff_entry),
                    ("Mid", s.diff_mid),
                    ("Exit", s.diff_exit),
                ];
                for (index, (label, value)) in levels.into_iter().enumerate() {
                    let selected = s.mfd.row == index;
                    col = put_fmt(
                        grid,
                        scratch,
                        col + 2,
                        status_row,
                        if selected { INK_ACCENT } else { INK_VALUE },
                        selected,
                        format_args!(
                            "{}{} {}/{}",
                            if selected { ">" } else { " " },
                            label,
                            value,
                            DIFF_MAX_LEVEL
                        ),
                    );
                }
            }
            MfdPage::Energy => {
                col = put_fmt(
                    grid,
                    scratch,
                    col + 2,
                    status_row,
                    INK_ACCENT,
                    true,
                    format_args!(">Engine map {}", s.engine_map.label()),
                );
                let _ = put_fmt(
                    grid,
                    scratch,
                    col + 3,
                    status_row,
                    INK_VALUE,
                    false,
                    format_args!("Fuel {:.3} kg", s.fuel_used_kg),
                );
            }
            MfdPage::Info => {
                let _ = put_fmt(
                    grid,
                    scratch,
                    col + 2,
                    status_row,
                    INK_VALUE,
                    false,
                    format_args!(
                        "Aero {}  Overtake {}  Battery {:.0}%  Fuel {:.3} kg  Tyre {} {:.0}%  {}  Dmg {}",
                        aero_label(s),
                        overtake_text(s),
                        s.battery_pct,
                        s.fuel_used_kg,
                        s.compound.label(),
                        s.tyre_wear * 100.0,
                        s.weather.label(),
                        damage_label(s.aero_damage)
                    ),
                );
            }
            MfdPage::Pit => {
                col = put_fmt(
                    grid,
                    scratch,
                    col + 2,
                    status_row,
                    INK_ACCENT,
                    true,
                    format_args!(">Pit Compound {}", s.pit_compound.label()),
                );
                let _ = put_fmt(
                    grid,
                    scratch,
                    col + 3,
                    status_row,
                    INK_VALUE,
                    false,
                    format_args!(
                        "Aero damage {}  Limiter {}",
                        damage_label(s.aero_damage),
                        if s.pit_limiter_on { "ON" } else { "off" }
                    ),
                );
            }
        }
        let _ = grid.put_str(
            1,
            hint_row,
            if self.gamepad_hints {
                " D-pad up close  R3 next page  Right stick select row and adjust"
            } else {
                " O close  Tab next page  ;/' select row  ,/. adjust"
            },
            INK_DIM,
            false,
        );
    }
}

/// Formats one label/value MFD row into the grid using the reused scratch buffer.
fn draw_mfd_value(
    grid: &mut Grid,
    scratch: &mut String,
    col: usize,
    row: usize,
    selected: bool,
    label: &str,
    value: std::fmt::Arguments<'_>,
) {
    let marker = if selected { ">" } else { " " };
    let ink = if selected { INK_ACCENT } else { INK_VALUE };
    let _ = put_fmt(
        grid,
        scratch,
        col,
        row,
        ink,
        selected,
        format_args!("{marker} {label:<22} "),
    );
    scratch.clear();
    let _ = scratch.write_fmt(value);
    let value_start = col + 2 + 22 + 1;
    grid.put_str(value_start, row, scratch, ink, selected);
}

fn draw_mfd_text(
    grid: &mut Grid,
    scratch: &mut String,
    col: usize,
    row: usize,
    label: &str,
    value: std::fmt::Arguments<'_>,
) {
    let _ = put_fmt(
        grid,
        scratch,
        col,
        row,
        INK_LABEL,
        false,
        format_args!("  {label:<22} "),
    );
    scratch.clear();
    let _ = scratch.write_fmt(value);
    grid.put_str(col + 2 + 22 + 1, row, scratch, INK_VALUE, false);
}

fn overtake_text(s: &SessionSnapshot) -> &'static str {
    if s.overtake_active {
        "ON"
    } else if s.overtake_available {
        "READY"
    } else if s.overtake_pending {
        "NEXT LAP"
    } else if !s.leader_crossed_detection {
        "UNAVAILABLE"
    } else {
        "--"
    }
}

fn overtake_hud(s: &SessionSnapshot) -> (&'static str, Ink, bool) {
    if s.overtake_active {
        ("ON", INK_ACCENT, true)
    } else if s.overtake_available {
        ("READY", INK_GOOD, true)
    } else if s.overtake_pending {
        ("NEXT", INK_WARN, false)
    } else {
        ("--", INK_DIM, false)
    }
}

fn gear_label(gear: i8) -> &'static str {
    match gear {
        -1 => "R",
        0 => "N",
        1 => "1",
        2 => "2",
        3 => "3",
        4 => "4",
        5 => "5",
        6 => "6",
        7 => "7",
        8 => "8",
        _ => "?",
    }
}

fn aero_label(s: &SessionSnapshot) -> &'static str {
    if s.aero_mode == engine::AeroMode::Straight {
        "Straight"
    } else {
        "Corner"
    }
}

/// Short label for the HUD and MFD: None, Front wing, Floor or Front+Floor.
fn damage_label(damage: AeroDamage) -> &'static str {
    match (damage.front_wing, damage.floor) {
        (false, false) => "None",
        (true, false) => "Front wing",
        (false, true) => "Floor",
        (true, true) => "Front+Floor",
    }
}

/// Formats a race clock in milliseconds as `m:ss.mmm`.
fn write_race_clock(out: &mut String, ms: u64) {
    let _ = write!(
        out,
        "{}:{:02}.{:03}",
        ms / 60_000,
        (ms / 1_000) % 60,
        ms % 1_000
    );
}

/// Launch-rev status text for the start banner before lights out.
fn rev_hint(race: &RaceSnapshot) -> String {
    use engine::race::{LAUNCH_OPTIMAL_HIGH_RPM, LAUNCH_OPTIMAL_LOW_RPM};
    let status = if race.launch_band {
        "OPTIMAL"
    } else if race.launch_rpm > LAUNCH_OPTIMAL_HIGH_RPM {
        "OVER-REV - WHEELSPIN RISK"
    } else if race.launch_rpm < LAUNCH_OPTIMAL_LOW_RPM {
        "LOW REVS - BOG RISK"
    } else {
        ""
    };
    format!("REVS {:>5.0} rpm  {status}", race.launch_rpm)
}

fn write_lap_ms(out: &mut String, ms: Option<u64>) {
    match ms {
        Some(ms) => {
            let _ = write!(
                out,
                "{}:{:02}.{:03}",
                ms / 60_000,
                (ms / 1_000) % 60,
                ms % 1_000
            );
        }
        None => out.push_str("-:--.---"),
    }
}

fn write_sector_ms(out: &mut String, ms: Option<u64>) {
    match ms {
        Some(ms) => {
            let _ = write!(out, "{}.{:03}", ms / 1_000, ms % 1_000);
        }
        None => out.push_str("--.---"),
    }
}

fn put_fmt(
    grid: &mut Grid,
    scratch: &mut String,
    col: usize,
    row: usize,
    ink: Ink,
    bold: bool,
    args: std::fmt::Arguments<'_>,
) -> usize {
    scratch.clear();
    let _ = scratch.write_fmt(args);
    grid.put_str(col, row, scratch, ink, bold)
}

/// Writes the `REVERSE` flag whenever the gear is reverse and the `SHIFT UP`
/// cue near the rev limiter when the scheme shifts manually; shared by the Time
/// Trial and Quick Race flags rows in Textmode and the 3D view.
fn put_drive_cues(
    grid: &mut Grid,
    col: usize,
    row: usize,
    s: &SessionSnapshot,
    any: &mut bool,
) -> usize {
    let mut col = col;
    if s.gear == -1 {
        col = grid.put_str(col + 1, row, " REVERSE ", INK_WARN, true);
        *any = true;
    }
    if !s.preset.assists().auto_gearbox && (1..8).contains(&s.gear) && s.rpm >= SHIFT_UP_CUE_RPM {
        col = grid.put_str(col + 1, row, " SHIFT UP ", INK_WARN, true);
        *any = true;
    }
    col
}

fn draw_bar(grid: &mut Grid, col: usize, row: usize, value: f64, width: usize, ink: Ink) -> usize {
    let filled = (value.clamp(0.0, 1.0) * width as f64).round() as usize;
    for i in 0..width {
        if i < filled {
            grid.put(col + i, row, '█', ink, false);
        } else {
            grid.put(col + i, row, '░', INK_DIM, false);
        }
    }
    col + width
}

/// One-line pause/quit status text for the 3D view's bottom status row.
pub(crate) fn status_line(
    state: PauseState,
    camera: Camera,
    look_back: bool,
    bindings: &Bindings,
    keys: Keys,
) -> String {
    match state {
        PauseState::Running if look_back => format!(
            " Camera: Look back   release {} to return to {}",
            control_label(bindings, keys, Action::LookBack),
            camera.label()
        ),
        PauseState::Running => format!(
            " Camera: {}   {} cycles camera   hold {} Look back   resolution steps automatically",
            camera.label(),
            control_label(bindings, keys, Action::CameraCycle),
            control_label(bindings, keys, Action::LookBack),
        ),
        PauseState::Paused => format!(
            " PAUSED - session clock frozen.   {} resume   {} quit session",
            control_label(bindings, keys, Action::Pause),
            if gamepad::in_use() { "View" } else { "Q" }
        ),
        PauseState::ConfirmQuit => {
            let (yes, no) = yes_no();
            format!(
                " Quit session? Your lap times will be lost.   {yes} quit to main menu   {no} keep driving"
            )
        }
    }
}

pub(crate) fn draw_panel(grid: &mut Grid, title: &str, lines: &[String]) {
    let text_width = lines
        .iter()
        .map(|line| line.chars().count())
        .chain(std::iter::once(title.chars().count()))
        .max()
        .unwrap_or(0);
    let width = text_width + 4;
    let height = lines.len() + 2;
    let row_offset = 5usize.min(grid.rows().saturating_sub(1));
    let area_rows = grid.rows().saturating_sub(row_offset + 1).max(1);
    let top = row_offset + area_rows.saturating_sub(height) / 2;
    let left = grid.cols().saturating_sub(width) / 2;
    draw_box(grid, left, top, width, height);
    grid.put_str(left + 2, top, title, INK_ACCENT, true);
    for (index, line) in lines.iter().enumerate() {
        grid.put_str(left + 2, top + 1 + index, line, INK_VALUE, false);
    }
}

/// Draws a single-line box border with the interior cleared to spaces.
pub(crate) fn draw_box(grid: &mut Grid, left: usize, top: usize, width: usize, height: usize) {
    for r in 0..height {
        for c in 0..width {
            let border = r == 0 || r == height - 1 || c == 0 || c == width - 1;
            let ch = if r == 0 && c == 0 {
                '┌'
            } else if r == 0 && c == width - 1 {
                '┐'
            } else if r == height - 1 && c == 0 {
                '└'
            } else if r == height - 1 && c == width - 1 {
                '┘'
            } else if r == 0 || r == height - 1 {
                '─'
            } else if c == 0 || c == width - 1 {
                '│'
            } else {
                ' '
            };
            let ink = if border { INK_ACCENT } else { INK_VALUE };
            grid.put(left + c, top + r, ch, ink, border);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Keys, View, load_track};
    use crate::textmode::ColourMode;
    use engine::SessionSnapshot;
    use engine::SteeringCalibration;
    use engine::TrackId;
    use engine::car::{AeroDamage, Compound, WeatherPreset};
    use engine::input::{Bindings, Preset};
    use engine::profile::DrivingKeys;
    use engine::race::{
        PenaltyKind, PenaltyNotice, RaceConfig, RacePhase, RaceSession, RaceSnapshot,
    };
    use engine::session::{PitPhase, Session, SessionConfig};

    #[test]
    fn every_shipped_circuit_loads_from_the_embedded_pack() {
        for track_id in TrackId::SHIPPED {
            let track = load_track(track_id).expect("shipped circuit loads from embedded data");
            let pack = track.pack();
            assert_eq!(pack.circuit, track_id.label(), "circuit key");
            assert!(!pack.name.trim().is_empty(), "circuit name");
            assert!(
                pack.provenance
                    .attribution
                    .contains("OpenStreetMap contributors"),
                "embedded pack keeps the ODbL attribution"
            );
            assert!(
                pack.start_finish.s_m.abs() < 1e-6
                    && pack.start_finish.x.abs() < 0.01
                    && pack.start_finish.z.abs() < 0.01,
                "start/finish line at the origin for {}",
                track_id.label()
            );
            let delta_pct =
                (track.length_m() - pack.official_length_m).abs() / pack.official_length_m * 100.0;
            assert!(
                delta_pct <= engine::track::LENGTH_TOLERANCE_PCT,
                "{} lap length {:.1} m is {delta_pct:.2}% from official {:.1} m",
                track_id.label(),
                track.length_m(),
                pack.official_length_m
            );
        }
    }

    fn base_snapshot() -> SessionSnapshot {
        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let config = SessionConfig {
            preset: Preset::Beginner,
            calibration: SteeringCalibration::X,
            substeps: 4,
            seed: 130,
            weather: WeatherPreset::Dry,
            compound: Compound::Soft,
        };
        Session::new(track, config).snapshot()
    }

    fn render_hud(snapshot: &SessionSnapshot) -> String {
        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let bindings = Bindings::default();
        let mut view = View::new(
            &track,
            120,
            30,
            &bindings,
            Keys::new(snapshot.preset, DrivingKeys::Wasd),
            snapshot.weather,
        );
        view.draw_hud(snapshot);
        let mut ansi = String::new();
        view.grid.render(ColourMode::TrueColor, &mut ansi);
        strip_ansi(&ansi)
    }

    fn render_race_hud(race: &RaceSnapshot) -> String {
        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let bindings = Bindings::default();
        let mut view = View::new(
            &track,
            120,
            30,
            &bindings,
            Keys::new(race.player.preset, DrivingKeys::Wasd),
            race.weather,
        );
        view.set_title("130R | Monza | Quick Race | Advanced | Pro".to_string());
        view.draw_race_hud(race);
        let mut ansi = String::new();
        view.grid.render(ColourMode::TrueColor, &mut ansi);
        strip_ansi(&ansi)
    }

    fn strip_ansi(ansi: &str) -> String {
        let mut plain = String::with_capacity(ansi.len());
        let mut chars = ansi.chars();
        while let Some(ch) = chars.next() {
            if ch == '\x1b' {
                for next in chars.by_ref() {
                    if next == 'm' {
                        break;
                    }
                }
            } else {
                plain.push(ch);
            }
        }
        plain
    }

    #[test]
    fn hud_shows_damage_state_wear_warning_and_pit_prompts() {
        let mut snap = base_snapshot();
        let hud = render_hud(&snap);
        assert!(hud.contains("AERO DMG"), "damage label missing:\n{hud}");
        assert!(hud.contains("None"), "undamaged state missing:\n{hud}");
        assert!(!hud.contains("AERO DAMAGE"));

        snap.tyre_wear = 0.6;
        snap.high_wear_warning = true;
        snap.aero_damage = AeroDamage {
            front_wing: true,
            floor: true,
        };
        let hud = render_hud(&snap);
        assert!(hud.contains("TYRE Soft 60%"), "tyre state missing:\n{hud}");
        assert!(
            hud.contains("TYRE WEAR HIGH"),
            "wear warning missing:\n{hud}"
        );
        assert!(
            hud.contains("AERO DMG Front+Floor"),
            "damage state missing:\n{hud}"
        );
        assert!(hud.contains("AERO DAMAGE"), "damage flag missing:\n{hud}");

        // Pit Assist in the lane: limiter, assist and box prompts.
        snap.pit_phase = PitPhase::InLane;
        snap.pit_limiter_on = true;
        let hud = render_hud(&snap);
        assert!(
            hud.contains("PIT LIMITER ON"),
            "limiter flag missing:\n{hud}"
        );
        assert!(hud.contains("PIT ASSIST"), "assist flag missing:\n{hud}");
        assert!(
            hud.contains("STOP IN PIT BOX"),
            "box prompt missing:\n{hud}"
        );

        // Stationary stop countdown.
        snap.pit_phase = PitPhase::Stopped;
        snap.pit_stop_remaining_ms = 1200;
        let hud = render_hud(&snap);
        assert!(
            hud.contains("PIT STOP 1.2s"),
            "stop countdown missing:\n{hud}"
        );

        // Release: fresh tyres and repaired damage.
        snap.pit_phase = PitPhase::Released;
        snap.aero_damage = AeroDamage::default();
        snap.tyre_wear = 0.0;
        snap.high_wear_warning = false;
        let hud = render_hud(&snap);
        assert!(
            hud.contains("PIT RELEASE"),
            "release prompt missing:\n{hud}"
        );
        assert!(
            hud.contains("AERO DMG None"),
            "repaired state missing:\n{hud}"
        );
        assert!(!hud.contains("AERO DAMAGE"));

        // Advanced in the lane without the limiter is prompted to switch it on.
        snap.preset = Preset::Advanced;
        snap.pit_phase = PitPhase::InLane;
        snap.pit_limiter_on = false;
        let hud = render_hud(&snap);
        assert!(
            hud.contains("PIT LIMITER OFF"),
            "limiter prompt missing:\n{hud}"
        );
        assert!(!hud.contains("PIT ASSIST"));
    }

    #[test]
    fn race_hud_uses_the_live_seat_count_as_its_position_denominator() {
        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let seats = [
            engine::SeatConfig {
                team: 0,
                preset: Preset::Beginner,
                calibration: SteeringCalibration::X,
                compound: Compound::Medium,
            },
            engine::SeatConfig {
                team: 4,
                preset: Preset::Advanced,
                calibration: SteeringCalibration::Y,
                compound: Compound::Hard,
            },
        ];
        let race = RaceSession::new_live(
            track,
            RaceConfig {
                weather: WeatherPreset::Dry,
                ..RaceConfig::default()
            },
            &seats,
        );
        let hud0 = render_race_hud(&race.snapshot());
        assert!(hud0.contains("1/2"), "two-seat HUD shows POS 1/2:\n{hud0}");
        assert!(
            !hud0.contains("/20"),
            "no fixed 20-car denominator:\n{hud0}"
        );
        let hud1 = render_race_hud(&race.snapshot_for(1));
        assert!(
            hud1.contains("2/2"),
            "seat 1 viewer HUD shows POS 2/2:\n{hud1}"
        );
    }

    #[test]
    fn race_hud_shows_reverse_and_manual_gearbox_shift_up_cues() {
        use engine::race::{RaceConfig, RaceSession};
        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let mut race = RaceSession::new(track, RaceConfig::default()).snapshot();
        race.player.preset = Preset::Advanced;
        race.player.gear = -1;
        let hud = render_race_hud(&race);
        assert!(
            hud.contains("REVERSE"),
            "Quick Race HUD reverse flag missing:\n{hud}"
        );
        assert!(!hud.contains("SHIFT UP"));

        race.player.gear = 7;
        race.player.rpm = super::SHIFT_UP_CUE_RPM + 250.0;
        let hud = render_race_hud(&race);
        assert!(
            hud.contains("SHIFT UP"),
            "Quick Race HUD manual upshift cue missing:\n{hud}"
        );
        assert!(!hud.contains("REVERSE"));
    }

    #[test]
    fn hud_shows_reverse_and_manual_gearbox_shift_up_cues() {
        let mut snap = base_snapshot();
        let hud = render_hud(&snap);
        assert!(!hud.contains("REVERSE"), "no flag in first gear:\n{hud}");
        assert!(!hud.contains("SHIFT UP"), "no cue at low rpm:\n{hud}");

        // Reverse gear always shows REVERSE, in both schemes.
        snap.gear = -1;
        for preset in [Preset::Beginner, Preset::Advanced] {
            snap.preset = preset;
            let hud = render_hud(&snap);
            assert!(
                hud.contains("REVERSE"),
                "{preset:?} reverse gear flag missing:\n{hud}"
            );
        }

        // SHIFT UP lights near the 14,000 rpm cue in manual gears only, and
        // never in 8th gear where there is nothing left to shift up to.
        snap.preset = Preset::Advanced;
        snap.gear = 7;
        snap.rpm = super::SHIFT_UP_CUE_RPM - 100.0;
        assert!(
            !render_hud(&snap).contains("SHIFT UP"),
            "cue stays dark below the threshold"
        );
        snap.rpm = super::SHIFT_UP_CUE_RPM;
        let hud = render_hud(&snap);
        assert!(
            hud.contains("SHIFT UP"),
            "manual upshift cue missing:\n{hud}"
        );
        assert!(!hud.contains("REVERSE"));

        snap.gear = 8;
        snap.rpm = super::SHIFT_UP_CUE_RPM + 500.0;
        assert!(
            !render_hud(&snap).contains("SHIFT UP"),
            "no upshift cue in top gear"
        );

        snap.preset = Preset::Beginner;
        snap.gear = 7;
        snap.rpm = super::SHIFT_UP_CUE_RPM + 500.0;
        assert!(
            !render_hud(&snap).contains("SHIFT UP"),
            "automatic gears never show the manual upshift cue"
        );
    }

    #[test]
    fn hud_shows_invalid_lap_state_and_race_penalty_notices() {
        // Timed session HUD: invalid current lap and invalid last lap flags.
        let mut snap = base_snapshot();
        assert!(!snap.lap_invalid && !snap.last_lap_invalid);
        assert!(!render_hud(&snap).contains("LAP INVALID"));
        snap.lap_invalid = true;
        let hud = render_hud(&snap);
        assert!(hud.contains("LAP INVALID"), "invalid current lap:\n{hud}");
        snap.lap_invalid = false;
        snap.last_lap_invalid = true;
        let hud = render_hud(&snap);
        assert!(hud.contains("LAST LAP INVALID"), "invalid last lap:\n{hud}");

        // Race HUD: each penalty kind shows its notice with the time added,
        // and an AI penalty names the driver.
        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let mut race = RaceSession::new(track, RaceConfig::default()).snapshot();
        assert!(race.current_notice().is_none());
        assert!(!render_race_hud(&race).contains("+5s"));
        let notices: [(PenaltyNotice, &str); 7] = [
            (
                PenaltyNotice {
                    kind: PenaltyKind::TrackLimitsWarning,
                    car: 0,
                    time_ms: 0,
                    tick: 100,
                },
                "TRACK LIMITS WARNING",
            ),
            (
                PenaltyNotice {
                    kind: PenaltyKind::TrackLimits,
                    car: 0,
                    time_ms: 5_000,
                    tick: 100,
                },
                "+5s TRACK LIMITS",
            ),
            (
                PenaltyNotice {
                    kind: PenaltyKind::PitSpeeding,
                    car: 0,
                    time_ms: 5_000,
                    tick: 100,
                },
                "+5s PIT SPEEDING",
            ),
            (
                PenaltyNotice {
                    kind: PenaltyKind::JumpStart,
                    car: 0,
                    time_ms: 5_000,
                    tick: 100,
                },
                "+5s JUMP START",
            ),
            (
                PenaltyNotice {
                    kind: PenaltyKind::Collision,
                    car: 0,
                    time_ms: 5_000,
                    tick: 100,
                },
                "+5s COLLISION",
            ),
            (
                PenaltyNotice {
                    kind: PenaltyKind::HeavyCollision,
                    car: 0,
                    time_ms: 10_000,
                    tick: 100,
                },
                "+10s HEAVY COLLISION",
            ),
            (
                PenaltyNotice {
                    kind: PenaltyKind::ResetToTrack,
                    car: 0,
                    time_ms: 5_000,
                    tick: 100,
                },
                "+5s RESET TO TRACK",
            ),
        ];
        race.phase = RacePhase::Racing;
        race.tick = 200;
        for (notice, expected) in notices {
            race.last_notice = Some(notice);
            let hud = render_race_hud(&race);
            assert!(
                hud.contains(expected),
                "notice {expected:?} missing from race HUD:\n{hud}"
            );
        }
        race.last_notice = Some(PenaltyNotice {
            kind: PenaltyKind::PitSpeeding,
            car: 1,
            time_ms: 5_000,
            tick: 200,
        });
        let hud = render_race_hud(&race);
        assert!(
            hud.contains("+5s M. Quintero PIT SPEEDING"),
            "AI penalty names the driver:\n{hud}"
        );
        // The notice expires after PENALTY_NOTICE_MS ticks.
        race.last_notice = Some(PenaltyNotice {
            kind: PenaltyKind::ResetToTrack,
            car: 0,
            time_ms: 5_000,
            tick: 0,
        });
        race.tick = 2_500;
        assert!(race.current_notice().is_none());
        let hud = render_race_hud(&race);
        assert!(
            !hud.contains("+5s RESET TO TRACK"),
            "expired notice:\n{hud}"
        );
    }

    #[test]
    fn hud_shows_ghost_flag_only_when_a_ghost_is_attached() {
        use engine::car::AeroMode;
        use engine::session::GhostSnapshot;
        let mut snap = base_snapshot();
        assert!(!render_hud(&snap).contains("GHOST"));
        snap.ghost = Some(GhostSnapshot {
            tick: 0,
            x: snap.x,
            z: snap.z,
            yaw: snap.yaw,
            s_m: snap.s_m,
            d_m: snap.d_m,
            speed_kmh: 0.0,
            steer_angle: 0.0,
            aero_mode: AeroMode::Corner,
            lap: 1,
            current_lap_ms: 0,
            last_lap_ms: None,
            best_lap_ms: None,
            finished: false,
        });
        let hud = render_hud(&snap);
        assert!(
            hud.contains("GHOST"),
            "the Time Trial flags row marks the attached Ghost:\n{hud}"
        );
    }
}
