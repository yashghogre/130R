//! 3D view session: wgpu offscreen renderer, Kitty graphics presenter, 60 Hz
//! deadline pacing, adaptive resolution and the terminal-text HUD in the rows
//! around the image. The simulation is the same fixed 500 Hz session as
//! Textmode; cameras, wheels spin, aero flaps and HUD state never feed back.

use std::env;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal;
use engine::AeroMode;
use engine::car::WeatherPreset;
use engine::input::{Action, ActionState, Bindings};
use engine::log::{InputLog, TrackId};
use engine::profile::{ResolutionTier, Settings};
use engine::qualifying::{
    QualifyingPhase, QualifyingResult, QualifyingSession, QualifyingSnapshot,
};
use engine::race::{RaceConfig, RacePhase, RaceSession, RaceSnapshot};
use engine::session::{
    PitPhase, Session, SessionConfig, SessionSnapshot, interpolate_ghost_pose, interpolate_pose,
};
use engine::sim::TickAccumulator;
use engine::teams::team_name;
use engine::track::TrackGeometry;

use crate::audio_out::AudioSession;
use crate::caps::Capability;
use crate::gamepad;
use crate::keyboard::{HeldKeys, HoldLatch, HoldMode};
use crate::kitty::{self, FrameSize, Medium};
use crate::presenter::{self, Presenter, PresenterConfig};
use crate::race_source::RaceSource;
use crate::race_ui;
use crate::render::camera::{CameraPose, CameraRig, CarPose};
use crate::render::car::{
    CarMesh, CarVisual, INSTANCES_PER_CAR, WHEEL_RADIUS_M, ghost_palette, push_car_instances,
    team_palette,
};
use crate::render::math::{Mat4, Vec3};
use crate::render::mesh::START_LAMP_COUNT;
use crate::render::minimap::{Marker, MarkerRole, MarkerSet, Minimap};
use crate::render::scenery::{
    bank_rise, build_racing_line, build_scenery, car_ground_pose, elevation_at,
};
use crate::render::{FrameParams, Instance, PitHighlight, Renderer, weather_look};
use crate::session_ui::{self, PauseState, RecordKeeper, SessionOutcome, View};
use crate::textmode::{INK_ACCENT, INK_DIM};
use crate::tier::{self, AdaptiveResolution};

/// HUD text rows reserved above the image.
pub const TOP_ROWS: usize = 5;
/// Status and hint rows reserved below the image.
pub const BOTTOM_ROWS: usize = 2;
/// Smallest terminal that still fits the HUD and a usable image.
pub const MIN_COLS: usize = 60;
pub const MIN_ROWS: usize = 16;
/// Target frame rate and the absolute frame period it implies.
const TARGET_FPS: u64 = 60;
/// Longest frame delta fed to the simulation accumulator, ms.
const MAX_FRAME_GAP_MS: u64 = 100;
/// A terminal cell is about twice as tall as it is wide, so a 16:9 image
/// needs 32 columns of cells for every 9 rows.
const CELLS_WIDE: usize = 32;
const CELLS_HIGH: usize = 9;
/// Sun direction shared by every Weather preset.
const SUN_DIRECTION: Vec3 = Vec3::new(0.46, 0.72, -0.52);
/// Sleep until this close to the deadline, then spin (macOS sleep overshoots 1-3 ms).
const SPIN_MARGIN: Duration = Duration::from_micros(1500);

/// How the 3D view attempt ended.
pub enum View3dOutcome {
    /// Time Trial session finished normally and produced its canonical input log.
    Finished(SessionOutcome, InputLog),
    /// Quick Race or the Grand Prix race ended or was quit, with the final
    /// race snapshot when the race ended naturally at the player's final-lap
    /// crossing.
    RaceFinished(SessionOutcome, Option<Box<RaceSnapshot>>),
    /// Grand Prix Qualifying ended or was quit, with the final Qualifying
    /// snapshot when the flying lap was completed.
    QualifyingFinished(SessionOutcome, Option<Box<QualifyingSnapshot>>),
    /// Terminal too small, no GPU or no accepted transport: run Textmode.
    FallbackToTextmode,
}

/// What a 3D view run produced.
struct ViewRun {
    outcome: SessionOutcome,
    log: Option<InputLog>,
    race_snapshot: Option<RaceSnapshot>,
    qualifying_snapshot: Option<QualifyingSnapshot>,
}

/// The non-race simulation behind the 3D view: a Time Trial `Session` or a
/// Grand Prix Qualifying session. Race modes get their frames from the shared
/// [`RaceSource`] instead.
#[derive(Debug, Clone, Copy)]
enum ViewMode<'a> {
    Solo {
        track_id: TrackId,
        config: SessionConfig,
    },
    Race {
        config: RaceConfig,
        /// HUD mode label: "Quick Race", "Grand Prix" or "Career".
        title: &'a str,
    },
    Qualifying {
        config: RaceConfig,
        /// HUD mode label: "Grand Prix Qualifying" or "Career Qualifying".
        title: &'a str,
    },
    Live {
        preset: engine::Preset,
        weather: WeatherPreset,
        /// HUD mode label: "Multiplayer".
        title: &'a str,
        /// Viewer's own live seat name.
        player_name: &'a str,
        /// Viewer's own live seat team index.
        team: u8,
    },
}

impl ViewMode<'_> {
    fn preset(self) -> engine::Preset {
        match self {
            ViewMode::Solo { config, .. } => config.preset,
            ViewMode::Race { config, .. } => config.preset,
            ViewMode::Qualifying { config, .. } => config.preset,
            ViewMode::Live { preset, .. } => preset,
        }
    }

    fn weather(self) -> WeatherPreset {
        match self {
            ViewMode::Solo { config, .. } => config.weather,
            ViewMode::Race { config, .. } => config.weather,
            ViewMode::Qualifying { config, .. } => config.weather,
            ViewMode::Live { weather, .. } => weather,
        }
    }
}

/// Viewer details for a live race in the 3D view: own seat name and team,
/// scheme and Weather preset from the live seat config.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LiveRaceInfo<'a> {
    pub mode_title: &'a str,
    pub player_name: &'a str,
    pub team: u8,
    pub preset: engine::Preset,
    pub weather: WeatherPreset,
}

/// The running simulation inside the 3D view loop for non-race modes.
enum Drive {
    Solo(Box<Session>),
    Qualifying(Box<QualifyingSession>),
}

impl Drive {
    fn tick(&mut self, actions: ActionState) {
        match self {
            Drive::Solo(session) => session.tick(actions),
            Drive::Qualifying(qualifying) => qualifying.tick(actions),
        }
    }

    fn set_paused(&mut self, paused: bool) {
        if let Drive::Solo(session) = self {
            session.set_paused(paused);
        }
    }

    fn player_snapshot(&self) -> SessionSnapshot {
        match self {
            Drive::Solo(session) => session.snapshot(),
            Drive::Qualifying(qualifying) => qualifying.snapshot().player,
        }
    }

    fn qualifying_snapshot(&self) -> Option<QualifyingSnapshot> {
        match self {
            Drive::Qualifying(qualifying) => Some(qualifying.snapshot()),
            Drive::Solo(_) => None,
        }
    }
}

/// How the 3D view loop ended.
enum LoopEnd {
    Quit(SessionOutcome),
    RaceFinished(Box<RaceSnapshot>),
    QualifyingFinished(Box<QualifyingSnapshot>),
}

/// Cell rectangle of the image inside the terminal grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub cols: usize,
    pub rows: usize,
    /// Zero-based cell column of the image's top-left corner.
    pub img_col0: usize,
    /// Zero-based cell row of the image's top-left corner.
    pub img_row0: usize,
    pub img_cols: u32,
    pub img_rows: u32,
}

impl Layout {
    /// Largest 16:9 cell rectangle that fits between the HUD rows.
    pub fn compute(cols: usize, rows: usize) -> Option<Self> {
        if cols < MIN_COLS || rows < MIN_ROWS {
            return None;
        }
        let available_rows = rows - TOP_ROWS - BOTTOM_ROWS;
        let img_rows = available_rows.min(cols * CELLS_HIGH / CELLS_WIDE);
        if img_rows < 4 {
            return None;
        }
        let img_cols = (img_rows * CELLS_WIDE / CELLS_HIGH).min(cols);
        Some(Self {
            cols,
            rows,
            img_col0: (cols - img_cols) / 2,
            img_row0: TOP_ROWS + (available_rows - img_rows) / 2,
            img_cols: img_cols as u32,
            img_rows: img_rows as u32,
        })
    }

    pub fn top_rows(&self) -> Vec<usize> {
        (0..TOP_ROWS).collect()
    }

    pub fn bottom_rows(&self) -> Vec<usize> {
        (self.rows - BOTTOM_ROWS..self.rows).collect()
    }
}

struct Pending {
    slot: usize,
    layout: Layout,
    dims: (u32, u32),
    markers: MarkerSet,
}

/// Deletes the terminal image and closes any open synchronized update when
/// the 3D view leaves, however it leaves.
struct ImageGuard;

impl Drop for ImageGuard {
    fn drop(&mut self) {
        let mut out = io::stdout();
        let _ = out.write_all(b"\x1b[?2026l");
        let _ = out.write_all(kitty::DELETE_ALL_IMAGES);
        let _ = out.write_all(kitty::SHOW_CURSOR);
        let _ = out.flush();
    }
}

fn env_u64(name: &str) -> Option<u64> {
    env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
}

/// Presenter configuration: forced medium from `130R_TRANSPORT`, inline zlib
/// for remote/tmux, otherwise local shared memory → temp file → inline zlib.
pub fn presenter_config(capability: &Capability) -> PresenterConfig {
    let tmux = capability.env.tmux;
    if let Some(forced) = env::var("130R_TRANSPORT")
        .ok()
        .and_then(|value| presenter::parse_transport_override(&value))
    {
        return PresenterConfig::forced(forced, tmux);
    }
    if capability.env.remote || tmux {
        PresenterConfig::remote(tmux)
    } else {
        PresenterConfig::local(false)
    }
}

/// Runs the 3D view session. Any setup failure or refused transport becomes
/// `FallbackToTextmode`; terminal I/O errors surface through Textmode.
#[allow(
    clippy::too_many_arguments,
    reason = "a Time Trial 3D run needs the setup choices, terminal capability, settings and record keeper"
)]
pub fn run(
    track: &TrackGeometry,
    track_id: TrackId,
    config: SessionConfig,
    team: u8,
    bindings: &Bindings,
    capability: &Capability,
    settings: &Settings,
    record: &mut Option<RecordKeeper<'_>>,
) -> View3dOutcome {
    let mode = ViewMode::Solo { track_id, config };
    match run_inner(
        track,
        mode,
        team,
        bindings,
        capability,
        settings,
        "",
        record,
        None,
        Instant::now(),
    ) {
        Ok(Some(run)) => View3dOutcome::Finished(
            run.outcome,
            run.log.expect("a Time Trial run produces an input log"),
        ),
        Ok(None) | Err(_) => View3dOutcome::FallbackToTextmode,
    }
}

