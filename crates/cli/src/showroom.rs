//! 3D showroom hero for the Paddock opening screens (first run and main menu).
//!
//! Owns the showroom lifecycle: the display capability decision, the live
//! showroom (offscreen renderer fed by `render::showroom`, Kitty presenter
//! ladder shared memory → temp file → inline zlib, per-frame terminal write
//! inside DEC 2026 synchronized output) and its fallback to the Textmode info
//! card. The Paddock loop in `main.rs` polls key input between frame deadlines,
//! so the hero animates only while the opening screen is idle.

use std::io::{self, Write};
use std::time::{Duration, Instant};

use engine::profile::{DisplayOverride, Settings};

use crate::caps::{self, Capability, DisplayPath, EnvHints};
use crate::debug_log;
use crate::kitty::{self, FrameSize};
use crate::paddock::Rect;
use crate::presenter::Presenter;
use crate::render::car::{CarMesh, INSTANCES_PER_CAR, team_palette};
use crate::render::showroom as scene;
use crate::render::{Instance, Renderer};
use crate::view3d;

/// Hero animation target, frames per second. The slow turntable and light
/// sweep read smoothly at thirty frames per second, at half the idle terminal
/// cost of the 60 fps driving session loop.
pub const TARGET_FPS: u64 = 30;
/// Time between hero frames.
pub const FRAME_PERIOD: Duration = Duration::from_nanos(1_000_000_000 / TARGET_FPS);

/// Smallest cell rectangle that gets the 3D hero; narrower or shorter
/// rectangles keep the Textmode info card.
pub const MIN_COLS: usize = 38;
/// Smallest cell rectangle height that gets the 3D hero.
pub const MIN_ROWS: usize = 16;
/// Internal frame height rendered per terminal row; a 26-row hero renders at
/// 520 px. Clamped so small terminals stay legible and big ones stay cheap.
const PIXELS_PER_ROW: u32 = 20;
const MIN_FRAME_HEIGHT: u32 = 360;
const MAX_FRAME_HEIGHT: u32 = 720;

/// Cell rectangle and internal pixel size of one showroom hero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShowroomLayout {
    /// Cell rectangle in the terminal grid: columns, rows and top-left cell.
    pub cell: Rect,
    /// Internal frame width, pixels.
    pub width: u32,
    /// Internal frame height, pixels.
    pub height: u32,
}

impl ShowroomLayout {
    /// Fits a frame inside the right-hand `cell` rectangle. The pixel size
    /// follows the cell rectangle's 1:2 cell aspect, so the image is not
    /// stretched when the terminal scales it into `c` columns × `r` rows.
    pub fn fit(cell: Rect) -> Option<Self> {
        if cell.w < MIN_COLS || cell.h < MIN_ROWS {
            return None;
        }
        let height = (cell.h as u32 * PIXELS_PER_ROW).clamp(MIN_FRAME_HEIGHT, MAX_FRAME_HEIGHT);
        let width = (height as f32 * cell.w as f32 / (cell.h as f32 * 2.0)).round() as u32;
        Some(Self {
            cell,
            width: width.max(1),
            height,
        })
    }

    /// Frame aspect ratio (width / height).
    pub fn aspect(self) -> f32 {
        self.width as f32 / self.height.max(1) as f32
    }

    fn frame_size(self) -> FrameSize {
        FrameSize {
            width: self.width,
            height: self.height,
            cols: self.cell.w as u32,
            rows: self.cell.h as u32,
        }
    }
}

/// True when the chosen display path for `display_override` is the 3D view.
pub fn wants_hero(capability: &Capability, display_override: DisplayOverride) -> bool {
    caps::chosen_display(capability, display_override) == DisplayPath::ThreeDView
}

/// Why a showroom frame could not be presented.
pub enum TickError {
    /// Writing to the terminal failed; the caller surfaces it like any other
    /// terminal error.
    Terminal(io::Error),
    /// Rendering or encoding failed; the caller stops the hero and falls back
    /// silently to the Textmode info card.
    Stopped,
}

