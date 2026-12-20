//! Quick Race and Grand Prix screens: the Textmode race and Qualifying views,
//! the shared results and classification screens and the glue that runs a
//! race in the 3D view or Textmode. The simulation runs at the fixed 500 Hz
//! tick behind an accumulator; rendering only reads `RaceSnapshot`s and
//! `QualifyingSnapshot`s.

use std::f64::consts::PI;
use std::io::{self, Write};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::cursor;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::queue;
use crossterm::terminal::{Clear, ClearType};
use engine::RACE_CAR_COUNT;
use engine::career::CAREER_ROUND_COUNT;
use engine::input::{Action, ActionState, Bindings, Layout};
use engine::log::TrackId;
use engine::profile::Settings;
use engine::qualifying::{
    QualifyingPhase, QualifyingResult, QualifyingSession, QualifyingSnapshot,
};
use engine::race::{RaceConfig, RaceSession, RaceSnapshot, official_lap_count};
use engine::roster::selected_team;
use engine::session::{Pose, interpolate_pose};
use engine::sim::TickAccumulator;
use engine::track::TrackGeometry;

use crate::audio_out::AudioSession;
use crate::caps::{self, Capability, DisplayPath, EnvHints};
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
    let outcome = match race_phase(
        &track,
        None,
        config,
        bindings,
        settings,
        player_name,
        "Quick Race",
        path,
        &capability,
        hold_mode,
        layout,
    ) {
        Ok(PhaseEnd::Finished(snapshot)) => show_race_results(
            &snapshot,
            &track,
            player_name,
            "Quick Race - Results",
            "Press Enter to return to the main menu.",
        ),
        Ok(PhaseEnd::Quit(outcome)) => Ok(outcome),
        Err(err) => Err(err),
    };
    drop(keyboard);
    outcome
}

/// Runs one Grand Prix on `track_id` until the player returns to the menu or
/// quits the app: Qualifying (3D view or Textmode), the Qualifying
/// classification, the race from the Qualifying grid on the same Weather
/// preset, starting Compounds, Race distance, AI difficulty and team, then
/// the race results and the Qualifying classification.
pub fn run_grand_prix(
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
    let outcome = grand_prix_flow(
        &track,
        config,
        bindings,
        settings,
        player_name,
        path,
        &capability,
        hold_mode,
    );
    drop(keyboard);
    outcome
}

/// How a Grand Prix phase ended: quit to the menu or the app, or finished.
enum PhaseEnd<T> {
    Quit(SessionOutcome),
    Finished(T),
}

#[allow(
    clippy::too_many_arguments,
    reason = "the Grand Prix flow needs the track, config, controls, settings, display path, capability and hold mode"
)]
fn grand_prix_flow(
    track: &TrackGeometry,
    config: RaceConfig,
    bindings: &Bindings,
    settings: &Settings,
    player_name: &str,
    path: DisplayPath,
    capability: &Capability,
    hold_mode: HoldMode,
) -> Result<SessionOutcome, String> {
    let layout = layout_for(config.preset);
    // 1. Qualifying: one out-lap and one timed flying lap.
    let qualifying = match qualifying_phase(
        track,
        config,
        bindings,
        settings,
        player_name,
        "Grand Prix Qualifying",
        path,
        capability,
        hold_mode,
    )? {
        PhaseEnd::Quit(outcome) => return Ok(outcome),
        PhaseEnd::Finished(snapshot) => snapshot,
    };
    // 2. Qualifying classification before the race; Enter starts the race.
    let lines = qualifying_lines(
        &qualifying.result,
        &config,
        track,
        player_name,
        "Grand Prix - Qualifying classification",
        "Press Enter to start the race.",
    );
    match show_lines(&lines)? {
        ScreenExit::Next => {}
        ScreenExit::QuitToMenu => return Ok(SessionOutcome::QuitToMenu),
        ScreenExit::QuitApp => return Ok(SessionOutcome::QuitApp),
    }
    // 3. The race from the Qualifying grid with the same session options.
    let race_snapshot = match race_phase(
        track,
        Some(&qualifying.result),
        config,
        bindings,
        settings,
        player_name,
        "Grand Prix",
        path,
        capability,
        hold_mode,
        layout,
    )? {
        PhaseEnd::Quit(outcome) => return Ok(outcome),
        PhaseEnd::Finished(snapshot) => snapshot,
    };
    // 4. Race classification, then the Qualifying classification again.
    let lines = results_lines(
        &race_snapshot,
        track,
        player_name,
        "Grand Prix - Results",
        "Press Enter for the Qualifying classification.",
    );
    match show_lines(&lines)? {
        ScreenExit::Next => {}
        ScreenExit::QuitToMenu => return Ok(SessionOutcome::QuitToMenu),
        ScreenExit::QuitApp => return Ok(SessionOutcome::QuitApp),
    }
    let lines = qualifying_lines(
        &qualifying.result,
        &config,
        track,
        player_name,
        "Grand Prix - Qualifying classification",
        "Press Enter to return to the main menu.",
    );
    match show_lines(&lines)? {
        ScreenExit::QuitApp => return Ok(SessionOutcome::QuitApp),
        ScreenExit::Next | ScreenExit::QuitToMenu => {}
    }
    Ok(SessionOutcome::QuitToMenu)
}