/// Runs a Quick Race or a Grand Prix/Career race in the 3D view. Falls back
/// to Textmode when the terminal or GPU cannot show the 3D view. The race
/// runs on a local [`RaceSource`] with the existing 500 Hz accumulator and no
/// network pump, exactly like the Textmode race loop.
#[allow(
    clippy::too_many_arguments,
    reason = "a race 3D run needs the track, config, optional Qualifying grid, HUD title, bindings, capability, settings and player name"
)]
pub fn run_race(
    track: &TrackGeometry,
    config: RaceConfig,
    qualifying: Option<&QualifyingResult>,
    mode_title: &str,
    bindings: &Bindings,
    capability: &Capability,
    settings: &Settings,
    player_name: &str,
) -> View3dOutcome {
    let mut race = match qualifying {
        Some(result) => RaceSession::new_from_qualifying(track.clone(), config, result),
        None => RaceSession::new(track.clone(), config),
    };
    race_ui::apply_test_start(&mut race);
    let mut source = RaceSource::local(race);
    let mode = ViewMode::Race {
        config,
        title: mode_title,
    };
    let mut no_record = None;
    match run_inner(
        track,
        mode,
        0,
        bindings,
        capability,
        settings,
        player_name,
        &mut no_record,
        Some(&mut source),
        Instant::now(),
    ) {
        Ok(Some(run)) => View3dOutcome::RaceFinished(run.outcome, run.race_snapshot.map(Box::new)),
        Ok(None) | Err(_) => View3dOutcome::FallbackToTextmode,
    }
}

/// Runs a live multiplayer race in the 3D view. The caller owns the shared
/// [`RaceSource`]; if the 3D view cannot start or fails mid-race this returns
/// `FallbackToTextmode` and the Textmode loop continues the same live race
/// from the source's latest state instead of building a new session.
#[allow(
    clippy::too_many_arguments,
    reason = "a live 3D run needs the track, frame source, clock epoch, viewer details, bindings, capability and settings"
)]
pub(crate) fn run_race_live(
    track: &TrackGeometry,
    source: &mut RaceSource,
    epoch: Instant,
    info: LiveRaceInfo<'_>,
    bindings: &Bindings,
    capability: &Capability,
    settings: &Settings,
) -> View3dOutcome {
    let mode = ViewMode::Live {
        preset: info.preset,
        weather: info.weather,
        title: info.mode_title,
        player_name: info.player_name,
        team: info.team,
    };
    let mut no_record = None;
    match run_inner(
        track,
        mode,
        info.team,
        bindings,
        capability,
        settings,
        info.player_name,
        &mut no_record,
        Some(source),
        epoch,
    ) {
        Ok(Some(run)) => View3dOutcome::RaceFinished(run.outcome, run.race_snapshot.map(Box::new)),
        Ok(None) | Err(_) => View3dOutcome::FallbackToTextmode,
    }
}

/// Runs the Qualifying session of a Grand Prix or Career round in the 3D
/// view. Falls back to Textmode when the terminal or GPU cannot show the 3D
/// view.
#[allow(
    clippy::too_many_arguments,
    reason = "a Qualifying 3D run needs the track, config, HUD title, bindings, capability, settings and player name"
)]
pub fn run_qualifying(
    track: &TrackGeometry,
    config: RaceConfig,
    mode_title: &str,
    bindings: &Bindings,
    capability: &Capability,
    settings: &Settings,
    player_name: &str,
) -> View3dOutcome {
    let team = config.team;
    let mode = ViewMode::Qualifying {
        config,
        title: mode_title,
    };
    let mut no_record = None;
    match run_inner(
        track,
        mode,
        team,
        bindings,
        capability,
        settings,
        player_name,
        &mut no_record,
        None,
        Instant::now(),
    ) {
        Ok(Some(run)) => {
            View3dOutcome::QualifyingFinished(run.outcome, run.qualifying_snapshot.map(Box::new))
        }
        Ok(None) | Err(_) => View3dOutcome::FallbackToTextmode,
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the 3D run needs setup choices, terminal capability, settings, player name and record keeper"
)]
fn run_inner(
    track: &TrackGeometry,
    mode: ViewMode<'_>,
    team: u8,
    bindings: &Bindings,
    capability: &Capability,
    settings: &Settings,
    player_name: &str,
    record: &mut Option<RecordKeeper<'_>>,
    race_source: Option<&mut RaceSource>,
    epoch: Instant,
) -> Result<Option<ViewRun>, String> {
    // A freshly opened terminal window can report a zero size for a few
    // milliseconds; wait briefly for a usable size before giving up.
    let Some(mut layout) = wait_for_layout(Duration::from_millis(600)) else {
        crate::debug_log::log("3D view: terminal too small; falling back to Textmode");
        return Ok(None);
    };
    {
        let mut out = io::stdout().lock();
        let _ = out.write_all(b"\x1b[2J\x1b[H  Preparing the 3D view...\r\n");
        let _ = out.flush();
    }

    crate::debug_log::log("3D view: building scenery mesh");
    let mut world = build_scenery(track);
    // The full racing line is part of the static world only in Beginner.
    if mode.preset().assists().racing_line {
        world.append_transformed(&build_racing_line(track), &Mat4::IDENTITY);
    }
    let car_mesh = CarMesh::build();
    crate::debug_log::log("3D view: scenery built; creating renderer");
    let initial_dims = tier::dims(settings.resolution_tier);
    let Ok(mut renderer) = Renderer::new(initial_dims.0, initial_dims.1, &world, &car_mesh) else {
        crate::debug_log::log("3D view: no GPU renderer; falling back to Textmode");
        return Ok(None);
    };
    let _image_guard = ImageGuard;
    let mut presenter = Presenter::new(presenter_config(capability));

    let keyboard = crate::keyboard::KeyboardEnhancement::enable();
    let hold_mode = HoldMode::from_release_reporting(capability.reports_key_release());
    let result = run_loop(
        track,
        mode,
        team,
        bindings,
        settings,
        player_name,
        hold_mode,
        &car_mesh,
        &mut renderer,
        &mut presenter,
        &mut layout,
        record,
        race_source,
        epoch,
    );
    drop(keyboard);
    result
}

