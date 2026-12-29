//! Quick Race and Grand Prix screens: the Textmode race and Qualifying views,
//! the shared results and classification screens and the glue that runs a
//! race in the 3D view or Textmode. The simulation runs at the fixed 500 Hz
//! tick behind an accumulator; rendering only reads `RaceSnapshot`s and
//! `QualifyingSnapshot`s.

use std::f64::consts::PI;
use std::io::{self, Write};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use engine::car::WeatherPreset;
use engine::career::{CAREER_ROUND_COUNT, points_for_position};
use engine::input::{ActionState, Bindings, Preset};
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
use net::{ClientSession, HostSession};

use crate::audio_out::AudioSession;
use crate::caps::{self, Capability, DisplayPath, EnvHints};
use crate::gamepad::{self, MenuButton, MenuEvent};
use crate::keyboard::{HeldKeys, HoldMode, KeyboardEnhancement};
use crate::multiplayer::PathReporter;
use crate::paddock::{self, HeaderProfile, Rect};
use crate::race_source::RaceSource;
use crate::session_ui::{
    self, Keys, LiveKey, PauseState, SessionOutcome, View, circuit_title, draw_panel, load_track,
};
use crate::textmode::{
    ColourMode, Grid, INK_ACCENT, INK_BAD, INK_DIM, INK_LABEL, INK_VALUE, Ink, team_ink,
};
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
    ) {
        Ok(PhaseEnd::Finished(snapshot)) => {
            let profile = results_profile(settings, player_name, config.team);
            let view = RaceResultsView {
                snapshot: &snapshot,
                track: &track,
                player_name,
                mode: ResultsMode::QuickRace,
                next_action: "Press Enter to return to the main menu.",
            };
            let exit = show_results(&ResultsScreen::Race(view), Some(&profile))?;
            Ok(match exit {
                ScreenExit::QuitApp => SessionOutcome::QuitApp,
                ScreenExit::Next | ScreenExit::QuitToMenu => SessionOutcome::QuitToMenu,
            })
        }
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
    let profile = results_profile(settings, player_name, config.team);
    let exit = show_results(
        &ResultsScreen::Qualifying(QualifyingView {
            result: &qualifying.result,
            config: &config,
            track,
            player_name,
            mode: ResultsMode::GrandPrix,
            next_action: "Press Enter to start the race.",
        }),
        Some(&profile),
    )?;
    match exit {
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
    )? {
        PhaseEnd::Quit(outcome) => return Ok(outcome),
        PhaseEnd::Finished(snapshot) => snapshot,
    };
    // 4. Race classification, then the Qualifying classification again.
    let exit = show_results(
        &ResultsScreen::Race(RaceResultsView {
            snapshot: &race_snapshot,
            track,
            player_name,
            mode: ResultsMode::GrandPrix,
            next_action: "Press Enter for the Qualifying classification.",
        }),
        Some(&profile),
    )?;
    match exit {
        ScreenExit::Next => {}
        ScreenExit::QuitToMenu => return Ok(SessionOutcome::QuitToMenu),
        ScreenExit::QuitApp => return Ok(SessionOutcome::QuitApp),
    }
    let exit = show_results(
        &ResultsScreen::Qualifying(QualifyingView {
            result: &qualifying.result,
            config: &config,
            track,
            player_name,
            mode: ResultsMode::GrandPrix,
            next_action: "Press Enter to return to the main menu.",
        }),
        Some(&profile),
    )?;
    match exit {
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
    let profile = results_profile(settings, player_name, config.team);
    let exit = show_results(
        &ResultsScreen::Qualifying(QualifyingView {
            result: &qualifying.result,
            config: &config,
            track,
            player_name,
            mode: ResultsMode::Career { round },
            next_action: "Press Enter to start the race.",
        }),
        Some(&profile),
    )?;
    match exit {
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
    )? {
        PhaseEnd::Quit(SessionOutcome::QuitToMenu) => return Ok(CareerRoundOutcome::QuitToMenu),
        PhaseEnd::Quit(SessionOutcome::QuitApp) => return Ok(CareerRoundOutcome::QuitApp),
        PhaseEnd::Finished(snapshot) => snapshot,
    };
    // 4. Lock and auto-save the completed round before showing the results.
    record(&race_snapshot)?;
    // 5. Race results; Enter moves on to the standings screen.
    let exit = show_results(
        &ResultsScreen::Race(RaceResultsView {
            snapshot: &race_snapshot,
            track,
            player_name,
            mode: ResultsMode::Career { round },
            next_action: "Press Enter for the standings.",
        }),
        Some(&profile),
    )?;
    match exit {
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
    reason = "the race phase needs the track, optional Qualifying grid, config, controls, settings, player name, HUD title, display path, capability and hold mode"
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
    reason = "the Textmode race runner needs the track, Qualifying grid, config, controls, settings, player name, HUD title and hold mode"
)]
fn run_race_textmode(
    track: &TrackGeometry,
    qualifying: Option<&QualifyingResult>,
    config: RaceConfig,
    bindings: &Bindings,
    settings: &Settings,
    player_name: &str,
    mode_title: &str,
    hold_mode: HoldMode,
) -> Result<PhaseEnd<RaceSnapshot>, String> {
    let mut race = match qualifying {
        Some(result) => RaceSession::new_from_qualifying(track.clone(), config, result),
        None => RaceSession::new(track.clone(), config),
    };
    apply_test_start(&mut race);
    let mut source = RaceSource::local(race);
    let title = race_title(track, &config, player_name, mode_title);
    match run_text_loop(
        track,
        bindings,
        settings,
        config.preset,
        config.weather,
        &title,
        &mut source,
        hold_mode,
        Instant::now(),
    )? {
        TextmodeEnd::Quit(outcome) => Ok(PhaseEnd::Quit(outcome)),
        TextmodeEnd::Finished(snapshot) => Ok(PhaseEnd::Finished(*snapshot)),
    }
}

/// Viewer details of a live race: the HUD title, own seat name and team from
/// the live seat config (not the host's `RaceConfig`).
struct LiveViewer {
    player_name: String,
    team: u8,
    preset: Preset,
    weather: WeatherPreset,
    title: String,
}

impl LiveViewer {
    fn new(
        track: &TrackGeometry,
        name: &str,
        team: u8,
        preset: Preset,
        weather: WeatherPreset,
    ) -> Self {
        let title = format!(
            "130R | {} | Multiplayer | {} | {} ({})",
            circuit_title(track),
            preset.name(),
            name,
            selected_team(team).name
        );
        Self {
            player_name: name.to_string(),
            team,
            preset,
            weather,
            title,
        }
    }
}

/// How a live race screen ended before the results screen.
enum LiveEnd {
    Quit(SessionOutcome),
    Finished(Box<RaceSnapshot>),
}

/// Result of a live race flow: back to the menu with an optional message, or
/// quit the whole app.
pub(crate) struct LiveExit {
    pub outcome: SessionOutcome,
    pub message: Option<String>,
}

/// Runs a live race for the host from an already started `HostSession` (the
/// race was started from the host lobby) through Textmode or the 3D view to
/// the authoritative results screen. Host and client enter the same race
/// screens; only the frame source differs.
pub(crate) fn run_live_host(
    host: HostSession,
    epoch: Instant,
    paths: PathReporter,
    bindings: &Bindings,
    settings: &Settings,
) -> Result<LiveExit, String> {
    let lobby = host.lobby();
    let setup = lobby.config;
    let seat = lobby
        .players
        .first()
        .cloned()
        .ok_or("the live lobby has no host seat")?;
    let track = load_track(setup.circuit)?;
    let viewer = LiveViewer::new(&track, &seat.name, seat.team, seat.preset, setup.weather);
    let mut source = RaceSource::host(host, paths);
    let exit = run_live(&track, &mut source, &viewer, epoch, bindings, settings)?;
    source.leave(epoch.elapsed());
    Ok(exit)
}

/// Runs a live race for a client from its `ClientSession` (phase Racing after
/// `Started`) through Textmode or the 3D view to the authoritative results
/// screen.
pub(crate) fn run_live_client(
    mut client: ClientSession,
    epoch: Instant,
    paths: PathReporter,
    bindings: &Bindings,
    settings: &Settings,
) -> Result<LiveExit, String> {
    let (setup, seat) = {
        let lobby = client.lobby().ok_or("the client has no lobby state")?;
        let seat_index = usize::from(client.seat().ok_or("the client has no seat")?);
        let seat = lobby
            .players
            .get(seat_index)
            .cloned()
            .ok_or("the client seat is missing from the lobby")?;
        (lobby.config, seat)
    };
    let track = load_track(setup.circuit)?;
    // Own-car prediction uses the same local circuit pack the renderer draws.
    client.enable_prediction(track.clone());
    let viewer = LiveViewer::new(&track, &seat.name, seat.team, seat.preset, setup.weather);
    let mut source = RaceSource::client(client, paths);
    let exit = run_live(&track, &mut source, &viewer, epoch, bindings, settings)?;
    source.leave(epoch.elapsed());
    Ok(exit)
}

fn run_live(
    track: &TrackGeometry,
    source: &mut RaceSource,
    viewer: &LiveViewer,
    epoch: Instant,
    bindings: &Bindings,
    settings: &Settings,
) -> Result<LiveExit, String> {
    let hints = EnvHints::from_env();
    let active_probe = settings.display_override != engine::profile::DisplayOverride::Textmode;
    let capability = caps::detect(&hints, active_probe);
    let hold_mode = HoldMode::from_release_reporting(capability.reports_key_release());
    let path = caps::chosen_display(&capability, settings.display_override);
    let keyboard = KeyboardEnhancement::enable();
    let outcome = live_phase(
        track,
        source,
        viewer,
        epoch,
        bindings,
        settings,
        path,
        &capability,
        hold_mode,
    );
    drop(keyboard);
    let end = outcome?;
    match end {
        LiveEnd::Finished(snapshot) => {
            let profile = results_profile(settings, &viewer.player_name, viewer.team);
            let view = RaceResultsView {
                snapshot: &snapshot,
                track,
                player_name: &viewer.player_name,
                mode: ResultsMode::Multiplayer,
                next_action: "Press Enter to return to the main menu.",
            };
            let exit = show_results(&ResultsScreen::Race(view), Some(&profile))?;
            Ok(LiveExit {
                outcome: match exit {
                    ScreenExit::QuitApp => SessionOutcome::QuitApp,
                    ScreenExit::Next | ScreenExit::QuitToMenu => SessionOutcome::QuitToMenu,
                },
                message: None,
            })
        }
        LiveEnd::Quit(outcome) => {
            if let Some(disconnect) = source.disconnect() {
                Ok(LiveExit {
                    outcome: SessionOutcome::QuitToMenu,
                    message: Some(disconnect.message()),
                })
            } else if outcome == SessionOutcome::QuitApp {
                Ok(LiveExit {
                    outcome,
                    message: None,
                })
            } else {
                Ok(LiveExit {
                    outcome,
                    message: Some("You left the live race.".to_string()),
                })
            }
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the live race phase dispatch needs the track, source, viewer, clock, controls, settings, display path, capability and hold mode"
)]
fn live_phase(
    track: &TrackGeometry,
    source: &mut RaceSource,
    viewer: &LiveViewer,
    epoch: Instant,
    bindings: &Bindings,
    settings: &Settings,
    path: DisplayPath,
    capability: &Capability,
    hold_mode: HoldMode,
) -> Result<LiveEnd, String> {
    match path {
        DisplayPath::ThreeDView => {
            let info = view3d::LiveRaceInfo {
                mode_title: "Multiplayer",
                player_name: &viewer.player_name,
                team: viewer.team,
                preset: viewer.preset,
                weather: viewer.weather,
            };
            match view3d::run_race_live(track, source, epoch, info, bindings, capability, settings)
            {
                View3dOutcome::RaceFinished(_, Some(snapshot)) => Ok(LiveEnd::Finished(snapshot)),
                View3dOutcome::RaceFinished(outcome, None) => Ok(LiveEnd::Quit(outcome)),
                // Setup failure or a mid-race 3D failure: continue the same
                // live race in Textmode from the source's latest state.
                View3dOutcome::FallbackToTextmode => {
                    run_live_textmode(track, source, viewer, epoch, bindings, settings, hold_mode)
                }
                _ => Err("the 3D view returned an unexpected outcome for a live race".to_string()),
            }
        }
        DisplayPath::Textmode { .. } => {
            run_live_textmode(track, source, viewer, epoch, bindings, settings, hold_mode)
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the live Textmode runner needs the track, source, viewer, clock, controls, settings and hold mode"
)]
fn run_live_textmode(
    track: &TrackGeometry,
    source: &mut RaceSource,
    viewer: &LiveViewer,
    epoch: Instant,
    bindings: &Bindings,
    settings: &Settings,
    hold_mode: HoldMode,
) -> Result<LiveEnd, String> {
    match run_text_loop(
        track,
        bindings,
        settings,
        viewer.preset,
        viewer.weather,
        &viewer.title,
        source,
        hold_mode,
        epoch,
    )? {
        TextmodeEnd::Quit(outcome) => Ok(LiveEnd::Quit(outcome)),
        TextmodeEnd::Finished(snapshot) => Ok(LiveEnd::Finished(snapshot)),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the Textmode race loop needs the track, controls, settings, view setup, frame source, hold mode and clock epoch"
)]
fn run_text_loop(
    track: &TrackGeometry,
    bindings: &Bindings,
    settings: &Settings,
    preset: Preset,
    weather: WeatherPreset,
    title: &str,
    source: &mut RaceSource,
    hold_mode: HoldMode,
    epoch: Instant,
) -> Result<TextmodeEnd, String> {
    let live = source.is_live();
    let (cols, rows) = crossterm::terminal::size().unwrap_or((120, 30));
    let keys = Keys::new(preset, settings.driving_keys);
    let mut view = View::new(track, cols as usize, rows as usize, bindings, keys, weather);
    view.set_title(title.to_string());
    if live {
        view.set_live(bindings);
    }
    let mut state = PauseState::Running;
    let mut leave_dialog = false;
    let mut held = HeldKeys::new(hold_mode);
    let mut pending = ActionState::default();
    let frame_budget = Duration::from_nanos(1_000_000_000 / RENDER_FPS);
    let max_gap_ns = MAX_FRAME_GAP_MS * 1_000_000;
    let mut last_frame = Instant::now();
    let audio = AudioSession::start(settings);
    gamepad::start_session();

    let end = loop {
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
                    if live {
                        if session_ui::handle_live_key(
                            &key,
                            &mut leave_dialog,
                            bindings,
                            keys,
                            &mut held,
                            &mut pending,
                            &mut || {},
                        ) == LiveKey::Leave
                        {
                            source.leave(epoch.elapsed());
                            quit = Some(SessionOutcome::QuitToMenu);
                            break;
                        }
                    } else if let Some(result) = session_ui::handle_key(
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
            quit = session_ui::handle_gamepad(
                &mut state,
                live.then_some(&mut leave_dialog),
                bindings,
                keys,
                &mut held,
                &mut pending,
                &mut || {},
            );
            if live && quit.is_some() {
                source.leave(epoch.elapsed());
            }
        }
        view.follow_input_device(bindings);
        if let Some(outcome) = quit {
            if live && outcome == SessionOutcome::QuitApp {
                source.leave(epoch.elapsed());
            }
            break TextmodeEnd::Quit(outcome);
        }

        let now = if live {
            epoch.elapsed()
        } else {
            Duration::ZERO
        };
        if live {
            let mut sampler = || {
                let actions = held.apply(Instant::now(), pending);
                pending = ActionState::default();
                actions
            };
            source.step(now, 0, &mut sampler);
        } else if state == PauseState::Running {
            let frame_now = Instant::now();
            let elapsed_ns = frame_now
                .saturating_duration_since(last_frame)
                .as_nanos()
                .min(u128::from(max_gap_ns)) as u64;
            last_frame = frame_now;
            let mut sampler = || {
                let actions = held.apply(Instant::now(), pending);
                pending = ActionState::default();
                actions
            };
            source.step(now, elapsed_ns, &mut sampler);
        } else {
            last_frame = Instant::now();
        }

        let frame_view = source.frame(now, state != PauseState::Running);
        if let Some(frame) = &frame_view {
            audio.publish(frame.current.player);
        }
        if live {
            if source.is_finished()
                && let Some(snapshot) = source.final_snapshot()
            {
                break TextmodeEnd::Finished(Box::new(snapshot.clone()));
            }
            if source.disconnect().is_some() {
                break TextmodeEnd::Quit(SessionOutcome::QuitToMenu);
            }
        } else if let Some(frame) = &frame_view
            && frame.current.phase.is_finished()
        {
            break TextmodeEnd::Finished(Box::new(frame.current.clone()));
        }
        if let Some(frame) = &frame_view {
            if live {
                view.set_link_tag(source.link_tag());
            }
            draw_textmode(
                &mut view,
                frame.prev,
                frame.current,
                frame.alpha,
                state,
                leave_dialog,
                bindings,
                keys,
            )
            .map_err(|err| format!("terminal error: {err}"))?;
        }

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
    reason = "the Textmode Qualifying runner needs the track, config, controls, settings, player name, HUD title and hold mode"
)]
fn run_qualifying_textmode(
    track: &TrackGeometry,
    config: RaceConfig,
    bindings: &Bindings,
    settings: &Settings,
    player_name: &str,
    mode_title: &str,
    hold_mode: HoldMode,
) -> Result<PhaseEnd<QualifyingSnapshot>, String> {
    let mut qualifying = QualifyingSession::new(track.clone(), config);
    let mut hook = QualifyingTestHook::from_env();
    hook.start(&mut qualifying);
    let (cols, rows) = crossterm::terminal::size().unwrap_or((120, 30));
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
    gamepad::start_session();

    let end = loop {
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
                    if let Some(result) = session_ui::handle_key(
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
            quit = session_ui::handle_gamepad(
                &mut state,
                None,
                bindings,
                keys,
                &mut held,
                &mut pending,
                &mut || {},
            );
        }
        view.follow_input_device(bindings);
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
        draw_qualifying_textmode(&mut view, &prev, &current, alpha, state, bindings, keys)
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
    keys: Keys,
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
            let lines = session_ui::pause_lines("Qualifying clock frozen.", bindings, keys);
            draw_panel(&mut view.grid, " PAUSED ", &lines);
        }
        PauseState::ConfirmQuit => {
            let lines = session_ui::confirm_lines(
                "Your Qualifying time will be lost.",
                session_ui::QUIT_ANSWER,
                session_ui::KEEP_DRIVING_ANSWER,
            );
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

/// Draws one Textmode race frame: the circuit map with every car in the
/// snapshot (20 in a solo race, N live seats), the race HUD, the start-lights
/// banner before lights out, pause panels for a solo race and the live leave
/// confirmation.
#[allow(
    clippy::too_many_arguments,
    reason = "a Textmode frame carries the view, two snapshots, blend factor, pause state, leave dialog, bindings and keys"
)]
fn draw_textmode(
    view: &mut View,
    prev: &RaceSnapshot,
    current: &RaceSnapshot,
    alpha: f64,
    state: PauseState,
    leave_dialog: bool,
    bindings: &Bindings,
    keys: Keys,
) -> io::Result<()> {
    view.grid.clear();
    view.map.blit(&mut view.grid);
    for (index, car) in current.cars.iter().enumerate() {
        if car.is_player {
            continue;
        }
        let Some(prev_car) = prev.cars.get(index) else {
            continue;
        };
        let pose = interpolate_car_pose(prev_car, car, alpha);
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
    if leave_dialog {
        let lines =
            session_ui::confirm_lines("No pause in a live race.", "Leave race", "Keep racing");
        draw_panel(&mut view.grid, &session_ui::leave_title(), &lines);
    } else {
        match state {
            PauseState::Running => {}
            PauseState::Paused => {
                let lines = session_ui::pause_lines("Race clock frozen.", bindings, keys);
                draw_panel(&mut view.grid, " PAUSED ", &lines);
            }
            PauseState::ConfirmQuit => {
                let lines = session_ui::confirm_lines(
                    "The race result will be lost.",
                    session_ui::QUIT_ANSWER,
                    "Keep racing",
                );
                draw_panel(&mut view.grid, " Quit session? ", &lines);
            }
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

/// Race mode named in a results or classification panel title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultsMode {
    QuickRace,
    GrandPrix,
    Career { round: usize },
    Multiplayer,
}

impl ResultsMode {
    fn title(self) -> String {
        match self {
            ResultsMode::QuickRace => "Quick Race".to_string(),
            ResultsMode::GrandPrix => "Grand Prix".to_string(),
            ResultsMode::Career { round } => {
                format!("Career Round {}/{}", round + 1, CAREER_ROUND_COUNT)
            }
            ResultsMode::Multiplayer => "Multiplayer".to_string(),
        }
    }
}

/// Everything a race results screen shows.
struct RaceResultsView<'a> {
    snapshot: &'a RaceSnapshot,
    track: &'a TrackGeometry,
    player_name: &'a str,
    mode: ResultsMode,
    next_action: &'a str,
}

/// Everything a Qualifying classification screen shows.
struct QualifyingView<'a> {
    result: &'a QualifyingResult,
    config: &'a RaceConfig,
    track: &'a TrackGeometry,
    player_name: &'a str,
    mode: ResultsMode,
    next_action: &'a str,
}

enum ResultsScreen<'a> {
    Race(RaceResultsView<'a>),
    Qualifying(QualifyingView<'a>),
}

/// Header details for the Paddock shell from the session's settings and the
/// chosen team for this session.
fn results_profile<'a>(
    settings: &'a Settings,
    player_name: &'a str,
    team_index: u8,
) -> HeaderProfile<'a> {
    let team = selected_team(team_index);
    HeaderProfile {
        name: player_name,
        team: team.name,
        team_ink: team_ink(team.palette),
        sound_on: settings.sound_on,
    }
}

fn footer_hints(next_action: &str) -> String {
    format!("{next_action}   Esc/Q menu   Ctrl-C quit")
}

struct RaceRow {
    position: usize,
    name: String,
    team: String,
    team_index: u8,
    time: String,
    best_lap: String,
    tyre: String,
    stops: u8,
    penalty: String,
    is_player: bool,
}

fn race_rows(snapshot: &RaceSnapshot, player_name: &str) -> Vec<RaceRow> {
    let winner_time = snapshot
        .order
        .first()
        .and_then(|&car_index| snapshot.cars.get(usize::from(car_index)))
        .and_then(|car| car.final_time_ms);
    let mut rows = Vec::with_capacity(snapshot.order.len());
    for (rank, &car_index) in snapshot.order.iter().enumerate() {
        let car = &snapshot.cars[usize::from(car_index)];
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
            None if car.dnf => "DNF".to_string(),
            None => {
                let laps_down = snapshot
                    .total_laps
                    .saturating_sub(car.laps_completed)
                    .max(1);
                format!("+{laps_down} lap{}", if laps_down == 1 { "" } else { "s" })
            }
        };
        let best_lap = car
            .best_lap_ms
            .map(format_race_time)
            .unwrap_or_else(|| "-:--.---".to_string());
        let penalty = if car.penalty_ms > 0 {
            format!("+{}s", car.penalty_ms / 1_000)
        } else {
            "-".to_string()
        };
        rows.push(RaceRow {
            position: rank + 1,
            name,
            team: car.team_name.to_string(),
            team_index: car.team,
            time,
            best_lap,
            tyre: car.compound.label().to_string(),
            stops: car.pit_stops,
            penalty,
            is_player: car.is_player,
        });
    }
    rows
}

struct QualifyingRow {
    position: u8,
    name: String,
    team: String,
    team_index: u8,
    time_text: String,
    no_time: bool,
    is_player: bool,
}

fn qualifying_rows(result: &QualifyingResult, player_name: &str) -> Vec<QualifyingRow> {
    result
        .entries
        .iter()
        .map(|entry| {
            let name = if entry.is_player {
                player_name.to_string()
            } else {
                entry.name.to_string()
            };
            let (time_text, no_time) = match entry.time_ms {
                Some(ms) => (format_race_time(ms), false),
                None => ("NO TIME".to_string(), true),
            };
            QualifyingRow {
                position: entry.position,
                name,
                team: entry.team_name.to_string(),
                team_index: entry.team,
                time_text,
                no_time,
                is_player: entry.is_player,
            }
        })
        .collect()
}

fn tyre_width(rows: &[RaceRow]) -> usize {
    rows.iter()
        .map(|row| row.tyre.chars().count())
        .max()
        .unwrap_or(4)
        .max(4)
}

fn stops_label(stops: u8) -> String {
    format!("{stops} {}", if stops == 1 { "stop" } else { "stops" })
}

fn race_gap_text(player: &RaceRow) -> String {
    if player.position == 1 {
        "+0.000 s".to_string()
    } else {
        player.time.clone()
    }
}

fn fastest_lap(snapshot: &RaceSnapshot, player_name: &str) -> Option<(String, u8, String)> {
    let ms = snapshot.fastest_lap_ms?;
    let car = &snapshot.cars[usize::from(snapshot.fastest_lap_car?)];
    let name = if car.is_player {
        player_name.to_string()
    } else {
        car.name.to_string()
    };
    Some((name, car.team, format_race_time(ms)))
}

fn race_context_lines(
    snapshot: &RaceSnapshot,
    track: &TrackGeometry,
    mode: ResultsMode,
) -> Vec<String> {
    let mut lines = vec![
        format!("Circuit: {}", circuit_title(track)),
        format!(
            "Race distance: {} ({} laps)",
            snapshot.distance.label(),
            snapshot.total_laps
        ),
    ];
    // Live races have no AI cars, so the AI difficulty line is hidden.
    if mode != ResultsMode::Multiplayer {
        lines.push(format!("AI difficulty: {}", snapshot.difficulty.label()));
    }
    lines.push(format!("Weather preset: {}", snapshot.weather.label()));
    lines
}

fn qualifying_context_lines(config: &RaceConfig, track: &TrackGeometry) -> [String; 4] {
    let total_laps = config
        .distance
        .laps(official_lap_count(&track.pack().circuit));
    [
        format!("Circuit: {}", circuit_title(track)),
        format!(
            "Race distance: {} ({total_laps} laps)",
            config.distance.label()
        ),
        format!("AI difficulty: {}", config.difficulty.label()),
        format!("Weather preset: {}", config.weather.label()),
    ]
}

// Race table row layout: the marker occupies column 0 and the columns start at
// the offsets below. Two markers are plain text: `>` on the player's row (on a
// red selection background) and a space elsewhere.
const RACE_POS_OFFSET: usize = 1;
const RACE_DRIVER_OFFSET: usize = 4;
const RACE_TEAM_OFFSET: usize = 21;
const RACE_TIME_OFFSET: usize = 41;
const RACE_BEST_OFFSET: usize = 51;
const RACE_TYRE_OFFSET: usize = 60;
const RACE_COMPACT_WIDTH: usize = 55;
const RACE_COMPACT_PEN_OFFSET: usize = 51;

fn race_compact_content(row: &RaceRow) -> String {
    format!(
        "{:>2} {:<16} {:<19} {:>9} {:>4}",
        row.position, row.name, row.team, row.time, row.penalty
    )
}

fn race_wide_content(row: &RaceRow, tyre_w: usize) -> String {
    format!(
        "{:>2} {:<16} {:<19} {:>9} {:>8} {:<tw$} {:>5} {:>4}",
        row.position,
        row.name,
        row.team,
        row.time,
        row.best_lap,
        row.tyre,
        row.stops,
        row.penalty,
        tw = tyre_w
    )
}

// Qualifying table row layout: `GRID` spans the marker/position columns.
const QUALIFYING_WIDTH: usize = 53;
const QUALIFYING_POS_OFFSET: usize = 1;
const QUALIFYING_DRIVER_OFFSET: usize = 6;
const QUALIFYING_TEAM_OFFSET: usize = 23;
const QUALIFYING_TIME_OFFSET: usize = 43;

fn qualifying_content(row: &QualifyingRow) -> String {
    format!(
        "{:>2}   {:<16} {:<19} {:>10}",
        row.position, row.name, row.team, row.time_text
    )
}

fn draw_table_header(grid: &mut Grid, x: usize, y: usize, width: usize, labels: &[(usize, &str)]) {
    for &(offset, label) in labels {
        if offset < width {
            paddock::put_clipped(grid, x + offset, y, width - offset, label, INK_LABEL, true);
        }
    }
}

fn draw_table_row(
    grid: &mut Grid,
    x: usize,
    y: usize,
    width: usize,
    content: &str,
    is_player: bool,
) {
    let marker = if is_player { '>' } else { ' ' };
    let text = format!("{marker}{content}");
    if is_player {
        for col in x..x + width {
            grid.put_bg(
                col,
                y,
                ' ',
                paddock::INK_SELECT_FG,
                paddock::INK_SELECT_BG,
                false,
            );
        }
        let mut col = x;
        for ch in text.chars() {
            if col >= x + width {
                break;
            }
            if ch.is_control() {
                continue;
            }
            grid.put_bg(
                col,
                y,
                ch,
                paddock::INK_SELECT_FG,
                paddock::INK_SELECT_BG,
                true,
            );
            col += 1;
        }
    } else {
        paddock::put_clipped(grid, x, y, width, &text, INK_VALUE, false);
    }
}

fn draw_summary_section(
    grid: &mut Grid,
    x: usize,
    y: &mut usize,
    width: usize,
    bottom: usize,
    title: &str,
) {
    if *y < bottom && width >= 4 {
        paddock::section_row(grid, x, *y, width, title);
        *y += 1;
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "a wrapped summary line carries its position, width, colour and wrap bounds"
)]
fn draw_summary_text(
    grid: &mut Grid,
    x: usize,
    y: &mut usize,
    width: usize,
    bottom: usize,
    text: &str,
    ink: Ink,
    bold: bool,
) {
    if width == 0 {
        return;
    }
    let parts = if text.chars().count() <= width {
        vec![text.to_string()]
    } else {
        paddock::wrap_text(text, width)
    };
    for part in parts {
        if *y >= bottom {
            break;
        }
        paddock::put_clipped(grid, x, *y, width, &part, ink, bold);
        *y += 1;
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "a summary line carries its position, width, colour, swatch and wrap bounds"
)]
fn draw_summary_swatch(
    grid: &mut Grid,
    x: usize,
    y: &mut usize,
    width: usize,
    bottom: usize,
    swatch: Ink,
    text: &str,
    ink: Ink,
    bold: bool,
) {
    if width < 3 {
        draw_summary_text(grid, x, y, width, bottom, text, ink, bold);
        return;
    }
    if *y >= bottom {
        return;
    }
    grid.put(x, *y, '■', swatch, true);
    let parts = if text.chars().count() <= width - 2 {
        vec![text.to_string()]
    } else {
        paddock::wrap_text(text, width - 2)
    };
    for part in parts {
        if *y >= bottom {
            break;
        }
        paddock::put_clipped(grid, x + 2, *y, width - 2, &part, ink, bold);
        *y += 1;
    }
}

fn draw_race_table(grid: &mut Grid, inner: &Rect, rows: &[RaceRow], tyre_w: usize, wide: bool) {
    let width = if wide {
        71 + tyre_w
    } else {
        RACE_COMPACT_WIDTH
    };
    let labels: Vec<(usize, &str)> = if wide {
        let stops_offset = RACE_TYRE_OFFSET + tyre_w + 1;
        vec![
            (RACE_POS_OFFSET - 1, "POS"),
            (RACE_DRIVER_OFFSET, "DRIVER"),
            (RACE_TEAM_OFFSET, "TEAM"),
            (RACE_TIME_OFFSET - 1, "TIME / GAP"),
            (RACE_BEST_OFFSET, "BEST LAP"),
            (RACE_TYRE_OFFSET, "TYRE"),
            (stops_offset, "STOPS"),
            (stops_offset + 6, "PEN"),
        ]
    } else {
        vec![
            (RACE_POS_OFFSET - 1, "POS"),
            (RACE_DRIVER_OFFSET, "DRIVER"),
            (RACE_TEAM_OFFSET, "TEAM"),
            (RACE_TIME_OFFSET - 1, "TIME / GAP"),
            (RACE_COMPACT_PEN_OFFSET, "PEN"),
        ]
    };
    let mut y = inner.y;
    draw_table_header(grid, inner.x, y, width, &labels);
    y += 1;
    for row in rows {
        if y >= inner.bottom() {
            break;
        }
        let content = if wide {
            race_wide_content(row, tyre_w)
        } else {
            race_compact_content(row)
        };
        draw_table_row(grid, inner.x, y, width, &content, row.is_player);
        y += 1;
    }
}

fn draw_race_summary_card(
    grid: &mut Grid,
    rect: Rect,
    view: &RaceResultsView<'_>,
    rows: &[RaceRow],
) {
    let inner = paddock::panel(grid, rect, "RACE SUMMARY");
    if inner.is_empty() {
        return;
    }
    let mut y = inner.y;
    for line in race_context_lines(view.snapshot, view.track, view.mode) {
        draw_summary_text(
            grid,
            inner.x,
            &mut y,
            inner.w,
            inner.bottom(),
            &line,
            INK_VALUE,
            false,
        );
    }
    draw_summary_section(grid, inner.x, &mut y, inner.w, inner.bottom(), "PODIUM");
    for row in rows.iter().take(3) {
        let (ink, bold) = if row.is_player {
            (INK_ACCENT, true)
        } else {
            (INK_VALUE, false)
        };
        let line = format!("{}. {}", row.position, row.name);
        draw_summary_swatch(
            grid,
            inner.x,
            &mut y,
            inner.w,
            inner.bottom(),
            team_ink(row.team_index),
            &line,
            ink,
            bold,
        );
    }
    draw_summary_section(grid, inner.x, &mut y, inner.w, inner.bottom(), "YOUR RACE");
    if let Some(player) = rows.iter().find(|row| row.is_player) {
        let position = format!("Position: P{} of {}", player.position, rows.len());
        draw_summary_text(
            grid,
            inner.x,
            &mut y,
            inner.w,
            inner.bottom(),
            &position,
            INK_VALUE,
            false,
        );
        let gap = race_gap_text(player);
        draw_summary_text(
            grid,
            inner.x,
            &mut y,
            inner.w,
            inner.bottom(),
            &format!("Gap: {gap}"),
            INK_VALUE,
            false,
        );
        if matches!(view.mode, ResultsMode::Career { .. }) {
            let points = points_for_position(player.position as u8);
            draw_summary_text(
                grid,
                inner.x,
                &mut y,
                inner.w,
                inner.bottom(),
                &format!("Points: +{points} pts"),
                INK_ACCENT,
                true,
            );
        }
        let tyre = format!("Tyre: {} · {}", player.tyre, stops_label(player.stops));
        draw_summary_text(
            grid,
            inner.x,
            &mut y,
            inner.w,
            inner.bottom(),
            &tyre,
            INK_VALUE,
            false,
        );
        let (penalty_text, penalty_ink, penalty_bold) = if player.penalty == "-" {
            ("Penalty: None".to_string(), INK_VALUE, false)
        } else {
            (format!("Penalty: {}", player.penalty), INK_ACCENT, true)
        };
        draw_summary_text(
            grid,
            inner.x,
            &mut y,
            inner.w,
            inner.bottom(),
            &penalty_text,
            penalty_ink,
            penalty_bold,
        );
        let best = format!("Best lap: {}", player.best_lap);
        draw_summary_text(
            grid,
            inner.x,
            &mut y,
            inner.w,
            inner.bottom(),
            &best,
            INK_VALUE,
            false,
        );
    }
    draw_summary_section(
        grid,
        inner.x,
        &mut y,
        inner.w,
        inner.bottom(),
        "FASTEST LAP",
    );
    if let Some((name, team, time)) = fastest_lap(view.snapshot, view.player_name) {
        let line = format!("{name} {time}");
        draw_summary_swatch(
            grid,
            inner.x,
            &mut y,
            inner.w,
            inner.bottom(),
            team_ink(team),
            &line,
            INK_VALUE,
            false,
        );
    } else {
        draw_summary_text(
            grid,
            inner.x,
            &mut y,
            inner.w,
            inner.bottom(),
            "None",
            INK_DIM,
            false,
        );
    }
}

fn draw_race_rail(
    grid: &mut Grid,
    x: usize,
    y_start: usize,
    width: usize,
    bottom: usize,
    view: &RaceResultsView<'_>,
    rows: &[RaceRow],
) {
    let mut y = y_start;
    draw_summary_section(grid, x, &mut y, width, bottom, "SUMMARY");
    draw_summary_text(
        grid,
        x,
        &mut y,
        width,
        bottom,
        "Race distance:",
        INK_LABEL,
        false,
    );
    draw_summary_text(
        grid,
        x,
        &mut y,
        width,
        bottom,
        &format!(
            "{} ({} laps)",
            view.snapshot.distance.label(),
            view.snapshot.total_laps
        ),
        INK_VALUE,
        false,
    );
    if view.mode != ResultsMode::Multiplayer {
        draw_summary_text(
            grid,
            x,
            &mut y,
            width,
            bottom,
            "AI difficulty:",
            INK_LABEL,
            false,
        );
        draw_summary_text(
            grid,
            x,
            &mut y,
            width,
            bottom,
            view.snapshot.difficulty.label(),
            INK_VALUE,
            false,
        );
    }
    draw_summary_text(
        grid,
        x,
        &mut y,
        width,
        bottom,
        &format!("Weather: {}", view.snapshot.weather.label()),
        INK_VALUE,
        false,
    );
    draw_summary_section(grid, x, &mut y, width, bottom, "PODIUM");
    for row in rows.iter().take(3) {
        let (ink, bold) = if row.is_player {
            (INK_ACCENT, true)
        } else {
            (INK_VALUE, false)
        };
        draw_summary_swatch(
            grid,
            x,
            &mut y,
            width,
            bottom,
            team_ink(row.team_index),
            &row.name,
            ink,
            bold,
        );
    }
    draw_summary_section(grid, x, &mut y, width, bottom, "YOUR RACE");
    if let Some(player) = rows.iter().find(|row| row.is_player) {
        draw_summary_text(
            grid,
            x,
            &mut y,
            width,
            bottom,
            &format!("Position: P{}", player.position),
            INK_VALUE,
            false,
        );
        let gap = race_gap_text(player);
        draw_summary_text(
            grid,
            x,
            &mut y,
            width,
            bottom,
            &format!("Gap: {gap}"),
            INK_VALUE,
            false,
        );
        if matches!(view.mode, ResultsMode::Career { .. }) {
            let points = points_for_position(player.position as u8);
            draw_summary_text(
                grid,
                x,
                &mut y,
                width,
                bottom,
                &format!("Points: +{points} pts"),
                INK_ACCENT,
                true,
            );
        }
        draw_summary_section(grid, x, &mut y, width, bottom, "TYRE · STOPS");
        draw_summary_text(
            grid,
            x,
            &mut y,
            width,
            bottom,
            &format!("Tyre: {}", player.tyre),
            INK_VALUE,
            false,
        );
        draw_summary_text(
            grid,
            x,
            &mut y,
            width,
            bottom,
            &format!("Stops: {}", player.stops),
            INK_VALUE,
            false,
        );
        draw_summary_text(
            grid,
            x,
            &mut y,
            width,
            bottom,
            &format!("Best lap: {}", player.best_lap),
            INK_VALUE,
            false,
        );
        let (penalty_text, penalty_ink, penalty_bold) = if player.penalty == "-" {
            ("Penalty: None".to_string(), INK_VALUE, false)
        } else {
            (format!("Penalty: {}", player.penalty), INK_ACCENT, true)
        };
        draw_summary_text(
            grid,
            x,
            &mut y,
            width,
            bottom,
            &penalty_text,
            penalty_ink,
            penalty_bold,
        );
    }
    draw_summary_section(grid, x, &mut y, width, bottom, "FASTEST LAP");
    if let Some((name, team, time)) = fastest_lap(view.snapshot, view.player_name) {
        draw_summary_swatch(
            grid,
            x,
            &mut y,
            width,
            bottom,
            team_ink(team),
            &name,
            INK_VALUE,
            false,
        );
        draw_summary_text(grid, x, &mut y, width, bottom, &time, INK_VALUE, false);
    } else {
        draw_summary_text(grid, x, &mut y, width, bottom, "None", INK_DIM, false);
    }
}

fn draw_race_compact(
    grid: &mut Grid,
    body: Rect,
    title: &str,
    view: &RaceResultsView<'_>,
    rows: &[RaceRow],
) {
    let rect = Rect::new(body.x, body.y, body.w, body.h);
    let inner = paddock::open_panel(grid, rect, title);
    if inner.is_empty() {
        return;
    }
    draw_race_table(grid, &inner, rows, tyre_width(rows), false);
    let rail_x = inner.x + RACE_COMPACT_WIDTH + 1;
    if rail_x >= inner.right() {
        return;
    }
    let rail_w = inner.right() - rail_x;
    draw_race_rail(grid, rail_x, inner.y, rail_w, inner.bottom(), view, rows);
}

fn draw_race_wide(
    grid: &mut Grid,
    body: Rect,
    title: &str,
    view: &RaceResultsView<'_>,
    rows: &[RaceRow],
) {
    let tyre_w = tyre_width(rows);
    let full_panel_w = 71 + tyre_w + 2;
    let title_min = title.chars().count() + 8;
    let gap = paddock::COLUMN_GAP;
    // When the full table would squeeze the summary card below a readable
    // width (108-column terminals with wet tyres), drop the optional table
    // columns for every car: the player's best lap, Tyre, stops and penalty
    // stay in the summary card beside the table.
    let compact = body.w < full_panel_w + gap + 30;
    let left_w = if compact {
        (RACE_COMPACT_WIDTH + 2).max(title_min).min(body.w)
    } else {
        full_panel_w
            .max(title_min)
            .max(body.w.saturating_sub(gap + 46))
            .min(body.w)
    };
    let rect = Rect::new(body.x, body.y, left_w, body.h);
    let inner = if body.h >= 23 {
        paddock::panel(grid, rect, title)
    } else {
        paddock::open_panel(grid, rect, title)
    };
    if inner.is_empty() {
        return;
    }
    draw_race_table(grid, &inner, rows, tyre_w, !compact);
    if body.w > left_w + gap + 8 {
        let card = Rect::new(body.x + left_w + gap, body.y, body.w - left_w - gap, body.h);
        draw_race_summary_card(grid, card, view, rows);
    }
}

fn draw_race_results(
    grid: &mut Grid,
    cols: usize,
    rows: usize,
    view: &RaceResultsView<'_>,
    profile: Option<&HeaderProfile<'_>>,
) {
    let hints = footer_hints(view.next_action);
    let shell = paddock::begin(grid, cols, rows, profile, &hints);
    let body = shell.body;
    if body.is_empty() {
        return;
    }
    let data = race_rows(view.snapshot, view.player_name);
    let title = format!(
        "{} · Results · {}",
        view.mode.title(),
        circuit_title(view.track)
    );
    if shell.wide {
        draw_race_wide(grid, body, &title, view, &data);
    } else {
        draw_race_compact(grid, body, &title, view, &data);
    }
}

fn draw_qualifying_table(grid: &mut Grid, inner: &Rect, rows: &[QualifyingRow]) {
    let labels = [
        (QUALIFYING_POS_OFFSET, "GRID"),
        (QUALIFYING_DRIVER_OFFSET, "DRIVER"),
        (QUALIFYING_TEAM_OFFSET, "TEAM"),
        (QUALIFYING_TIME_OFFSET, "TIME"),
    ];
    let mut y = inner.y;
    draw_table_header(grid, inner.x, y, QUALIFYING_WIDTH, &labels);
    y += 1;
    for row in rows {
        if y >= inner.bottom() {
            break;
        }
        let content = qualifying_content(row);
        draw_table_row(grid, inner.x, y, QUALIFYING_WIDTH, &content, row.is_player);
        y += 1;
    }
}

fn draw_qualifying_summary_card(
    grid: &mut Grid,
    rect: Rect,
    view: &QualifyingView<'_>,
    rows: &[QualifyingRow],
) {
    let inner = paddock::panel(grid, rect, "QUALIFYING SUMMARY");
    if inner.is_empty() {
        return;
    }
    let mut y = inner.y;
    for line in qualifying_context_lines(view.config, view.track) {
        draw_summary_text(
            grid,
            inner.x,
            &mut y,
            inner.w,
            inner.bottom(),
            &line,
            INK_VALUE,
            false,
        );
    }
    draw_summary_section(
        grid,
        inner.x,
        &mut y,
        inner.w,
        inner.bottom(),
        "POLE SITTER",
    );
    if let Some(pole) = rows.first() {
        draw_summary_swatch(
            grid,
            inner.x,
            &mut y,
            inner.w,
            inner.bottom(),
            team_ink(pole.team_index),
            &pole.name,
            INK_VALUE,
            true,
        );
        draw_summary_text(
            grid,
            inner.x,
            &mut y,
            inner.w,
            inner.bottom(),
            &pole.team,
            INK_DIM,
            false,
        );
    }
    draw_summary_section(grid, inner.x, &mut y, inner.w, inner.bottom(), "YOUR GRID");
    if let Some(player) = rows.iter().find(|row| row.is_player) {
        let slot = format!("Grid slot: P{} of {}", player.position, rows.len());
        draw_summary_text(
            grid,
            inner.x,
            &mut y,
            inner.w,
            inner.bottom(),
            &slot,
            INK_VALUE,
            false,
        );
        let time = format!("Time: {}", player.time_text);
        let (ink, bold) = if player.no_time {
            (INK_BAD, true)
        } else {
            (INK_VALUE, false)
        };
        draw_summary_text(
            grid,
            inner.x,
            &mut y,
            inner.w,
            inner.bottom(),
            &time,
            ink,
            bold,
        );
        if view.result.player_lap_invalid {
            draw_summary_text(
                grid,
                inner.x,
                &mut y,
                inner.w,
                inner.bottom(),
                "Lap invalidated by Track limits",
                INK_BAD,
                false,
            );
        }
    }
    draw_summary_section(grid, inner.x, &mut y, inner.w, inner.bottom(), "NEXT");
    draw_summary_text(
        grid,
        inner.x,
        &mut y,
        inner.w,
        inner.bottom(),
        view.next_action,
        INK_VALUE,
        false,
    );
}

fn draw_qualifying_rail(
    grid: &mut Grid,
    x: usize,
    y_start: usize,
    width: usize,
    bottom: usize,
    view: &QualifyingView<'_>,
    rows: &[QualifyingRow],
) {
    let mut y = y_start;
    draw_summary_section(grid, x, &mut y, width, bottom, "SUMMARY");
    for line in qualifying_context_lines(view.config, view.track) {
        draw_summary_text(grid, x, &mut y, width, bottom, &line, INK_VALUE, false);
    }
    draw_summary_section(grid, x, &mut y, width, bottom, "POLE");
    if let Some(pole) = rows.first() {
        draw_summary_swatch(
            grid,
            x,
            &mut y,
            width,
            bottom,
            team_ink(pole.team_index),
            &pole.name,
            INK_VALUE,
            true,
        );
        draw_summary_text(grid, x, &mut y, width, bottom, &pole.team, INK_DIM, false);
    }
    draw_summary_section(grid, x, &mut y, width, bottom, "YOUR GRID");
    if let Some(player) = rows.iter().find(|row| row.is_player) {
        let slot = format!("Grid slot: P{} of {}", player.position, rows.len());
        draw_summary_text(grid, x, &mut y, width, bottom, &slot, INK_VALUE, false);
        draw_summary_text(
            grid,
            x,
            &mut y,
            width,
            bottom,
            &player.name,
            INK_VALUE,
            true,
        );
        let time = format!("Time: {}", player.time_text);
        let (ink, bold) = if player.no_time {
            (INK_BAD, true)
        } else {
            (INK_VALUE, false)
        };
        draw_summary_text(grid, x, &mut y, width, bottom, &time, ink, bold);
        if view.result.player_lap_invalid {
            draw_summary_text(
                grid,
                x,
                &mut y,
                width,
                bottom,
                "Lap invalidated by Track limits",
                INK_BAD,
                false,
            );
        }
    }
    draw_summary_section(grid, x, &mut y, width, bottom, "NEXT");
    draw_summary_text(
        grid,
        x,
        &mut y,
        width,
        bottom,
        view.next_action,
        INK_VALUE,
        false,
    );
}

fn draw_qualifying_compact(
    grid: &mut Grid,
    body: Rect,
    title: &str,
    view: &QualifyingView<'_>,
    rows: &[QualifyingRow],
) {
    let rect = Rect::new(body.x, body.y, body.w, body.h);
    let inner = paddock::open_panel(grid, rect, title);
    if inner.is_empty() {
        return;
    }
    draw_qualifying_table(grid, &inner, rows);
    let rail_x = inner.x + QUALIFYING_WIDTH + 1;
    if rail_x >= inner.right() {
        return;
    }
    let rail_w = inner.right() - rail_x;
    draw_qualifying_rail(grid, rail_x, inner.y, rail_w, inner.bottom(), view, rows);
}

fn draw_qualifying_wide(
    grid: &mut Grid,
    body: Rect,
    title: &str,
    view: &QualifyingView<'_>,
    rows: &[QualifyingRow],
) {
    let title_min = title.chars().count() + 8;
    let gap = paddock::COLUMN_GAP;
    let left_w = (QUALIFYING_WIDTH + 2).max(title_min).min(body.w);
    let rect = Rect::new(body.x, body.y, left_w, body.h);
    let inner = if body.h >= 23 {
        paddock::panel(grid, rect, title)
    } else {
        paddock::open_panel(grid, rect, title)
    };
    if inner.is_empty() {
        return;
    }
    draw_qualifying_table(grid, &inner, rows);
    if body.w > left_w + gap + 8 {
        let card = Rect::new(body.x + left_w + gap, body.y, body.w - left_w - gap, body.h);
        draw_qualifying_summary_card(grid, card, view, rows);
    }
}

fn draw_qualifying_results(
    grid: &mut Grid,
    cols: usize,
    rows: usize,
    view: &QualifyingView<'_>,
    profile: Option<&HeaderProfile<'_>>,
) {
    let hints = footer_hints(view.next_action);
    let shell = paddock::begin(grid, cols, rows, profile, &hints);
    let body = shell.body;
    if body.is_empty() {
        return;
    }
    let data = qualifying_rows(view.result, view.player_name);
    let title = format!(
        "{} · Qualifying classification · {}",
        view.mode.title(),
        circuit_title(view.track)
    );
    if shell.wide {
        draw_qualifying_wide(grid, body, &title, view, &data);
    } else {
        draw_qualifying_compact(grid, body, &title, view, &data);
    }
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

fn results_terminal_size() -> (usize, usize) {
    let (cols, rows) = crossterm::terminal::size().unwrap_or((120, 30));
    (usize::from(cols).max(1), usize::from(rows).max(1))
}

fn draw_results_frame(
    screen: &ResultsScreen<'_>,
    profile: Option<&HeaderProfile<'_>>,
    colour: ColourMode,
    cols: usize,
    rows: usize,
) -> io::Result<()> {
    let mut grid = Grid::new(cols, rows);
    match screen {
        ResultsScreen::Race(view) => draw_race_results(&mut grid, cols, rows, view, profile),
        ResultsScreen::Qualifying(view) => {
            draw_qualifying_results(&mut grid, cols, rows, view, profile);
        }
    }
    let mut ansi = String::new();
    grid.render(colour, &mut ansi);
    let mut out = io::stdout().lock();
    out.write_all(b"\x1b[0m\x1b[2J")?;
    out.write_all(ansi.as_bytes())?;
    out.flush()
}

/// Draws a results or classification screen in the whole terminal (after the
/// 3D view image has been removed, if one was showing) and waits for a key.
/// A terminal resize redraws the screen at its new size; Ctrl-C always quits.
fn show_results(
    screen: &ResultsScreen<'_>,
    profile: Option<&HeaderProfile<'_>>,
) -> Result<ScreenExit, String> {
    let colour = ColourMode::detect();
    let (mut cols, mut rows) = results_terminal_size();
    draw_results_frame(screen, profile, colour, cols, rows)
        .map_err(|err| format!("terminal error: {err}"))?;
    gamepad::drop_buttons();
    loop {
        let input = gamepad::next_event(None).map_err(|err| format!("terminal error: {err}"))?;
        let event = match input {
            Some(MenuEvent::Terminal(event)) => event,
            Some(MenuEvent::Pad(MenuButton::Confirm)) => return Ok(ScreenExit::Next),
            Some(MenuEvent::Pad(MenuButton::Back)) => return Ok(ScreenExit::QuitToMenu),
            Some(MenuEvent::Pad(_) | MenuEvent::PadGone) => {
                draw_results_frame(screen, profile, colour, cols, rows)
                    .map_err(|err| format!("terminal error: {err}"))?;
                continue;
            }
            None => continue,
        };
        match event {
            Event::Resize(new_cols, new_rows) => {
                if new_cols > 0 && new_rows > 0 {
                    cols = usize::from(new_cols);
                    rows = usize::from(new_rows);
                    draw_results_frame(screen, profile, colour, cols, rows)
                        .map_err(|err| format!("terminal error: {err}"))?;
                }
            }
            Event::Key(key) if key.kind == KeyEventKind::Press => {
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
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        QualifyingView, RaceResultsView, ResultsMode, ResultsScreen, draw_qualifying_results,
        draw_race_results, footer_hints, format_race_time, results_profile,
    };
    use crate::paddock::HeaderProfile;
    use crate::session_ui::load_track;
    use crate::textmode::{ColourMode, Grid};
    use engine::RACE_CAR_COUNT;
    use engine::car::{Compound, WeatherPreset};
    use engine::input::{ActionState, Preset, SteeringCalibration};
    use engine::log::TrackId;
    use engine::profile::Settings;
    use engine::qualifying::{QualifyingEntry, QualifyingResult};
    use engine::race::{AiDifficulty, RaceConfig, RaceDistance, RaceSession, RaceSnapshot};
    use engine::roster::{TEAMS, ai_field};

    fn plain(ansi: &str) -> String {
        let mut out = String::new();
        let mut chars = ansi.chars();
        while let Some(ch) = chars.next() {
            if ch == '\x1b' {
                if chars.next() == Some('[') {
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
            } else {
                out.push(ch);
            }
        }
        out
    }

    fn screen_lines(ansi: &str, cols: usize, rows: usize) -> Vec<String> {
        let text = plain(ansi);
        let chars: Vec<char> = text.chars().collect();
        assert_eq!(
            chars.len(),
            cols * rows,
            "the grid must render every cell: {} chars for {cols}x{rows}",
            chars.len()
        );
        chars
            .chunks(cols)
            .map(|chunk| chunk.iter().collect::<String>().trim_end().to_string())
            .collect()
    }

    fn row_text(line: &str) -> &str {
        line.trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, '│' | '┃' | '║'))
    }

    fn qualifying_config(weather: WeatherPreset) -> RaceConfig {
        RaceConfig {
            preset: Preset::Beginner,
            weather,
            distance: RaceDistance::Short,
            difficulty: AiDifficulty::Pro,
            team: 0,
            ..RaceConfig::default()
        }
    }

    fn finished_race(track: &engine::track::TrackGeometry, weather: WeatherPreset) -> RaceSnapshot {
        let mut config = RaceConfig {
            grid_slot: 1,
            weather,
            ..RaceConfig::default()
        };
        if weather != WeatherPreset::Dry {
            config.compound = Compound::Medium;
        }
        let mut race = RaceSession::new(track.clone(), config);
        race.start_on_final_lap();
        for _ in 0..12_000 {
            let snapshot = race.snapshot();
            if snapshot.phase.is_finished() {
                return snapshot;
            }
            let actions = if snapshot.phase.is_pre_start() || snapshot.phase.is_lights() {
                ActionState::default()
                    .with(ActionState::BRAKE, true)
                    .with(ActionState::HALF_THROTTLE, true)
            } else {
                ActionState::default().with(ActionState::THROTTLE, true)
            };
            race.tick(actions);
        }
        panic!("diagnostic final-lap race did not finish");
    }

    fn sample_qualifying(invalid_player: bool) -> QualifyingResult {
        let player_time = if invalid_player { None } else { Some(83_456) };
        let player_entry = QualifyingEntry {
            position: 0,
            car: 0,
            is_player: true,
            name: "",
            team: 0,
            team_name: TEAMS[0].name,
            time_ms: player_time,
        };
        let mut entries = Vec::with_capacity(RACE_CAR_COUNT);
        let mut car = 1u8;
        let mut position = if invalid_player { 1u8 } else { 2u8 };
        for (team_index, team) in TEAMS.iter().enumerate() {
            for (seat, name) in team.drivers.iter().enumerate() {
                if team_index == 0 && seat == 0 {
                    continue;
                }
                entries.push(QualifyingEntry {
                    position,
                    car,
                    is_player: false,
                    name,
                    team: team_index as u8,
                    team_name: team.name,
                    time_ms: Some(84_000 + u64::from(position) * 137),
                });
                car += 1;
                position += 1;
            }
        }
        if invalid_player {
            let mut last = player_entry;
            last.position = 20;
            entries.push(last);
        } else {
            let mut pole = player_entry;
            pole.position = 1;
            entries.insert(0, pole);
        }
        let entries: [QualifyingEntry; RACE_CAR_COUNT] =
            entries.try_into().expect("twenty Qualifying entries");
        let mut grid = [0u8; RACE_CAR_COUNT];
        for (slot, entry) in entries.iter().enumerate() {
            grid[slot] = entry.car;
        }
        QualifyingResult {
            entries,
            grid,
            player_time_ms: player_time,
            player_lap_invalid: invalid_player,
            player_flying_lap_ms: Some(83_456),
        }
    }

    fn render_race(
        view: &RaceResultsView<'_>,
        profile: Option<&HeaderProfile<'_>>,
        cols: usize,
        rows: usize,
        colour: ColourMode,
    ) -> (String, Vec<String>) {
        let mut grid = Grid::new(cols, rows);
        draw_race_results(&mut grid, cols, rows, view, profile);
        let mut ansi = String::new();
        grid.render(colour, &mut ansi);
        let lines = screen_lines(&ansi, cols, rows);
        (ansi, lines)
    }

    fn render_qualifying(
        view: &QualifyingView<'_>,
        profile: Option<&HeaderProfile<'_>>,
        cols: usize,
        rows: usize,
        colour: ColourMode,
    ) -> (String, Vec<String>) {
        let mut grid = Grid::new(cols, rows);
        draw_qualifying_results(&mut grid, cols, rows, view, profile);
        let mut ansi = String::new();
        grid.render(colour, &mut ansi);
        let lines = screen_lines(&ansi, cols, rows);
        (ansi, lines)
    }

    #[test]
    fn live_two_seat_results_render_two_rows_and_seat_denominator() {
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
                preset: Preset::Beginner,
                calibration: SteeringCalibration::X,
                compound: Compound::Medium,
            },
        ];
        let config = RaceConfig {
            weather: WeatherPreset::Dry,
            ..RaceConfig::default()
        };
        let mut race = RaceSession::new_live(track.clone(), config, &seats);
        race.start_on_final_lap();
        race.skip_start_sequence();
        let line = track.length_m() - 20.0;
        race.place_human(0, line, 0.0, 0.0, 30.0, 4);
        race.place_human(1, line - 60.0, 0.0, 0.0, 30.0, 4);
        let throttle = ActionState::default().with(ActionState::THROTTLE, true);
        for _ in 0..20_000 {
            if race.snapshot().phase.is_finished() {
                break;
            }
            race.tick_many(&[throttle, throttle]);
        }
        let snapshot = race.snapshot();
        assert!(
            snapshot.phase.is_finished(),
            "the two-seat live race finished"
        );
        assert_eq!(snapshot.cars.len(), 2);
        let settings = Settings::default();
        let profile = results_profile(&settings, "Yash", 0);
        let view = RaceResultsView {
            snapshot: &snapshot,
            track: &track,
            player_name: "Yash",
            mode: ResultsMode::QuickRace,
            next_action: "Press Enter to return to the main menu.",
        };
        let (ansi, lines) = render_race(&view, Some(&profile), 120, 24, ColourMode::TrueColor);
        let text = plain(&ansi);
        assert!(
            text.contains("Position: P1 of 2"),
            "denominator is 2 seats:\n{text}"
        );
        assert!(text.contains("Yash"), "player name appears:\n{text}");
        assert!(
            text.contains("Helios Racing"),
            "second seat team appears:\n{text}"
        );
        let table_rows: Vec<&String> = lines[3..23]
            .iter()
            .filter(|line| line.contains("Asterion Motorsport") || line.contains("Helios Racing"))
            .collect();
        assert_eq!(
            table_rows.len(),
            2,
            "only two result rows for two seats:\n{text}"
        );
        let rows = super::race_rows(&snapshot, "Yash");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].position, 1);
        assert_eq!(rows[1].position, 2);
    }

    #[test]
    fn wide_race_results_show_shared_shell_full_table_summary_and_highlight() {
        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let snapshot = finished_race(&track, WeatherPreset::Dry);
        assert_eq!(snapshot.total_laps, 3);
        let fastest_lap_ms = snapshot
            .fastest_lap_ms
            .expect("a finished race has a fastest lap");
        let settings = Settings::default();
        let profile = results_profile(&settings, "Yash", 0);
        let view = RaceResultsView {
            snapshot: &snapshot,
            track: &track,
            player_name: "Yash",
            mode: ResultsMode::QuickRace,
            next_action: "Press Enter to return to the main menu.",
        };
        let (ansi, lines) = render_race(&view, Some(&profile), 120, 24, ColourMode::TrueColor);
        assert_eq!(lines.len(), 24);
        let text = plain(&ansi);

        // Shared Paddock shell: wordmark chip, tagline, driver, team swatch and
        // sound status in the header; next action and exit keys in the footer.
        let header = &lines[0];
        for needle in [
            "130R",
            "Terminal Formula Racing",
            "Player profile: Yash",
            "■ Asterion Motorsport",
            "Sound: On",
        ] {
            assert!(
                header.contains(needle),
                "wide results header missing {needle:?}: {header}"
            );
        }
        assert!(
            lines[1].contains("Quick Race · Results · Monza"),
            "mode, screen and circuit in the panel title: {}",
            lines[1]
        );
        for needle in [
            "Press Enter to return to the main menu.",
            "Esc/Q menu",
            "Ctrl-C quit",
        ] {
            assert!(
                lines[23].contains(needle),
                "footer hints missing {needle:?}: {}",
                lines[23]
            );
        }

        // Table and summary card side by side, with every column and both
        // context and summary sections.
        assert!(
            lines[1].contains("╭─ Quick Race · Results · Monza"),
            "bordered table panel title missing: {}",
            lines[1]
        );
        assert!(
            text.contains("RACE SUMMARY"),
            "wide layout puts the summary card beside the table"
        );
        for needle in [
            "Circuit: Monza",
            "Race distance: Short (3 laps)",
            "AI difficulty: Pro",
            "Weather preset: Dry",
            "PODIUM",
            "YOUR RACE",
            "FASTEST LAP",
            "POS",
            "DRIVER",
            "TEAM",
            "TIME / GAP",
            "BEST LAP",
            "TYRE",
            "STOPS",
            "PEN",
            "Position: P1 of 20",
            "Gap: +0.000 s",
            "Tyre: Medium · 0 stops",
            "Penalty: None",
            "Best lap: ",
        ] {
            assert!(
                text.contains(needle),
                "wide race results missing {needle:?}:\n{text}"
            );
        }
        assert!(
            text.contains(&format_race_time(fastest_lap_ms)),
            "fastest lap time is shown: {text}"
        );
        // Podium lines: `N. <driver>` for the top three in classification order.
        for rank in 0..3 {
            let car = &snapshot.cars[usize::from(snapshot.order[rank])];
            let name = if car.is_player {
                "Yash"
            } else {
                car.name.as_ref()
            };
            let podium_line = format!("{}. {name}", rank + 1);
            assert!(
                lines.iter().any(|line| line.contains(&podium_line)),
                "podium formatting missing {podium_line:?}:\n{text}"
            );
        }
        let fastest_car =
            &snapshot.cars[usize::from(snapshot.fastest_lap_car.expect("fastest car"))];
        let fastest_name = if fastest_car.is_player {
            "Yash"
        } else {
            fastest_car.name.as_ref()
        };
        let fastest_line = format!("■ {fastest_name} {}", format_race_time(fastest_lap_ms));
        assert!(
            lines.iter().any(|line| line.contains(&fastest_line)),
            "fastest-lap formatting missing {fastest_line:?}:\n{text}"
        );

        // All 20 drivers and their teams appear on the 20 table rows, with the
        // winner's total time in m:ss.mmm format.
        let ai = ai_field(0);
        let table_rows = &lines[3..23];
        assert_eq!(table_rows.len(), 20);
        let expected_names: Vec<&str> = std::iter::once("Yash")
            .chain(ai.iter().map(|driver| driver.name))
            .collect();
        for (rank, line) in table_rows.iter().enumerate() {
            assert!(
                line.contains(&format!("{}", rank + 1)),
                "row {} carries its position: {line}",
                rank + 1
            );
            let matching: Vec<&&str> = expected_names
                .iter()
                .filter(|name| line.contains(**name))
                .collect();
            assert!(
                !matching.is_empty(),
                "row {} names its driver: {line}",
                rank + 1
            );
            let team_ok = TEAMS.iter().any(|team| line.contains(team.name));
            assert!(team_ok, "row {} names its team: {line}", rank + 1);
        }
        let winner = &snapshot.cars[usize::from(snapshot.order[0])];
        let winner_time = format_race_time(winner.final_time_ms.expect("winner finish time"));
        assert!(
            table_rows[0].contains(&winner_time),
            "winner row shows total time {winner_time}: {}",
            table_rows[0]
        );
        assert!(
            table_rows.iter().any(|line| line.contains("+1 lap")
                || line.contains("+2 laps")
                || line.contains("+0.")),
            "gaps or lap gaps appear on the classification"
        );

        // The player's row carries the `>` marker and the red highlight.
        let player_row = table_rows
            .iter()
            .find(|line| row_text(line).starts_with('>'))
            .expect("player row carries the > marker");
        assert!(
            row_text(player_row).starts_with("> 1 ") && player_row.contains("Yash"),
            "the winning player row is highlighted in bold white on red: {player_row}"
        );
        assert!(
            ansi.contains("\x1b[48;2;190;28;36m"),
            "24-bit red highlight background missing"
        );
        assert!(
            ansi.contains("\x1b[38;2;255;255;255m"),
            "24-bit white highlight text missing"
        );
    }

    #[test]
    fn narrow_race_results_fit_twenty_rows_and_compact_summary_at_80x24() {
        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let snapshot = finished_race(&track, WeatherPreset::Dry);
        let settings = Settings::default();
        let profile = results_profile(&settings, "Yash", 0);
        let view = RaceResultsView {
            snapshot: &snapshot,
            track: &track,
            player_name: "Yash",
            mode: ResultsMode::QuickRace,
            next_action: "Press Enter to return to the main menu.",
        };
        let (ansi, lines) = render_race(&view, Some(&profile), 80, 24, ColourMode::Ansi256);
        assert_eq!(lines.len(), 24, "80x24 screen must stay 24 rows");
        assert!(
            lines.iter().all(|line| line.chars().count() <= 80),
            "80x24 lines must fit 80 columns"
        );
        let text = plain(&ansi);
        let header = &lines[0];
        for needle in [
            "Terminal Formula Racing",
            "Yash",
            "■ Asterion Motorsport",
            "Sound: On",
        ] {
            assert!(
                header.contains(needle),
                "narrow header missing {needle:?}: {header}"
            );
        }
        assert!(
            lines[1].contains("Quick Race · Results · Monza"),
            "narrow panel title carries mode, screen and circuit: {}",
            lines[1]
        );
        for needle in [
            "Race distance:",
            "Short (3 laps)",
            "AI difficulty:",
            "Weather: Dry",
        ] {
            assert!(
                text.contains(needle),
                "narrow compact summary carries the context ({needle:?}):\n{text}"
            );
        }
        assert!(
            !text.contains("RACE SUMMARY"),
            "narrow layout does not use the wide side card"
        );
        for needle in [
            "SUMMARY",
            "PODIUM",
            "YOUR RACE",
            "TYRE · STOPS",
            "FASTEST LAP",
            "Position: P1",
            "Gap: +0.000 s",
            "Tyre: Medium",
            "Stops: 0",
            "Best lap: ",
        ] {
            assert!(
                text.contains(needle),
                "narrow compact summary missing {needle:?}:\n{text}"
            );
        }
        // All 20 classification rows stay visible between the title border and
        // the footer, each with position, driver, team and time/gap.
        let ai = ai_field(0);
        let names: Vec<&str> = std::iter::once("Yash")
            .chain(ai.iter().map(|driver| driver.name))
            .collect();
        for (index, line) in lines[3..23].iter().enumerate() {
            let rank = index + 1;
            assert!(
                line.contains(&format!("{rank}")),
                "row {rank} shows its position: {line}"
            );
            assert!(
                names.iter().any(|name| line.contains(*name)),
                "row {rank} shows its driver: {line}"
            );
            assert!(
                TEAMS.iter().any(|team| line.contains(team.name)),
                "row {rank} shows its team: {line}"
            );
        }
        for name in &names {
            assert!(
                lines.iter().any(|line| line.contains(*name)),
                "driver {name} is visible at 80x24"
            );
        }
        for team in &TEAMS {
            assert!(
                lines
                    .iter()
                    .skip(3)
                    .take(20)
                    .any(|line| line.contains(team.name)),
                "team {} is visible on its row at 80x24",
                team.name
            );
        }
        // Player row: red highlight plus `>` marker, also checked in 256 colour.
        let player_row = lines[3..23]
            .iter()
            .find(|line| row_text(line).starts_with('>'))
            .expect("player row carries the > marker at 80 columns");
        assert!(
            row_text(player_row).starts_with("> 1 ")
                && player_row.contains("Yash")
                && player_row.contains("Asterion Motorsport"),
            "narrow player row shows full name and team: {player_row}"
        );
        assert!(
            ansi.contains("\x1b[48;5;160m"),
            "256-colour red highlight background missing"
        );
        assert!(
            !ansi.contains("\x1b[38;2;") && !ansi.contains("\x1b[48;2;"),
            "256-colour fallback must not emit 24-bit escapes"
        );
        for needle in [
            "Press Enter to return to the main menu.",
            "Esc/Q menu",
            "Ctrl-C quit",
        ] {
            assert!(
                lines[23].contains(needle),
                "narrow footer missing {needle:?}: {}",
                lines[23]
            );
        }
    }

    #[test]
    fn qualifying_shows_grid_pole_no_time_invalid_lap_and_next_action() {
        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let config = qualifying_config(WeatherPreset::Dry);
        let settings = Settings::default();
        let profile = results_profile(&settings, "Yash", 0);

        // Clean flying lap: player on pole; Enter starts the race.
        let result = sample_qualifying(false);
        let view = QualifyingView {
            result: &result,
            config: &config,
            track: &track,
            player_name: "Yash",
            mode: ResultsMode::GrandPrix,
            next_action: "Press Enter to start the race.",
        };
        let (ansi, lines) =
            render_qualifying(&view, Some(&profile), 120, 24, ColourMode::TrueColor);
        let text = plain(&ansi);
        assert!(
            lines[1].contains("Grand Prix · Qualifying classification · Monza"),
            "qualifying panel title: {}",
            lines[1]
        );
        for needle in [
            "Circuit: Monza",
            "Race distance: Short (3 laps)",
            "AI difficulty: Pro",
            "Weather preset: Dry",
            "QUALIFYING SUMMARY",
            "POLE SITTER",
            "YOUR GRID",
            "NEXT",
            "GRID",
            "DRIVER",
            "TEAM",
            "TIME",
            "Grid slot: P1 of 20",
            "Time: 1:23.456",
            "Press Enter to start the race.",
        ] {
            assert!(
                text.contains(needle),
                "qualifying classification missing {needle:?}:\n{text}"
            );
        }
        let player_row = lines[3..23]
            .iter()
            .find(|line| row_text(line).starts_with('>'))
            .expect("player qualifying row carries the > marker");
        assert!(
            row_text(player_row).starts_with("> 1 ")
                && player_row.contains("Yash")
                && player_row.contains("1:23.456"),
            "pole row shows the flying lap time: {player_row}"
        );
        assert!(lines[23].contains("Press Enter to start the race."));
        assert_eq!(lines[3..23].len(), 20);

        // Invalidated flying lap: NO TIME on the player's row (P20) and in the
        // summary, with the next action returning to the main menu after the race.
        let invalid = sample_qualifying(true);
        let invalid_view = QualifyingView {
            result: &invalid,
            config: &config,
            track: &track,
            player_name: "Yash",
            mode: ResultsMode::GrandPrix,
            next_action: "Press Enter to return to the main menu.",
        };
        let (ansi_invalid, lines_invalid) = render_qualifying(
            &invalid_view,
            Some(&profile),
            120,
            24,
            ColourMode::TrueColor,
        );
        let text_invalid = plain(&ansi_invalid);
        for needle in [
            "POLE SITTER",
            "Grid slot: P20 of 20",
            "NO TIME",
            "Lap invalidated by Track limits",
            "Press Enter to return to the main menu.",
        ] {
            assert!(
                text_invalid.contains(needle),
                "invalid qualifying summary missing {needle:?}:\n{text_invalid}"
            );
        }
        let last_row = lines_invalid[3..23]
            .iter()
            .find(|line| row_text(line).starts_with('>'))
            .expect("invalid player row carries the > marker");
        assert!(
            row_text(last_row).starts_with(">20 ") && last_row.contains("Yash"),
            "invalidated lap starts the player last: {last_row}"
        );
        assert!(
            last_row.contains("NO TIME"),
            "the invalidated lap shows NO TIME on the player row: {last_row}"
        );
        assert!(
            !last_row.contains("0:") && !last_row.contains("1:"),
            "no counted time appears on the invalid player row: {last_row}"
        );
        assert!(lines_invalid[23].contains("Press Enter to return to the main menu."));
        assert!(
            !lines_invalid[23].contains("Press Enter to start the race."),
            "post-race footer differs from the pre-race footer"
        );
        // Pole sitter is the first classified car with a swatch and team.
        assert!(
            text_invalid.contains("M. Quintero"),
            "pole sitter is named: {text_invalid}"
        );

        // Narrow 80x24 qualifying classification: all 20 rows plus compact rail.
        let (ansi_narrow, lines_narrow) =
            render_qualifying(&invalid_view, Some(&profile), 80, 24, ColourMode::Ansi256);
        let text_narrow = plain(&ansi_narrow);
        assert_eq!(lines_narrow.len(), 24);
        assert!(lines_narrow.iter().all(|line| line.chars().count() <= 80));
        assert!(
            lines_narrow[1].contains("Grand Prix · Qualifying classification · Monza")
                || text_narrow.contains("Grand Prix · Qualifying classification · Monza"),
            "narrow qualifying title: {}",
            lines_narrow[1]
        );
        for needle in [
            "GRID",
            "DRIVER",
            "TEAM",
            "TIME",
            "SUMMARY",
            "Circuit: Monza",
            "Race distance: Short",
            "(3 laps)",
            "AI difficulty: Pro",
            "Weather preset: Dry",
            "POLE",
            "YOUR GRID",
            "NEXT",
            "Grid slot: P20 of 20",
            "Time: NO TIME",
            "Lap invalidated",
            "Press Enter to return",
            "main menu.",
        ] {
            assert!(
                text_narrow.contains(needle),
                "narrow qualifying classification missing {needle:?}:\n{text_narrow}"
            );
        }
        let narrow_player = lines_narrow[3..23]
            .iter()
            .find(|line| row_text(line).starts_with('>'))
            .expect("narrow invalid player row carries the > marker");
        assert!(narrow_player.contains("Yash") && narrow_player.contains("NO TIME"));
        for line in &lines_narrow[3..23] {
            assert!(
                ai_field(0).iter().any(|driver| line.contains(driver.name))
                    || line.contains("Yash"),
                "narrow qualifying row names its driver: {line}"
            );
        }
        for rank in 1..=20u8 {
            assert!(
                lines_narrow[3..23]
                    .iter()
                    .any(|line| row_text(line).starts_with(&format!("{rank} "))
                        || row_text(line).starts_with(&format!(">{rank} "))
                        || row_text(line).starts_with(&format!("{rank}   "))),
                "narrow qualifying shows grid slot {rank}"
            );
        }
    }

    #[test]
    fn career_results_show_round_context_and_points_for_position() {
        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let snapshot = finished_race(&track, WeatherPreset::LightRain);
        let settings = Settings::default();
        let profile = results_profile(&settings, "Yash", 0);
        let view = RaceResultsView {
            snapshot: &snapshot,
            track: &track,
            player_name: "Yash",
            mode: ResultsMode::Career { round: 2 },
            next_action: "Press Enter for the standings.",
        };
        let (ansi, lines) = render_race(&view, Some(&profile), 120, 24, ColourMode::TrueColor);
        let text = plain(&ansi);
        assert!(
            lines[1].contains("Career Round 3/5 · Results · Monza"),
            "Career round context in title: {}",
            lines[1]
        );
        for needle in [
            "Weather preset: Light rain",
            "Points: +25 pts",
            "Position: P1 of 20",
            "Press Enter for the standings.",
        ] {
            assert!(
                text.contains(needle),
                "Career race results missing {needle:?}:\n{text}"
            );
        }

        // Put the player 11th: no points, +0 pts in the summary and compact rail.
        let mut eleventh = snapshot.clone();
        let player_slot = eleventh
            .order
            .iter()
            .position(|&car| car == 0)
            .expect("player is classified");
        let displaced = eleventh.order[10];
        eleventh.order[10] = 0;
        eleventh.order[player_slot] = displaced;
        let eleventh_view = RaceResultsView {
            snapshot: &eleventh,
            track: &track,
            player_name: "Yash",
            mode: ResultsMode::Career { round: 2 },
            next_action: "Press Enter for the standings.",
        };
        let (ansi_eleventh, _) = render_race(
            &eleventh_view,
            Some(&profile),
            120,
            24,
            ColourMode::TrueColor,
        );
        let text_eleventh = plain(&ansi_eleventh);
        assert!(
            text_eleventh.contains("Position: P11 of 20")
                && text_eleventh.contains("Points: +0 pts"),
            "11th place scores no points in the Career summary:\n{text_eleventh}"
        );
        let (ansi_narrow, lines_narrow) =
            render_race(&eleventh_view, Some(&profile), 80, 24, ColourMode::Ansi256);
        let text_narrow = plain(&ansi_narrow);
        assert!(
            lines_narrow[1].contains("Career Round 3/5 · Results · Monza"),
            "Career title fits the narrow panel: {}",
            lines_narrow[1]
        );
        for needle in ["Position: P11", "Points: +0 pts", "Light rain"] {
            assert!(
                text_narrow.contains(needle),
                "narrow Career results missing {needle:?}:\n{text_narrow}"
            );
        }
        let fastest = snapshot.fastest_lap_ms.expect("fastest lap");
        for needle in ["FASTEST LAP", "Penalty: None", &format_race_time(fastest)] {
            assert!(
                text_narrow.contains(needle),
                "narrow Career summary must not cut off {needle:?}:\n{text_narrow}"
            );
        }
    }

    #[test]
    fn long_player_and_team_names_are_not_truncated_in_either_layout() {
        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let snapshot = finished_race(&track, WeatherPreset::Dry);
        let settings = Settings::default();
        let player_name = "Alexandrina Vega";
        assert_eq!(player_name.chars().count(), 16);
        let profile = results_profile(&settings, player_name, 0);
        let view = RaceResultsView {
            snapshot: &snapshot,
            track: &track,
            player_name,
            mode: ResultsMode::QuickRace,
            next_action: "Press Enter to return to the main menu.",
        };
        for (cols, rows) in [(120usize, 24usize), (80, 24)] {
            let (ansi, lines) =
                render_race(&view, Some(&profile), cols, rows, ColourMode::TrueColor);
            let text = plain(&ansi);
            assert!(
                lines.iter().all(|line| line.chars().count() <= cols),
                "{cols}-column layout must not overflow"
            );
            let header = &lines[0];
            assert!(
                header.contains(player_name) && header.contains("Asterion Motorsport"),
                "header keeps the full 16-character name and 19-character team at {cols} columns: {header}"
            );
            let player_row = lines[3..23]
                .iter()
                .find(|line| row_text(line).starts_with('>'))
                .expect("player row carries the > marker");
            assert!(
                player_row.contains(player_name) && player_row.contains("Asterion Motorsport"),
                "player row keeps the full name and team at {cols} columns: {player_row}"
            );
            assert!(
                text.contains("J. Halvorsen") && text.contains("Verdant Competition"),
                "longest AI driver and team names stay whole at {cols} columns"
            );
        }
    }

    #[test]
    fn results_keep_penalties_best_lap_fallback_and_lap_gaps_and_render_in_256_colours() {
        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let base = finished_race(&track, WeatherPreset::Dry);
        let mut snapshot = base;
        let player_index = snapshot
            .order
            .iter()
            .position(|&car| car == 0)
            .expect("player is classified");
        let player_car_index = usize::from(snapshot.order[player_index]);
        let finish = snapshot.cars[player_car_index]
            .finish_time_ms
            .expect("player finished");
        snapshot.cars[player_car_index].penalty_ms = 5_000;
        snapshot.cars[player_car_index].final_time_ms = Some(finish + 5_000);
        snapshot.cars[player_car_index].best_lap_ms = None;
        let ai_car = usize::from(snapshot.order[1]);
        let ai_name = snapshot.cars[ai_car].name.to_string();
        snapshot.cars[ai_car].best_lap_ms = None;
        snapshot.cars[ai_car].laps_completed = snapshot.total_laps.saturating_sub(2);
        snapshot.cars[ai_car].final_time_ms = None;
        let settings = Settings::default();
        let profile = results_profile(&settings, "Yash", 0);
        let view = RaceResultsView {
            snapshot: &snapshot,
            track: &track,
            player_name: "Yash",
            mode: ResultsMode::QuickRace,
            next_action: "Press Enter to return to the main menu.",
        };
        for (cols, rows) in [(120usize, 24usize), (80, 24)] {
            let (true_ansi, lines) =
                render_race(&view, Some(&profile), cols, rows, ColourMode::TrueColor);
            let (ansi_256, _) = render_race(&view, Some(&profile), cols, rows, ColourMode::Ansi256);
            assert_eq!(
                plain(&true_ansi),
                plain(&ansi_256),
                "24-bit and 256-colour renders must show identical text at {cols} columns"
            );
            assert!(
                !ansi_256.contains("\x1b[38;2;") && !ansi_256.contains("\x1b[48;2;"),
                "256-colour results must not emit 24-bit escapes"
            );
            assert!(ansi_256.contains("\x1b[48;5;160m"));
            let text = plain(&true_ansi);
            let unfinished_row = lines
                .iter()
                .find(|line| line.contains(ai_name.as_str()))
                .expect("unfinished AI car row");
            assert!(
                unfinished_row.contains("+2 laps"),
                "unfinished car shows a lap gap at {cols} columns: {unfinished_row}"
            );
            if cols == 120 {
                assert!(
                    unfinished_row.contains("-:--.---"),
                    "wide table shows the -:--.--- best-lap fallback: {unfinished_row}"
                );
            }
            assert!(
                text.contains("-:--.---"),
                "the -:--.--- best-lap fallback is visible somewhere at {cols} columns"
            );
            let player_row = lines[3..23]
                .iter()
                .find(|line| row_text(line).starts_with('>'))
                .expect("player row carries the > marker");
            assert!(
                player_row.contains("+5s"),
                "player penalty +5s stays in the PEN column at {cols} columns: {player_row}"
            );
            assert!(
                text.contains("Penalty: +5s"),
                "summary shows the player penalty at {cols} columns"
            );
        }
    }

    #[test]
    fn wide_qualifying_and_race_thresholds_switch_layouts_and_wet_career_card_fits() {
        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let settings = Settings::default();
        let profile = results_profile(&settings, "Yash", 0);

        // 108 columns meets the Paddock wide threshold: table and card sit side
        // by side with every column.
        let dry = finished_race(&track, WeatherPreset::Dry);
        let dry_view = RaceResultsView {
            snapshot: &dry,
            track: &track,
            player_name: "Yash",
            mode: ResultsMode::QuickRace,
            next_action: "Press Enter to return to the main menu.",
        };
        let (ansi_108, wide) =
            render_race(&dry_view, Some(&profile), 108, 24, ColourMode::TrueColor);
        let wide_text = plain(&ansi_108);
        assert!(
            wide_text.contains("RACE SUMMARY"),
            "108 columns uses the wide side-by-side layout:\n{wide_text}"
        );
        assert!(
            wide[1].contains("Quick Race · Results · Monza"),
            "wide title: {}",
            wide[1]
        );
        for needle in ["POS", "DRIVER", "TEAM", "TIME / GAP", "PEN"] {
            assert!(
                wide_text.contains(needle),
                "108-column table keeps column {needle:?}:\n{wide_text}"
            );
        }
        for needle in [
            "Tyre: Medium · 0 stops",
            "Best lap: 0:01.840",
            "Penalty: None",
            "FASTEST LAP",
        ] {
            assert!(
                wide_text.contains(needle),
                "108-column summary card keeps {needle:?}:\n{wide_text}"
            );
        }
        assert_eq!(wide[3..23].len(), 20);

        // Light rain (Intermediate tyres) Career results at 120x24: the
        // narrowest wide card still shows every summary line and the fastest lap.
        let wet = finished_race(&track, WeatherPreset::LightRain);
        let view = RaceResultsView {
            snapshot: &wet,
            track: &track,
            player_name: "Yash",
            mode: ResultsMode::Career { round: 4 },
            next_action: "Press Enter for the standings.",
        };
        let (ansi_wet, wet_lines) =
            render_race(&view, Some(&profile), 120, 24, ColourMode::TrueColor);
        let wet_text = plain(&ansi_wet);
        assert!(
            wet_lines[1].contains("Career Round 5/5 · Results · Monza"),
            "Career title: {}",
            wet_lines[1]
        );
        for needle in [
            "Weather preset: Light rain",
            "Tyre: Intermediate · 0 stops",
            "Best lap:",
            "Points: +25 pts",
            "FASTEST LAP",
            "Press Enter for the standings.",
        ] {
            assert!(
                wet_text.contains(needle),
                "wet Career summary missing {needle:?}:\n{wet_text}"
            );
        }
        let fastest = wet.fastest_lap_ms.expect("fastest lap");
        assert!(
            wet_text.contains(&format_race_time(fastest)),
            "fastest lap time stays visible in the wet card:\n{wet_text}"
        );
        let (_, short) = render_race(&view, Some(&profile), 80, 20, ColourMode::TrueColor);
        assert!(
            short.iter().all(|line| line.chars().count() <= 80),
            "short terminals still render within the grid"
        );
        assert!(
            !short.join("\n").contains("RACE SUMMARY"),
            "below the wide threshold uses the compact layout"
        );
        let (ansi_narrow_wet, narrow_wet) =
            render_race(&view, Some(&profile), 80, 24, ColourMode::Ansi256);
        let narrow_wet_text = plain(&ansi_narrow_wet);
        for needle in [
            "Weather: Light rain",
            "Tyre: Intermediate",
            "Points: +25 pts",
            "FASTEST LAP",
            &format_race_time(fastest),
            "Press Enter for the standings.",
        ] {
            assert!(
                narrow_wet_text.contains(needle),
                "narrow wet Career summary missing {needle:?}:\n{narrow_wet_text}"
            );
        }
        assert_eq!(narrow_wet[3..23].len(), 20);
        let (ansi_min, min_wide) =
            render_race(&view, Some(&profile), 108, 22, ColourMode::TrueColor);
        let min_wide_text = plain(&ansi_min);
        assert_eq!(min_wide.len(), 22);
        for needle in [
            "RACE SUMMARY",
            "Circuit: Monza",
            "Race distance: Short (3 laps)",
            "AI difficulty: Pro",
            "Weather preset: Light rain",
            "PODIUM",
            "YOUR RACE",
            "Position: P1 of 20",
            "Points: +25 pts",
            "Tyre: Intermediate · 0 stops",
            "Penalty: None",
            "FASTEST LAP",
            &format_race_time(fastest),
            "Press Enter for the standings.",
        ] {
            assert!(
                min_wide_text.contains(needle),
                "108x22 wet Career wide layout missing {needle:?}:\n{min_wide_text}"
            );
        }
        for needle in ["POS", "DRIVER", "TEAM", "TIME / GAP", "PEN"] {
            assert!(
                min_wide_text.contains(needle),
                "108x22 table missing {needle:?}:\n{min_wide_text}"
            );
        }

        // Qualifying at 80 columns uses the compact layout and keeps all rows.
        let config = qualifying_config(WeatherPreset::Dry);
        let result = sample_qualifying(false);
        let qview = QualifyingView {
            result: &result,
            config: &config,
            track: &track,
            player_name: "Yash",
            mode: ResultsMode::Career { round: 0 },
            next_action: "Press Enter to start the race.",
        };
        let (_, qlines) = render_qualifying(&qview, Some(&profile), 80, 24, ColourMode::TrueColor);
        let qtext = qlines.join("\n");
        assert!(
            qlines[1].contains("Career Round 1/5 · Qualifying classification · Monza"),
            "Career qualifying title fits: {}",
            qlines[1]
        );
        assert!(qtext.contains("POLE") && qtext.contains("YOUR GRID"));
        assert!(qtext.contains("Press Enter to start the race."));
        assert!(!qtext.contains("QUALIFYING SUMMARY"));
    }

    #[test]
    fn footer_hints_include_next_action_and_exit_keys() {
        let hints = footer_hints("Press Enter for the Qualifying classification.");
        assert!(hints.contains("Press Enter for the Qualifying classification."));
        assert!(hints.contains("Esc/Q menu"));
        assert!(hints.contains("Ctrl-C quit"));
        assert!(hints.chars().count() <= 78, "narrow footer fits 80 columns");
        let _ = ResultsScreen::Race;
    }

    #[test]
    fn live_multiplayer_results_show_dnf_hide_ai_difficulty_and_have_no_points() {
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
                preset: Preset::Beginner,
                calibration: SteeringCalibration::X,
                compound: Compound::Medium,
            },
        ];
        let mut race = RaceSession::new_live(track.clone(), RaceConfig::default(), &seats);
        race.start_on_final_lap();
        race.skip_start_sequence();
        let line = track.length_m() - 20.0;
        race.place_human(0, line, 0.0, 0.0, 30.0, 4);
        assert!(race.withdraw(1), "seat 1 withdraws as DNF");
        let throttle = ActionState::default().with(ActionState::THROTTLE, true);
        for _ in 0..20_000 {
            if race.snapshot().phase.is_finished() {
                break;
            }
            race.tick_many(&[throttle, throttle]);
        }
        let snapshot = race.snapshot_for(0);
        assert!(snapshot.phase.is_finished(), "the live race finished");
        assert!(snapshot.cars[1].dnf, "withdrawn seat is DNF");
        let settings = Settings::default();
        let profile = results_profile(&settings, "Yash", 0);
        let view = RaceResultsView {
            snapshot: &snapshot,
            track: &track,
            player_name: "Yash",
            mode: ResultsMode::Multiplayer,
            next_action: "Press Enter to return to the main menu.",
        };
        let (ansi, _) = render_race(&view, Some(&profile), 120, 24, ColourMode::TrueColor);
        let text = plain(&ansi);
        assert!(
            text.contains("Multiplayer · Results · Monza"),
            "live mode title:\n{text}"
        );
        assert!(text.contains("DNF"), "DNF car shown:\n{text}");
        assert!(
            !text.contains("AI difficulty"),
            "live results hide the AI difficulty line:\n{text}"
        );
        assert!(
            !text.contains("Points:"),
            "live results have no Career points:\n{text}"
        );
        assert!(
            text.contains("Position: P1 of 2"),
            "two-seat denominator:\n{text}"
        );
        let (_, narrow_lines) = render_race(&view, Some(&profile), 80, 24, ColourMode::TrueColor);
        let narrow = narrow_lines.join("\n");
        assert!(
            narrow.contains("Multiplayer · Results · Monza") && narrow.contains("DNF"),
            "narrow live results show the title and DNF:\n{narrow}"
        );
        assert!(
            !narrow.contains("AI difficulty") && !narrow.contains("Points:"),
            "narrow live results hide AI difficulty and points:\n{narrow}"
        );
    }
}