/// How a Career round ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CareerRoundOutcome {
    /// The race finished and the results screen was left with Enter.
    Completed,
    /// Returned to the main menu (mid-round quit, or Esc/Q on the results).
    QuitToMenu,
    /// Ctrl-C quit the app.
    QuitApp,
}

/// Runs one Career round on `track_id`: Qualifying, the Qualifying
/// classification, the race from that grid and the race results, in the 3D
/// view or Textmode. `round` is the zero-based Career round index. `record`
/// is called once at the flag, before the results screen, so the caller can
/// lock and auto-save the round; quitting before the flag calls nothing.
#[allow(
    clippy::too_many_arguments,
    reason = "a Career round needs the track, config, round index, controls, settings, player name and the record callback"
)]
pub fn run_career_round(
    track_id: TrackId,
    config: RaceConfig,
    round: usize,
    bindings: &Bindings,
    settings: &Settings,
    player_name: &str,
    record: &mut dyn FnMut(&RaceSnapshot) -> Result<(), String>,
) -> Result<CareerRoundOutcome, String> {
    let track = load_track(track_id)?;
    let hints = EnvHints::from_env();
    let active_probe = settings.display_override != engine::profile::DisplayOverride::Textmode;
    let capability = caps::detect(&hints, active_probe);
    let hold_mode = HoldMode::from_release_reporting(capability.reports_key_release());
    let path = caps::chosen_display(&capability, settings.display_override);
    let keyboard = KeyboardEnhancement::enable();
    let outcome = career_round_flow(
        &track,
        config,
        round,
        bindings,
        settings,
        player_name,
        path,
        &capability,
        hold_mode,
        record,
    );
    drop(keyboard);
    outcome
}

#[allow(
    clippy::too_many_arguments,
    reason = "the Career round flow needs the track, config, round index, controls, settings, player name, display path, capability, hold mode and record callback"
)]
fn career_round_flow(
    track: &TrackGeometry,
    config: RaceConfig,
    round: usize,
    bindings: &Bindings,
    settings: &Settings,
    player_name: &str,
    path: DisplayPath,
    capability: &Capability,
    hold_mode: HoldMode,
    record: &mut dyn FnMut(&RaceSnapshot) -> Result<(), String>,
) -> Result<CareerRoundOutcome, String> {
    let layout = layout_for(config.preset);
    let round_label = format!("Round {}/{}", round + 1, CAREER_ROUND_COUNT);
    // 1. Qualifying: one out-lap and one timed flying lap.
    let qualifying = match qualifying_phase(
        track,
        config,
        bindings,
        settings,
        player_name,
        "Career Qualifying",
        path,
        capability,
        hold_mode,
    )? {
        PhaseEnd::Quit(SessionOutcome::QuitToMenu) => return Ok(CareerRoundOutcome::QuitToMenu),
        PhaseEnd::Quit(SessionOutcome::QuitApp) => return Ok(CareerRoundOutcome::QuitApp),
        PhaseEnd::Finished(snapshot) => snapshot,
    };
    // 2. Qualifying classification; Enter starts the race.
    let lines = qualifying_lines(
        &qualifying.result,
        &config,
        track,
        player_name,
        &format!("Career - {round_label} - Qualifying classification"),
        "Press Enter to start the race.",
    );
    match show_lines(&lines)? {
        ScreenExit::Next => {}
        ScreenExit::QuitToMenu => return Ok(CareerRoundOutcome::QuitToMenu),
        ScreenExit::QuitApp => return Ok(CareerRoundOutcome::QuitApp),
    }
    // 3. The race from the Qualifying grid with the same Weather preset,
    // Compounds and locked Career settings.
    let race_snapshot = match race_phase(
        track,
        Some(&qualifying.result),
        config,
        bindings,
        settings,
        player_name,
        "Career",
        path,
        capability,
        hold_mode,
        layout,
    )? {
        PhaseEnd::Quit(SessionOutcome::QuitToMenu) => return Ok(CareerRoundOutcome::QuitToMenu),
        PhaseEnd::Quit(SessionOutcome::QuitApp) => return Ok(CareerRoundOutcome::QuitApp),
        PhaseEnd::Finished(snapshot) => snapshot,
    };
    // 4. Lock and auto-save the completed round before showing the results.
    record(&race_snapshot)?;
    // 5. Race results; Enter moves on to the standings screen.
    let lines = results_lines(
        &race_snapshot,
        track,
        player_name,
        &format!("Career - {round_label} - Results"),
        "Press Enter for the standings.",
    );
    match show_lines(&lines)? {
        ScreenExit::Next => Ok(CareerRoundOutcome::Completed),
        ScreenExit::QuitToMenu => Ok(CareerRoundOutcome::QuitToMenu),
        ScreenExit::QuitApp => Ok(CareerRoundOutcome::QuitApp),
    }
}