/// Polls the terminal size until it fits the 3D view layout or `timeout` ends.
fn wait_for_layout(timeout: Duration) -> Option<Layout> {
    let deadline = Instant::now() + timeout;
    loop {
        let (cols, rows) = terminal::size().unwrap_or((0, 0));
        if let Some(layout) = Layout::compute(cols as usize, rows as usize) {
            return Some(layout);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the session loop needs the track, mode, team, bindings, view, terminal state and record keeper"
)]
fn run_loop(
    track: &TrackGeometry,
    mode: ViewMode<'_>,
    team: u8,
    bindings: &Bindings,
    settings: &Settings,
    player_name: &str,
    hold_mode: HoldMode,
    car_mesh: &CarMesh,
    renderer: &mut Renderer,
    presenter: &mut Presenter,
    layout: &mut Layout,
    record: &mut Option<RecordKeeper<'_>>,
    mut race_source: Option<&mut RaceSource>,
    epoch: Instant,
) -> Result<Option<ViewRun>, String> {
    let is_solo = matches!(mode, ViewMode::Solo { .. });
    let is_race = matches!(mode, ViewMode::Race { .. } | ViewMode::Live { .. });
    let live = matches!(mode, ViewMode::Live { .. });
    let mut qualifying_hook = race_ui::QualifyingTestHook::from_env();
    let mut drive: Option<Drive> = match mode {
        ViewMode::Solo {
            track_id, config, ..
        } => {
            let session = Box::new(session_ui::new_time_trial_session(
                track, track_id, config, record,
            )?);
            Some(Drive::Solo(session))
        }
        ViewMode::Qualifying { config, .. } => {
            let mut qualifying = Box::new(QualifyingSession::new(track.clone(), config));
            qualifying_hook.start(&mut qualifying);
            Some(Drive::Qualifying(qualifying))
        }
        ViewMode::Race { .. } | ViewMode::Live { .. } => None,
    };
    let mut state = PauseState::Running;
    let mut leave_dialog = false;
    let mut held = HeldKeys::new(hold_mode);
    let mut look_back_latch = HoldLatch::new(hold_mode);
    let mut actions_pending = ActionState::default();
    let mut actions_log: Vec<ActionState> = Vec::with_capacity(120_000);
    let mut accumulator = TickAccumulator::new();
    let (mut prev, mut current, mut prev_race, mut current_race) = if is_race {
        let source = race_source
            .as_deref_mut()
            .expect("race modes run from a race source");
        let (prev_race, current_race) = loop {
            let now = epoch.elapsed();
            let mut idle = || ActionState::default();
            source.step(now, 0, &mut idle);
            if let Some(frame) = source.frame(now, false) {
                break (frame.prev.clone(), frame.current.clone());
            }
            if source.is_finished() || source.disconnect().is_some() {
                let race_snapshot = source.final_snapshot().cloned();
                return Ok(Some(ViewRun {
                    outcome: SessionOutcome::QuitToMenu,
                    log: None,
                    race_snapshot,
                    qualifying_snapshot: None,
                }));
            }
            thread::sleep(Duration::from_millis(2));
        };
        (
            prev_race.player,
            current_race.player,
            Some(prev_race),
            Some(current_race),
        )
    } else {
        let snapshot = drive
            .as_ref()
            .expect("non-race modes have a drive")
            .player_snapshot();
        (snapshot, snapshot, None, None)
    };
    let mut seen_best = prev.best_lap_ms;
    let has_ghost = current.ghost.is_some();
    let car_count = if is_race {
        current_race.as_ref().map_or(0, |race| race.cars.len())
    } else if has_ghost {
        2
    } else {
        1
    };
    let mut current_qualifying = drive.as_ref().and_then(Drive::qualifying_snapshot);
    let audio = AudioSession::start(settings);
    audio.publish(current);

    let weather = mode.weather();
    let input_keys = session_ui::Keys::new(mode.preset(), settings.driving_keys);
    let mut view = View::new(
        track,
        layout.cols,
        layout.rows,
        bindings,
        input_keys,
        weather,
    );
    match mode {
        ViewMode::Race {
            config,
            title: mode_title,
        } => {
            view.set_title(format!(
                "130R | {} | {} | {} | {} | {} ({})",
                session_ui::circuit_title(track),
                mode_title,
                config.preset.name(),
                config.difficulty.label(),
                player_name,
                engine::roster::selected_team(config.team).name
            ));
        }
        ViewMode::Live {
            preset,
            title: mode_title,
            player_name: seat_name,
            team: seat_team,
            ..
        } => {
            view.set_title(format!(
                "130R | {} | {} | {} | {} ({})",
                session_ui::circuit_title(track),
                mode_title,
                preset.name(),
                seat_name,
                team_name(seat_team)
            ));
        }
        ViewMode::Qualifying {
            config,
            title: mode_title,
        } => {
            view.set_title(format!(
                "130R | {} | {} | {} | {} | {} ({})",
                session_ui::circuit_title(track),
                mode_title,
                config.preset.name(),
                config.difficulty.label(),
                player_name,
                engine::roster::selected_team(config.team).name
            ));
        }
        ViewMode::Solo { config, .. } => {
            view.set_title(format!(
                "130R | {} | Time Trial | {} | {}",
                session_ui::circuit_title(track),
                config.preset.name(),
                team_name(team)
            ));
        }
    }
    if live {
        view.set_live(bindings);
        if let Some(source) = race_source.as_deref() {
            view.set_link_tag(source.link_tag());
        }
    }
    let mut top_rows = layout.top_rows();
    let mut bottom_rows = layout.bottom_rows();
    let mut top_prev: Option<String> = None;
    let mut bottom_prev: Option<String> = None;
    let mut top_out = String::with_capacity(layout.cols * 8);
    let mut bottom_out = String::with_capacity(layout.cols * 8);

    let mut adaptive = AdaptiveResolution::new(settings.resolution_tier);
    let start_tier = adaptive.tier();
    let mut dims = tier::dims(start_tier);
    let mut aspect = dims.0 as f32 / dims.1 as f32;
    let mut resize_to: Option<ResolutionTier> = None;
    let mut tier_changes = 0usize;
    let mut rig = CameraRig::new(settings.camera);
    let mut spin_rad = 0.0f32;
    let mut flap_fraction = 0.0f32;
    let mut ghost_spin_rad = 0.0f32;
    let mut ghost_flap_fraction = 0.0f32;
    let mut race_spin = vec![0.0f32; car_count];
    let mut race_flap = vec![0.0f32; car_count];
    let mut scene_time = 0.0f32;

    let mut instances: Vec<Instance> = Vec::with_capacity(1 + car_count * INSTANCES_PER_CAR);
    instances.push(Instance::default());
    let mut pixels: Vec<u8> = Vec::with_capacity((dims.0 * dims.1 * 4) as usize);
    let mut minimap = Minimap::new(track);
    let mut pending: Option<Pending> = None;
    let bench_frames = env_u64("130R_BENCH_FRAMES").filter(|&limit| limit > 0);
    let stats_path: Option<PathBuf> = env::var_os("130R_FRAME_STATS").map(PathBuf::from);
    let mut work_samples: Vec<f64> = Vec::new();
    let mut presented: u64;

    // Initial cars at rest on the start/finish line or the race grid, then the
    // first frame is used to establish the frame transport with the terminal.
    let rest_pose = car_pose(track, &current);
    let mut camera = rig.pose_now(&rest_pose, 0.0, aspect);
    let mut focus = rest_pose.position;
    let mut established = false;
    while !established {
        if let (Some(prev_snap), Some(cur_snap)) = (prev_race.as_ref(), current_race.as_ref()) {
            build_race_instances(
                track,
                prev_snap,
                cur_snap,
                0.0,
                &race_spin,
                &race_flap,
                &mut instances,
                car_mesh,
            );
        } else {
            build_solo_instances(
                track,
                &prev,
                &current,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                team,
                &mut instances,
                car_mesh,
            );
        }
        let start_lamps_lit = current_race
            .as_ref()
            .map_or(0, |race| start_lamps_mask(race.phase));
        let params = frame_params(
            &camera,
            &instances,
            car_count,
            focus,
            scene_time,
            weather,
            None,
            start_lamps_lit,
        );
        renderer.submit(0, &params)?;
        compose_hud(
            &mut view,
            &current,
            current_race.as_ref(),
            current_qualifying.as_ref(),
            PauseState::Running,
            false,
            rig.mode(),
            rig.look_back(),
            bindings,
            layout,
            &top_rows,
            &bottom_rows,
            &mut top_out,
            &mut bottom_out,
        );
        let markers = frame_markers(
            &prev,
            &current,
            prev_race.as_ref(),
            current_race.as_ref(),
            0.0,
        );
        {
            let mut out = io::stdout().lock();
            out.write_all(b"\x1b[2J")
                .and_then(|_| out.flush())
                .map_err(|err| format!("terminal error: {err}"))?;
        }
        present_slot(
            renderer,
            presenter,
            &mut pixels,
            &mut minimap,
            0,
            dims,
            layout,
            &markers,
            Some(&top_out),
            Some(&bottom_out),
        )?;
        top_prev = Some(top_out.clone());
        bottom_prev = Some(bottom_out.clone());
        if presenter.needs_reply() {
            if presenter.await_first_frame_reply() {
                presenter.mark_established();
                established = true;
            } else if !presenter.next_medium() {
                crate::debug_log::log(
                    "3D view: no frame medium accepted; falling back to Textmode",
                );
                return Ok(None);
            }
        } else {
            established = true;
        }
    }
    presented = 1;

    let period = Duration::from_nanos(1_000_000_000 / TARGET_FPS);
    let loop_started = Instant::now();
    let mut next_deadline = loop_started + period;
    gamepad::start_session();
    let mut last_tick_time = loop_started;
    let mut last_camera_time = loop_started;
    let end = loop {
        let iter_start = Instant::now();
        let mut quit: Option<SessionOutcome> = None;
        let mut resized_to: Option<Layout> = None;
        while event::poll(Duration::ZERO).map_err(|err| format!("terminal error: {err}"))? {
            match gamepad::read_event().map_err(|err| format!("terminal error: {err}"))? {
                Event::Key(key) => {
                    if key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        if live && let Some(source) = race_source.as_deref_mut() {
                            source.leave(epoch.elapsed());
                        }
                        look_back_latch.clear();
                        quit = Some(SessionOutcome::QuitApp);
                        break;
                    }
                    // Transient 3D view toggle: plain M press switches between
                    // the local zoomed map and the full circuit map. Repeat and
                    // release events are ignored; no engine action is bound.
                    let plain_map_toggle = key.kind == KeyEventKind::Press
                        && matches!(key.code, KeyCode::Char('m') | KeyCode::Char('M'))
                        && !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT);
                    if plain_map_toggle {
                        minimap.toggle_mode();
                        continue;
                    }
                    let action = crate::key_from_event(&key).and_then(|key| {
                        bindings.active_action(input_keys.preset, input_keys.driving, key)
                    });
                    if action == Some(Action::LookBack) {
                        match key.kind {
                            KeyEventKind::Press | KeyEventKind::Repeat => {
                                if state == PauseState::Running && !(live && leave_dialog) {
                                    look_back_latch.press(Instant::now());
                                }
                            }
                            KeyEventKind::Release => look_back_latch.release(),
                        }
                    }
                    if live {
                        if session_ui::handle_live_key(
                            &key,
                            &mut leave_dialog,
                            bindings,
                            input_keys,
                            &mut held,
                            &mut actions_pending,
                            &mut || {
                                rig.cycle();
                            },
                        ) == session_ui::LiveKey::Leave
                        {
                            if let Some(source) = race_source.as_deref_mut() {
                                source.leave(epoch.elapsed());
                            }
                            look_back_latch.clear();
                            quit = Some(SessionOutcome::QuitToMenu);
                            break;
                        }
                    } else if let Some(result) = session_ui::handle_key(
                        &key,
                        &mut state,
                        bindings,
                        input_keys,
                        &mut held,
                        &mut actions_pending,
                        &mut || {
                            rig.cycle();
                        },
                    ) {
                        look_back_latch.clear();
                        quit = Some(result);
                        break;
                    }
                    if state != PauseState::Running || (live && leave_dialog) {
                        look_back_latch.clear();
                    }
                }
                Event::Resize(new_cols, new_rows) if new_cols > 0 && new_rows > 0 => {
                    let (new_cols, new_rows) = (new_cols as usize, new_rows as usize);
                    view.resize(track, new_cols, new_rows);
                    if let Some(new_layout) = Layout::compute(new_cols, new_rows) {
                        resized_to = Some(new_layout);
                    }
                }
                Event::FocusLost => {
                    held.clear();
                    look_back_latch.clear();
                }
                _ => {}
            }
        }
        if quit.is_none() {
            quit = session_ui::handle_gamepad(
                &mut state,
                live.then_some(&mut leave_dialog),
                bindings,
                input_keys,
                &mut held,
                &mut actions_pending,
                &mut || {
                    rig.cycle();
                },
            );
            if live
                && quit.is_some()
                && let Some(source) = race_source.as_deref_mut()
            {
                source.leave(epoch.elapsed());
            }
            if state != PauseState::Running || (live && leave_dialog) {
                look_back_latch.clear();
            }
        }
        view.follow_input_device(bindings);
        if let Some(result) = quit {
            look_back_latch.clear();
            break LoopEnd::Quit(result);
        }

        // Fixed 500 Hz simulation ticks (local race, Time Trial, Qualifying)
        // or one non-blocking network pump per rendered frame (host/client).
        let mut camera_dt = 0.0f32;
        let mut source_alpha: Option<f64> = None;
        if is_race {
            let source = race_source
                .as_deref_mut()
                .expect("race modes run from a race source");
            if live {
                let now_inst = Instant::now();
                let now = epoch.elapsed();
                camera_dt = now_inst
                    .duration_since(last_camera_time)
                    .as_secs_f32()
                    .min(0.1);
                last_tick_time = now_inst;
                let mut sampler = || {
                    let actions = held.apply(Instant::now(), actions_pending);
                    actions_pending = ActionState::default();
                    actions
                };
                source.step(now, 0, &mut sampler);
                if source.is_finished()
                    && let Some(snapshot) = source.final_snapshot()
                {
                    look_back_latch.clear();
                    break LoopEnd::RaceFinished(Box::new(snapshot.clone()));
                }
                if source.disconnect().is_some() {
                    look_back_latch.clear();
                    break LoopEnd::Quit(SessionOutcome::QuitToMenu);
                }
                if let Some(frame) = source.frame(now, false) {
                    source_alpha = Some(frame.alpha);
                    let current_changed = current_race.as_ref().is_none_or(|current_snapshot| {
                        current_snapshot.tick != frame.current.tick
                            || current_snapshot != frame.current
                    });
                    let prev_changed = prev_race.as_ref().is_none_or(|prev_snapshot| {
                        prev_snapshot.tick != frame.prev.tick || prev_snapshot != frame.prev
                    });
                    if current_changed || prev_changed {
                        prev_race = Some(frame.prev.clone());
                        current_race = Some(frame.current.clone());
                        prev = frame.prev.player;
                        current = frame.current.player;
                    }
                }
            } else if state == PauseState::Running {
                let now_inst = Instant::now();
                let elapsed_ns = now_inst
                    .saturating_duration_since(last_tick_time)
                    .as_nanos()
                    .min(u128::from(MAX_FRAME_GAP_MS * 1_000_000))
                    as u64;
                last_tick_time = now_inst;
                camera_dt = now_inst
                    .duration_since(last_camera_time)
                    .as_secs_f32()
                    .min(0.1);
                let now = epoch.elapsed();
                let mut sampler = || {
                    let actions = held.apply(Instant::now(), actions_pending);
                    actions_pending = ActionState::default();
                    actions
                };
                source.step(now, elapsed_ns, &mut sampler);
                if let Some(frame) = source.frame(now, false) {
                    source_alpha = Some(frame.alpha);
                    if current_race
                        .as_ref()
                        .is_none_or(|current_snapshot| current_snapshot.tick != frame.current.tick)
                    {
                        prev_race = Some(frame.prev.clone());
                        current_race = Some(frame.current.clone());
                        prev = frame.prev.player;
                        current = frame.current.player;
                    }
                }
                if source.is_finished()
                    && let Some(snapshot) = source.final_snapshot()
                {
                    look_back_latch.clear();
                    break LoopEnd::RaceFinished(Box::new(snapshot.clone()));
                }
            } else {
                last_tick_time = Instant::now();
            }
            audio.publish(current);
        } else if state == PauseState::Running {
            let Some(drive_ref) = drive.as_mut() else {
                break LoopEnd::Quit(SessionOutcome::QuitToMenu);
            };
            drive_ref.set_paused(false);
            let now = Instant::now();
            let elapsed_ns = now
                .saturating_duration_since(last_tick_time)
                .as_nanos()
                .min(u128::from(MAX_FRAME_GAP_MS * 1_000_000)) as u64;
            last_tick_time = now;
            camera_dt = now.duration_since(last_camera_time).as_secs_f32().min(0.1);
            let due = accumulator.frame(elapsed_ns);
            for _ in 0..due {
                let actions = held.apply(Instant::now(), actions_pending);
                actions_pending = ActionState::default();
                drive_ref.tick(actions);
                if is_solo {
                    actions_log.push(actions);
                    if let ViewMode::Solo {
                        track_id, config, ..
                    } = mode
                        && let Drive::Solo(session) = &*drive_ref
                        && let Some(keeper) = record.as_mut()
                    {
                        seen_best = keeper.save_new_best(
                            track_id,
                            &config,
                            session,
                            &actions_log,
                            seen_best,
                        )?;
                    }
                }
            }
            if due > 0 {
                let qualifying_finished = if let Drive::Qualifying(qualifying) = drive_ref {
                    qualifying_hook.step(qualifying);
                    let qualifying_snap = qualifying.snapshot();
                    if qualifying_snap.phase == QualifyingPhase::Finished {
                        Some(qualifying_snap)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(qualifying_snap) = qualifying_finished {
                    look_back_latch.clear();
                    break LoopEnd::QualifyingFinished(Box::new(qualifying_snap));
                }
                prev = current;
                current = drive_ref.player_snapshot();
                current_qualifying = drive_ref.qualifying_snapshot();
            }
            audio.publish(current);
        } else {
            last_tick_time = Instant::now();
            if let Some(drive_ref) = drive.as_mut() {
                drive_ref.set_paused(true);
                audio.publish(drive_ref.player_snapshot());
            }
        }
        last_camera_time = Instant::now();
        let alpha = if is_race {
            source_alpha.unwrap_or(0.0)
        } else if state == PauseState::Running {
            accumulator.alpha()
        } else {
            0.0
        };

        // A terminal resize: flush the old frame at the old cell rectangle,
        // adopt the new layout and repaint the HUD rows.
        if let Some(new_layout) = resized_to {
            if let Some(old) = pending.take() {
                present_slot(
                    renderer,
                    presenter,
                    &mut pixels,
                    &mut minimap,
                    old.slot,
                    old.dims,
                    &old.layout,
                    &old.markers,
                    top_prev.as_deref(),
                    bottom_prev.as_deref(),
                )?;
                presented += 1;
            }
            *layout = new_layout;
            top_rows = layout.top_rows();
            bottom_rows = layout.bottom_rows();
            let mut out = io::stdout().lock();
            out.write_all(b"\x1b[2J")
                .and_then(|_| out.flush())
                .map_err(|err| format!("terminal error: {err}"))?;
            top_prev = None;
            bottom_prev = None;
        }

        // A resolution tier change: flush the pending frame, then resize.
        if let Some(new_tier) = resize_to.take() {
            if let Some(old) = pending.take() {
                present_slot(
                    renderer,
                    presenter,
                    &mut pixels,
                    &mut minimap,
                    old.slot,
                    old.dims,
                    &old.layout,
                    &old.markers,
                    top_prev.as_deref(),
                    bottom_prev.as_deref(),
                )?;
                presented += 1;
            }
            let new_dims = tier::dims(new_tier);
            renderer.resize(new_dims.0, new_dims.1);
            dims = new_dims;
            aspect = dims.0 as f32 / dims.1 as f32;
        }

        // Render-only animation: aero flaps, wheel spin, chase smoothing.
        let speed_mps = (current.speed_kmh / 3.6) as f32;
        if state == PauseState::Running {
            if let Some(race) = current_race.as_ref() {
                for (index, car) in race.cars.iter().enumerate() {
                    let car_speed = (car.speed_kmh / 3.6) as f32;
                    race_spin[index] = (race_spin[index] + car_speed * camera_dt / WHEEL_RADIUS_M)
                        % std::f32::consts::TAU;
                    let target = if car.aero_mode == AeroMode::Straight {
                        1.0
                    } else {
                        0.0
                    };
                    race_flap[index] = ease_flaps(race_flap[index], target, camera_dt);
                }
            } else {
                let target = if current.aero_mode == AeroMode::Straight {
                    1.0
                } else {
                    0.0
                };
                flap_fraction = ease_flaps(flap_fraction, target, camera_dt);
                spin_rad =
                    (spin_rad + speed_mps * camera_dt / WHEEL_RADIUS_M) % std::f32::consts::TAU;
                // The Ghost car animates its wheels and wing flaps from its
                // own replayed snapshot; render-only, never feeds the sim.
                if let Some(ghost) = current.ghost.as_ref() {
                    // A finished Ghost has no recorded actions left: park its
                    // render-only wheel spin and flaps even though the frozen
                    // snapshot still carries the speed at the line.
                    let ghost_speed_mps = if ghost.finished {
                        0.0
                    } else {
                        (ghost.speed_kmh / 3.6) as f32
                    };
                    ghost_spin_rad = (ghost_spin_rad
                        + ghost_speed_mps * camera_dt / WHEEL_RADIUS_M)
                        % std::f32::consts::TAU;
                    let ghost_target = if !ghost.finished && ghost.aero_mode == AeroMode::Straight {
                        1.0
                    } else {
                        0.0
                    };
                    ghost_flap_fraction = ease_flaps(ghost_flap_fraction, ghost_target, camera_dt);
                }
            }
            scene_time += camera_dt;
        }
        let pose = car_pose(track, &current);
        let interpolated = interpolate_pose(&prev, &current, alpha);
        let pose = CarPose {
            position: Vec3::new(
                interpolated.x as f32,
                pose.position.y,
                interpolated.z as f32,
            ),
            yaw: interpolated.yaw as f32,
            slope: pose.slope,
        };
        let running = state == PauseState::Running;
        let look_back = running
            && !(live && leave_dialog)
            && (look_back_latch.active(Instant::now()) || gamepad::look_back());
        rig.set_look_back(look_back);
        camera = rig.update(
            &pose,
            speed_mps,
            if running { camera_dt } else { 0.0 },
            aspect,
        );
        focus = pose.position;
        if let (Some(prev_snap), Some(cur_snap)) = (prev_race.as_ref(), current_race.as_ref()) {
            build_race_instances(
                track,
                prev_snap,
                cur_snap,
                alpha,
                &race_spin,
                &race_flap,
                &mut instances,
                car_mesh,
            );
        } else {
            build_solo_instances(
                track,
                &prev,
                &current,
                alpha,
                spin_rad,
                flap_fraction,
                ghost_spin_rad,
                ghost_flap_fraction,
                team,
                &mut instances,
                car_mesh,
            );
        }

        // HUD text in the rows above and below the image.
        if live && let Some(source) = race_source.as_deref() {
            view.set_link_tag(source.link_tag());
        }
        // Markers for the frame submitted this iteration; they travel with
        // the pending slot so the minimap matches the frame presented next.
        let markers = frame_markers(
            &prev,
            &current,
            prev_race.as_ref(),
            current_race.as_ref(),
            alpha,
        );
        compose_hud(
            &mut view,
            &current,
            current_race.as_ref(),
            current_qualifying.as_ref(),
            state,
            leave_dialog && live,
            rig.mode(),
            rig.look_back(),
            bindings,
            layout,
            &top_rows,
            &bottom_rows,
            &mut top_out,
            &mut bottom_out,
        );
        let top_changed = top_prev.as_deref() != Some(top_out.as_str());
        let bottom_changed = bottom_prev.as_deref() != Some(bottom_out.as_str());

        // Submit this frame into the free staging slot, then present the
        // previous one: GPU readback overlaps the encode and terminal handoff.
        let slot = pending.as_ref().map_or(0, |item| 1 - item.slot);
        // Race and live modes read the phase of the same race snapshot drawn
        // this frame; Time Trial and Qualifying have no race phase (lamps off).
        let start_lamps_lit = current_race
            .as_ref()
            .map_or(0, |race| start_lamps_mask(race.phase));
        let params = frame_params(
            &camera,
            &instances,
            car_count,
            focus,
            scene_time,
            weather,
            pit_highlight(track, &current, scene_time),
            start_lamps_lit,
        );
        renderer.submit(slot, &params)?;
        let current_dims = renderer.size();

        if let Some(old) = pending.take() {
            present_slot(
                renderer,
                presenter,
                &mut pixels,
                &mut minimap,
                old.slot,
                old.dims,
                &old.layout,
                &old.markers,
                top_changed.then_some(top_out.as_str()),
                bottom_changed.then_some(bottom_out.as_str()),
            )?;
            presented += 1;
            if top_changed {
                top_prev = Some(top_out.clone());
            }
            if bottom_changed {
                bottom_prev = Some(bottom_out.clone());
            }
        }
        pending = Some(Pending {
            slot,
            layout: *layout,
            dims: current_dims,
            markers,
        });

        // Frame work = everything this loop iteration did except waiting for
        // the next 60 Hz deadline (same idea as Spike 1's `work` stage).
        let work_ms = iter_start.elapsed().as_secs_f64() * 1000.0;
        if stats_path.is_some() {
            work_samples.push(work_ms);
        }
        if let Some(new_tier) = adaptive.record(work_ms) {
            tier_changes += 1;
            resize_to = Some(new_tier);
        }
        if bench_frames.is_some_and(|limit| presented >= limit) {
            look_back_latch.clear();
            break LoopEnd::Quit(SessionOutcome::QuitToMenu);
        }
        // Test seam: lets the PTY test check that a panic inside the 3D view
        // removes terminal images and restores the terminal. Debug builds only.
        #[cfg(debug_assertions)]
        if env_u64("130R_PANIC_AFTER_FRAMES") == Some(presented) {
            panic!("deliberate test panic inside the 3D view");
        }
        // Test hook for the mid-race 3D fallback: fails the 3D loop like a
        // renderer or presenter error so the live race continues in Textmode
        // from the same `RaceSource`. Debug builds only.
        #[cfg(debug_assertions)]
        if env_u64("130R_VIEW3D_FAIL_AFTER_FRAMES") == Some(presented) {
            return Err("simulated 3D view failure".to_string());
        }

        // Absolute 60 Hz deadline: coarse sleep first, then a short spin so
        // the operating system's sleep overshoot does not eat the budget.
        let now = Instant::now();
        if now < next_deadline {
            let remaining = next_deadline - now;
            if remaining > SPIN_MARGIN + Duration::from_millis(1) {
                thread::sleep(remaining - SPIN_MARGIN);
            }
            while Instant::now() < next_deadline {
                std::hint::spin_loop();
            }
        }
        next_deadline += period;
        if Instant::now() > next_deadline + period {
            next_deadline = Instant::now() + period;
        }
    };
    // Quitting stops the audio stream and joins the audio thread cleanly.
    drop(audio);

    if let Some(path) = stats_path {
        let wall_s = loop_started.elapsed().as_secs_f64();
        let stats = format_stats(
            renderer.adapter_name(),
            presenter.medium(),
            presenter.failed_media(),
            &work_samples,
            presented,
            wall_s,
            start_tier,
            adaptive.tier(),
            tier_changes,
            layout,
            weather,
        );
        let _ = std::fs::write(&path, stats);
    }

    let (outcome, race_snapshot, qualifying_snapshot) = match end {
        LoopEnd::Quit(outcome) => (outcome, None, None),
        LoopEnd::RaceFinished(snapshot) => (SessionOutcome::QuitToMenu, Some(*snapshot), None),
        LoopEnd::QualifyingFinished(snapshot) => {
            (SessionOutcome::QuitToMenu, None, Some(*snapshot))
        }
    };
    let log = match mode {
        ViewMode::Solo { track_id, config } => Some(InputLog {
            preset: config.preset,
            calibration: config.calibration,
            substeps: config.substeps,
            seed: config.seed,
            track: track_id,
            weather: config.weather,
            compound: config.weather.starting_compound(config.compound),
            actions: actions_log,
        }),
        ViewMode::Race { .. } | ViewMode::Qualifying { .. } | ViewMode::Live { .. } => None,
    };
    Ok(Some(ViewRun {
        outcome,
        log,
        race_snapshot,
        qualifying_snapshot,
    }))
}

/// Render-only easing of the wing flap animation: `0.0` is Corner Mode and
/// `1.0` is Straight Mode. Called once per rendered frame; never feeds the sim.
pub(crate) fn ease_flaps(current: f32, target: f32, dt: f32) -> f32 {
    current + (target - current) * (dt * 7.0).clamp(0.0, 1.0)
}

/// Five-bit start-gantry lamp mask for a race phase: bit `i` lights lamp slot
/// `SLOT_START_LAMP_BASE + i`. The lamps are dark before the sequence, one
/// more lights per red light, and all go dark at lights out and after the
/// finish.
pub(crate) fn start_lamps_mask(phase: RacePhase) -> u8 {
    match phase {
        RacePhase::PreStart | RacePhase::Racing | RacePhase::Finished => 0,
        RacePhase::Lights { lit } => (1u8 << lit.min(START_LAMP_COUNT)) - 1,
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "one frame needs the camera, instances, car count, shadow focus, look, time, pit highlight and lamp mask"
)]
fn frame_params<'a>(
    camera: &'a CameraPose,
    instances: &'a [Instance],
    car_count: usize,
    focus: Vec3,
    time: f32,
    weather: WeatherPreset,
    pit_highlight: Option<PitHighlight>,
    start_lamps_lit: u8,
) -> FrameParams<'a> {
    let look = weather_look(weather);
    FrameParams {
        camera,
        instances,
        car_count,
        shadow_focus: focus,
        sun_dir: SUN_DIRECTION.normalized(),
        fog_colour: look.fog_colour,
        fog_density: look.fog_density,
        wetness: look.wetness,
        ambient: look.ambient,
        sun_intensity: look.sun_intensity,
        time,
        pit_highlight,
        start_lamps_lit,
    }
}