/// A live showroom hero: renderer, presenter and the fixed cell rectangle.
pub struct Showroom {
    layout: ShowroomLayout,
    presenter: Presenter,
    renderer: Renderer,
    car_mesh: CarMesh,
    instances: Vec<Instance>,
    pixels: Vec<u8>,
    wire: Vec<u8>,
    team: u8,
    /// When the steady-state frame loop started (after the first-frame reply).
    started: Instant,
    /// Frames written to the terminal, including the first handshake frame.
    sent_frames: u64,
    /// Frames presented by the steady-state loop.
    steady_frames: u64,
    work_samples: Vec<f64>,
}

impl Showroom {
    /// Builds the showroom scene and renderer, then presents the first frame
    /// and walks the medium ladder until a terminal accepts one. Any failure
    /// returns `Err` with no image left on the terminal.
    pub fn start(
        capability: &Capability,
        layout: ShowroomLayout,
        team: u8,
    ) -> Result<Self, String> {
        // Test seam (debug builds only): lets a PTY test check the renderer
        // failure fallback without breaking the GPU.
        #[cfg(debug_assertions)]
        if std::env::var_os("130R_SHOWROOM_NO_GPU").is_some() {
            return Err("renderer failed: 130R_SHOWROOM_NO_GPU test hook".to_string());
        }
        let studio = scene::studio_mesh();
        let car_mesh = CarMesh::build();
        let renderer = Renderer::new(layout.width, layout.height, &studio, &car_mesh)
            .map_err(|err| format!("renderer failed: {err}"))?;
        let presenter = Presenter::new(view3d::presenter_config(capability));
        let mut showroom = Self {
            layout,
            presenter,
            renderer,
            car_mesh,
            instances: Vec::with_capacity(1 + INSTANCES_PER_CAR),
            pixels: Vec::new(),
            wire: Vec::new(),
            team,
            started: Instant::now(),
            sent_frames: 0,
            steady_frames: 0,
            work_samples: Vec::new(),
        };
        showroom
            .render(0.0)
            .map_err(|err| format!("first frame failed: {err}"))?;
        let size = showroom.layout.frame_size();
        loop {
            match showroom.presenter.encode(&showroom.pixels, size) {
                Ok(wire) => {
                    showroom
                        .write_frame(&wire)
                        .map_err(|err| format!("terminal write failed: {err}"))?;
                    if !showroom.presenter.needs_reply() {
                        break;
                    }
                    if showroom.presenter.await_first_frame_reply() {
                        showroom.presenter.mark_established();
                        break;
                    }
                    debug_log::log(&format!(
                        "showroom: {} refused or silent; trying the next medium",
                        showroom.presenter.medium().label()
                    ));
                    if !showroom.presenter.next_medium() {
                        return Err("no frame medium accepted".to_string());
                    }
                }
                Err(err) => {
                    debug_log::log(&format!(
                        "showroom: {} encode failed ({err}); trying the next medium",
                        showroom.presenter.medium().label()
                    ));
                    if !showroom.presenter.next_medium() {
                        return Err(format!("no frame medium usable: {err}"));
                    }
                }
            }
        }
        showroom.started = Instant::now();
        debug_log::log(&format!(
            "showroom: first frame OK on {} (cell {}x{} at {},{} px {}x{})",
            showroom.presenter.medium().label(),
            layout.cell.w,
            layout.cell.h,
            layout.cell.x,
            layout.cell.y,
            layout.width,
            layout.height
        ));
        Ok(showroom)
    }

    /// Switches the livery to `team` (the player's chosen team, with the
    /// bright yellow player marker) and logs the change.
    pub fn set_team(&mut self, team: u8) {
        if self.team == team {
            return;
        }
        self.team = team;
        let palette = team_palette(usize::from(team), true);
        debug_log::log(&format!(
            "showroom: livery team={team} primary={:.2},{:.2},{:.2} marker={:.2},{:.2},{:.2}",
            palette.primary[0],
            palette.primary[1],
            palette.primary[2],
            palette.marker[0],
            palette.marker[1],
            palette.marker[2],
        ));
    }