/// Runs the Qualifying session of a Grand Prix or Career round in the 3D
/// view or Textmode. `mode_title` is the HUD mode label ("Grand Prix
/// Qualifying" or "Career Qualifying").
#[allow(
    clippy::too_many_arguments,
    reason = "Qualifying needs the track, config, controls, settings, player name, HUD title, display path, capability and hold mode"
)]
fn qualifying_phase(
    track: &TrackGeometry,
    config: RaceConfig,
    bindings: &Bindings,
    settings: &Settings,
    player_name: &str,
    mode_title: &str,
    path: DisplayPath,
    capability: &Capability,
    hold_mode: HoldMode,
) -> Result<PhaseEnd<QualifyingSnapshot>, String> {
    match path {
        DisplayPath::ThreeDView => {
            match view3d::run_qualifying(
                track,
                config,
                mode_title,
                bindings,
                capability,
                settings,
                player_name,
            ) {
                View3dOutcome::QualifyingFinished(_, Some(snapshot)) => {
                    Ok(PhaseEnd::Finished(*snapshot))
                }
                View3dOutcome::QualifyingFinished(outcome, None) => Ok(PhaseEnd::Quit(outcome)),
                View3dOutcome::FallbackToTextmode => run_qualifying_textmode(
                    track,
                    config,
                    bindings,
                    settings,
                    layout_for(config.preset),
                    player_name,
                    mode_title,
                    hold_mode,
                ),
                _ => Err("the 3D view returned an unexpected outcome for Qualifying".to_string()),
            }
        }
        DisplayPath::Textmode { .. } => run_qualifying_textmode(
            track,
            config,
            bindings,
            settings,
            layout_for(config.preset),
            player_name,
            mode_title,
            hold_mode,
        ),
    }
}

/// Runs a race (Quick Race when `qualifying` is `None`, otherwise the Grand
/// Prix or Career race from the Qualifying grid) in the 3D view or Textmode.
#[allow(
    clippy::too_many_arguments,
    reason = "the race phase needs the track, optional Qualifying grid, config, controls, settings, player name, HUD title, display path, capability, hold mode and layout"
)]
fn race_phase(
    track: &TrackGeometry,
    qualifying: Option<&QualifyingResult>,
    config: RaceConfig,
    bindings: &Bindings,
    settings: &Settings,
    player_name: &str,
    mode_title: &str,
    path: DisplayPath,
    capability: &Capability,
    hold_mode: HoldMode,
    layout: Layout,
) -> Result<PhaseEnd<RaceSnapshot>, String> {
    match path {
        DisplayPath::ThreeDView => {
            match view3d::run_race(
                track,
                config,
                qualifying,
                mode_title,
                bindings,
                capability,
                settings,
                player_name,
            ) {
                View3dOutcome::RaceFinished(_, Some(snapshot)) => Ok(PhaseEnd::Finished(*snapshot)),
                View3dOutcome::RaceFinished(outcome, None) => Ok(PhaseEnd::Quit(outcome)),
                View3dOutcome::FallbackToTextmode => run_race_textmode(
                    track,
                    qualifying,
                    config,
                    bindings,
                    settings,
                    layout,
                    player_name,
                    mode_title,
                    hold_mode,
                ),
                _ => Err("the 3D view returned an unexpected outcome for the race".to_string()),
            }
        }
        DisplayPath::Textmode { .. } => run_race_textmode(
            track,
            qualifying,
            config,
            bindings,
            settings,
            layout,
            player_name,
            mode_title,
            hold_mode,
        ),
    }
}