/// Render-only highlight at the player's pit box while the car visits the pit
/// lane: amber ring while driving in, red while stopped for service and green
/// after release. Never feeds the simulation.
fn pit_highlight(
    track: &TrackGeometry,
    snapshot: &SessionSnapshot,
    time: f32,
) -> Option<PitHighlight> {
    let (colour, pulse) = match snapshot.pit_phase {
        PitPhase::OnTrack => return None,
        PitPhase::InLane => ([1.0, 0.78, 0.15, 0.55], 0.85 + 0.15 * (time * 6.0).sin()),
        PitPhase::Stopped => ([1.0, 0.12, 0.08, 0.85], 0.8 + 0.2 * (time * 10.0).sin()),
        PitPhase::Released => ([0.15, 0.9, 0.32, 0.7], 0.9 + 0.1 * (time * 4.0).sin()),
    };
    let slot = usize::from(snapshot.pit_box_slot.saturating_sub(1));
    let pit_box = track.pack().pit_lane.boxes.get(slot)?;
    let ground = elevation_at(track, pit_box.s_m) + 0.05;
    Some(PitHighlight {
        centre: Vec3::new(pit_box.x as f32, ground, pit_box.z as f32),
        radius: 2.2,
        colour: [
            colour[0],
            colour[1],
            colour[2],
            colour[3] * pulse.clamp(0.0, 1.0),
        ],
    })
}

