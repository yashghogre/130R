//! Quick Race screens: the Textmode race view, the shared results screen and
//! the glue that runs a race in the 3D view or Textmode. The simulation runs
//! at the fixed 500 Hz tick behind an accumulator; rendering only reads
//! `RaceSnapshot`s.

use std::f64::consts::PI;
use std::io::{self, Write};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::cursor;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::queue;
use crossterm::terminal::{Clear, ClearType};
use engine::RACE_CAR_COUNT;
use engine::input::{Action, ActionState, Bindings, Layout};
use engine::log::TrackId;
use engine::profile::Settings;
use engine::race::{RaceConfig, RaceSession, RaceSnapshot};
use engine::roster::selected_team;
use engine::session::{Pose, interpolate_pose};
use engine::sim::TickAccumulator;
use engine::track::TrackGeometry;

use crate::audio_out::AudioSession;
use crate::caps::{self, DisplayPath, EnvHints};
use crate::keyboard::{HeldKeys, HoldMode, KeyboardEnhancement};
use crate::session_ui::{
    self, PauseState, SessionOutcome, View, circuit_title, draw_panel, key_label, layout_for,
    load_track,
};
use crate::textmode::{INK_DIM, team_ink};
use crate::view3d::{self, View3dOutcome};

/// Target render cadence, frames per second.
const RENDER_FPS: u64 = 60;
/// Longest frame delta fed to the accumulator, ms (avoids a spiral after a stall).
const MAX_FRAME_GAP_MS: u64 = 100;
/// Session seed for Quick Race starts unless the app overrides it.
pub const DEFAULT_RACE_SEED: u64 = 130;

/// Runs one Quick Race on `track_id` until the player returns to the menu or
/// quits the app. Picks the 3D view or Textmode from the terminal
/// capabilities and the Player profile's display setting.
pub fn run(
    track_id: TrackId,
    config: RaceConfig,
    bindings: &Bindings,
    settings: &Settings,
    player_name: &str,
) -> Result<SessionOutcome, String> {
    let track = load_track(track_id)?;
    let hints = EnvHints::from_env();
    let active_probe = settings.display_override != engine::profile::DisplayOverride::Textmode;
    let capability = caps::detect(&hints, active_probe);
    let hold_mode = HoldMode::from_release_reporting(capability.reports_key_release());
    let path = caps::chosen_display(&capability, settings.display_override);
    let keyboard = KeyboardEnhancement::enable();
    let layout = layout_for(config.preset);
    let outcome = match path {
        DisplayPath::ThreeDView => {
            match view3d::run_race(&track, config, bindings, &capability, settings, player_name) {
                View3dOutcome::RaceFinished(_outcome, Some(snapshot)) => {
                    show_results(&snapshot, &track, layout, player_name)
                }
                View3dOutcome::RaceFinished(outcome, None) => Ok(outcome),
                View3dOutcome::FallbackToTextmode => run_textmode(
                    &track,
                    config,
                    bindings,
                    settings,
                    layout,
                    player_name,
                    hold_mode,
                ),
                View3dOutcome::Finished(outcome, _) => Ok(outcome),
            }
        }
        DisplayPath::Textmode { .. } => run_textmode(
            &track,
            config,
            bindings,
            settings,
            layout,
            player_name,
            hold_mode,
        ),
    };
    drop(keyboard);
    outcome
}

/// Debug-build diagnostic hooks for the terminal tests: `130R_RACE_FINAL_LAP`
/// starts the race on its final lap so the results screen appears shortly
/// after lights out.
pub(crate) fn apply_test_start(race: &mut RaceSession) {
    #[cfg(debug_assertions)]
    if std::env::var_os("130R_RACE_FINAL_LAP").is_some() {
        race.start_on_final_lap();
    }
    #[cfg(not(debug_assertions))]
    let _ = race;
}

fn race_title(track: &TrackGeometry, config: &RaceConfig, player_name: &str) -> String {
    format!(
        "130R | {} | Quick Race | {} | {} | {} ({})",
        circuit_title(track),
        config.preset.name(),
        config.difficulty.label(),
        player_name,
        selected_team(config.team).name
    )
}

enum TextmodeEnd {
    Quit(SessionOutcome),
    Finished(Box<RaceSnapshot>),
}