/// Debug-build terminal test hooks for Qualifying (compiled out of release
/// builds): `130R_QUALIFY_SHORT=1` places the player 70 m before the line for
/// the out-lap and again when the flying lap starts, so a full Grand Prix runs
/// in a few seconds; `130R_QUALIFY_SPRINT=1` does the same 15 m before the
/// line for the Career season test; with `130R_QUALIFY_INVALID=1` the
/// flying-lap start is 9.5 m right of the Monza main straight, off the track,
/// so Track limits invalidate the lap.
pub(crate) struct QualifyingTestHook {
    short: bool,
    sprint: bool,
    invalid: bool,
    flying_placed: bool,
}

impl QualifyingTestHook {
    pub(crate) fn from_env() -> Self {
        #[cfg(debug_assertions)]
        {
            let sprint = std::env::var_os("130R_QUALIFY_SPRINT").is_some();
            Self {
                short: sprint || std::env::var_os("130R_QUALIFY_SHORT").is_some(),
                sprint,
                invalid: std::env::var_os("130R_QUALIFY_INVALID").is_some(),
                flying_placed: false,
            }
        }
        #[cfg(not(debug_assertions))]
        {
            Self {
                short: false,
                sprint: false,
                invalid: false,
                flying_placed: false,
            }
        }
    }

    fn start_distance_m(&self) -> f64 {
        if self.sprint { 15.0 } else { 70.0 }
    }

    /// Places the player near the line for the out-lap when the hook is on.
    pub(crate) fn start(&mut self, qualifying: &mut QualifyingSession) {
        if self.short {
            let distance = self.start_distance_m();
            place_before_line(qualifying, distance, 0.0);
        }
    }

    /// On the first flying-lap frame, places the player near the line again
    /// (off the track when the invalid hook is on).
    pub(crate) fn step(&mut self, qualifying: &mut QualifyingSession) {
        if self.short && !self.flying_placed && qualifying.phase() == QualifyingPhase::FlyingLap {
            self.flying_placed = true;
            let d_m = if self.invalid { -9.5 } else { 0.0 };
            let distance = self.start_distance_m();
            place_before_line(qualifying, distance, d_m);
        }
    }
}

/// Places the player's car `distance_m` before the start/finish line at
/// lateral offset `d_m`, rolling at 80 km/h in third gear.
fn place_before_line(qualifying: &mut QualifyingSession, distance_m: f64, d_m: f64) {
    let length = qualifying.track().length_m();
    qualifying.place_player(length - distance_m, d_m, 0.0, 80.0 / 3.6, 3);
}

/// Debug-build diagnostic hooks for the terminal tests: `130R_RACE_FINAL_LAP`
/// starts the race on its final lap so the results screen appears shortly
/// after lights out. `130R_RACE_FAST_START=1` also shortens the start sequence
/// to nothing and places the player on the final lap 20 m before the line at
/// 30 m/s, so a Career round finishes in under a second.
pub(crate) fn apply_test_start(race: &mut RaceSession) {
    #[cfg(debug_assertions)]
    if std::env::var_os("130R_RACE_FINAL_LAP").is_some() {
        race.start_on_final_lap();
    }
    #[cfg(debug_assertions)]
    if std::env::var_os("130R_RACE_FAST_START").is_some() {
        race.start_on_final_lap();
        race.skip_start_sequence();
        let line_s = race.track().length_m() - 20.0;
        race.place_player(line_s, 0.0, 0.0, 30.0, 4);
    }
    #[cfg(not(debug_assertions))]
    let _ = race;
}