/// The single sign flip between the simulation and the renderer for every car
/// (player and AI): the simulation's front-wheel `steer_angle` is positive-left,
/// while `CarVisual::steer_rad` is positive-right in the car's local frame
/// (+x right, +z forward), so the angle is negated and clamped to the visual
/// steering lock. Render-only; never fed back into the simulation.
fn visual_steer_rad(steer_angle: f64) -> f32 {
    (-(steer_angle as f32)).clamp(-0.42, 0.42)
}

/// Car pose from a snapshot: simulation x/z, track elevation (and corner
/// banking under the car) and heading.
fn car_pose(track: &TrackGeometry, snapshot: &SessionSnapshot) -> CarPose {
    let slope =
        (elevation_at(track, snapshot.s_m + 2.5) - elevation_at(track, snapshot.s_m - 2.5)) / 5.0;
    let point = track.project(snapshot.x, snapshot.z);
    CarPose {
        position: Vec3::new(
            snapshot.x as f32,
            elevation_at(track, snapshot.s_m) + bank_rise(track, point.s, point.d),
            snapshot.z as f32,
        ),
        yaw: snapshot.yaw as f32,
        slope,
    }
}

/// Builds the instances of a solo session's cars from two snapshots,
/// interpolated by `alpha`: the player's car in the chosen team livery (with
/// the bright player marker) and, when a Ghost is attached, the Ghost car in
/// its distinct ghost palette.
#[allow(
    clippy::too_many_arguments,
    reason = "the solo builder needs both snapshots, animation state, team livery, instance buffer and mesh"
)]
fn build_solo_instances(
    track: &TrackGeometry,
    prev: &SessionSnapshot,
    current: &SessionSnapshot,
    alpha: f64,
    spin_rad: f32,
    flap_fraction: f32,
    ghost_spin_rad: f32,
    ghost_flap_fraction: f32,
    team: u8,
    instances: &mut Vec<Instance>,
    car_mesh: &CarMesh,
) {
    instances.clear();
    instances.push(Instance::default());
    let (front_corner, rear_corner) = CarVisual::flap_angles(false);
    let (front_straight, rear_straight) = CarVisual::flap_angles(true);
    let interpolated = interpolate_pose(prev, current, alpha);
    let (player_y, pitch_rad, roll_rad) = car_ground_pose(
        track,
        interpolated.x,
        interpolated.z,
        interpolated.yaw,
        current.s_m,
    );
    let player = CarVisual {
        x: interpolated.x as f32,
        y: player_y,
        z: interpolated.z as f32,
        yaw: interpolated.yaw as f32,
        steer_rad: visual_steer_rad(current.steer_angle),
        wheel_spin_rad: spin_rad,
        front_flap_rad: front_corner + (front_straight - front_corner) * flap_fraction,
        rear_flap_rad: rear_corner + (rear_straight - rear_corner) * flap_fraction,
        pitch_rad,
        roll_rad,
        palette: team_palette(usize::from(team), true),
    };
    push_car_instances(instances, car_mesh, &player);
    if let Some(current_ghost) = current.ghost.as_ref() {
        let prev_ghost = prev.ghost.as_ref().unwrap_or(current_ghost);
        let ghost_pose = interpolate_ghost_pose(prev_ghost, current_ghost, alpha);
        let (ghost_y, ghost_pitch, ghost_roll) = car_ground_pose(
            track,
            ghost_pose.x,
            ghost_pose.z,
            ghost_pose.yaw,
            current_ghost.s_m,
        );
        let ghost = CarVisual {
            x: ghost_pose.x as f32,
            y: ghost_y,
            z: ghost_pose.z as f32,
            yaw: ghost_pose.yaw as f32,
            steer_rad: visual_steer_rad(current_ghost.steer_angle),
            wheel_spin_rad: ghost_spin_rad,
            front_flap_rad: front_corner + (front_straight - front_corner) * ghost_flap_fraction,
            rear_flap_rad: rear_corner + (rear_straight - rear_corner) * ghost_flap_fraction,
            pitch_rad: ghost_pitch,
            roll_rad: ghost_roll,
            palette: ghost_palette(),
        };
        push_car_instances(instances, car_mesh, &ghost);
    }
}