    /// Renders one showroom frame at animation time `time_s` into `pixels`.
    fn render(&mut self, time_s: f32) -> Result<(), String> {
        let camera = scene::camera_pose(self.layout.aspect());
        scene::build_instances(&mut self.instances, &self.car_mesh, self.team, time_s);
        {
            let params = scene::frame_params(&camera, &self.instances, time_s);
            self.renderer.submit(0, &params)?;
        }
        self.renderer.readback(0, &mut self.pixels)
    }

    /// Writes one synchronized frame: DEC 2026 begin, cursor moved to the hero
    /// cell rectangle, the Kitty image escape, DEC 2026 end.
    fn write_frame(&mut self, wire: &[u8]) -> io::Result<()> {
        self.wire.clear();
        self.wire.extend_from_slice(kitty::SYNC_BEGIN);
        let _ = write!(
            self.wire,
            "\x1b[{};{}H",
            self.layout.cell.y + 1,
            self.layout.cell.x + 1
        );
        self.wire.extend_from_slice(wire);
        self.wire.extend_from_slice(kitty::SYNC_END);
        {
            let mut out = io::stdout().lock();
            out.write_all(&self.wire)?;
            out.flush()?;
        }
        self.sent_frames += 1;
        Ok(())
    }

    /// Renders, encodes and writes the next animation frame.
    pub fn present_next(&mut self, now: Instant) -> Result<(), TickError> {
        let work_started = Instant::now();
        let time_s = now.saturating_duration_since(self.started).as_secs_f32();
        if let Err(err) = self.render(time_s) {
            debug_log::log(&format!("showroom: render failed: {err}"));
            return Err(TickError::Stopped);
        }
        let size = self.layout.frame_size();
        let wire = match self.presenter.encode(&self.pixels, size) {
            Ok(wire) => wire,
            Err(err) => {
                debug_log::log(&format!("showroom: frame encode failed: {err}"));
                return Err(TickError::Stopped);
            }
        };
        self.write_frame(&wire).map_err(TickError::Terminal)?;
        self.steady_frames += 1;
        self.work_samples
            .push(work_started.elapsed().as_secs_f64() * 1000.0);
        Ok(())
    }
}

impl Drop for Showroom {
    fn drop(&mut self) {
        if self.sent_frames == 0 {
            return;
        }
        {
            let mut out = io::stdout().lock();
            let _ = out.write_all(kitty::DELETE_ALL_IMAGES);
            let _ = out.flush();
        }
        let elapsed = self.started.elapsed().as_secs_f64();
        let fps = self.steady_frames as f64 / elapsed.max(1e-6);
        let p50 = view3d::percentile(&self.work_samples, 0.5);
        let p95 = view3d::percentile(&self.work_samples, 0.95);
        debug_log::log(&format!(
            "showroom: stop frames={} elapsed={:.2} s fps={fps:.1} work_p50_ms={p50:.2} work_p95_ms={p95:.2}",
            self.steady_frames, elapsed
        ));
    }
}

/// Owns the opening-screen hero decision and the live showroom, if any.
pub struct MenuHero {
    capability: Option<Capability>,
    last_override: Option<DisplayOverride>,
    failed_override: Option<DisplayOverride>,
    live: Option<Showroom>,
}

impl MenuHero {
    pub fn new() -> Self {
        Self {
            capability: None,
            last_override: None,
            failed_override: None,
            live: None,
        }
    }

    /// True while a showroom hero is live.
    pub fn active(&self) -> bool {
        self.live.is_some()
    }

    /// Cell rectangle of the live hero, if any.
    pub fn cell(&self) -> Option<Rect> {
        self.live.as_ref().map(|live| live.layout.cell)
    }

    /// True when the opening screen may show the hero: the rectangle fits, the
    /// display override is not forced Textmode, the terminal is 3D-view
    /// capable and neither the renderer nor the frame media failed for this
    /// override. The active Kitty graphics probe runs at most once per process;
    /// forced Textmode and non-candidates never probe.
    pub fn ready(&mut self, display_override: DisplayOverride, rect: Option<Rect>) -> bool {
        if self.last_override != Some(display_override) {
            self.last_override = Some(display_override);
            self.failed_override = None;
        }
        let Some(rect) = rect else {
            return false;
        };
        if ShowroomLayout::fit(rect).is_none() {
            return false;
        }
        if display_override == DisplayOverride::Textmode {
            return false;
        }
        if self.failed_override == Some(display_override) {
            return false;
        }
        let capability = self.capability.get_or_insert_with(|| {
            let hints = EnvHints::from_env();
            caps::detect_graphics(&hints, true)
        });
        wants_hero(capability, display_override)
    }