/// Title of the shared race HUD for `mode_title` ("Quick Race", "Grand Prix"
/// or "Career").
fn race_title(
    track: &TrackGeometry,
    config: &RaceConfig,
    player_name: &str,
    mode_title: &str,
) -> String {
    format!(
        "130R | {} | {} | {} | {} | {} ({})",
        circuit_title(track),
        mode_title,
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
    reason = "the Textmode race runner needs the track, Qualifying grid, config, controls, settings, layout, player name, HUD title and hold mode"
)]
fn run_race_textmode(
    track: &TrackGeometry,
    qualifying: Option<&QualifyingResult>,
    config: RaceConfig,
    bindings: &Bindings,
    settings: &Settings,
    layout: Layout,
    player_name: &str,
    mode_title: &str,
    hold_mode: HoldMode,
) -> Result<PhaseEnd<RaceSnapshot>, String> {
    let mut race = match qualifying {
        Some(result) => RaceSession::new_from_qualifying(track.clone(), config, result),
        None => RaceSession::new(track.clone(), config),
    };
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
        mode_title,
    )? {
        TextmodeEnd::Quit(outcome) => Ok(PhaseEnd::Quit(outcome)),
        TextmodeEnd::Finished(snapshot) => Ok(PhaseEnd::Finished(*snapshot)),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the Textmode race loop needs the track, race config, input, settings, layout, player name, race state, hold mode and mode title"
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
    mode_title: &str,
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
    view.set_title(race_title(track, config, player_name, mode_title));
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

/// Runs the Qualifying session in Textmode until the flying lap is complete
/// or the player quits.
#[allow(
    clippy::too_many_arguments,
    reason = "the Textmode Qualifying runner needs the track, config, controls, settings, layout, player name, HUD title and hold mode"
)]
fn run_qualifying_textmode(
    track: &TrackGeometry,
    config: RaceConfig,
    bindings: &Bindings,
    settings: &Settings,
    layout: Layout,
    player_name: &str,
    mode_title: &str,
    hold_mode: HoldMode,
) -> Result<PhaseEnd<QualifyingSnapshot>, String> {
    let mut qualifying = QualifyingSession::new(track.clone(), config);
    let mut hook = QualifyingTestHook::from_env();
    hook.start(&mut qualifying);
    let (cols, rows) = crossterm::terminal::size().unwrap_or((120, 30));
    let mut view = View::new(
        track,
        cols as usize,
        rows as usize,
        bindings,
        config.preset,
        config.weather,
    );
    view.set_title(format!(
        "130R | {} | {} | {} | {} | {} ({})",
        circuit_title(track),
        mode_title,
        config.preset.name(),
        config.difficulty.label(),
        player_name,
        selected_team(config.team).name
    ));
    let mut state = PauseState::Running;
    let mut held = HeldKeys::new(hold_mode);
    let mut pending = ActionState::default();
    let mut accumulator = TickAccumulator::new();
    let frame_budget = Duration::from_nanos(1_000_000_000 / RENDER_FPS);
    let max_gap_ns = MAX_FRAME_GAP_MS * 1_000_000;
    let mut last_frame = Instant::now();
    let mut prev = qualifying.snapshot();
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
            break PhaseEnd::Quit(outcome);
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
                qualifying.tick(actions);
            }
            if due > 0 {
                hook.step(&mut qualifying);
                prev = current;
                current = qualifying.snapshot();
            }
            audio.publish(current.player);
        } else {
            last_frame = Instant::now();
            audio.publish(current.player);
        }

        if current.phase.is_finished() {
            break PhaseEnd::Finished(current);
        }
        let alpha = if state == PauseState::Running {
            accumulator.alpha()
        } else {
            0.0
        };
        draw_qualifying_textmode(&mut view, &prev, &current, alpha, state, bindings, layout)
            .map_err(|err| format!("terminal error: {err}"))?;

        let spent = frame_start.elapsed();
        if spent < frame_budget {
            thread::sleep(frame_budget - spent);
        }
    };
    drop(audio);
    Ok(end)
}