/// Builds the seven instances of each of the 20 race cars from two race
/// snapshots, interpolated by `alpha`: the player's car wears the chosen team
/// livery with the bright player marker, and each AI car its team livery.
#[allow(
    clippy::too_many_arguments,
    reason = "every race car needs the snapshots, animation state, instance buffer and shared mesh"
)]
fn build_race_instances(
    track: &TrackGeometry,
    prev_race: &RaceSnapshot,
    current_race: &RaceSnapshot,
    alpha: f64,
    car_spin: &[f32],
    car_flap: &[f32],
    instances: &mut Vec<Instance>,
    car_mesh: &CarMesh,
) {
    instances.clear();
    instances.push(Instance::default());
    let a = alpha.clamp(0.0, 1.0);
    let (front_corner, rear_corner) = CarVisual::flap_angles(false);
    let (front_straight, rear_straight) = CarVisual::flap_angles(true);
    for (index, cur) in current_race.cars.iter().enumerate() {
        let prev = prev_race.cars.get(index).unwrap_or(cur);
        let mut delta_yaw = cur.yaw - prev.yaw;
        while delta_yaw > std::f64::consts::PI {
            delta_yaw -= std::f64::consts::TAU;
        }
        while delta_yaw < -std::f64::consts::PI {
            delta_yaw += std::f64::consts::TAU;
        }
        let x = prev.x + (cur.x - prev.x) * a;
        let z = prev.z + (cur.z - prev.z) * a;
        let yaw = prev.yaw + delta_yaw * a;
        let (y, pitch_rad, roll_rad) = car_ground_pose(track, x, z, yaw, cur.s_m);
        let palette = team_palette(usize::from(cur.team), cur.is_player);
        let flap = car_flap.get(index).copied().unwrap_or(0.0);
        let car = CarVisual {
            x: x as f32,
            y,
            z: z as f32,
            yaw: yaw as f32,
            steer_rad: visual_steer_rad(cur.steer_angle),
            wheel_spin_rad: car_spin.get(index).copied().unwrap_or(0.0),
            front_flap_rad: front_corner + (front_straight - front_corner) * flap,
            rear_flap_rad: rear_corner + (rear_straight - rear_corner) * flap,
            pitch_rad,
            roll_rad,
            palette,
        };
        push_car_instances(instances, car_mesh, &car);
    }
}

/// Minimap markers for a solo Time Trial or Qualifying frame: the player arrow
/// and, when a Ghost is attached, its icy-blue dot.
fn solo_markers(prev: &SessionSnapshot, current: &SessionSnapshot, alpha: f64) -> MarkerSet {
    let mut markers = MarkerSet::EMPTY;
    if let Some(current_ghost) = current.ghost.as_ref() {
        let prev_ghost = prev.ghost.as_ref().unwrap_or(current_ghost);
        let pose = interpolate_ghost_pose(prev_ghost, current_ghost, alpha);
        markers.push(Marker {
            x: pose.x as f32,
            z: pose.z as f32,
            yaw: pose.yaw as f32,
            role: MarkerRole::Ghost,
        });
    }
    let pose = interpolate_pose(prev, current, alpha);
    markers.push(Marker {
        x: pose.x as f32,
        z: pose.z as f32,
        yaw: pose.yaw as f32,
        role: MarkerRole::Player,
    });
    markers
}

/// Minimap markers for a race frame: every car in the current race snapshot,
/// interpolated from the previous snapshot for smooth motion, with the
/// viewer's own car as the yellow player arrow on top.
fn race_markers(prev: &RaceSnapshot, current: &RaceSnapshot, alpha: f64) -> MarkerSet {
    let mut markers = MarkerSet::EMPTY;
    let mut player = None;
    for (index, car) in current.cars.iter().enumerate() {
        let prev_car = prev.cars.get(index).unwrap_or(car);
        let pose = race_ui::interpolate_car_pose(prev_car, car, alpha);
        let marker = Marker {
            x: pose.x as f32,
            z: pose.z as f32,
            yaw: pose.yaw as f32,
            role: if car.is_player {
                MarkerRole::Player
            } else {
                MarkerRole::Opponent(car.team)
            },
        };
        if car.is_player {
            player = Some(marker);
        } else {
            markers.push(marker);
        }
    }
    if let Some(player) = player {
        markers.push(player);
    }
    markers
}

/// Markers matching the frame built from `prev`/`current` at blend `alpha`.
fn frame_markers(
    prev: &SessionSnapshot,
    current: &SessionSnapshot,
    prev_race: Option<&RaceSnapshot>,
    current_race: Option<&RaceSnapshot>,
    alpha: f64,
) -> MarkerSet {
    match (prev_race, current_race) {
        (Some(prev_race), Some(current_race)) => race_markers(prev_race, current_race, alpha),
        _ => solo_markers(prev, current, alpha),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the HUD composer takes the view and current session state in one call"
)]
fn compose_hud(
    view: &mut View,
    snapshot: &SessionSnapshot,
    race: Option<&RaceSnapshot>,
    qualifying: Option<&QualifyingSnapshot>,
    state: PauseState,
    live_leave: bool,
    camera: engine::profile::Camera,
    look_back: bool,
    bindings: &Bindings,
    layout: &Layout,
    top_rows: &[usize],
    bottom_rows: &[usize],
    top_out: &mut String,
    bottom_out: &mut String,
) {
    view.grid.clear();
    match (race, qualifying) {
        (Some(race), _) if race.phase.is_racing() => view.draw_race_hud(race),
        (Some(race), _) => view.draw_start_hud(race),
        (None, Some(qualifying)) => view.draw_qualifying_hud(qualifying),
        (None, None) => view.draw_hud(snapshot),
    }
    if !live_leave && snapshot.mfd.open && state == PauseState::Running && !look_back {
        view.draw_mfd_status(snapshot, layout.rows - 2, layout.rows - 1);
    } else {
        let status = if live_leave {
            session_ui::leave_status_line()
        } else {
            session_ui::status_line(state, camera, look_back, bindings, view.keys)
        };
        let status_ink = if state == PauseState::Running && !live_leave {
            INK_DIM
        } else {
            INK_ACCENT
        };
        view.grid.put_str(
            1,
            layout.rows - 2,
            &status,
            status_ink,
            state != PauseState::Running || live_leave,
        );
        let hints = view.hints.clone();
        view.grid
            .put_str(1, layout.rows - 1, &hints, INK_DIM, false);
    }
    let colour = view.colour;
    view.grid.render_rows(colour, top_rows, top_out);
    view.grid.render_rows(colour, bottom_rows, bottom_out);
}

/// Writes one synchronized terminal frame: changed HUD text rows, then the
/// cursor moved to the image rectangle and the image escape, inside DEC 2026.
fn write_frame(
    out: &mut impl Write,
    layout: &Layout,
    wire: &[u8],
    top: Option<&str>,
    bottom: Option<&str>,
) -> io::Result<()> {
    let mut buffer = Vec::with_capacity(wire.len() + 512);
    buffer.extend_from_slice(kitty::SYNC_BEGIN);
    if let Some(text) = top {
        buffer.extend_from_slice(text.as_bytes());
    }
    if let Some(text) = bottom {
        buffer.extend_from_slice(text.as_bytes());
    }
    let _ = write!(
        buffer,
        "\x1b[{};{}H",
        layout.img_row0 + 1,
        layout.img_col0 + 1
    );
    buffer.extend_from_slice(wire);
    buffer.extend_from_slice(kitty::SYNC_END);
    out.write_all(&buffer)?;
    out.flush()
}

/// Reads back one submitted slot, composites the minimap, encodes the frame
/// and writes it with any changed HUD rows. Every 3D view presentation path
/// goes through here so the minimap is drawn on every frame.
#[allow(
    clippy::too_many_arguments,
    reason = "one presented frame needs the renderer, presenter, pixel buffer, minimap, slot, size, layout, markers and HUD rows"
)]
fn present_slot(
    renderer: &mut Renderer,
    presenter: &mut Presenter,
    pixels: &mut Vec<u8>,
    minimap: &mut Minimap<'_>,
    slot: usize,
    dims: (u32, u32),
    layout: &Layout,
    markers: &MarkerSet,
    top: Option<&str>,
    bottom: Option<&str>,
) -> Result<(), String> {
    renderer.readback(slot, pixels)?;
    minimap.compose(pixels, dims.0, dims.1, markers);
    let wire = presenter
        .encode(
            pixels,
            FrameSize {
                width: dims.0,
                height: dims.1,
                cols: layout.img_cols,
                rows: layout.img_rows,
            },
        )
        .map_err(|err| format!("3D view frame encode failed: {err}"))?;
    let mut out = io::stdout().lock();
    write_frame(&mut out, layout, &wire, top, bottom)
        .map_err(|err| format!("terminal error: {err}"))
}

/// Percentile of sorted samples (nearest-rank).
pub fn percentile(samples: &[f64], fraction: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let rank = (sorted.len() as f64 * fraction).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

#[allow(
    clippy::too_many_arguments,
    reason = "benchmark stats formatting takes each measured field explicitly"
)]
fn format_stats(
    adapter: &str,
    medium: Medium,
    failed_media: usize,
    samples: &[f64],
    frames: u64,
    wall_s: f64,
    start_tier: ResolutionTier,
    end_tier: ResolutionTier,
    tier_changes: usize,
    layout: &Layout,
    weather: WeatherPreset,
) -> String {
    let start = tier::dims(start_tier);
    let end = tier::dims(end_tier);
    let mut text = String::new();
    let _ = writeln!(text, "130r 3d view frame stats");
    let _ = writeln!(text, "adapter: {adapter}");
    let _ = writeln!(text, "weather: {}", weather.label());
    let _ = writeln!(text, "wetness: {:.2}", weather_look(weather).wetness);
    let _ = writeln!(
        text,
        "transport: {} (refused media before it: {failed_media})",
        medium.label()
    );
    let _ = writeln!(text, "frames_presented: {frames}");
    let _ = writeln!(text, "wall_seconds: {wall_s:.3}");
    let _ = writeln!(
        text,
        "presented_fps: {:.1}",
        frames as f64 / wall_s.max(1e-6)
    );
    let _ = writeln!(text, "work_samples: {}", samples.len());
    let _ = writeln!(text, "work_p50_ms: {:.2}", percentile(samples, 0.50));
    let _ = writeln!(text, "work_p95_ms: {:.2}", percentile(samples, 0.95));
    let _ = writeln!(text, "work_max_ms: {:.2}", percentile(samples, 1.0));
    let _ = writeln!(text, "tier_start: {}x{}", start.0, start.1);
    let _ = writeln!(text, "tier_end: {}x{}", end.0, end.1);
    let _ = writeln!(text, "tier_changes: {tier_changes}");
    let _ = writeln!(
        text,
        "image_cells: {}x{} at col {}, row {}",
        layout.img_cols, layout.img_rows, layout.img_col0, layout.img_row0
    );
    let _ = writeln!(
        text,
        "work_definition: ms per frame from loop start to terminal flush, excluding the 60 Hz deadline wait"
    );
    text
}