    /// Starts the live showroom in `rect` with the chosen `team` livery and
    /// presents the first frame. On failure the image is removed and the
    /// override is marked so the menu keeps the Textmode info card without
    /// retrying on every key press.
    pub fn start(
        &mut self,
        display_override: DisplayOverride,
        rect: Option<Rect>,
        team: u8,
    ) -> Result<(), String> {
        let Some(rect) = rect else {
            return Err("no showroom rectangle".to_string());
        };
        let Some(layout) = ShowroomLayout::fit(rect) else {
            return Err("showroom rectangle too small".to_string());
        };
        let Some(capability) = self.capability.as_ref() else {
            return Err("terminal capability was not checked".to_string());
        };
        match Showroom::start(capability, layout, team) {
            Ok(live) => {
                let palette = team_palette(usize::from(team), true);
                debug_log::log(&format!(
                    "showroom: start cell={}x{} at {},{} px={}x{} team={team} primary={:.2},{:.2},{:.2} marker={:.2},{:.2},{:.2}",
                    layout.cell.w,
                    layout.cell.h,
                    layout.cell.x,
                    layout.cell.y,
                    layout.width,
                    layout.height,
                    palette.primary[0],
                    palette.primary[1],
                    palette.primary[2],
                    palette.marker[0],
                    palette.marker[1],
                    palette.marker[2],
                ));
                self.live = Some(live);
                Ok(())
            }
            Err(err) => {
                debug_log::log(&format!(
                    "showroom: unavailable ({err}); using the Textmode info card"
                ));
                self.failed_override = Some(display_override);
                Err(err)
            }
        }
    }

    /// Stops the hero: deletes the terminal image, cleans up presenter
    /// resources and drops the renderer.
    pub fn stop(&mut self) {
        self.live = None;
    }

    /// Syncs the live livery with `team` and presents the next frame.
    pub fn tick(&mut self, team: u8, now: Instant) -> Result<(), TickError> {
        let Some(live) = self.live.as_mut() else {
            return Err(TickError::Stopped);
        };
        live.set_team(team);
        live.present_next(now)
    }
}

/// Team shown in the hero: the Player profile's chosen team, or the default
/// team on first run before any Player profile exists.
pub fn hero_team(settings: Option<&Settings>) -> u8 {
    settings.map_or(Settings::default().team, |settings| settings.team)
}

#[cfg(test)]
mod tests {
    use super::{MenuHero, ShowroomLayout, TARGET_FPS, hero_team, wants_hero};
    use crate::caps::{Capability, EnvHints, classify_env};
    use crate::paddock::Rect;
    use engine::profile::{DisplayOverride, Settings};

    fn capability(probe: Option<bool>) -> Capability {
        let hints = EnvHints {
            term: Some("xterm-ghostty".to_string()),
            term_program: Some("ghostty".to_string()),
            term_program_version: Some("1.4.0".to_string()),
            colorterm: Some("truecolor".to_string()),
            kitty_window_id: None,
            tmux: None,
            ssh_connection: None,
            stdout_is_tty: true,
            stdin_is_tty: true,
        };
        Capability {
            env: classify_env(&hints),
            graphics_probe: probe,
            key_release_probe: None,
        }
    }