#[allow(
    clippy::too_many_arguments,
    reason = "the Textmode race runner needs the track, race, controls, settings and hold mode"
)]
fn run_textmode(
    track: &TrackGeometry,
    config: RaceConfig,
    bindings: &Bindings,
    settings: &Settings,
    layout: Layout,
    player_name: &str,
    hold_mode: HoldMode,
) -> Result<SessionOutcome, String> {
    let mut race = RaceSession::new(track.clone(), config);
    apply_test_start(&mut race);
    match run_text_loop(
        track,
        &config,
        bindings,
        settings,
        layout,
        player_name,
        &mut race,
        hold_mode,
    )? {
        TextmodeEnd::Quit(outcome) => Ok(outcome),
        TextmodeEnd::Finished(snapshot) => show_results(&snapshot, track, layout, player_name),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the Textmode race loop needs the track, race config, input, settings, layout, player name, race state and hold mode"
)]
fn run_text_loop(
    track: &TrackGeometry,
    config: &RaceConfig,
    bindings: &Bindings,
    settings: &Settings,
    layout: Layout,
    player_name: &str,
    race: &mut RaceSession,
    hold_mode: HoldMode,
) -> Result<TextmodeEnd, String> {
    let (cols, rows) = crossterm::terminal::size().unwrap_or((120, 30));
    let mut view = View::new(
        track,
        cols as usize,
        rows as usize,
        bindings,
        config.preset,
        config.weather,
    );
    view.set_title(race_title(track, config, player_name));
    let mut state = PauseState::Running;
    let mut held = HeldKeys::new(hold_mode);
    let mut pending = ActionState::default();
    let mut accumulator = TickAccumulator::new();
    let frame_budget = Duration::from_nanos(1_000_000_000 / RENDER_FPS);
    let max_gap_ns = MAX_FRAME_GAP_MS * 1_000_000;
    let mut last_frame = Instant::now();
    let mut prev = race.snapshot();
    let mut current = prev;
    let audio = AudioSession::start(settings);
    audio.publish(current.player);

    let end = loop {
        let frame_start = Instant::now();
        let mut quit: Option<SessionOutcome> = None;
        while event::poll(Duration::ZERO).map_err(|err| format!("terminal error: {err}"))? {
            match event::read().map_err(|err| format!("terminal error: {err}"))? {
                Event::Key(key) => {
                    if key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        quit = Some(SessionOutcome::QuitApp);
                        break;
                    }
                    if let Some(result) = session_ui::handle_key(
                        &key,
                        &mut state,
                        bindings,
                        layout,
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
        if let Some(outcome) = quit {
            break TextmodeEnd::Quit(outcome);
        }

        if state == PauseState::Running {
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
                race.tick(actions);
            }
            if due > 0 {
                prev = current;
                current = race.snapshot();
            }
            audio.publish(current.player);
        } else {
            last_frame = Instant::now();
            audio.publish(current.player);
        }

        if current.phase.is_finished() {
            break TextmodeEnd::Finished(Box::new(current));
        }
        let alpha = if state == PauseState::Running {
            accumulator.alpha()
        } else {
            0.0
        };
        draw_textmode(&mut view, &prev, &current, alpha, state, bindings, layout)
            .map_err(|err| format!("terminal error: {err}"))?;

        let spent = frame_start.elapsed();
        if spent < frame_budget {
            thread::sleep(frame_budget - spent);
        }
    };
    drop(audio);
    Ok(end)
}

/// Interpolates one AI car pose between two race snapshots.
pub(crate) fn interpolate_car_pose(
    prev: &engine::RaceCarSnapshot,
    next: &engine::RaceCarSnapshot,
    alpha: f64,
) -> Pose {
    let a = alpha.clamp(0.0, 1.0);
    let mut delta_yaw = next.yaw - prev.yaw;
    while delta_yaw > PI {
        delta_yaw -= 2.0 * PI;
    }
    while delta_yaw < -PI {
        delta_yaw += 2.0 * PI;
    }
    Pose {
        x: prev.x + (next.x - prev.x) * a,
        z: prev.z + (next.z - prev.z) * a,
        yaw: prev.yaw + delta_yaw * a,
    }
}

/// Draws one Textmode race frame: the circuit map with all 20 cars, the race
/// HUD, the start-lights banner before lights out, and pause panels.
fn draw_textmode(
    view: &mut View,
    prev: &RaceSnapshot,
    current: &RaceSnapshot,
    alpha: f64,
    state: PauseState,
    bindings: &Bindings,
    layout: Layout,
) -> io::Result<()> {
    view.grid.clear();
    view.map.blit(&mut view.grid);
    for index in 1..RACE_CAR_COUNT {
        let car = current.cars[index];
        let pose = interpolate_car_pose(&prev.cars[index], &car, alpha);
        view.map
            .draw_car_with_ink(&mut view.grid, &pose, team_ink(car.team));
    }
    let player_pose = interpolate_pose(&prev.player, &current.player, alpha);
    view.map.draw_car(&mut view.grid, &player_pose);
    view.map.draw_pit_box(&mut view.grid, &current.player);
    if current.phase.is_racing() {
        view.draw_race_hud(current);
    } else {
        view.draw_start_hud(current);
        view.draw_start_banner(current);
    }
    let footer = view.grid.rows().saturating_sub(1);
    let hints = view.hints.clone();
    view.grid.put_str(1, footer, &hints, INK_DIM, false);
    match state {
        PauseState::Running => {}
        PauseState::Paused => {
            let lines = [
                "Race clock frozen.".to_string(),
                String::new(),
                format!("{}  Resume", key_label(bindings, layout, Action::Pause)),
                "Q    Quit session".to_string(),
            ];
            draw_panel(&mut view.grid, " PAUSED ", &lines);
        }
        PauseState::ConfirmQuit => {
            let lines = [
                "The race result will be lost.".to_string(),
                String::new(),
                "Y    Quit to main menu".to_string(),
                "N    Keep racing".to_string(),
            ];
            draw_panel(&mut view.grid, " Quit session? ", &lines);
        }
    }
    view.grid.render(view.colour, &mut view.output);
    let mut out = io::stdout().lock();
    out.write_all(view.output.as_bytes())?;
    out.flush()
}

fn format_race_time(ms: u64) -> String {
    format!("{}:{:02}.{:03}", ms / 60_000, (ms / 1_000) % 60, ms % 1_000)
}

/// Lines of the results screen: finishing order, times or gaps and best laps.
pub(crate) fn results_lines(
    snapshot: &RaceSnapshot,
    track: &TrackGeometry,
    player_name: &str,
) -> Vec<String> {
    let player_team = snapshot.cars[0].team_name;
    // 24 lines at most (3 header lines + 20 rows + footer), so the whole
    // 20-car classification fits a 24-row terminal without scrolling.
    let mut lines = vec![
        format!(
            "  130R - Quick Race - Results   Player: {}   Team: {}",
            player_name, player_team
        ),
        format!(
            "  Circuit: {}   Race distance: {} ({} laps)   AI difficulty: {}   Weather: {}",
            circuit_title(track),
            snapshot.distance.label(),
            snapshot.total_laps,
            snapshot.difficulty.label(),
            snapshot.weather.label()
        ),
        format!(
            "  {:<4} {:<16} {:<22} {:<16} {:<12} {:<10} {:<6} {}",
            "POS", "DRIVER", "TEAM", "TIME / GAP", "BEST LAP", "TYRE", "STOPS", "PEN"
        ),
    ];
    let winner_time = snapshot.cars[usize::from(snapshot.order[0])].final_time_ms;
    for (rank, &car_index) in snapshot.order.iter().enumerate() {
        let car = snapshot.cars[usize::from(car_index)];
        let name = if car.is_player {
            player_name.to_string()
        } else {
            car.name.to_string()
        };
        let time = match car.final_time_ms {
            Some(ms) if rank == 0 => format_race_time(ms),
            Some(ms) => match winner_time {
                Some(winner) => format!("+{:.3} s", ms.saturating_sub(winner) as f64 / 1000.0),
                None => format_race_time(ms),
            },
            None => {
                let laps_down = snapshot
                    .total_laps
                    .saturating_sub(car.laps_completed)
                    .max(1);
                format!("+{laps_down} lap{}", if laps_down == 1 { "" } else { "s" })
            }
        };
        let best = car
            .best_lap_ms
            .map(format_race_time)
            .unwrap_or_else(|| "-:--.---".to_string());
        let penalty = if car.penalty_ms > 0 {
            format!("+{}s", car.penalty_ms / 1000)
        } else {
            "-".to_string()
        };
        let marker = if car.is_player { ">" } else { " " };
        lines.push(format!(
            "{marker} {:<4} {:<16} {:<22} {:<16} {:<12} {:<10} {:<6} {}",
            rank + 1,
            name,
            car.team_name,
            time,
            best,
            car.compound.label(),
            car.pit_stops,
            penalty
        ));
    }
    let mut footer = String::from("  ");
    if let (Some(ms), Some(car_index)) = (snapshot.fastest_lap_ms, snapshot.fastest_lap_car) {
        let car = snapshot.cars[usize::from(car_index)];
        let name = if car.is_player { player_name } else { car.name };
        footer.push_str(&format!(
            "Fastest lap: {name}  {}   |   ",
            format_race_time(ms)
        ));
    }
    footer.push_str("Press Enter to return to the main menu.");
    lines.push(footer);
    lines
}

/// Draws the results screen in the whole terminal (after the 3D view image
/// has been removed, if one was showing) and waits for Enter/Esc.
fn show_results(
    snapshot: &RaceSnapshot,
    track: &TrackGeometry,
    _layout: Layout,
    player_name: &str,
) -> Result<SessionOutcome, String> {
    let lines = results_lines(snapshot, track, player_name);
    draw_text_lines(&lines).map_err(|err| format!("terminal error: {err}"))?;
    loop {
        let event = event::read().map_err(|err| format!("terminal error: {err}"))?;
        if let Event::Key(key) = event {
            if key.kind != KeyEventKind::Press {
                continue;
            }
            if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                return Ok(SessionOutcome::QuitApp);
            }
            match key.code {
                KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') => {
                    return Ok(SessionOutcome::QuitToMenu);
                }
                _ => {}
            }
        }
    }
}

fn draw_text_lines(lines: &[String]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    queue!(out, Clear(ClearType::All), cursor::MoveTo(0, 0))?;
    // No newline after the last row: 24 rows must not scroll the title off.
    out.write_all(lines.join("\r\n").as_bytes())?;
    out.flush()
}