#[cfg(test)]
mod tests {
    use super::{Layout, ease_flaps, percentile, write_frame};
    use crate::kitty;
    use crate::render::car::CarVisual;

    #[test]
    fn flap_animation_moves_visibly_between_corner_and_straight_modes() {
        let dt = 1.0 / 60.0;
        let mut open = 0.0f32;
        let mut ticks = 0;
        while open < 0.99 && ticks < 600 {
            open = ease_flaps(open, 1.0, dt);
            ticks += 1;
            assert!((0.0..=1.0).contains(&open));
        }
        assert!(
            (5..=120).contains(&ticks),
            "flaps should open gradually, took {ticks} frames"
        );
        let mut close = 1.0f32;
        let mut close_ticks = 0;
        while close > 0.01 && close_ticks < 600 {
            close = ease_flaps(close, 0.0, dt);
            close_ticks += 1;
        }
        assert!((5..=120).contains(&close_ticks));
        let (corner_front, corner_rear) = CarVisual::flap_angles(false);
        let (straight_front, straight_rear) = CarVisual::flap_angles(true);
        assert!(corner_front > straight_front && corner_rear > straight_rear);
    }

    #[test]
    fn layout_reserves_hud_rows_and_keeps_a_16_by_9_cell_rectangle() {
        let layout = Layout::compute(120, 30).expect("default terminal fits");
        assert_eq!(layout.img_rows, 23);
        assert_eq!(layout.img_cols, 81);
        assert_eq!(layout.img_row0, 5);
        assert_eq!(layout.img_col0, 19);
        assert!(layout.img_row0 + layout.img_rows as usize <= 30 - 2);
        let ratio = layout.img_cols as f64 / (layout.img_rows as f64 * 2.0);
        assert!(
            (ratio - 16.0 / 9.0).abs() < 0.05,
            "pixel aspect ratio {ratio}"
        );
        assert_eq!(layout.top_rows(), vec![0, 1, 2, 3, 4]);
        assert_eq!(layout.bottom_rows(), vec![28, 29]);
    }

    #[test]
    fn layout_centres_when_width_is_the_limit_and_scales_with_the_terminal() {
        let narrow = Layout::compute(70, 40).expect("fits");
        assert_eq!(narrow.img_rows, 19, "70 cols * 9 / 32 = 19 rows");
        assert_eq!(narrow.img_cols, 67, "19 rows * 32 / 9 = 67 cols");
        assert!(narrow.img_col0 == 1);
        let small = Layout::compute(60, 16).expect("minimum terminal fits");
        assert!(small.img_cols >= 1 && small.img_rows >= 4);
        let wide = Layout::compute(200, 60).expect("large terminal fits");
        assert_eq!(wide.img_rows, 53);
        assert!(wide.img_cols <= 200);
    }

    #[test]
    fn tiny_terminals_fall_back_instead_of_crashing() {
        assert!(Layout::compute(40, 24).is_none());
        assert!(Layout::compute(120, 10).is_none());
    }

    #[test]
    fn frame_is_wrapped_in_dec_2026_with_cursor_moved_before_the_image() {
        let layout = Layout::compute(120, 30).expect("fits");
        let mut out = Vec::new();
        write_frame(&mut out, &layout, b"\x1b_Ga=T...", Some("TOP"), Some("BOT")).expect("write");
        let text = String::from_utf8_lossy(&out).into_owned();
        assert!(
            text.starts_with("\x1b[?2026hTOPBOT\x1b[6;20H\x1b_Ga=T"),
            "frame: {text}"
        );
        assert!(text.ends_with("\x1b[?2026l"));
        let opens = text.matches("\x1b[?2026h").count();
        let closes = text.matches("\x1b[?2026l").count();
        assert_eq!((opens, closes), (1, 1));
        assert_eq!(kitty::SYNC_BEGIN, b"\x1b[?2026h");
    }

    #[test]
    fn pit_highlight_tracks_the_player_box_and_pit_phase() {
        use crate::session_ui::load_track;
        use engine::SteeringCalibration;
        use engine::TrackId;
        use engine::car::{Compound, WeatherPreset};
        use engine::input::{ActionState, Preset};
        use engine::session::{PIT_STOP_TICKS, PitPhase, Session, SessionConfig};
        let track = load_track(TrackId::Monza).expect("Monza pack");
        let config = SessionConfig {
            preset: Preset::Beginner,
            calibration: SteeringCalibration::X,
            substeps: 4,
            seed: 130,
            weather: WeatherPreset::Dry,
            compound: Compound::Medium,
        };
        let mut session = Session::new(track.clone(), config);
        let initial = session.snapshot();
        assert_eq!(initial.pit_phase, PitPhase::OnTrack);
        assert!(super::pit_highlight(&track, &initial, 0.0).is_none());

        // Park the car stationary in the player's box.
        let slot = initial.pit_box_slot;
        let box_s = track
            .pit_box_lane_s_m(slot)
            .expect("player box lane station");
        let frame = track.pit_lane_frame(box_s);
        let yaw = frame.tangent_z.atan2(frame.tangent_x);
        session.place_car(frame.x, frame.z, yaw, 0.0, 1);
        session.tick(ActionState::default()); // OnTrack -> InLane
        session.tick(ActionState::default()); // InLane -> Stopped
        let stopped = session.snapshot();
        assert_eq!(stopped.pit_phase, PitPhase::Stopped);
        let red = super::pit_highlight(&track, &stopped, 0.0).expect("stopped highlight");
        assert!(
            red.colour[0] > 0.8 && red.colour[1] < 0.3,
            "stopped highlight should be red: {:?}",
            red.colour
        );
        let pit_box = track.pit_box(slot).expect("box");
        assert!((red.centre.x - pit_box.x as f32).abs() < 1e-3);
        assert!((red.centre.z - pit_box.z as f32).abs() < 1e-3);
        assert!(red.radius > 1.0);

        // Complete the stop: Released shows the green highlight.
        for _ in 0..PIT_STOP_TICKS {
            session.tick(ActionState::default());
        }
        let released = session.snapshot();
        assert_eq!(released.pit_phase, PitPhase::Released);
        let green = super::pit_highlight(&track, &released, 0.0).expect("released highlight");
        assert!(
            green.colour[1] > 0.7 && green.colour[0] < 0.4,
            "released highlight should be green: {:?}",
            green.colour
        );
    }

    #[test]
    fn start_lamps_mask_lights_one_more_lamp_per_red_light_and_clears_after_lights_out() {
        use super::start_lamps_mask;
        use engine::race::RacePhase;
        assert_eq!(start_lamps_mask(RacePhase::PreStart), 0);
        let expected = [
            (1u8, 0b0_0001u8),
            (2, 0b0_0011),
            (3, 0b0_0111),
            (4, 0b0_1111),
            (5, 0b1_1111),
        ];
        for (lit, mask) in expected {
            assert_eq!(
                start_lamps_mask(RacePhase::Lights { lit }),
                mask,
                "Lights {{ lit: {lit} }}"
            );
        }
        assert_eq!(start_lamps_mask(RacePhase::Lights { lit: 0 }), 0);
        assert_eq!(
            start_lamps_mask(RacePhase::Lights { lit: 6 }),
            0b1_1111,
            "more than five lights clamps to the five lamps"
        );
        assert_eq!(start_lamps_mask(RacePhase::Lights { lit: 255 }), 0b1_1111);
        assert_eq!(start_lamps_mask(RacePhase::Racing), 0);
        assert_eq!(start_lamps_mask(RacePhase::Finished), 0);
    }

    #[test]
    fn frame_params_forwards_the_start_lamp_mask() {
        use super::frame_params;
        use crate::render::camera::CameraPose;
        use crate::render::math::Vec3;
        use engine::car::WeatherPreset;
        let camera = CameraPose::look_at(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 0.5, 1.5);
        let params = frame_params(
            &camera,
            &[],
            0,
            Vec3::ZERO,
            0.0,
            WeatherPreset::Dry,
            None,
            0b0_0101,
        );
        assert_eq!(params.start_lamps_lit, 0b0_0101);
    }

    #[test]
    fn weather_presets_select_dry_light_and_heavy_rain_scenes() {
        use crate::render::weather_look;
        use engine::car::WeatherPreset;
        let dry = weather_look(WeatherPreset::Dry);
        let light = weather_look(WeatherPreset::LightRain);
        let heavy = weather_look(WeatherPreset::HeavyRain);
        // Dry draws no rain; Light rain is a lighter wet scene; Heavy rain is
        // fully wet (darker asphalt and heavier rain streaks in the shader).
        assert_eq!(dry.wetness, 0.0);
        assert!(light.wetness > 0.0 && light.wetness < heavy.wetness);
        assert_eq!(heavy.wetness, 1.0);
        assert!(dry.fog_density < light.fog_density);
        assert!(light.fog_density < heavy.fog_density);
        assert!(dry.fog_colour[0] > light.fog_colour[0]);
        assert!(light.fog_colour[0] > heavy.fog_colour[0]);
        assert!(dry.sun_intensity > light.sun_intensity);
        assert!(light.sun_intensity > heavy.sun_intensity);
    }

    #[test]
    fn percentile_uses_nearest_rank() {
        let samples: Vec<f64> = (1..=100).map(|v| v as f64).collect();
        assert_eq!(percentile(&samples, 0.50), 50.0);
        assert_eq!(percentile(&samples, 0.95), 95.0);
        assert_eq!(percentile(&samples, 1.0), 100.0);
        assert_eq!(percentile(&[], 0.95), 0.0);
        assert_eq!(percentile(&[7.0], 0.95), 7.0);
    }

    #[test]
    fn positive_simulation_steer_points_every_cars_front_wheels_left() {
        use super::visual_steer_rad;
        use crate::render::car::{CarMesh, push_car_instances, team_palette};
        use crate::render::math::{Mat4, Vec3};
        let mesh = CarMesh::build();
        let steer_left = visual_steer_rad(0.25);
        assert!(
            steer_left < 0.0,
            "positive simulation steering (left) must become a negative render angle"
        );
        let car = CarVisual {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            yaw: 0.0,
            steer_rad: steer_left,
            wheel_spin_rad: 0.0,
            front_flap_rad: 0.0,
            rear_flap_rad: 0.0,
            pitch_rad: 0.0,
            roll_rad: 0.0,
            palette: team_palette(0, true),
        };
        let right_axis = car.model().transform_vector(Vec3::new(1.0, 0.0, 0.0));
        let forward = Vec3::new(0.0, 0.0, 1.0);

        let mut instances = Vec::new();
        push_car_instances(&mut instances, &mesh, &car);
        let left_wheel = Mat4 {
            m: instances[1].model,
        }
        .transform_vector(forward);
        assert!(
            left_wheel.dot(right_axis) < 0.0,
            "positive simulation steering must point the front wheels left: {left_wheel:?}"
        );

        let steer_right = visual_steer_rad(-0.25);
        assert!(steer_right > 0.0);
        instances.clear();
        push_car_instances(
            &mut instances,
            &mesh,
            &CarVisual {
                steer_rad: steer_right,
                ..car
            },
        );
        let right_wheel = Mat4 {
            m: instances[1].model,
        }
        .transform_vector(forward);
        assert!(
            right_wheel.dot(right_axis) > 0.0,
            "negative simulation steering must point the front wheels right: {right_wheel:?}"
        );
        assert_eq!(visual_steer_rad(1.0), -0.42);
        assert_eq!(visual_steer_rad(-1.0), 0.42);
    }