    #[test]
    fn showroom_layout_follows_the_cell_rectangle_aspect_and_gates_small_rects() {
        // Main menu at 120x30: 68x26 cells right column.
        let main = ShowroomLayout::fit(Rect::new(51, 2, 68, 26)).expect("main menu fits");
        assert_eq!((main.width, main.height), (680, 520));
        assert_eq!(main.cell, Rect::new(51, 2, 68, 26));
        assert!((main.aspect() - 68.0 / 52.0).abs() < 0.002);

        // First run at 120x30: 54x26 cells.
        let first = ShowroomLayout::fit(Rect::new(65, 2, 54, 26)).expect("first run fits");
        assert_eq!((first.width, first.height), (540, 520));

        // Minimum wide layout: 108x22.
        let min_main = ShowroomLayout::fit(Rect::new(51, 1, 56, 20)).expect("minimum menu fits");
        assert_eq!((min_main.width, min_main.height), (560, 400));
        let min_first =
            ShowroomLayout::fit(Rect::new(65, 1, 42, 20)).expect("minimum first run fits");
        assert_eq!((min_first.width, min_first.height), (420, 400));

        // Roomier terminal clamps the frame height.
        let big = ShowroomLayout::fit(Rect::new(51, 2, 78, 38)).expect("big menu fits");
        assert_eq!(big.height, 720);
        assert_eq!(big.width, 739);
        let wide = ShowroomLayout::fit(Rect::new(0, 0, 120, 42)).expect("wide fits");
        assert_eq!((wide.width, wide.height), (1029, 720));

        // The pixel aspect tracks the cell aspect across the whole range.
        for (w, h) in [(38, 16), (42, 20), (54, 26), (68, 26), (78, 38), (120, 44)] {
            let layout = ShowroomLayout::fit(Rect::new(0, 0, w, h)).expect("cell fits");
            let cell_aspect = w as f32 / (h as f32 * 2.0);
            assert!(
                (layout.aspect() - cell_aspect).abs() < 0.01,
                "stretched aspect for {w}x{h}: {} vs {cell_aspect}",
                layout.aspect()
            );
            assert!(layout.height >= 360 && layout.height <= 720);
        }

        // Too narrow or too short keeps the info card.
        assert!(ShowroomLayout::fit(Rect::new(0, 0, 37, 20)).is_none());
        assert!(ShowroomLayout::fit(Rect::new(0, 0, 38, 15)).is_none());
        assert!(ShowroomLayout::fit(Rect::new(0, 0, 0, 20)).is_none());
        assert!(ShowroomLayout::fit(Rect::new(0, 0, 38, 0)).is_none());
    }

    #[test]
    fn hero_needs_a_successful_graphics_probe_and_an_unforced_display_path() {
        let ok = capability(Some(true));
        let failed = capability(Some(false));
        let unprobed = capability(None);
        assert!(wants_hero(&ok, DisplayOverride::Auto));
        assert!(wants_hero(&ok, DisplayOverride::ThreeD));
        assert!(!wants_hero(&ok, DisplayOverride::Textmode));
        assert!(!wants_hero(&failed, DisplayOverride::Auto));
        assert!(!wants_hero(&failed, DisplayOverride::ThreeD));
        assert!(!wants_hero(&unprobed, DisplayOverride::Auto));
        assert!(!wants_hero(&unprobed, DisplayOverride::ThreeD));
    }

    #[test]
    fn menu_hero_gates_on_override_size_and_failure_without_touching_the_gpu() {
        let mut hero = MenuHero::new();
        assert!(!hero.active());
        assert_eq!(hero.cell(), None);
        // Forced Textmode is refused before any probe or rectangle work.
        assert!(!hero.ready(DisplayOverride::Textmode, Some(Rect::new(51, 2, 68, 26))));
        // No rectangle or a too-small rectangle is refused without a probe.
        let mut fresh = MenuHero::new();
        assert!(!fresh.ready(DisplayOverride::Auto, None));
        assert!(!fresh.ready(DisplayOverride::Auto, Some(Rect::new(0, 0, 20, 10))));
        assert!(fresh.capability.is_none(), "no probe for a narrow terminal");
        // Starting without a checked capability is a silent error, not a panic.
        assert!(fresh.start(DisplayOverride::Auto, None, 0).is_err());
        // The default hero frame rate sits inside the agreed 30-60 fps.
        assert!((30..=60).contains(&TARGET_FPS));
    }

    #[test]
    fn first_run_uses_the_default_team_until_a_profile_is_saved() {
        assert_eq!(hero_team(None), Settings::default().team);
        let settings = Settings {
            team: 4,
            ..Settings::default()
        };
        assert_eq!(hero_team(Some(&settings)), 4);
    }
}