/// Draws one Textmode Qualifying frame: the circuit map with the player's car,
/// the Qualifying HUD and pause panels.
fn draw_qualifying_textmode(
    view: &mut View,
    prev: &QualifyingSnapshot,
    current: &QualifyingSnapshot,
    alpha: f64,
    state: PauseState,
    bindings: &Bindings,
    layout: Layout,
) -> io::Result<()> {
    view.grid.clear();
    view.map.blit(&mut view.grid);
    let player_pose = interpolate_pose(&prev.player, &current.player, alpha);
    view.map.draw_car(&mut view.grid, &player_pose);
    view.map.draw_pit_box(&mut view.grid, &current.player);
    view.draw_qualifying_hud(current);
    let footer = view.grid.rows().saturating_sub(1);
    let hints = view.hints.clone();
    view.grid.put_str(1, footer, &hints, INK_DIM, false);
    match state {
        PauseState::Running => {}
        PauseState::Paused => {
            let lines = [
                "Qualifying clock frozen.".to_string(),
                String::new(),
                format!("{}  Resume", key_label(bindings, layout, Action::Pause)),
                "Q    Quit session".to_string(),
            ];
            draw_panel(&mut view.grid, " PAUSED ", &lines);
        }
        PauseState::ConfirmQuit => {
            let lines = [
                "Your Qualifying time will be lost.".to_string(),
                String::new(),
                "Y    Quit to main menu".to_string(),
                "N    Keep driving".to_string(),
            ];
            draw_panel(&mut view.grid, " Quit session? ", &lines);
        }
    }
    view.grid.render(view.colour, &mut view.output);
    let mut out = io::stdout().lock();
    out.write_all(view.output.as_bytes())?;
    out.flush()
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

/// Lines of the race results screen: finishing order, times or gaps, best
/// laps, Tyres, stops and penalties. `title` is "Quick Race - Results" or
/// "Grand Prix - Results"; `footer_hint` says what Enter does next.
pub(crate) fn results_lines(
    snapshot: &RaceSnapshot,
    track: &TrackGeometry,
    player_name: &str,
    title: &str,
    footer_hint: &str,
) -> Vec<String> {
    let player_team = snapshot.cars[0].team_name;
    // 24 lines at most (3 header lines + 20 rows + footer), so the whole
    // 20-car classification fits a 24-row terminal without scrolling.
    let mut lines = vec![
        format!("  130R - {title}   Player: {player_name}   Team: {player_team}"),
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
    footer.push_str(footer_hint);
    lines.push(footer);
    lines
}

/// Lines of the Qualifying classification screen: grid order, driver, team
/// and flying-lap time (`NO TIME` when the player's flying lap was
/// invalidated). `title` is "Grand Prix - Qualifying classification" or
/// "Career - Round 1/5 - Qualifying classification". 24 lines at most, like
/// the race results.
fn qualifying_lines(
    result: &QualifyingResult,
    config: &RaceConfig,
    track: &TrackGeometry,
    player_name: &str,
    title: &str,
    footer_hint: &str,
) -> Vec<String> {
    let player_team = selected_team(config.team).name;
    let total_laps = config
        .distance
        .laps(official_lap_count(&track.pack().circuit));
    let mut lines = vec![
        format!("  130R - {title}   Player: {player_name}   Team: {player_team}"),
        format!(
            "  Circuit: {}   Race distance: {} ({total_laps} laps)   AI difficulty: {}   Weather: {}",
            circuit_title(track),
            config.distance.label(),
            config.difficulty.label(),
            config.weather.label()
        ),
        format!("  {:<4} {:<16} {:<22} {}", "GRID", "DRIVER", "TEAM", "TIME"),
    ];
    for entry in &result.entries {
        let name = if entry.is_player {
            player_name
        } else {
            entry.name
        };
        let time = match entry.time_ms {
            Some(ms) => format_race_time(ms),
            None => "NO TIME".to_string(),
        };
        let marker = if entry.is_player { ">" } else { " " };
        lines.push(format!(
            "{marker} {:<4} {:<16} {:<22} {}",
            entry.position, name, entry.team_name, time
        ));
    }
    lines.push(format!("  {footer_hint}"));
    lines
}

/// What the player chose on a full-screen results or classification screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScreenExit {
    /// Enter: move on to the next screen.
    Next,
    /// Esc or Q: back to the main menu.
    QuitToMenu,
    /// Ctrl-C: quit the app.
    QuitApp,
}

/// Draws the Quick Race results screen and returns to the menu or quits.
fn show_race_results(
    snapshot: &RaceSnapshot,
    track: &TrackGeometry,
    player_name: &str,
    title: &str,
    footer_hint: &str,
) -> Result<SessionOutcome, String> {
    let lines = results_lines(snapshot, track, player_name, title, footer_hint);
    Ok(match show_lines(&lines)? {
        ScreenExit::QuitApp => SessionOutcome::QuitApp,
        ScreenExit::Next | ScreenExit::QuitToMenu => SessionOutcome::QuitToMenu,
    })
}

/// Draws a results or classification screen in the whole terminal (after the
/// 3D view image has been removed, if one was showing) and waits for a key.
fn show_lines(lines: &[String]) -> Result<ScreenExit, String> {
    draw_text_lines(lines).map_err(|err| format!("terminal error: {err}"))?;
    loop {
        let event = event::read().map_err(|err| format!("terminal error: {err}"))?;
        if let Event::Key(key) = event {
            if key.kind != KeyEventKind::Press {
                continue;
            }
            if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                return Ok(ScreenExit::QuitApp);
            }
            match key.code {
                KeyCode::Enter => return Ok(ScreenExit::Next),
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') => {
                    return Ok(ScreenExit::QuitToMenu);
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