    #[test]
    fn solo_instances_render_the_ghost_car_in_its_ghost_palette_and_the_team_livery() {
        use super::build_solo_instances;
        use crate::render::car::{
            CarMesh, INSTANCES_PER_CAR, TEAM_PALETTES, ghost_palette, team_palette,
        };
        use crate::session_ui::load_track;
        use engine::car::{Compound, WeatherPreset};
        use engine::log::{InputLog, TrackId};
        use engine::session::{Session, SessionConfig};
        use engine::{ActionState, Preset, SteeringCalibration};

        fn rgb(instance: &crate::render::Instance) -> [f32; 3] {
            [
                instance.primary[0],
                instance.primary[1],
                instance.primary[2],
            ]
        }

        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let config = SessionConfig {
            preset: Preset::Advanced,
            calibration: SteeringCalibration::X,
            substeps: 4,
            seed: 130,
            weather: WeatherPreset::Dry,
            compound: Compound::Soft,
        };
        let mut session = Session::new(track.clone(), config);
        let before = session.snapshot();
        let mesh = CarMesh::build();
        let mut instances = Vec::new();
        build_solo_instances(
            &track,
            &before,
            &before,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0,
            &mut instances,
            &mesh,
        );
        assert_eq!(instances.len(), 1 + INSTANCES_PER_CAR);
        assert_eq!(rgb(&instances[1]), team_palette(0, true).primary);

        let ghost_log = InputLog {
            preset: Preset::Advanced,
            calibration: SteeringCalibration::X,
            substeps: 4,
            seed: 130,
            track: TrackId::Monza,
            weather: WeatherPreset::Dry,
            compound: Compound::Medium,
            actions: vec![ActionState::default(); 2],
        };
        session.attach_ghost(&ghost_log).expect("Ghost attaches");
        let after = session.snapshot();
        build_solo_instances(
            &track,
            &before,
            &after,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0,
            &mut instances,
            &mesh,
        );
        assert_eq!(
            instances.len(),
            1 + 2 * INSTANCES_PER_CAR,
            "player car and Ghost car each emit seven instances"
        );
        let player = rgb(&instances[1]);
        let ghost = rgb(&instances[1 + INSTANCES_PER_CAR]);
        assert_eq!(player, team_palette(0, true).primary);
        assert_eq!(ghost, ghost_palette().primary);
        assert_ne!(ghost, player, "the Ghost has its own distinct palette");
        for (index, palette) in TEAM_PALETTES.iter().enumerate() {
            assert_ne!(
                ghost, palette.primary,
                "the Ghost palette differs from team {index}"
            );
        }

        // The chosen team sets the player's livery.
        build_solo_instances(
            &track,
            &before,
            &before,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1,
            &mut instances,
            &mesh,
        );
        assert_eq!(rgb(&instances[1]), team_palette(1, true).primary);
        assert_ne!(team_palette(1, true).primary, team_palette(0, true).primary);
    }

    #[test]
    fn race_markers_cover_all_twenty_cars_and_draw_the_player_last() {
        use super::race_markers;
        use crate::render::minimap::MarkerRole;
        use crate::session_ui::load_track;
        use engine::SteeringCalibration;
        use engine::TrackId;
        use engine::car::Compound;
        use engine::input::Preset;
        use engine::race::{RaceConfig, RaceSession, SeatConfig};
        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let race = RaceSession::new(track.clone(), RaceConfig::default());
        let snapshot = race.snapshot();
        let markers = race_markers(&snapshot, &snapshot, 0.0);
        let markers = markers.as_slice();
        assert_eq!(markers.len(), engine::RACE_CAR_COUNT);
        assert!(
            matches!(markers[markers.len() - 1].role, MarkerRole::Player),
            "player arrow is drawn last"
        );
        let mut teams = std::collections::BTreeSet::new();
        for marker in &markers[..markers.len() - 1] {
            match marker.role {
                MarkerRole::Opponent(team) => {
                    teams.insert(team);
                }
                other => panic!("expected an opponent dot, got {other:?}"),
            }
        }
        assert_eq!(
            teams.len(),
            engine::roster::TEAM_COUNT,
            "all ten fictional team colours appear on a 20-car grid"
        );

        let seats = [
            SeatConfig {
                team: 0,
                preset: Preset::Advanced,
                calibration: SteeringCalibration::X,
                compound: Compound::Medium,
            },
            SeatConfig {
                team: 4,
                preset: Preset::Advanced,
                calibration: SteeringCalibration::X,
                compound: Compound::Medium,
            },
        ];
        let live = RaceSession::new_live(track, RaceConfig::default(), &seats);
        let live_snapshot = live.snapshot();
        let live_markers = race_markers(&live_snapshot, &live_snapshot, 0.0);
        let live_markers = live_markers.as_slice();
        assert_eq!(live_markers.len(), 2, "live race draws both human seats");
        assert!(matches!(live_markers[0].role, MarkerRole::Opponent(4)));
        assert!(matches!(live_markers[1].role, MarkerRole::Player));
    }

    #[test]
    fn time_trial_markers_include_the_ghost_and_qualifying_shows_only_the_player() {
        use super::frame_markers;
        use crate::render::minimap::MarkerRole;
        use crate::session_ui::load_track;
        use engine::SteeringCalibration;
        use engine::TrackId;
        use engine::car::{Compound, WeatherPreset};
        use engine::input::{ActionState, Preset};
        use engine::log::InputLog;
        use engine::qualifying::QualifyingSession;
        use engine::race::RaceConfig;
        use engine::session::{Session, SessionConfig};

        let track = load_track(TrackId::Monza).expect("Monza pack loads");
        let config = SessionConfig {
            preset: Preset::Advanced,
            calibration: SteeringCalibration::X,
            substeps: 4,
            seed: 130,
            weather: WeatherPreset::Dry,
            compound: Compound::Soft,
        };
        let mut session = Session::new(track.clone(), config);
        let before = session.snapshot();
        let ghost_log = InputLog {
            preset: Preset::Advanced,
            calibration: SteeringCalibration::X,
            substeps: 4,
            seed: 130,
            track: TrackId::Monza,
            weather: WeatherPreset::Dry,
            compound: Compound::Medium,
            actions: vec![ActionState::default(); 2],
        };
        session.attach_ghost(&ghost_log).expect("Ghost attaches");
        let after = session.snapshot();
        let markers = frame_markers(&before, &after, None, None, 0.0);
        let markers = markers.as_slice();
        assert_eq!(markers.len(), 2, "Time Trial draws the player and Ghost");
        assert!(matches!(markers[0].role, MarkerRole::Ghost));
        assert!(matches!(markers[1].role, MarkerRole::Player));

        let qualifying = QualifyingSession::new(track, RaceConfig::default());
        let snapshot = qualifying.snapshot();
        let markers = frame_markers(&snapshot.player, &snapshot.player, None, None, 0.0);
        let markers = markers.as_slice();
        assert_eq!(markers.len(), 1, "Qualifying draws no AI positions");
        assert!(matches!(markers[0].role, MarkerRole::Player));
    }

    #[test]
    #[ignore = "renders minimap preview images to the temp directory with a GPU"]
    fn minimap_preview_png() {
        use super::{build_solo_instances, car_pose, frame_params, solo_markers};
        use crate::render::Renderer;
        use crate::render::camera::CameraRig;
        use crate::render::car::CarMesh;
        use crate::render::minimap::Minimap;
        use crate::render::png::encode_png;
        use crate::render::scenery::build_scenery;
        use crate::session_ui::load_track;
        use engine::SteeringCalibration;
        use engine::TrackId;
        use engine::car::{Compound, WeatherPreset};
        use engine::input::Preset;
        use engine::profile::Camera;
        use engine::session::{Session, SessionConfig};

        let (width, height) = (960u32, 540u32);
        let dir = std::env::temp_dir().join("130r-minimap-preview");
        std::fs::create_dir_all(&dir).expect("preview dir");
        for id in TrackId::SHIPPED {
            let track = load_track(id).expect("shipped track pack loads");
            let config = SessionConfig {
                preset: Preset::Advanced,
                calibration: SteeringCalibration::X,
                substeps: 4,
                seed: 130,
                weather: WeatherPreset::Dry,
                compound: Compound::Medium,
            };
            let mut session = Session::new(track.clone(), config);
            let frame = track.frame(track.length_m() * 0.33);
            let yaw = frame.tangent_z.atan2(frame.tangent_x);
            session.place_car(frame.x, frame.z, yaw, 45.0, 4);
            let snapshot = session.snapshot();
            let world = build_scenery(&track);
            let car_mesh = CarMesh::build();
            let mut renderer = Renderer::new(width, height, &world, &car_mesh).expect("renderer");
            let mut instances = Vec::new();
            build_solo_instances(
                &track,
                &snapshot,
                &snapshot,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                0,
                &mut instances,
                &car_mesh,
            );
            let pose = car_pose(&track, &snapshot);
            let rig = CameraRig::new(Camera::Chase);
            let camera = rig.pose_now(
                &pose,
                (snapshot.speed_kmh / 3.6) as f32,
                width as f32 / height as f32,
            );
            let params = frame_params(
                &camera,
                &instances,
                1,
                pose.position,
                0.5,
                WeatherPreset::Dry,
                None,
                0,
            );
            let mut rendered = Vec::new();
            renderer
                .render_sync(&params, &mut rendered)
                .expect("render");
            let markers = solo_markers(&snapshot, &snapshot, 0.0);
            let mut minimap = Minimap::new(&track);
            for (toggle, suffix) in [(false, "local"), (true, "full")] {
                if toggle {
                    minimap.toggle_mode();
                }
                let mut pixels = rendered.clone();
                minimap.compose(&mut pixels, width, height, &markers);
                let png = encode_png(width, height, &pixels).expect("png");
                let path = dir.join(format!("minimap-{}-{suffix}-preview.png", id.label()));
                std::fs::write(&path, png).expect("write preview");
                println!("{}", path.display());
            }
        }
    }
}
