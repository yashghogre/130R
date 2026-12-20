use std::cell::OnceCell;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use engine::car::{Compound, WeatherPreset};
use engine::career::{CAREER_CALENDAR, CAREER_ROUND_COUNT, Career};
use engine::input::{Action, Key, Layout, Preset, SteeringCalibration};
use engine::log::TrackId;
use engine::profile::{
    DisplayOverride, MAX_VOLUME, Profile, VOLUME_STEP, default_config_dir, validate_name,
};
use engine::race::{AiDifficulty, RaceConfig, RaceDistance, official_lap_count};
use engine::roster::{TEAMS, selected_team};
use engine::sim::DEFAULT_SUBSTEPS;
use engine::teams::{cycle_team, team_name};
use engine::track::TrackGeometry;
use engine::{InputLog, RACE_CAR_COUNT};

mod audio_demo;
mod audio_out;
mod caps;
mod debug_log;
mod doctor;
mod drive;
mod gallery;
mod keyboard;
mod kitty;
mod paddock;
mod presenter;
mod race_ui;
mod render;
mod session_ui;
mod showroom;
mod terminal;
mod textmode;
mod tier;
mod view3d;

use paddock::{HeaderProfile, MenuItem, SelectionPage, SideCard, TextLine};
use terminal::TerminalGuard;
use textmode::{
    ColourMode, Grid, INK_ACCENT, INK_BAD, INK_DIM, INK_GOOD, INK_LABEL, INK_VALUE, Ink,
};

const USAGE: &str = "\
130R - a formula racing game for the terminal

Usage:
  130r                          Start the game
  130r doctor                   Check terminal 3D view support and how to get it
  130r drive [options]          Drive the car-feel prototype on the flat test track
  130r replay <log>             Replay a recorded input log headlessly
  130r gallery --out <dir>      Render the 3D view screenshot gallery to PNG files
  130r audio-demo --out <wav>   Render the procedural sound demo to a WAV file
  130r spike2                   Print the Spike 2 car-feel evidence tables
  130r --help                   Print this help
  130r --version                Print the version

Gallery options:
  --out <dir>                   Directory for the PNG frames (required)
  --width <px>  --height <px>   Frame size (default 960x540)

Drive options:
  --preset beginner|advanced    Control scheme (default advanced)
  --steer x|y                   Steering calibration A/B profile (default x)
  --log <file>                  Save the canonical per-tick input log on exit
  --substeps <1..=32>           Tyre-force substeps per 2 ms tick (default 4)

Options:
  -h, --help      Print this help
  -V, --version   Print the version
";

const MAIN_ITEMS: &[&str] = &[
    "Time Trial",
    "Quick Race",
    "Grand Prix",
    "Career",
    "Records",
    "Settings",
    "Quit",
];

/// One-line description of each highlighted main-menu item, in `MAIN_ITEMS`
/// order. Uses the glossary words (Time Trial, Ghost, Weather preset, ...).
const MAIN_DESCRIPTIONS: [&str; 7] = [
    "A solo session against the clock. Your best lap is saved as a Ghost.",
    "Pick circuit, Race distance, AI difficulty and grid slot, then go straight to lights out.",
    "Qualifying sets the grid, then comes the race.",
    "One season of five Grand Prix rounds with your team.",
    "Best laps and sector times for every circuit and Weather preset.",
    "Rename driver, rebind keys, camera, display, sound and volume.",
    "Leave the Paddock and return to the terminal.",
];
/// Footer hints for the main menu; `Press q to quit` is part of the product
/// wording checked by PTY tests.
const MAIN_HINTS: &str = "Up/Down move   Enter select   Press q to quit   Ctrl-C quit";
/// Footer hints for the first-run welcome screen.
const FIRST_RUN_HINTS: &str = "Enter save   Ctrl-C quit";

const MENU_TIME_TRIAL: usize = 0;
const MENU_QUICK_RACE: usize = 1;
const MENU_GRAND_PRIX: usize = 2;
const MENU_CAREER: usize = 3;
const MENU_RECORDS: usize = 4;
const MENU_SETTINGS: usize = 5;
const MENU_QUIT: usize = 6;
const SETTINGS_ITEMS: usize = 8;
/// Tabs on the Career calendar/standings screen between rounds.
const CAREER_HUB_TABS: usize = 3;
/// Standings tabs on the Career season end screen.
const CAREER_SEASON_TABS: usize = 2;
const NAME_ERROR: &str = "Name must be 1-16 printable characters.";
/// Scheme choices in the Time Trial setup: (name, one-line summary).
const SCHEME_ITEMS: [(&str, &str); 2] = [
    ("Beginner", "aids on, full racing line, WASD plus Boost"),
    ("Advanced", "aids off, full 2026 controls"),
];
/// Weather preset choices in the Time Trial setup: (name, one-line summary).
const WEATHER_ITEMS: [(&str, &str); 3] = [
    ("Dry", "full grip; pick a dry Compound"),
    (
        "Light rain",
        "intermediates fitted; less grip, longer braking",
    ),
    ("Heavy rain", "wets fitted; least grip, longest braking"),
];
/// Dry Compound choices in the Time Trial setup (Medium is the default).
const COMPOUND_ITEMS: [(&str, &str); 3] = [
    ("Soft", "most grip, fastest Tyre wear"),
    ("Medium", "balanced grip and wear (default)"),
    ("Hard", "least dry grip, slowest Tyre wear"),
];
/// Index of the default dry Compound (Medium) in `COMPOUND_ITEMS`.
const DEFAULT_COMPOUND_INDEX: usize = 1;
/// Race distance labels and one-line summaries for the Quick Race setup.
const DISTANCE_SUMMARIES: [&str; 3] = ["3 laps", "5 laps", "official lap count"];
/// AI difficulty one-line summaries for the Quick Race setup.
const DIFFICULTY_SUMMARIES: [&str; 4] = [
    "slower, less consistent, more mistakes",
    "balanced (default)",
    "faster, more consistent",
    "fastest, most consistent",
];
/// Grid slot labels: 1 is pole, 20 is last on the 20-car Quick Race grid.
fn grid_slot_label(slot: u8) -> &'static str {
    match slot {
        1 => "pole",
        20 => "last",
        _ => "grid",
    }
}

/// Quick Race setup choices. Every field is a picker index except the grid
/// slot; the defaults are Monza, Beginner, Short, Pro, Dry, Medium, team 0
/// and last on the 20-car grid.
#[derive(Debug, Clone, Copy)]
struct QuickRaceChoices {
    track_index: usize,
    scheme_index: usize,
    distance_index: usize,
    difficulty_index: usize,
    weather_index: usize,
    compound_index: usize,
    team_index: usize,
    grid_slot: u8,
}

impl Default for QuickRaceChoices {
    fn default() -> Self {
        Self {
            track_index: 0,
            // Beginner is the default; Advanced is one Right press away.
            scheme_index: 0,
            distance_index: 0,
            difficulty_index: 1,
            weather_index: 0,
            compound_index: DEFAULT_COMPOUND_INDEX,
            team_index: 0,
            grid_slot: RACE_CAR_COUNT as u8,
        }
    }
}

/// Rows of the Grand Prix setup: the Quick Race rows without Grid slot
/// (Qualifying sets the grid).
const GRAND_PRIX_ROW_COUNT: usize = QuickRaceChoices::ROW_COUNT - 1;

impl QuickRaceChoices {
    const ROW_COUNT: usize = 8;

    fn track_id(&self) -> TrackId {
        TrackId::SHIPPED[self.track_index.min(TrackId::SHIPPED.len() - 1)]
    }

    fn preset(&self) -> Preset {
        if self.scheme_index == 0 {
            Preset::Beginner
        } else {
            Preset::Advanced
        }
    }

    fn distance(&self) -> RaceDistance {
        RaceDistance::ALL[self.distance_index.min(RaceDistance::ALL.len() - 1)]
    }

    fn difficulty(&self) -> AiDifficulty {
        AiDifficulty::ALL[self.difficulty_index.min(AiDifficulty::ALL.len() - 1)]
    }

    fn weather(&self) -> WeatherPreset {
        WeatherPreset::ALL[self.weather_index.min(WeatherPreset::ALL.len() - 1)]
    }

    fn compound(&self) -> Compound {
        Compound::DRY[self.compound_index.min(Compound::DRY.len() - 1)]
    }

    /// Cycles the value of row `selected` by `delta` (+1 right, -1 left).
    /// The starting Compound only applies in Dry; wet presets force it.
    fn adjust(&mut self, selected: usize, delta: i8) {
        let step = |index: usize, len: usize| -> usize {
            ((index as i8 + delta).rem_euclid(len as i8)) as usize
        };
        match selected {
            0 => self.track_index = step(self.track_index, TrackId::SHIPPED.len()),
            1 => self.scheme_index = step(self.scheme_index, SCHEME_ITEMS.len()),
            2 => self.distance_index = step(self.distance_index, RaceDistance::ALL.len()),
            3 => self.difficulty_index = step(self.difficulty_index, AiDifficulty::ALL.len()),
            4 => self.weather_index = step(self.weather_index, WeatherPreset::ALL.len()),
            5 => {
                if self.weather() == WeatherPreset::Dry {
                    self.compound_index = step(self.compound_index, Compound::DRY.len());
                }
            }
            6 => self.team_index = step(self.team_index, TEAMS.len()),
            7 => {
                let max = RACE_CAR_COUNT as i16;
                let next = (i16::from(self.grid_slot) + i16::from(delta)).clamp(1, max);
                self.grid_slot = next as u8;
            }
            _ => {}
        }
    }

    fn value_text(&self, row: usize) -> String {
        match row {
            0 => self.track_id().display_name().to_string(),
            1 => format!(
                "{:<9} {}",
                self.preset().name(),
                SCHEME_ITEMS[if self.scheme_index == 0 { 0 } else { 1 }].1
            ),
            2 => format!(
                "{:<9} {}",
                self.distance().label(),
                match self.distance() {
                    RaceDistance::Full => format!(
                        "{} laps (official)",
                        official_lap_count(self.track_id().label())
                    ),
                    other => DISTANCE_SUMMARIES[match other {
                        RaceDistance::Short => 0,
                        RaceDistance::Standard => 1,
                        RaceDistance::Full => 2,
                    }]
                    .to_string(),
                }
            ),
            3 => format!(
                "{:<9} {}",
                self.difficulty().label(),
                DIFFICULTY_SUMMARIES[self.difficulty_index.min(DIFFICULTY_SUMMARIES.len() - 1)]
            ),
            4 => {
                let weather = self.weather();
                let index = WeatherPreset::ALL
                    .iter()
                    .position(|preset| *preset == weather)
                    .unwrap_or(0);
                format!("{:<9} {}", WEATHER_ITEMS[index].0, WEATHER_ITEMS[index].1)
            }
            5 => {
                let weather = self.weather();
                if weather == WeatherPreset::Dry {
                    let index = self.compound_index.min(COMPOUND_ITEMS.len() - 1);
                    format!("{:<9} {}", COMPOUND_ITEMS[index].0, COMPOUND_ITEMS[index].1)
                } else {
                    format!(
                        "{:<9} forced by {}",
                        weather.starting_compound(Compound::Medium).label(),
                        weather.label()
                    )
                }
            }
            6 => {
                let team = selected_team(self.team_index as u8);
                format!("{:<22} teammate {}", team.name, team.drivers[1])
            }
            7 => format!(
                "{} of {} ({})",
                self.grid_slot,
                RACE_CAR_COUNT,
                grid_slot_label(self.grid_slot)
            ),
            _ => String::new(),
        }
    }

    /// Race configuration for the chosen options: Quick Race uses the chosen
    /// Grid slot; Grand Prix ignores it because Qualifying sets the grid.
    fn race_config(&self, seed: u64) -> RaceConfig {
        RaceConfig {
            preset: self.preset(),
            calibration: SteeringCalibration::X,
            substeps: DEFAULT_SUBSTEPS,
            seed,
            weather: self.weather(),
            compound: self.compound(),
            distance: self.distance(),
            difficulty: self.difficulty(),
            team: self.team_index as u8,
            grid_slot: self.grid_slot,
        }
    }
}

const QUICK_RACE_ROW_LABELS: [&str; QuickRaceChoices::ROW_COUNT] = [
    "Circuit",
    "Scheme",
    "Race distance",
    "AI difficulty",
    "Weather preset",
    "Starting Compound",
    "Team",
    "Grid slot",
];

/// Rows of the Career setup: every choice is locked for the whole season.
const CAREER_ROW_COUNT: usize = 5;
const CAREER_ROW_LABELS: [&str; CAREER_ROW_COUNT] = [
    "Team",
    "Scheme",
    "Race distance",
    "AI difficulty",
    "Starting Compound",
];

/// Career setup choices (picker indices into the existing label tables). The
/// defaults match Grand Prix setup: Asterion Motorsport, Beginner, Short, Pro,
/// Medium.
#[derive(Debug, Clone, Copy)]
struct CareerChoices {
    team_index: usize,
    scheme_index: usize,
    distance_index: usize,
    difficulty_index: usize,
    compound_index: usize,
}

impl Default for CareerChoices {
    fn default() -> Self {
        Self {
            team_index: 0,
            scheme_index: 0,
            distance_index: 0,
            difficulty_index: 1,
            compound_index: DEFAULT_COMPOUND_INDEX,
        }
    }
}

impl CareerChoices {
    fn preset(&self) -> Preset {
        if self.scheme_index == 0 {
            Preset::Beginner
        } else {
            Preset::Advanced
        }
    }

    fn distance(&self) -> RaceDistance {
        RaceDistance::ALL[self.distance_index.min(RaceDistance::ALL.len() - 1)]
    }

    fn difficulty(&self) -> AiDifficulty {
        AiDifficulty::ALL[self.difficulty_index.min(AiDifficulty::ALL.len() - 1)]
    }

    fn compound(&self) -> Compound {
        Compound::DRY[self.compound_index.min(Compound::DRY.len() - 1)]
    }

    /// Cycles the value of row `selected` by `delta` (+1 right, -1 left).
    fn adjust(&mut self, selected: usize, delta: i8) {
        let step = |index: usize, len: usize| -> usize {
            ((index as i8 + delta).rem_euclid(len as i8)) as usize
        };
        match selected {
            0 => self.team_index = step(self.team_index, TEAMS.len()),
            1 => self.scheme_index = step(self.scheme_index, SCHEME_ITEMS.len()),
            2 => self.distance_index = step(self.distance_index, RaceDistance::ALL.len()),
            3 => self.difficulty_index = step(self.difficulty_index, AiDifficulty::ALL.len()),
            4 => self.compound_index = step(self.compound_index, Compound::DRY.len()),
            _ => {}
        }
    }

    fn value_text(&self, row: usize) -> String {
        match row {
            0 => {
                let team = selected_team(self.team_index as u8);
                format!("{:<22} teammate {}", team.name, team.drivers[1])
            }
            1 => format!(
                "{:<9} {}",
                self.preset().name(),
                SCHEME_ITEMS[if self.scheme_index == 0 { 0 } else { 1 }].1
            ),
            2 => {
                let distance = self.distance();
                let detail = match distance {
                    RaceDistance::Full => "official lap count per circuit".to_string(),
                    other => DISTANCE_SUMMARIES[match other {
                        RaceDistance::Short => 0,
                        RaceDistance::Standard => 1,
                        RaceDistance::Full => 2,
                    }]
                    .to_string(),
                };
                format!("{:<9} {detail}", distance.label())
            }
            3 => format!(
                "{:<9} {}",
                self.difficulty().label(),
                DIFFICULTY_SUMMARIES[self.difficulty_index.min(DIFFICULTY_SUMMARIES.len() - 1)]
            ),
            4 => {
                let index = self.compound_index.min(COMPOUND_ITEMS.len() - 1);
                format!("{:<9} {}", self.compound().label(), COMPOUND_ITEMS[index].1)
            }
            _ => String::new(),
        }
    }

    /// Builds the Career season with these locked settings and `seed`.
    fn career(&self, seed: u64) -> Career {
        Career::new(
            seed,
            self.team_index as u8,
            self.difficulty(),
            self.distance(),
            self.preset(),
            self.compound(),
        )
    }
}

/// Career seed: `130R_RACE_SEED` when set (used by tests), otherwise the
/// default seed 130.
fn career_seed() -> u64 {
    std::env::var("130R_RACE_SEED")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(race_ui::DEFAULT_RACE_SEED)
}

fn main() -> ExitCode {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Put the terminal back before the default hook prints the panic.
        terminal::restore();
        default_hook(info);
    }));

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => run_game(),
        Some("-h") | Some("--help") if args.len() == 1 => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("-V") | Some("--version") if args.len() == 1 => {
            println!("130r {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("doctor") if args.len() == 1 => {
            println!("{}", doctor::report());
            ExitCode::SUCCESS
        }
        Some("drive") => run_drive(&args[1..]),
        Some("gallery") => run_gallery(&args[1..]),
        Some("audio-demo") => run_audio_demo(&args[1..]),
        Some("replay") => run_replay(&args[1..]),
        Some("spike2") if args.len() == 1 => {
            print!("{}", engine::eval::spike2_evidence());
            ExitCode::SUCCESS
        }
        Some(arg) if arg.starts_with('-') => {
            eprintln!("130r: unknown argument '{arg}'");
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
        Some(arg) => {
            eprintln!("130r: unknown command '{arg}'");
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn run_game() -> ExitCode {
    // Diagnostic hook used to measure the 3D view inside a real terminal:
    // skips the menu and the Player profile and starts the Monza Time Trial
    // directly (set 130R_CIRCUIT=monaco for Monaco). Pair it with
    // 130R_BENCH_FRAMES and 130R_FRAME_STATS.
    if std::env::var_os("130R_AUTOSTART").is_some() {
        let _guard = match TerminalGuard::enter() {
            Ok(guard) => guard,
            Err(err) => {
                eprintln!("130r: terminal error: {err}");
                return ExitCode::FAILURE;
            }
        };
        let settings = engine::profile::Settings::default();
        let track_id = std::env::var("130R_CIRCUIT")
            .ok()
            .and_then(|value| TrackId::for_circuit(&value.to_ascii_lowercase()))
            .unwrap_or(TrackId::Monza);
        let weather = std::env::var("130R_WEATHER")
            .ok()
            .and_then(|value| value.parse::<WeatherPreset>().ok())
            .unwrap_or(WeatherPreset::Dry);
        return match session_ui::run(
            track_id,
            Preset::Advanced,
            weather,
            Compound::Medium,
            0,
            &settings.bindings,
            &settings,
            None,
        ) {
            Ok(_) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("130r: {err}");
                ExitCode::FAILURE
            }
        };
    }
    // Diagnostic hook for measuring the 20-car Quick Race in the 3D view:
    // skips the menu and the Player profile and starts the Monza Quick Race
    // with the default config. Pair it with 130R_BENCH_FRAMES and
    // 130R_FRAME_STATS.
    if std::env::var_os("130R_AUTOSTART_RACE").is_some() {
        let _guard = match TerminalGuard::enter() {
            Ok(guard) => guard,
            Err(err) => {
                eprintln!("130r: terminal error: {err}");
                return ExitCode::FAILURE;
            }
        };
        let settings = engine::profile::Settings::default();
        let config = RaceConfig::default();
        return match race_ui::run(
            TrackId::Monza,
            config,
            &settings.bindings,
            &settings,
            "Bench",
        ) {
            Ok(_) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("130r: {err}");
                ExitCode::FAILURE
            }
        };
    }
    let dir = default_config_dir();
    let loaded = match Profile::load_from_dir(&dir) {
        Ok(loaded) => loaded,
        Err(err) => {
            eprintln!("130r: {err}");
            return ExitCode::FAILURE;
        }
    };

    match game_ui(dir, loaded) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("130r: {err}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Continue,
    Quit,
}

enum Screen {
    FirstRun {
        input: String,
        error: Option<String>,
    },
    MainMenu {
        selected: usize,
        message: Option<String>,
    },
    CircuitPicker {
        selected: usize,
    },
    SchemePicker {
        track_index: usize,
        selected: usize,
    },
    Records,
    WeatherPicker {
        track_index: usize,
        preset: Preset,
        selected: usize,
    },
    CompoundPicker {
        track_index: usize,
        preset: Preset,
        selected: usize,
    },
    QuickRaceSetup {
        selected: usize,
        choices: QuickRaceChoices,
    },
    GrandPrixSetup {
        selected: usize,
        choices: QuickRaceChoices,
    },
    CareerSetup {
        selected: usize,
        choices: CareerChoices,
        /// True when the player confirmed replacing the active Career.
        overwrite: bool,
    },
    CareerRoundIntro,
    CareerHub {
        tab: usize,
    },
    CareerSeasonEnd {
        tab: usize,
    },
    CareerConfirmNew,
    Settings {
        selected: usize,
        message: Option<String>,
    },
    Rename {
        input: String,
        error: Option<String>,
    },
    KeyBindings {
        layout: usize,
        action: usize,
        capturing: bool,
        message: Option<String>,
    },
}

struct App {
    dir: PathBuf,
    profile: Option<Profile>,
    screen: Screen,
    colour: ColourMode,
    /// Lazily loaded track packs for the Paddock mini maps (one slot per
    /// shipped circuit, in `TrackId::SHIPPED` order).
    tracks: Vec<OnceCell<Option<TrackGeometry>>>,
}

/// Terminal size in cells, clamped like the Paddock grid.
fn terminal_size() -> (usize, usize) {
    let (cols, rows) = crossterm::terminal::size().unwrap_or((120, 30));
    (usize::from(cols).max(1), usize::from(rows).max(1))
}

fn game_ui(dir: PathBuf, loaded: Option<Profile>) -> Result<(), String> {
    let screen = if loaded.is_some() {
        Screen::MainMenu {
            selected: 0,
            message: None,
        }
    } else {
        Screen::FirstRun {
            input: String::new(),
            error: None,
        }
    };
    let colour = ColourMode::detect();
    let mut app = App {
        dir,
        profile: loaded,
        screen,
        colour,
        tracks: (0..TrackId::SHIPPED.len())
            .map(|_| OnceCell::new())
            .collect(),
    };

    let _guard = TerminalGuard::enter().map_err(|err| format!("terminal error: {err}"))?;
    if !paddock::skip_splash() {
        run_splash(colour)?;
    }

    // Opening-screen hero: the first frame and its transport handshake happen
    // before the menu text is drawn, so keys typed in response to the menu are
    // never read by the reply wait. When the hero is inactive the loop below
    // blocks on input exactly like every other Paddock screen.
    let mut hero = showroom::MenuHero::new();
    let (mut cols, mut rows) = terminal_size();
    let rect = if app.is_opening_screen() {
        app.opening_rect(cols, rows)
    } else {
        None
    };
    if rect.is_some() && hero.ready(app.display_override(), rect) {
        let _ = hero.start(app.display_override(), rect, app.showroom_team());
    }
    app.draw(hero.active())
        .map_err(|err| format!("terminal error: {err}"))?;
    let mut next_frame = hero.active().then(Instant::now);

    // Test seam: lets the PTY test check that a panic restores the terminal.
    // Compiled out of release builds.
    #[cfg(debug_assertions)]
    if std::env::var_os("130R_PANIC_AFTER_TITLE").is_some() {
        panic!("deliberate test panic inside the terminal UI");
    }

    loop {
        // Wait for input: with the hero live, wake at the next frame deadline;
        // otherwise block until an event arrives.
        let event = match next_frame {
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if event::poll(remaining).map_err(|err| format!("terminal error: {err}"))? {
                    Some(event::read().map_err(|err| format!("terminal error: {err}"))?)
                } else {
                    None
                }
            }
            None => Some(event::read().map_err(|err| format!("terminal error: {err}"))?),
        };

        let mut redraw = false;
        if let Some(event) = event {
            match event {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    let flow = app.handle_key(key)?;
                    if flow == Flow::Quit {
                        hero.stop();
                        return Ok(());
                    }
                    redraw = true;
                }
                Event::Resize(_, _) => {
                    let size = terminal_size();
                    cols = size.0;
                    rows = size.1;
                    redraw = true;
                }
                _ => {}
            }
        }

        // Redraw text only when input changed the screen or the terminal size
        // changed; hero frames never re-send the text grid.
        if redraw {
            let rect = if app.is_opening_screen() {
                app.opening_rect(cols, rows)
            } else {
                None
            };
            if hero.cell().is_some() && hero.cell() != rect {
                hero.stop();
            }
            let mut will_show = hero.active();
            if !will_show
                && rect.is_some()
                && hero.ready(app.display_override(), rect)
                && hero
                    .start(app.display_override(), rect, app.showroom_team())
                    .is_ok()
            {
                will_show = true;
            }
            if hero.active() != will_show {
                hero.stop();
            }
            app.draw(will_show)
                .map_err(|err| format!("terminal error: {err}"))?;
            if hero.active() {
                // A fresh text grid was just written; place the next frame now.
                next_frame = Some(Instant::now());
            } else {
                next_frame = None;
            }
        }

        // Animation tick: only the hero image frame is rendered and sent.
        if let Some(deadline) = next_frame {
            let now = Instant::now();
            if now >= deadline {
                match hero.tick(app.showroom_team(), now) {
                    Ok(()) => {}
                    Err(showroom::TickError::Terminal(err)) => {
                        return Err(format!("terminal error: {err}"));
                    }
                    Err(showroom::TickError::Stopped) => {
                        hero.stop();
                        next_frame = None;
                        app.draw(false)
                            .map_err(|err| format!("terminal error: {err}"))?;
                        continue;
                    }
                }
                let due = deadline + showroom::FRAME_PERIOD;
                let after = Instant::now();
                next_frame = Some(if due <= after {
                    after + showroom::FRAME_PERIOD
                } else {
                    due
                });
            }
        }
    }
}

/// Plays the short launch splash: animated wordmark, checkered stripes and
/// five start lights. Any key press skips it at once; it also ends on its own
/// after `SPLASH_FRAMES` frames (about one second).
fn run_splash(colour: ColourMode) -> Result<(), String> {
    let mut out = io::stdout().lock();
    'frames: for frame in 0..paddock::SPLASH_FRAMES {
        let (cols, rows) = crossterm::terminal::size().unwrap_or((120, 30));
        let cols = usize::from(cols).max(1);
        let rows = usize::from(rows).max(1);
        let mut grid = Grid::new(cols, rows);
        paddock::draw_splash(&mut grid, frame);
        let mut ansi = String::new();
        grid.render(colour, &mut ansi);
        out.write_all(ansi.as_bytes())
            .and_then(|()| out.flush())
            .map_err(|err| format!("terminal error: {err}"))?;
        let deadline = Instant::now() + Duration::from_millis(paddock::SPLASH_FRAME_MS);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let ready = event::poll(remaining).map_err(|err| format!("terminal error: {err}"))?;
            if !ready {
                break;
            }
            match event::read().map_err(|err| format!("terminal error: {err}"))? {
                Event::Key(_) => return Ok(()),
                Event::Resize(_, _) => {
                    // Redraw immediately at the new size and hold the timing.
                    continue 'frames;
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn plain_char(key: &KeyEvent, c: char) -> bool {
    !key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::ALT)
        && !c.is_control()
}

/// Turns a captured key press into a bindable key. Esc is handled by the caller.
pub(crate) fn key_from_event(key: &KeyEvent) -> Option<Key> {
    match key.code {
        KeyCode::Char(c) if plain_char(key, c) => Some(Key::from_char(c)),
        KeyCode::Esc => Some(Key::Esc),
        KeyCode::Enter => Some(Key::Enter),
        KeyCode::Tab => Some(Key::Tab),
        KeyCode::Backspace => Some(Key::Backspace),
        KeyCode::Up => Some(Key::Up),
        KeyCode::Down => Some(Key::Down),
        KeyCode::Left => Some(Key::Left),
        KeyCode::Right => Some(Key::Right),
        _ => None,
    }
}

impl App {
    /// True on the two opening screens that can host the 3D showroom hero.
    fn is_opening_screen(&self) -> bool {
        matches!(
            self.screen,
            Screen::FirstRun { .. } | Screen::MainMenu { .. }
        )
    }

    /// Display override chosen in Settings (Auto before any Player profile).
    fn display_override(&self) -> DisplayOverride {
        self.profile
            .as_ref()
            .map_or(DisplayOverride::Auto, |profile| {
                profile.settings.display_override
            })
    }

    /// Team shown in the showroom hero: the Player profile's chosen team, or
    /// the default team on first run before a profile exists.
    fn showroom_team(&self) -> u8 {
        showroom::hero_team(self.profile.as_ref().map(|profile| &profile.settings))
    }

    /// Right-hand column rectangle of the current opening screen at
    /// `cols`×`rows`, computed from the same Paddock shell the draw uses; `None`
    /// on every other screen and when the wide layout leaves no column.
    fn opening_rect(&self, cols: usize, rows: usize) -> Option<paddock::Rect> {
        let mut scratch = Grid::new(cols, rows);
        match &self.screen {
            Screen::FirstRun { .. } => {
                let shell = paddock::begin(&mut scratch, cols, rows, None, FIRST_RUN_HINTS);
                paddock::first_run_rect(&shell)
            }
            Screen::MainMenu { .. } => {
                let header = self.header();
                let shell = paddock::begin(&mut scratch, cols, rows, header.as_ref(), MAIN_HINTS);
                paddock::showroom_rect(&shell)
            }
            _ => None,
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> Result<Flow, String> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Ok(Flow::Quit);
        }

        let career_exists = self.profile.as_ref().is_some_and(|p| p.career.is_some());
        let career_complete = self
            .profile
            .as_ref()
            .and_then(|p| p.career.as_ref())
            .is_some_and(Career::is_complete);
        let mut start_session: Option<(usize, Preset, WeatherPreset, Compound)> = None;
        let mut start_race: Option<QuickRaceChoices> = None;
        let mut start_grand_prix: Option<QuickRaceChoices> = None;
        let mut create_career: Option<(CareerChoices, bool)> = None;
        let mut open_round_intro = false;
        let mut start_career_round = false;
        match &mut self.screen {
            Screen::FirstRun { input, error } => match key.code {
                KeyCode::Enter => match Profile::new(input) {
                    Ok(profile) => {
                        profile
                            .save_to_dir(&self.dir)
                            .map_err(|err| err.to_string())?;
                        self.profile = Some(profile);
                        self.screen = Screen::MainMenu {
                            selected: 0,
                            message: None,
                        };
                    }
                    Err(_) => *error = Some(NAME_ERROR.to_string()),
                },
                KeyCode::Backspace => {
                    input.pop();
                    *error = None;
                }
                KeyCode::Char(c) if plain_char(&key, c) => {
                    input.push(c);
                    *error = None;
                }
                _ => {}
            },
            Screen::MainMenu { selected, .. } => match key.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(MAIN_ITEMS.len() - 1),
                KeyCode::Enter => match *selected {
                    MENU_TIME_TRIAL => {
                        self.screen = Screen::CircuitPicker { selected: 0 };
                    }
                    MENU_QUICK_RACE => {
                        self.screen = Screen::QuickRaceSetup {
                            selected: 0,
                            choices: QuickRaceChoices::default(),
                        };
                    }
                    MENU_GRAND_PRIX => {
                        self.screen = Screen::GrandPrixSetup {
                            selected: 0,
                            choices: QuickRaceChoices::default(),
                        };
                    }
                    MENU_CAREER => {
                        self.screen = if !career_exists {
                            Screen::CareerSetup {
                                selected: 0,
                                choices: CareerChoices::default(),
                                overwrite: false,
                            }
                        } else if career_complete {
                            Screen::CareerSeasonEnd { tab: 0 }
                        } else {
                            Screen::CareerHub { tab: 0 }
                        };
                    }
                    MENU_RECORDS => {
                        self.screen = Screen::Records;
                    }
                    MENU_SETTINGS => {
                        self.screen = Screen::Settings {
                            selected: 0,
                            message: None,
                        }
                    }
                    MENU_QUIT => return Ok(Flow::Quit),
                    _ => {}
                },
                KeyCode::Char('q') | KeyCode::Char('Q') => return Ok(Flow::Quit),
                _ => {}
            },
            Screen::CircuitPicker { selected } => match key.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => {
                    *selected = (*selected + 1).min(TrackId::SHIPPED.len() - 1);
                }
                KeyCode::Esc => {
                    self.screen = Screen::MainMenu {
                        selected: MENU_TIME_TRIAL,
                        message: None,
                    };
                }
                KeyCode::Enter => {
                    self.screen = Screen::SchemePicker {
                        track_index: (*selected).min(TrackId::SHIPPED.len() - 1),
                        // Beginner is the default; Advanced is one Down away.
                        selected: 0,
                    };
                }
                _ => {}
            },
            Screen::SchemePicker {
                track_index,
                selected,
            } => match key.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(SCHEME_ITEMS.len() - 1),
                KeyCode::Left | KeyCode::Right => {
                    let Some(profile) = self.profile.as_mut() else {
                        return Ok(Flow::Continue);
                    };
                    let delta = if key.code == KeyCode::Left { -1 } else { 1 };
                    profile.settings.team = cycle_team(profile.settings.team, delta);
                    profile
                        .save_to_dir(&self.dir)
                        .map_err(|err| err.to_string())?;
                }
                KeyCode::Esc => {
                    self.screen = Screen::CircuitPicker {
                        selected: *track_index,
                    };
                }
                KeyCode::Enter => {
                    let track_index = (*track_index).min(TrackId::SHIPPED.len() - 1);
                    let preset = if *selected == 0 {
                        Preset::Beginner
                    } else {
                        Preset::Advanced
                    };
                    self.screen = Screen::WeatherPicker {
                        track_index,
                        preset,
                        selected: 0,
                    };
                }
                _ => {}
            },
            Screen::WeatherPicker {
                track_index,
                preset,
                selected,
            } => match key.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(WeatherPreset::ALL.len() - 1),
                KeyCode::Esc => {
                    self.screen = Screen::SchemePicker {
                        track_index: *track_index,
                        selected: if *preset == Preset::Beginner { 0 } else { 1 },
                    };
                }
                KeyCode::Enter => {
                    let weather = WeatherPreset::ALL[(*selected).min(WeatherPreset::ALL.len() - 1)];
                    if weather == WeatherPreset::Dry {
                        self.screen = Screen::CompoundPicker {
                            track_index: *track_index,
                            preset: *preset,
                            selected: DEFAULT_COMPOUND_INDEX,
                        };
                    } else {
                        // Wet presets force intermediates or wets for every car.
                        start_session = Some((*track_index, *preset, weather, Compound::Medium));
                    }
                }
                _ => {}
            },
            Screen::CompoundPicker {
                track_index,
                preset,
                selected,
            } => match key.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(Compound::DRY.len() - 1),
                KeyCode::Esc => {
                    self.screen = Screen::WeatherPicker {
                        track_index: *track_index,
                        preset: *preset,
                        selected: 0,
                    };
                }
                KeyCode::Enter => {
                    let compound = Compound::DRY[(*selected).min(Compound::DRY.len() - 1)];
                    start_session = Some((*track_index, *preset, WeatherPreset::Dry, compound));
                }
                _ => {}
            },
            Screen::QuickRaceSetup { selected, choices } => match key.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => {
                    *selected = (*selected + 1).min(QuickRaceChoices::ROW_COUNT - 1);
                }
                KeyCode::Left => choices.adjust(*selected, -1),
                KeyCode::Right => choices.adjust(*selected, 1),
                KeyCode::Esc => {
                    self.screen = Screen::MainMenu {
                        selected: 1,
                        message: None,
                    };
                }
                KeyCode::Enter => start_race = Some(*choices),
                _ => {}
            },
            Screen::GrandPrixSetup { selected, choices } => match key.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(GRAND_PRIX_ROW_COUNT - 1),
                KeyCode::Left => choices.adjust(*selected, -1),
                KeyCode::Right => choices.adjust(*selected, 1),
                KeyCode::Esc => {
                    self.screen = Screen::MainMenu {
                        selected: MENU_GRAND_PRIX,
                        message: None,
                    };
                }
                KeyCode::Enter => start_grand_prix = Some(*choices),
                _ => {}
            },
            Screen::CareerSetup {
                selected,
                choices,
                overwrite,
            } => match key.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(CAREER_ROW_COUNT - 1),
                KeyCode::Left => choices.adjust(*selected, -1),
                KeyCode::Right => choices.adjust(*selected, 1),
                KeyCode::Esc => {
                    self.screen = if career_exists {
                        if career_complete {
                            Screen::CareerSeasonEnd { tab: 0 }
                        } else {
                            Screen::CareerHub { tab: 0 }
                        }
                    } else {
                        Screen::MainMenu {
                            selected: MENU_CAREER,
                            message: None,
                        }
                    };
                }
                KeyCode::Enter => create_career = Some((*choices, *overwrite)),
                _ => {}
            },
            Screen::CareerRoundIntro => match key.code {
                KeyCode::Enter => start_career_round = true,
                KeyCode::Esc => {
                    self.screen = if career_complete {
                        Screen::CareerSeasonEnd { tab: 0 }
                    } else {
                        Screen::CareerHub { tab: 0 }
                    };
                }
                _ => {}
            },
            Screen::CareerHub { tab } => match key.code {
                KeyCode::Left => *tab = (*tab + CAREER_HUB_TABS - 1) % CAREER_HUB_TABS,
                KeyCode::Right => *tab = (*tab + 1) % CAREER_HUB_TABS,
                KeyCode::Enter => open_round_intro = true,
                KeyCode::Esc => {
                    self.screen = Screen::MainMenu {
                        selected: MENU_CAREER,
                        message: None,
                    };
                }
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    self.screen = Screen::CareerConfirmNew;
                }
                _ => {}
            },
            Screen::CareerSeasonEnd { tab } => match key.code {
                KeyCode::Left => *tab = (*tab + CAREER_SEASON_TABS - 1) % CAREER_SEASON_TABS,
                KeyCode::Right => *tab = (*tab + 1) % CAREER_SEASON_TABS,
                KeyCode::Enter | KeyCode::Esc => {
                    self.screen = Screen::MainMenu {
                        selected: MENU_CAREER,
                        message: None,
                    };
                }
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    self.screen = Screen::CareerConfirmNew;
                }
                _ => {}
            },
            Screen::CareerConfirmNew => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.screen = Screen::CareerSetup {
                        selected: 0,
                        choices: CareerChoices::default(),
                        overwrite: true,
                    };
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.screen = if career_complete {
                        Screen::CareerSeasonEnd { tab: 0 }
                    } else {
                        Screen::CareerHub { tab: 0 }
                    };
                }
                _ => {}
            },
            Screen::Records => match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') | KeyCode::Char('Q') => {
                    self.screen = Screen::MainMenu {
                        selected: MENU_RECORDS,
                        message: None,
                    };
                }
                _ => {}
            },
            Screen::Settings { selected, message } => match key.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(SETTINGS_ITEMS - 1),
                KeyCode::Esc => {
                    self.screen = Screen::MainMenu {
                        selected: MENU_SETTINGS,
                        message: None,
                    };
                }
                KeyCode::Enter | KeyCode::Left | KeyCode::Right => {
                    let Some(profile) = self.profile.as_mut() else {
                        return Ok(Flow::Continue);
                    };
                    match *selected {
                        0 if key.code == KeyCode::Enter => {
                            self.screen = Screen::Rename {
                                input: String::new(),
                                error: None,
                            };
                        }
                        1 if key.code == KeyCode::Enter => {
                            self.screen = Screen::KeyBindings {
                                layout: 0,
                                action: 0,
                                capturing: false,
                                message: None,
                            };
                        }
                        2 => {
                            profile.settings.camera = profile.settings.camera.next();
                            profile
                                .save_to_dir(&self.dir)
                                .map_err(|err| err.to_string())?;
                            *message = Some(format!(
                                "Camera set to {}.",
                                profile.settings.camera.label()
                            ));
                        }
                        3 => {
                            profile.settings.display_override =
                                profile.settings.display_override.next();
                            profile
                                .save_to_dir(&self.dir)
                                .map_err(|err| err.to_string())?;
                            *message = Some(format!(
                                "Display set to {}.",
                                profile.settings.display_override.label()
                            ));
                        }
                        4 => {
                            profile.settings.resolution_tier =
                                profile.settings.resolution_tier.next();
                            profile
                                .save_to_dir(&self.dir)
                                .map_err(|err| err.to_string())?;
                            *message = Some(format!(
                                "Resolution set to {}.",
                                profile.settings.resolution_tier.label()
                            ));
                        }
                        5 => {
                            profile.settings.sound_on = !profile.settings.sound_on;
                            profile
                                .save_to_dir(&self.dir)
                                .map_err(|err| err.to_string())?;
                            *message = Some(format!(
                                "Sound set to {}.",
                                if profile.settings.sound_on {
                                    "On"
                                } else {
                                    "Off"
                                }
                            ));
                        }
                        6 => {
                            let volume = profile.settings.volume.min(MAX_VOLUME);
                            profile.settings.volume = if key.code == KeyCode::Left {
                                volume.saturating_sub(VOLUME_STEP)
                            } else {
                                volume.saturating_add(VOLUME_STEP).min(MAX_VOLUME)
                            };
                            profile
                                .save_to_dir(&self.dir)
                                .map_err(|err| err.to_string())?;
                            *message = Some(format!("Volume set to {}%.", profile.settings.volume));
                        }
                        7 if key.code == KeyCode::Enter => {
                            self.screen = Screen::MainMenu {
                                selected: MENU_SETTINGS,
                                message: None,
                            };
                        }
                        _ => {}
                    }
                }
                _ => {}
            },
            Screen::Rename { input, error } => match key.code {
                KeyCode::Enter => match validate_name(input) {
                    Ok(name) => {
                        let Some(profile) = self.profile.as_mut() else {
                            return Ok(Flow::Continue);
                        };
                        profile.rename(&name).map_err(|err| err.to_string())?;
                        profile
                            .save_to_dir(&self.dir)
                            .map_err(|err| err.to_string())?;
                        self.screen = Screen::Settings {
                            selected: 0,
                            message: Some(format!("Name changed to {name}.")),
                        };
                    }
                    Err(_) => *error = Some(NAME_ERROR.to_string()),
                },
                KeyCode::Backspace => {
                    input.pop();
                    *error = None;
                }
                KeyCode::Esc => {
                    self.screen = Screen::Settings {
                        selected: 0,
                        message: None,
                    };
                }
                KeyCode::Char(c) if plain_char(&key, c) => {
                    input.push(c);
                    *error = None;
                }
                _ => {}
            },
            Screen::KeyBindings {
                layout,
                action,
                capturing,
                message,
            } => {
                if *capturing {
                    if key.code == KeyCode::Esc {
                        *capturing = false;
                        *message = Some("Rebind cancelled.".to_string());
                    } else if let Some(new_key) = key_from_event(&key) {
                        let layout_value = Layout::ALL[*layout];
                        let action_value = Action::ALL[*action];
                        let Some(profile) = self.profile.as_mut() else {
                            return Ok(Flow::Continue);
                        };
                        match profile
                            .settings
                            .bindings
                            .rebind(layout_value, action_value, new_key)
                        {
                            Ok(()) => {
                                profile
                                    .save_to_dir(&self.dir)
                                    .map_err(|err| err.to_string())?;
                                *capturing = false;
                                *message = Some(format!(
                                    "{} is now {} in {}.",
                                    action_value.label(),
                                    new_key,
                                    layout_value.label()
                                ));
                            }
                            Err(conflict) => {
                                *capturing = false;
                                *message = Some(format!(
                                    "{} is already bound to {} in {}. Binding not changed.",
                                    conflict.key,
                                    conflict.action.label(),
                                    layout_value.label()
                                ));
                            }
                        }
                    } else {
                        *capturing = false;
                        *message = Some("That key cannot be bound.".to_string());
                    }
                } else {
                    match key.code {
                        KeyCode::Up => *action = action.saturating_sub(1),
                        KeyCode::Down => {
                            *action = (*action + 1).min(Action::ALL.len() - 1);
                        }
                        KeyCode::Left => *layout = layout.saturating_sub(1),
                        KeyCode::Right => {
                            *layout = (*layout + 1).min(Layout::ALL.len() - 1);
                        }
                        KeyCode::Enter => {
                            *capturing = true;
                            *message = None;
                        }
                        KeyCode::Esc => {
                            self.screen = Screen::Settings {
                                selected: 1,
                                message: None,
                            };
                        }
                        _ => {}
                    }
                }
            }
        }
        if let Some((track_index, preset, weather, compound)) = start_session {
            return self.start_session(track_index, preset, weather, compound);
        }
        if let Some(choices) = start_race {
            return self.start_race(choices);
        }
        if let Some(choices) = start_grand_prix {
            return self.start_grand_prix(choices);
        }
        if let Some((choices, overwrite)) = create_career {
            return self.create_career(choices, overwrite);
        }
        if open_round_intro {
            self.open_round_intro()?;
        }
        if start_career_round {
            return self.start_career_round();
        }
        Ok(Flow::Continue)
    }

    /// Creates the Career from the setup choices, saves it, reveals Round 1's
    /// weather and shows the round intro. `overwrite` is true only after the
    /// player confirmed replacing the active Career.
    fn create_career(&mut self, choices: CareerChoices, overwrite: bool) -> Result<Flow, String> {
        let career = choices.career(career_seed());
        let dir = self.dir.clone();
        {
            let Some(profile) = self.profile.as_mut() else {
                return Err("the Player profile is missing".to_string());
            };
            profile
                .start_career(career, overwrite)
                .map_err(|err| err.to_string())?;
            profile.save_to_dir(&dir).map_err(|err| err.to_string())?;
        }
        self.open_round_intro()?;
        Ok(Flow::Continue)
    }

    /// Reveals the current round's weather once (kept from here for Qualifying
    /// and the race), saves it in the Player profile and shows the round intro.
    fn open_round_intro(&mut self) -> Result<(), String> {
        let dir = self.dir.clone();
        {
            let Some(profile) = self.profile.as_mut() else {
                return Err("the Player profile is missing".to_string());
            };
            let Some(career) = profile.career.as_mut() else {
                return Err("there is no active Career".to_string());
            };
            career.reveal_weather();
            profile.save_to_dir(&dir).map_err(|err| err.to_string())?;
        }
        self.screen = Screen::CareerRoundIntro;
        Ok(())
    }

    /// Runs the next Career round: Qualifying, classification, race and
    /// results. The completed round is locked and auto-saved at the flag;
    /// quitting mid-round records nothing. Returns to the hub, season end
    /// screen or main menu when the round flow ends.
    fn start_career_round(&mut self) -> Result<Flow, String> {
        let dir = self.dir.clone();
        let player_name = self
            .profile
            .as_ref()
            .ok_or("the Player profile is missing")?
            .name
            .clone();
        let settings = self
            .profile
            .as_ref()
            .ok_or("the Player profile is missing")?
            .settings
            .clone();
        let (round, track_id, config) = {
            let career = self
                .profile
                .as_ref()
                .and_then(|profile| profile.career.as_ref())
                .ok_or("there is no active Career")?;
            if career.is_complete() {
                return Err("the Career season is already complete".to_string());
            }
            let weather = career
                .current_weather()
                .ok_or("the round weather has not been revealed")?;
            let track_id = career.current_track().ok_or("there is no next round")?;
            (
                career.current_round(),
                track_id,
                career.race_config(weather),
            )
        };
        let Some(profile) = self.profile.as_mut() else {
            return Err("the Player profile is missing".to_string());
        };
        let mut record = |snapshot: &engine::race::RaceSnapshot| -> Result<(), String> {
            let career = profile.career.as_mut().ok_or("there is no active Career")?;
            career
                .record_round(snapshot)
                .map_err(|err| err.to_string())?;
            profile.save_to_dir(&dir).map_err(|err| err.to_string())?;
            Ok(())
        };
        let outcome = race_ui::run_career_round(
            track_id,
            config,
            round,
            &settings.bindings,
            &settings,
            &player_name,
            &mut record,
        )?;
        match outcome {
            race_ui::CareerRoundOutcome::Completed => {
                let complete = self
                    .profile
                    .as_ref()
                    .and_then(|profile| profile.career.as_ref())
                    .is_some_and(Career::is_complete);
                self.screen = if complete {
                    Screen::CareerSeasonEnd { tab: 0 }
                } else {
                    Screen::CareerHub { tab: 0 }
                };
                Ok(Flow::Continue)
            }
            race_ui::CareerRoundOutcome::QuitToMenu => {
                self.screen = Screen::MainMenu {
                    selected: MENU_CAREER,
                    message: None,
                };
                Ok(Flow::Continue)
            }
            race_ui::CareerRoundOutcome::QuitApp => Ok(Flow::Quit),
        }
    }

    /// Starts the chosen Time Trial session and returns to the main menu when
    /// it ends (or quits the app on Ctrl-C).
    fn start_session(
        &mut self,
        track_index: usize,
        preset: Preset,
        weather: WeatherPreset,
        compound: Compound,
    ) -> Result<Flow, String> {
        let track_index = track_index.min(TrackId::SHIPPED.len() - 1);
        let track_id = TrackId::SHIPPED[track_index];
        let settings = self.profile().settings.clone();
        let dir = self.dir.clone();
        let Some(profile) = self.profile.as_mut() else {
            return Err("the Player profile is missing".to_string());
        };
        let keeper = session_ui::RecordKeeper { profile, dir: &dir };
        let outcome = session_ui::run(
            track_id,
            preset,
            weather,
            compound,
            settings.team,
            &settings.bindings,
            &settings,
            Some(keeper),
        )?;
        self.screen = Screen::MainMenu {
            selected: MENU_TIME_TRIAL,
            message: None,
        };
        Ok(match outcome {
            session_ui::SessionOutcome::QuitToMenu => Flow::Continue,
            session_ui::SessionOutcome::QuitApp => Flow::Quit,
        })
    }

    /// Starts the chosen Quick Race and returns to the main menu when it
    /// ends (or quits the app on Ctrl-C).
    fn start_race(&mut self, choices: QuickRaceChoices) -> Result<Flow, String> {
        let seed = std::env::var("130R_RACE_SEED")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(race_ui::DEFAULT_RACE_SEED);
        let config = choices.race_config(seed);
        let settings = self.profile().settings.clone();
        let player_name = self.profile().name.clone();
        let outcome = race_ui::run(
            choices.track_id(),
            config,
            &settings.bindings,
            &settings,
            &player_name,
        )?;
        self.screen = Screen::MainMenu {
            selected: MENU_QUICK_RACE,
            message: None,
        };
        Ok(match outcome {
            session_ui::SessionOutcome::QuitToMenu => Flow::Continue,
            session_ui::SessionOutcome::QuitApp => Flow::Quit,
        })
    }

    /// Starts the chosen Grand Prix (Qualifying, then the race from the
    /// Qualifying grid) and returns to the main menu when it ends (or quits
    /// the app on Ctrl-C).
    fn start_grand_prix(&mut self, choices: QuickRaceChoices) -> Result<Flow, String> {
        let seed = std::env::var("130R_RACE_SEED")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(race_ui::DEFAULT_RACE_SEED);
        let config = choices.race_config(seed);
        let settings = self.profile().settings.clone();
        let player_name = self.profile().name.clone();
        let outcome = race_ui::run_grand_prix(
            choices.track_id(),
            config,
            &settings.bindings,
            &settings,
            &player_name,
        )?;
        self.screen = Screen::MainMenu {
            selected: MENU_GRAND_PRIX,
            message: None,
        };
        Ok(match outcome {
            session_ui::SessionOutcome::QuitToMenu => Flow::Continue,
            session_ui::SessionOutcome::QuitApp => Flow::Quit,
        })
    }

    /// Draws the whole Paddock grid and writes it to the terminal. With
    /// `hero_active` the opening screens leave the showroom column empty (the
    /// live 3D hero sits there instead of the Textmode info card).
    fn draw(&self, hero_active: bool) -> io::Result<()> {
        let (cols, rows) = terminal_size();
        let mut grid = Grid::new(cols, rows);
        match &self.screen {
            Screen::FirstRun { input, error } => {
                self.draw_first_run(&mut grid, cols, rows, input, error.as_deref(), hero_active);
            }
            Screen::MainMenu { selected, message } => {
                self.draw_main_menu(
                    &mut grid,
                    cols,
                    rows,
                    *selected,
                    message.as_deref(),
                    hero_active,
                );
            }
            Screen::CircuitPicker { selected } => {
                self.draw_circuit_picker(&mut grid, cols, rows, *selected);
            }
            Screen::SchemePicker {
                track_index,
                selected,
            } => {
                self.draw_scheme_picker(&mut grid, cols, rows, *track_index, *selected);
            }
            Screen::Records => self.draw_records(&mut grid, cols, rows),
            Screen::WeatherPicker {
                track_index,
                preset,
                selected,
            } => {
                self.draw_weather_picker(&mut grid, cols, rows, *track_index, *preset, *selected);
            }
            Screen::CompoundPicker {
                track_index,
                preset,
                selected,
            } => {
                self.draw_compound_picker(&mut grid, cols, rows, *track_index, *preset, *selected);
            }
            Screen::QuickRaceSetup { selected, choices } => {
                self.draw_setup(
                    &mut grid,
                    cols,
                    rows,
                    SetupKind::QuickRace,
                    *selected,
                    choices,
                );
            }
            Screen::GrandPrixSetup { selected, choices } => {
                self.draw_setup(
                    &mut grid,
                    cols,
                    rows,
                    SetupKind::GrandPrix,
                    *selected,
                    choices,
                );
            }
            Screen::CareerSetup {
                selected,
                choices,
                overwrite,
            } => {
                self.draw_career_setup(&mut grid, cols, rows, *selected, choices, *overwrite);
            }
            Screen::CareerRoundIntro => self.draw_career_round_intro(&mut grid, cols, rows),
            Screen::CareerHub { tab } => self.draw_career_hub(&mut grid, cols, rows, *tab),
            Screen::CareerSeasonEnd { tab } => {
                self.draw_career_season_end(&mut grid, cols, rows, *tab);
            }
            Screen::CareerConfirmNew => self.draw_career_confirm_new(&mut grid, cols, rows),
            Screen::Settings { selected, message } => {
                self.draw_settings(&mut grid, cols, rows, *selected, message.as_deref());
            }
            Screen::Rename { input, error } => {
                self.draw_rename(&mut grid, cols, rows, input, error.as_deref());
            }
            Screen::KeyBindings {
                layout,
                action,
                capturing,
                message,
            } => {
                self.draw_key_bindings(
                    &mut grid,
                    cols,
                    rows,
                    *layout,
                    *action,
                    *capturing,
                    message.as_deref(),
                );
            }
        }
        let mut ansi = String::new();
        grid.render(self.colour, &mut ansi);
        let mut out = io::stdout().lock();
        // Clear first so a partially drawn frame never shows the previous screen.
        out.write_all(b"\x1b[0m\x1b[2J")?;
        out.write_all(ansi.as_bytes())?;
        out.flush()
    }

    fn profile(&self) -> &Profile {
        self.profile
            .as_ref()
            .expect("the Player profile exists on this screen")
    }

    /// Header details for the Paddock shell, once first-run has saved a name.
    fn header(&self) -> Option<HeaderProfile<'_>> {
        self.profile.as_ref().map(|profile| HeaderProfile {
            name: &profile.name,
            team: team_name(profile.settings.team),
            team_ink: team_ink_for(profile.settings.team),
            sound_on: profile.settings.sound_on,
        })
    }

    /// Loads a shipped track pack once for the mini maps and caches it.
    fn track(&self, track_id: TrackId) -> Option<&TrackGeometry> {
        let index = TrackId::SHIPPED
            .iter()
            .position(|candidate| *candidate == track_id)?;
        self.tracks[index]
            .get_or_init(|| session_ui::load_track(track_id).ok())
            .as_ref()
    }

    /// Circuit length, corners, direction and official race distance.
    fn circuit_stats_lines(track_id: TrackId, track: Option<&TrackGeometry>) -> Vec<TextLine> {
        match track {
            Some(track) => {
                let pack = track.pack();
                vec![
                    TextLine::new(format!(
                        "{:.3} km · {} corners · {}",
                        pack.official_length_m / 1000.0,
                        pack.corners.len(),
                        pack.geometry.direction_of_travel.label()
                    )),
                    TextLine::new(format!(
                        "Official race distance: {} laps",
                        official_lap_count(track_id.label())
                    )),
                ]
            }
            None => vec![TextLine::warn("Circuit map unavailable.")],
        }
    }

    /// Live Career context line for the main menu.
    fn career_context(&self) -> String {
        let Some(profile) = self.profile.as_ref() else {
            return "Career: Start a season".to_string();
        };
        match &profile.career {
            None => "Career: Start a season".to_string(),
            Some(career) if career.is_complete() => {
                let champion = career
                    .champion()
                    .map(|driver| driver.name(career.team, &profile.name))
                    .unwrap_or_default();
                format!("Career: Season complete · Champion {champion}")
            }
            Some(career) => {
                let round = career.current_round() + 1;
                let circuit = career
                    .current_track()
                    .map(TrackId::display_name)
                    .unwrap_or("next round");
                match career.current_weather() {
                    Some(weather) => format!(
                        "Career: Round {round}/{CAREER_ROUND_COUNT} · {circuit} · {}",
                        weather.label()
                    ),
                    None => format!(
                        "Career: Round {round}/{CAREER_ROUND_COUNT} · {circuit} · weather pending"
                    ),
                }
            }
        }
    }

    /// Live Records count line for the main menu.
    fn records_context(&self) -> String {
        let profile = self.profile();
        let mut set = 0usize;
        for track in TrackId::SHIPPED {
            for weather in WeatherPreset::ALL {
                if profile.records.get(track, weather).is_some() {
                    set += 1;
                }
            }
        }
        format!(
            "Records: {set}/{} records",
            TrackId::SHIPPED.len() * WeatherPreset::ALL.len()
        )
    }

    /// Live sound status line for the main menu.
    fn sound_context(&self) -> String {
        let profile = self.profile();
        let state = if profile.settings.sound_on {
            "On"
        } else {
            "Off"
        };
        if audio_out::audio_available() {
            format!("Sound: {state} · Volume {}%", profile.settings.volume)
        } else {
            format!("Sound: {state} (audio unavailable)")
        }
    }

    /// Next circuit shown in the main-menu info card: the Career's next round
    /// when a season is under way, otherwise Time Trial at Monza.
    fn next_up(&self) -> (TrackId, WeatherPreset, String) {
        if let Some(profile) = self.profile.as_ref()
            && let Some(career) = profile.career.as_ref()
            && !career.is_complete()
            && let Some(track) = career.current_track()
        {
            let round = career.current_round() + 1;
            let weather = career.current_weather().unwrap_or(WeatherPreset::Dry);
            let weather_label = career
                .current_weather()
                .map(WeatherPreset::label)
                .unwrap_or("weather pending");
            return (
                track,
                weather,
                format!(
                    "Next up: Career Round {round}/{CAREER_ROUND_COUNT} · {} · {weather_label}",
                    track.display_name()
                ),
            );
        }
        (
            TrackId::Monza,
            WeatherPreset::Dry,
            "Next up: Time Trial at Monza".to_string(),
        )
    }

    /// Paddock hub: branded header, Drive and Garage groups with a red
    /// selection bar, description, live context lines and a right-hand info
    /// card (replaced by the live 3D showroom hero while `hero_active`).
    fn draw_main_menu(
        &self,
        grid: &mut Grid,
        cols: usize,
        rows: usize,
        selected: usize,
        message: Option<&str>,
        hero_active: bool,
    ) {
        let header = self.header();
        let shell = paddock::begin(grid, cols, rows, header.as_ref(), MAIN_HINTS);
        let body = shell.body;
        if body.is_empty() {
            return;
        }
        let selected = selected.min(MAIN_ITEMS.len() - 1);
        let showroom = paddock::showroom_rect(&shell);
        let left_w = if showroom.is_some() {
            paddock::MAIN_MENU_LEFT_W
        } else {
            body.w
        };
        let items: Vec<MenuItem> = MAIN_ITEMS
            .iter()
            .enumerate()
            .map(|(index, label)| match index {
                0 => MenuItem::with_section("DRIVE", *label),
                4 => MenuItem::with_section("GARAGE", *label),
                _ => MenuItem::new(*label),
            })
            .collect();
        let item_rows: usize = items
            .iter()
            .map(|item| 1 + usize::from(item.section.is_some()))
            .sum();
        let panel_rect = paddock::Rect::new(body.x, body.y, left_w, (item_rows + 2).min(body.h));
        let inner = paddock::panel(grid, panel_rect, "PADDOCK");
        let mut item_y = inner.y;
        for (index, item) in items.iter().enumerate() {
            if item_y >= inner.bottom() {
                break;
            }
            if let Some(section) = item.section {
                paddock::section_row(grid, inner.x, item_y, inner.w, section);
                item_y += 1;
                if item_y >= inner.bottom() {
                    break;
                }
            }
            if index == selected {
                paddock::selection_bar(grid, inner.x, item_y, inner.w, &item.text);
            } else {
                let text = format!("   {}", item.text);
                paddock::put_clipped(grid, inner.x, item_y, inner.w, &text, INK_VALUE, false);
            }
            item_y += 1;
        }
        let text_w = left_w.saturating_sub(2).max(1);
        let mut y = panel_rect.bottom();
        if showroom.is_some() {
            y += 1;
        }
        let description = vec![
            TextLine::accent(MAIN_ITEMS[selected]).bold(),
            TextLine::new(MAIN_DESCRIPTIONS[selected]),
        ];
        y = paddock::draw_wrapped(grid, body.x, y, text_w, body.bottom(), &description);
        let (next_track, next_weather, next_text) = self.next_up();
        let next_track_geom = self.track(next_track);
        if showroom.is_some() {
            // Wide layout: live context in the left column, info card on the right.
            let mut context = vec![
                TextLine::new(self.career_context()),
                TextLine::new(self.records_context()),
                TextLine::new(self.sound_context()),
            ];
            if let Some(message) = message {
                context.push(TextLine::good(message));
            }
            if y < body.bottom() {
                paddock::section_row(grid, body.x, y, left_w, "LIVE");
                y += 1;
            }
            paddock::draw_wrapped(grid, body.x, y, text_w, body.bottom(), &context);
        } else {
            // Narrow layout: next-up facts and the controls tip stay in one column.
            let facts = match next_track_geom {
                Some(track) => format!(
                    " · {:.3} km · {} corners",
                    track.pack().official_length_m / 1000.0,
                    track.pack().corners.len()
                ),
                None => String::new(),
            };
            let mut context = vec![
                TextLine::new(self.career_context()),
                TextLine::new(self.records_context()),
                TextLine::new(self.sound_context()),
                TextLine::new(format!("{next_text}{facts}")),
            ];
            if let Some(message) = message {
                context.push(TextLine::good(message));
            }
            context.push(TextLine::new(
                "Tip: Esc pauses a session; Q then Y returns to the Paddock.",
            ));
            if y < body.bottom() {
                paddock::section_row(grid, body.x, y, left_w, "LIVE");
                y += 1;
            }
            paddock::draw_wrapped(grid, body.x, y, text_w, body.bottom(), &context);
        }
        if let Some(card_rect) = showroom
            && !hero_active
        {
            let mut lines = Self::circuit_stats_lines(next_track, next_track_geom);
            lines.push(TextLine::dim(""));
            lines.push(TextLine::accent(next_text).bold());
            lines.push(TextLine::dim(""));
            lines.push(TextLine::accent("Controls tip").bold());
            lines.push(TextLine::new(
                "Esc pauses a session; Q then Y returns to the Paddock. Up/Down moves, Enter selects.",
            ));
            let mut card = SideCard::new(
                format!("NEXT UP · {}", next_track.display_name().to_uppercase()),
                lines,
            );
            if let Some(track) = next_track_geom {
                card = card.with_map(track, next_weather, 7);
            }
            paddock::draw_side_card(grid, card_rect, &card);
        }
    }

    fn draw_first_run(
        &self,
        grid: &mut Grid,
        cols: usize,
        rows: usize,
        input: &str,
        error: Option<&str>,
        hero_active: bool,
    ) {
        let shell = paddock::begin(grid, cols, rows, None, FIRST_RUN_HINTS);
        let body = shell.body;
        if body.is_empty() {
            return;
        }
        let card = SideCard::new(
            "PLAYER PROFILE",
            vec![
                TextLine::new(
                    "One local Player profile stores your driver name, settings, records, Ghosts and Career progress.",
                ),
                TextLine::dim(""),
                TextLine::new("Your name appears on timing screens, Records and Career standings."),
                TextLine::dim(""),
                TextLine::new("Enter saves. Ctrl-C quits."),
            ],
        );
        let panel_w = if shell.wide {
            paddock::FIRST_RUN_PANEL_W.min(
                body.w
                    .saturating_sub(paddock::COLUMN_GAP + paddock::MIN_CARD_WIDTH),
            )
        } else {
            body.w
        };
        let panel_h = 14.min(body.h);
        let top = body.y + usize::from(body.h > panel_h);
        let rect = paddock::Rect::new(body.x, top, panel_w, panel_h);
        let inner = paddock::panel(grid, rect, "WELCOME TO 130R");
        if !inner.is_empty() {
            let x = inner.x;
            let w = inner.w;
            let mut y = inner.y;
            paddock::put_clipped(grid, x, y, w, "Terminal Formula Racing", INK_ACCENT, true);
            y += 2;
            paddock::put_clipped(grid, x, y, w, "Welcome to 130R.", INK_VALUE, true);
            y += 2;
            paddock::put_clipped(
                grid,
                x,
                y,
                w,
                "Enter your name (1-16 printable characters):",
                INK_LABEL,
                false,
            );
            y += 1;
            paddock::input_field(grid, x, y, w, input);
            y += 1;
            if let Some(error) = error {
                paddock::put_clipped(grid, x, y, w, error, INK_BAD, true);
            }
            y += 2;
            if y < inner.bottom() {
                paddock::put_clipped(grid, x, y, w, "Enter saves. Ctrl-C quits.", INK_DIM, false);
            }
        }
        // The live 3D showroom hero fills the right-hand column instead of the card.
        if !hero_active && shell.wide {
            let card_x = rect.right() + paddock::COLUMN_GAP;
            let card_w = body.right().saturating_sub(card_x);
            if card_w >= paddock::MIN_CARD_WIDTH {
                paddock::draw_side_card(
                    grid,
                    paddock::Rect::new(card_x, rect.y, card_w, panel_h),
                    &card,
                );
            }
        } else if !hero_active {
            let card_top = rect.bottom() + 1;
            let remaining = body.bottom().saturating_sub(card_top);
            if remaining >= 4 {
                paddock::draw_side_card(
                    grid,
                    paddock::Rect::new(body.x, card_top, body.w, remaining),
                    &card,
                );
            }
        }
    }

    fn draw_circuit_picker(&self, grid: &mut Grid, cols: usize, rows: usize, selected: usize) {
        let selected = selected.min(TrackId::SHIPPED.len() - 1);
        let track_id = TrackId::SHIPPED[selected];
        let track = self.track(track_id);
        let items = TrackId::SHIPPED
            .iter()
            .map(|id| MenuItem::new(id.display_name()))
            .collect();
        let mut lines = Self::circuit_stats_lines(track_id, track);
        lines.push(TextLine::dim(""));
        lines.push(TextLine::new(
            "Time Trial: a solo session against the clock; your best lap is saved as a Ghost.",
        ));
        let mut card = SideCard::new(
            format!("CIRCUIT · {}", track_id.display_name().to_uppercase()),
            lines,
        );
        if let Some(track) = track {
            card = card.with_map(track, WeatherPreset::Dry, 6);
        }
        let page = SelectionPage {
            title: "130R - Time Trial - Select circuit".to_string(),
            panel_title: "CIRCUITS",
            note: None,
            context: Vec::new(),
            items,
            selected,
            description: vec![TextLine::new(format!(
                "{} — pick a circuit to set your Time Trial time on.",
                track_id.display_name()
            ))],
            notes: Vec::new(),
            message: None,
            card: Some(card),
            hints: "Up/Down move   Enter start   Esc back".to_string(),
            narrow_hints: None,
        };
        let header = self.header();
        paddock::draw_selection(grid, cols, rows, header.as_ref(), &page);
    }

    fn draw_scheme_picker(
        &self,
        grid: &mut Grid,
        cols: usize,
        rows: usize,
        track_index: usize,
        selected: usize,
    ) {
        let track_index = track_index.min(TrackId::SHIPPED.len() - 1);
        let track_id = TrackId::SHIPPED[track_index];
        let profile = self.profile();
        let team_index = profile.settings.team;
        let team = selected_team(team_index);
        let items = SCHEME_ITEMS
            .iter()
            .map(|(name, detail)| MenuItem::new(format!("{name:<8}  {detail}")))
            .collect();
        let selected = selected.min(SCHEME_ITEMS.len() - 1);
        let preset = if selected == 0 {
            Preset::Beginner
        } else {
            Preset::Advanced
        };
        let (scheme_note, keys) = scheme_keys(preset);
        let lines = vec![
            TextLine::with_ink(format!("■ {}", team.name), team_ink_for(team_index)).bold(),
            TextLine::new(format!("Teammate: {}", team.drivers[1])),
            TextLine::new(scheme_note),
            TextLine::new(keys),
            TextLine::new("Left/Right cycles the ten fictional teams and saves the choice."),
        ];
        let card = SideCard::new(format!("SCHEME · {}", preset.name().to_uppercase()), lines);
        let page = SelectionPage {
            title: "130R - Time Trial - Select scheme".to_string(),
            panel_title: "SCHEME",
            note: None,
            context: vec![
                TextLine::new(format!("Circuit: {}", track_id.display_name())),
                TextLine::new(format!("Team: {}", team.name)),
            ],
            items,
            selected,
            description: vec![TextLine::new(match preset {
                Preset::Beginner => "Beginner keeps the aids on and drives with WASD plus Boost.",
                Preset::Advanced => "Advanced turns the aids off and uses the full 2026 controls.",
            })],
            notes: Vec::new(),
            message: None,
            card: Some(card),
            hints: "Up/Down move   Left/Right team   Enter next   Esc back".to_string(),
            narrow_hints: None,
        };
        let header = self.header();
        paddock::draw_selection(grid, cols, rows, header.as_ref(), &page);
    }

    fn draw_weather_picker(
        &self,
        grid: &mut Grid,
        cols: usize,
        rows: usize,
        track_index: usize,
        preset: Preset,
        selected: usize,
    ) {
        let track_index = track_index.min(TrackId::SHIPPED.len() - 1);
        let track_id = TrackId::SHIPPED[track_index];
        let track = self.track(track_id);
        let profile = self.profile();
        let team = selected_team(profile.settings.team);
        let selected = selected.min(WeatherPreset::ALL.len() - 1);
        let weather = WeatherPreset::ALL[selected];
        let items = WEATHER_ITEMS
            .iter()
            .map(|(name, detail)| MenuItem::new(format!("{name:<10}  {detail}")))
            .collect();
        let lines = vec![
            TextLine::new(weather_effect(weather)),
            TextLine::accent(format!(
                "Starting tyres: {}",
                weather.starting_compound(Compound::Medium).label()
            )),
            TextLine::new("Fixed for the whole Time Trial; it never changes mid-session."),
        ];
        let mut card = SideCard::new(
            format!("WEATHER · {}", weather.label().to_uppercase()),
            lines,
        );
        if let Some(track) = track {
            card = card.with_map(track, weather, 5);
        }
        let page = SelectionPage {
            title: "130R - Time Trial - Select weather".to_string(),
            panel_title: "WEATHER PRESET",
            note: None,
            context: vec![
                TextLine::new(format!("Circuit: {}", track_id.display_name())),
                TextLine::new(format!("Team: {}", team.name)),
                TextLine::new(format!("Scheme: {}", preset.name())),
            ],
            items,
            selected,
            description: vec![TextLine::new(format!(
                "{}: {}",
                weather.label(),
                weather_effect(weather)
            ))],
            notes: Vec::new(),
            message: None,
            card: Some(card),
            hints: "Up/Down move   Enter next   Esc back".to_string(),
            narrow_hints: None,
        };
        let header = self.header();
        paddock::draw_selection(grid, cols, rows, header.as_ref(), &page);
    }

    fn draw_compound_picker(
        &self,
        grid: &mut Grid,
        cols: usize,
        rows: usize,
        track_index: usize,
        preset: Preset,
        selected: usize,
    ) {
        let track_index = track_index.min(TrackId::SHIPPED.len() - 1);
        let track_id = TrackId::SHIPPED[track_index];
        let profile = self.profile();
        let team = selected_team(profile.settings.team);
        let selected = selected.min(Compound::DRY.len() - 1);
        let compound = Compound::DRY[selected];
        let items = COMPOUND_ITEMS
            .iter()
            .map(|(name, detail)| MenuItem::new(format!("{name:<8}  {detail}")))
            .collect();
        let lines = vec![
            TextLine::new(compound_effect(compound)),
            TextLine::new("Tyre wear builds over a stint; a pit stop fits a fresh set."),
        ];
        let card = SideCard::new(
            format!("COMPOUND · {}", compound.label().to_uppercase()),
            lines,
        );
        let page = SelectionPage {
            title: "130R - Time Trial - Select starting Compound".to_string(),
            panel_title: "STARTING COMPOUND",
            note: None,
            context: vec![
                TextLine::new(format!("Circuit: {}", track_id.display_name())),
                TextLine::new(format!("Team: {}", team.name)),
                TextLine::new(format!("Scheme: {}", preset.name())),
                TextLine::new(format!("Weather: {}", WeatherPreset::Dry.label())),
            ],
            items,
            selected,
            description: vec![TextLine::new(format!(
                "Start the Time Trial on {}.",
                compound.label()
            ))],
            notes: Vec::new(),
            message: None,
            card: Some(card),
            hints: "Up/Down move   Enter start   Esc back".to_string(),
            narrow_hints: None,
        };
        let header = self.header();
        paddock::draw_selection(grid, cols, rows, header.as_ref(), &page);
    }

    fn draw_setup(
        &self,
        grid: &mut Grid,
        cols: usize,
        rows: usize,
        kind: SetupKind,
        selected: usize,
        choices: &QuickRaceChoices,
    ) {
        let row_count = match kind {
            SetupKind::QuickRace => QuickRaceChoices::ROW_COUNT,
            SetupKind::GrandPrix => GRAND_PRIX_ROW_COUNT,
        };
        let selected = selected.min(row_count - 1);
        let items = QUICK_RACE_ROW_LABELS[..row_count]
            .iter()
            .enumerate()
            .map(|(index, label)| {
                MenuItem::new(format!("{label:<17} {}", choices.value_text(index)))
            })
            .collect();
        let track_id = choices.track_id();
        let track = self.track(track_id);
        let card = self.setup_card(kind, selected, choices, track_id, track);
        let (title, note, hints) = match kind {
            SetupKind::QuickRace => (
                "130R - Quick Race - Setup",
                None,
                "Up/Down move   Left/Right change   Enter start race   Esc back",
            ),
            SetupKind::GrandPrix => (
                "130R - Grand Prix - Setup",
                Some(TextLine::with_ink(
                    "Qualifying first: one out-lap and one timed flying lap set the grid.",
                    INK_LABEL,
                )),
                "Up/Down move   Left/Right change   Enter start Qualifying   Esc back",
            ),
        };
        let page = SelectionPage {
            title: title.to_string(),
            panel_title: "OPTIONS",
            note,
            context: Vec::new(),
            items,
            selected,
            description: vec![TextLine::new(setup_description(kind, selected))],
            notes: Vec::new(),
            message: None,
            card: Some(card),
            hints: hints.to_string(),
            narrow_hints: None,
        };
        let header = self.header();
        paddock::draw_selection(grid, cols, rows, header.as_ref(), &page);
    }

    fn setup_card<'a>(
        &self,
        kind: SetupKind,
        selected: usize,
        choices: &QuickRaceChoices,
        track_id: TrackId,
        track: Option<&'a TrackGeometry>,
    ) -> SideCard<'a> {
        let weather = choices.weather();
        let compound = weather.starting_compound(choices.compound());
        let team_index = choices.team_index as u8;
        match selected {
            0 => {
                let mut lines = Self::circuit_stats_lines(track_id, track);
                lines.push(TextLine::dim(""));
                lines.push(TextLine::new(match kind {
                    SetupKind::QuickRace => {
                        "Grid slot sets where you line up; 1 is pole and 20 is last."
                    }
                    SetupKind::GrandPrix => {
                        "Qualifying sets the grid; one out-lap and one timed flying lap."
                    }
                }));
                let mut card = SideCard::new(
                    format!("CIRCUIT · {}", track_id.display_name().to_uppercase()),
                    lines,
                );
                if let Some(track) = track {
                    card = card.with_map(track, WeatherPreset::Dry, 6);
                }
                card
            }
            1 => {
                let preset = choices.preset();
                let (note, keys) = scheme_keys(preset);
                SideCard::new(
                    format!("SCHEME · {}", preset.name().to_uppercase()),
                    vec![TextLine::new(note), TextLine::new(keys)],
                )
            }
            2 => {
                let distance = choices.distance();
                let laps = distance.laps(official_lap_count(track_id.label()));
                SideCard::new(
                    format!("RACE DISTANCE · {}", distance.label().to_uppercase()),
                    vec![
                        TextLine::new(format!(
                            "{} at {}: {laps} laps.",
                            distance.label(),
                            track_id.display_name()
                        )),
                        TextLine::new(
                            "Short is 3 laps, Standard is 5 laps, Full is the circuit's official lap count.",
                        ),
                    ],
                )
            }
            3 => {
                let difficulty = choices.difficulty();
                let summary = DIFFICULTY_SUMMARIES
                    [choices.difficulty_index.min(DIFFICULTY_SUMMARIES.len() - 1)];
                SideCard::new(
                    format!("AI DIFFICULTY · {}", difficulty.label().to_uppercase()),
                    vec![
                        TextLine::new(format!("{}: {summary}.", difficulty.label())),
                        TextLine::new(
                            "AI difficulty scales AI base pace and consistency across the 19 AI cars.",
                        ),
                    ],
                )
            }
            4 => {
                let mut card = SideCard::new(
                    format!("WEATHER PRESET · {}", weather.label().to_uppercase()),
                    vec![
                        TextLine::new(weather_effect(weather)),
                        TextLine::new("Fixed for the whole session; it does not change mid-race."),
                    ],
                );
                if let Some(track) = track {
                    card = card.with_map(track, weather, 5);
                }
                card
            }
            5 => {
                let label = compound.label();
                let lines = if weather == WeatherPreset::Dry {
                    vec![
                        TextLine::new(compound_effect(compound)),
                        TextLine::new("Tyre wear builds over laps; a pit stop fits a fresh set."),
                    ]
                } else {
                    vec![
                        TextLine::new(format!("{} is forced by {}.", label, weather.label())),
                        TextLine::new("Tyre wear builds over laps; a pit stop fits a fresh set."),
                    ]
                };
                SideCard::new(
                    format!("STARTING COMPOUND · {}", label.to_uppercase()),
                    lines,
                )
            }
            7 if kind == SetupKind::QuickRace => {
                let slot = choices.grid_slot;
                SideCard::new(
                    format!("GRID SLOT · {slot} OF {RACE_CAR_COUNT}"),
                    vec![
                        TextLine::new(format!(
                            "{} of {} ({}).",
                            slot,
                            RACE_CAR_COUNT,
                            grid_slot_label(slot)
                        )),
                        TextLine::new(
                            "Pole is first on the grid; last starts 20th. Left/Right moves one slot.",
                        ),
                    ],
                )
            }
            _ => {
                let team = selected_team(team_index);
                SideCard::new(
                    "TEAM",
                    vec![
                        TextLine::with_ink(format!("■ {}", team.name), team_ink_for(team_index))
                            .bold(),
                        TextLine::new(format!("Teammate: {}", team.drivers[1])),
                        TextLine::new(
                            "Spec car: teams differ only in name, colour and driver names.",
                        ),
                    ],
                )
            }
        }
    }

    fn draw_career_setup(
        &self,
        grid: &mut Grid,
        cols: usize,
        rows: usize,
        selected: usize,
        choices: &CareerChoices,
        overwrite: bool,
    ) {
        let selected = selected.min(CAREER_ROW_COUNT - 1);
        let items = CAREER_ROW_LABELS
            .iter()
            .enumerate()
            .map(|(index, label)| {
                MenuItem::new(format!("{label:<17} {}", choices.value_text(index)))
            })
            .collect();
        let card = self.career_card(selected, choices);
        let note = if overwrite {
            Some(TextLine::with_ink(
                "This replaces the active Career in your Player profile after confirmation.",
                INK_ACCENT,
            ))
        } else {
            None
        };
        let notes = vec![
            TextLine::new(
                "Locked for the season: Team, Scheme, Race distance, AI difficulty and Starting Compound.",
            ),
            TextLine::new("Calendar: Monza, Suzuka, Monaco, COTA, Buddh."),
            TextLine::new("Weather draw each round: Dry 60%, Light rain 20%, Heavy rain 20%."),
            TextLine::new("It is drawn at round start and kept for Qualifying and the race."),
        ];
        let page = SelectionPage {
            title: "130R - Career - New Career setup".to_string(),
            panel_title: "NEW CAREER",
            note,
            context: Vec::new(),
            items,
            selected,
            description: vec![TextLine::new(career_row_description(selected))],
            notes,
            message: None,
            card: Some(card),
            hints: "Up/Down move   Left/Right change   Enter start Career   Esc back".to_string(),
            narrow_hints: None,
        };
        let header = self.header();
        paddock::draw_selection(grid, cols, rows, header.as_ref(), &page);
    }

    fn career_card(&self, selected: usize, choices: &CareerChoices) -> SideCard<'static> {
        match selected {
            0 => {
                let team_index = choices.team_index as u8;
                let team = selected_team(team_index);
                SideCard::new(
                    "TEAM",
                    vec![
                        TextLine::with_ink(format!("■ {}", team.name), team_ink_for(team_index))
                            .bold(),
                        TextLine::new(format!("Teammate: {}", team.drivers[1])),
                        TextLine::new(
                            "Spec car: teams differ only in name, colour and driver names.",
                        ),
                    ],
                )
            }
            1 => {
                let (note, keys) = scheme_keys(choices.preset());
                SideCard::new(
                    format!("SCHEME · {}", choices.preset().name().to_uppercase()),
                    vec![TextLine::new(note), TextLine::new(keys)],
                )
            }
            2 => SideCard::new(
                format!(
                    "RACE DISTANCE · {}",
                    choices.distance().label().to_uppercase()
                ),
                vec![
                    TextLine::new(career_distance_line(choices.distance())),
                    TextLine::new("Locked for all five rounds."),
                ],
            ),
            3 => {
                let summary = DIFFICULTY_SUMMARIES
                    [choices.difficulty_index.min(DIFFICULTY_SUMMARIES.len() - 1)];
                SideCard::new(
                    format!(
                        "AI DIFFICULTY · {}",
                        choices.difficulty().label().to_uppercase()
                    ),
                    vec![
                        TextLine::new(format!("{}: {summary}.", choices.difficulty().label())),
                        TextLine::new(
                            "AI difficulty scales AI base pace and consistency across the 19 AI cars.",
                        ),
                    ],
                )
            }
            _ => SideCard::new(
                format!(
                    "STARTING COMPOUND · {}",
                    choices.compound().label().to_uppercase()
                ),
                vec![
                    TextLine::new(compound_effect(choices.compound())),
                    TextLine::new("Used on dry rounds; wet rounds force Intermediate or Wet."),
                ],
            ),
        }
    }

    fn draw_records(&self, grid: &mut Grid, cols: usize, rows: usize) {
        let profile = self.profile();
        let hints = "Esc or Enter back to the main menu";
        let header = self.header();
        let shell = paddock::begin(grid, cols, rows, header.as_ref(), hints);
        let body = shell.body;
        if body.is_empty() {
            return;
        }
        paddock::title_row(grid, body.x, body.y, body.w, "130R - Records");
        let top = body.y + 1;
        if top >= body.bottom() {
            return;
        }
        let table_w = if shell.wide { 74 } else { body.w };
        let table_h = 18.min(body.bottom() - top);
        let table_rect = paddock::Rect::new(body.x, top, table_w, table_h);
        let inner = paddock::panel(grid, table_rect, "BEST LAPS");
        if !inner.is_empty() {
            let mut y = inner.y;
            let head = format!(
                "  {:<10} {:<14} {:>10} {:>10} {:>10} {:>10}",
                "Circuit", "Weather preset", "Best lap", "S1", "S2", "S3"
            );
            paddock::put_clipped(grid, inner.x, y, inner.w, &head, INK_LABEL, true);
            y += 1;
            for track in TrackId::SHIPPED {
                for weather in WeatherPreset::ALL {
                    if y >= inner.bottom() {
                        break;
                    }
                    let (lap, sectors, ink) = match profile.records.get(track, weather) {
                        Some(record) => (
                            format_lap_ms(record.lap_ms),
                            record.sector_ms.map(format_sector_ms),
                            INK_VALUE,
                        ),
                        None => (
                            "-:--.---".to_string(),
                            [
                                "--.---".to_string(),
                                "--.---".to_string(),
                                "--.---".to_string(),
                            ],
                            INK_DIM,
                        ),
                    };
                    let line = format!(
                        "  {:<10} {:<14} {:>10} {:>10} {:>10} {:>10}",
                        track.display_name(),
                        weather.label(),
                        lap,
                        sectors[0],
                        sectors[1],
                        sectors[2]
                    );
                    paddock::put_clipped(grid, inner.x, y, inner.w, &line, ink, false);
                    y += 1;
                }
            }
        }
        let mut set = 0usize;
        let mut best: Option<(TrackId, WeatherPreset, u64)> = None;
        for track in TrackId::SHIPPED {
            for weather in WeatherPreset::ALL {
                if let Some(record) = profile.records.get(track, weather) {
                    set += 1;
                    if best.is_none_or(|(_, _, ms)| record.lap_ms < ms) {
                        best = Some((track, weather, record.lap_ms));
                    }
                }
            }
        }
        let total = TrackId::SHIPPED.len() * WeatherPreset::ALL.len();
        let summary = format!("{set}/{total} records set");
        if shell.wide {
            let mut lines = vec![TextLine::accent(summary).bold()];
            if let Some((track, weather, ms)) = best {
                lines.push(TextLine::new(format!(
                    "Best lap: {} ({}, {})",
                    format_lap_ms(ms),
                    track.display_name(),
                    weather.label()
                )));
            } else {
                lines.push(TextLine::new("No records yet; set one in Time Trial."));
            }
            lines.push(TextLine::dim(""));
            lines.push(TextLine::new(
                "A valid Time Trial best lap also saves a Ghost for that circuit and Weather preset.",
            ));
            let card_x = table_rect.right() + paddock::COLUMN_GAP;
            let card_w = body.right().saturating_sub(card_x);
            if card_w >= 20 {
                let card = SideCard::new("RECORDS", lines);
                paddock::draw_side_card(
                    grid,
                    paddock::Rect::new(card_x, top, card_w, table_h),
                    &card,
                );
            }
        } else {
            let mut y = table_rect.bottom();
            if y < body.bottom() {
                paddock::put_clipped(grid, body.x + 1, y, body.w - 1, &summary, INK_ACCENT, true);
                y += 1;
            }
            if y < body.bottom() {
                let text = match best {
                    Some((track, weather, ms)) => format!(
                        "Best lap: {} ({}, {})",
                        format_lap_ms(ms),
                        track.display_name(),
                        weather.label()
                    ),
                    None => "No records yet; set one in Time Trial.".to_string(),
                };
                paddock::put_clipped(grid, body.x + 1, y, body.w - 1, &text, INK_VALUE, false);
            }
        }
    }

    fn draw_career_round_intro(&self, grid: &mut Grid, cols: usize, rows: usize) {
        let hints = "Enter start Qualifying   Esc back to the Career calendar";
        let header = self.header();
        let shell = paddock::begin(grid, cols, rows, header.as_ref(), hints);
        let body = shell.body;
        if body.is_empty() {
            return;
        }
        let profile = self.profile();
        let Some(career) = profile.career.as_ref() else {
            paddock::title_row(grid, body.x, body.y, body.w, "130R - Career - Round");
            paddock::put_clipped(
                grid,
                body.x + 1,
                body.y + 1,
                body.w.saturating_sub(1),
                "There is no active Career.",
                INK_VALUE,
                false,
            );
            return;
        };
        let round = career.current_round();
        let Some(track_id) = career.current_track() else {
            paddock::title_row(grid, body.x, body.y, body.w, "130R - Career");
            paddock::put_clipped(
                grid,
                body.x + 1,
                body.y + 1,
                body.w.saturating_sub(1),
                "The Career season is complete.",
                INK_VALUE,
                false,
            );
            return;
        };
        let weather = career.current_weather().unwrap_or(WeatherPreset::Dry);
        let weather_label = career
            .current_weather()
            .map(WeatherPreset::label)
            .unwrap_or("Upcoming");
        let team = selected_team(career.team);
        let laps = career.distance.laps(official_lap_count(track_id.label()));
        paddock::title_row(
            grid,
            body.x,
            body.y,
            body.w,
            &format!("130R - Career - Round {}/{}", round + 1, CAREER_ROUND_COUNT),
        );
        let top = body.y + 1;
        if top >= body.bottom() {
            return;
        }
        let wide = shell.wide;
        let panel_w = if wide {
            body.w
                .saturating_sub(paddock::COLUMN_GAP + 32)
                .clamp(60, 84)
        } else {
            body.w
        };
        let lines = vec![
            TextLine::new(format!("Circuit: {}", track_id.display_name())),
            TextLine::new(format!(
                "Weather preset: {weather_label} (drawn for this round)"
            )),
            TextLine::new(format!(
                "Team: {} (teammate {})",
                team.name, team.drivers[1]
            )),
            TextLine::new(format!("Scheme: {}", career.preset.name())),
            TextLine::new(format!(
                "Race distance: {} ({laps} laps)",
                career.distance.label()
            )),
            TextLine::new(format!("AI difficulty: {}", career.difficulty.label())),
            TextLine::new(format!(
                "Starting Compound: {} (dry rounds; wet rounds force Intermediate or Wet)",
                career.compound.label()
            )),
            TextLine::dim(""),
            TextLine::new(
                "Locked for the season: Team, Scheme, Race distance, AI difficulty and Starting Compound.",
            ),
            TextLine::new(
                "This weather is kept for Qualifying and the race. Qualifying sets the grid.",
            ),
        ];
        let inner_w = panel_w.saturating_sub(2).max(1);
        let line_count: usize = lines
            .iter()
            .map(|line| {
                if line.text.is_empty() {
                    1
                } else {
                    paddock::wrap_text(&line.text, inner_w).len()
                }
            })
            .sum();
        let panel_h = (line_count + 2).min(body.bottom() - top);
        let panel_rect = paddock::Rect::new(body.x, top, panel_w, panel_h);
        let inner = paddock::panel(
            grid,
            panel_rect,
            &format!("ROUND {} OF {}", round + 1, CAREER_ROUND_COUNT),
        );
        if !inner.is_empty() {
            paddock::draw_wrapped(grid, inner.x, inner.y, inner.w, inner.bottom(), &lines);
        }
        let track_geom = self.track(track_id);
        let mut card_lines = Self::circuit_stats_lines(track_id, track_geom);
        card_lines.push(TextLine::new(format!(
            "Weather: {} — {}",
            weather.label(),
            weather_effect(weather)
        )));
        card_lines
            .push(TextLine::with_ink(format!("■ {}", team.name), team_ink_for(career.team)).bold());
        card_lines.push(TextLine::new(format!("Teammate: {}", team.drivers[1])));
        let mut card = SideCard::new(
            format!("CIRCUIT · {}", track_id.display_name().to_uppercase()),
            card_lines,
        );
        if let Some(track) = track_geom {
            card = card.with_map(track, weather, 6);
        }
        if wide {
            if panel_w + paddock::COLUMN_GAP < body.w {
                let rect = paddock::Rect::new(
                    body.x + panel_w + paddock::COLUMN_GAP,
                    top,
                    body.w - panel_w - paddock::COLUMN_GAP,
                    body.bottom() - top,
                );
                paddock::draw_side_card(grid, rect, &card);
            }
        } else {
            let card_top = panel_rect.bottom() + 1;
            let remaining = body.bottom().saturating_sub(card_top);
            if remaining >= 4 {
                paddock::draw_side_card(
                    grid,
                    paddock::Rect::new(body.x, card_top, body.w, remaining),
                    &card,
                );
            }
        }
    }

    fn draw_career_hub(&self, grid: &mut Grid, cols: usize, rows: usize, tab: usize) {
        let profile = self.profile();
        if profile.career.is_none() {
            let header = self.header();
            let shell = paddock::begin(grid, cols, rows, header.as_ref(), "Esc back");
            if !shell.body.is_empty() {
                paddock::put_clipped(
                    grid,
                    shell.body.x + 1,
                    shell.body.y,
                    shell.body.w.saturating_sub(1),
                    "There is no active Career.",
                    INK_VALUE,
                    false,
                );
            }
            return;
        }
        match tab.min(CAREER_HUB_TABS - 1) {
            0 => self.draw_career_calendar(grid, cols, rows),
            1 => self.draw_standings(grid, cols, rows, false, false),
            _ => self.draw_standings(grid, cols, rows, true, false),
        }
    }

    fn draw_career_calendar(&self, grid: &mut Grid, cols: usize, rows: usize) {
        let profile = self.profile();
        let Some(career) = profile.career.as_ref() else {
            return;
        };
        let player_name = profile.name.as_str();
        let next = career.current_round();
        let hints = format!(
            "Enter start Round {}/{}   N new Career   Esc back",
            next + 1,
            CAREER_ROUND_COUNT
        );
        let header = self.header();
        let shell = paddock::begin(grid, cols, rows, header.as_ref(), &hints);
        let body = shell.body;
        if body.is_empty() {
            return;
        }
        paddock::title_row(
            grid,
            body.x,
            body.y,
            body.w,
            &format!(
                "130R - Career - Calendar   Player: {player_name}   Round {}/{} next",
                next + 1,
                CAREER_ROUND_COUNT
            ),
        );
        let top = body.y + 1;
        if top >= body.bottom() {
            return;
        }
        let rect = paddock::Rect::new(body.x, top, body.w, body.bottom() - top);
        let inner = paddock::panel(grid, rect, "CAREER");
        if inner.is_empty() {
            return;
        }
        let mut y = inner.y;
        let tabs = ["Calendar", "Drivers' standings", "Teams' standings"];
        paddock::tabs_row(grid, inner.x, y, inner.w, &tabs, 0);
        y += 1;
        let team = selected_team(career.team);
        let stats = vec![
            TextLine::new(format!(
                "Team: {} (teammate {})   Scheme: {}",
                team.name,
                team.drivers[1],
                career.preset.name()
            )),
            TextLine::new(format!(
                "Race distance: {}   AI difficulty: {}   Starting Compound: {} (dry)",
                career.distance.label(),
                career.difficulty.label(),
                career.compound.label()
            )),
            TextLine::new("Calendar: Monza, Suzuka, Monaco, COTA, Buddh (locked in this order)"),
        ];
        y = paddock::draw_wrapped(grid, inner.x, y, inner.w, inner.bottom(), &stats);
        if y < inner.bottom() {
            y += 1;
        }
        let wide = shell.wide;
        for (round, track) in CAREER_CALENDAR.iter().enumerate() {
            if y >= inner.bottom() {
                break;
            }
            let lines: Vec<TextLine> = if let Some(result) = career.round_result(round) {
                let winner = result
                    .classification
                    .first()
                    .map(|entry| entry.driver.name(career.team, player_name))
                    .unwrap_or_default();
                let player_entry = result
                    .classification
                    .iter()
                    .find(|entry| entry.driver == career.player_driver());
                let player_pos = player_entry.map(|entry| entry.position).unwrap_or(0);
                let player_points = player_entry.map(|entry| entry.points).unwrap_or(0);
                if wide {
                    vec![TextLine::new(format!(
                        "Round {}/{}  {:<7} {:<12} Complete   Winner: {:<16} Player: P{} +{} pts",
                        round + 1,
                        CAREER_ROUND_COUNT,
                        track.display_name(),
                        result.weather.label(),
                        winner,
                        player_pos,
                        player_points
                    ))]
                } else {
                    vec![
                        TextLine::new(format!(
                            "Round {}/{} {} · {} · Complete",
                            round + 1,
                            CAREER_ROUND_COUNT,
                            track.display_name(),
                            result.weather.label()
                        )),
                        TextLine::dim(format!(
                            "  Winner: {winner} · Player: P{player_pos} +{player_points} pts"
                        )),
                    ]
                }
            } else if round == next {
                match career.current_weather() {
                    Some(weather) if wide => vec![TextLine::accent(format!(
                        "Round {}/{}  {:<7} {:<12} Next round (weather drawn)",
                        round + 1,
                        CAREER_ROUND_COUNT,
                        track.display_name(),
                        weather.label()
                    ))],
                    Some(weather) => vec![TextLine::accent(format!(
                        "Round {}/{} {} · {} · Next round (weather drawn)",
                        round + 1,
                        CAREER_ROUND_COUNT,
                        track.display_name(),
                        weather.label()
                    ))],
                    None if wide => vec![TextLine::new(format!(
                        "Round {}/{}  {:<7} {:<12} Upcoming",
                        round + 1,
                        CAREER_ROUND_COUNT,
                        track.display_name(),
                        "--"
                    ))],
                    None => vec![TextLine::new(format!(
                        "Round {}/{} {} · -- · Upcoming",
                        round + 1,
                        CAREER_ROUND_COUNT,
                        track.display_name()
                    ))],
                }
            } else if wide {
                vec![TextLine::dim(format!(
                    "Round {}/{}  {:<7} {:<12} Upcoming",
                    round + 1,
                    CAREER_ROUND_COUNT,
                    track.display_name(),
                    "--"
                ))]
            } else {
                vec![TextLine::dim(format!(
                    "Round {}/{} {} · -- · Upcoming",
                    round + 1,
                    CAREER_ROUND_COUNT,
                    track.display_name()
                ))]
            };
            y = paddock::draw_wrapped(grid, inner.x, y, inner.w, inner.bottom(), &lines);
        }
        if y < inner.bottom() {
            y += 1;
        }
        let (leader_name, leader_points) = career
            .driver_standings()
            .first()
            .map(|line| (line.driver.name(career.team, player_name), line.points))
            .unwrap_or_default();
        let footer_lines = vec![
            TextLine::dim(format!(
                "Championship leader: {leader_name} ({leader_points} pts)   Ties: countback (wins, then second places, then thirds, and so on)"
            )),
            TextLine::dim("Points 25-18-15-12-10-8-6-4-2-1 to the top 10; no fastest-lap point."),
        ];
        paddock::draw_wrapped(grid, inner.x, y, inner.w, inner.bottom(), &footer_lines);
    }

    fn draw_standings(
        &self,
        grid: &mut Grid,
        cols: usize,
        rows: usize,
        teams: bool,
        complete: bool,
    ) {
        let profile = self.profile();
        let Some(career) = profile.career.as_ref() else {
            return;
        };
        let player_name = profile.name.as_str();
        let wide = paddock::is_wide(cols, rows);
        let champion = career
            .champion()
            .map(|driver| driver.name(career.team, player_name))
            .unwrap_or_default();
        let champion_points = career
            .driver_standings()
            .first()
            .map(|line| line.points)
            .unwrap_or(0);
        let team_champion = career
            .team_champion()
            .map(selected_team)
            .map(|team| team.name)
            .unwrap_or("");
        let mut title = if complete {
            format!(
                "130R - Career - Season complete   Champion: {champion} ({champion_points} pts)   Teams' champion: {team_champion}"
            )
        } else if teams {
            format!(
                "130R - Career - Teams' standings   Round {}/{} next   Player: {player_name}",
                career.current_round() + 1,
                CAREER_ROUND_COUNT
            )
        } else {
            format!(
                "130R - Career - Drivers' standings   Round {}/{} next   Player: {player_name}",
                career.current_round() + 1,
                CAREER_ROUND_COUNT
            )
        };
        if complete && title.chars().count() + 6 > cols.saturating_sub(2) {
            title = if teams {
                format!("130R - Career - Season complete · Teams' champion: {team_champion}")
            } else {
                format!(
                    "130R - Career - Season complete · Champion: {champion} ({champion_points} pts)"
                )
            };
        }
        let hints: String = if complete {
            if wide {
                if teams {
                    "Ties: countback (both cars)   Left/Right standings   Enter back to the main menu   N new Career".to_string()
                } else {
                    "Ties: countback   Left/Right standings   Enter back to the main menu   N new Career".to_string()
                }
            } else if teams {
                "Ties: countback (both cars)  ←→ standings  Enter menu  N new Career".to_string()
            } else {
                "Ties: countback  ←→ standings  Enter menu  N new Career".to_string()
            }
        } else if wide {
            "Ties: countback   Left/Right tab   Enter start next round   N new Career   Esc back"
                .to_string()
        } else {
            "Ties: countback  ←→ tab  Enter next round  N new Career  Esc back".to_string()
        };
        let header = self.header();
        let shell = paddock::begin(grid, cols, rows, header.as_ref(), &hints);
        let body = shell.body;
        if body.is_empty() {
            return;
        }
        let rect = paddock::Rect::new(body.x, body.y, body.w, body.h);
        let needed = 1 + if teams {
            career.team_standings().len()
        } else {
            career.driver_standings().len()
        };
        let inner = if rect.h >= needed + 2 {
            paddock::panel(grid, rect, &title)
        } else {
            paddock::open_panel(grid, rect, &title)
        };
        if inner.is_empty() {
            return;
        }
        let mut y = inner.y;
        if teams {
            let head = format!("  {:<4} {:<24} {:>4} {:>4}", "POS", "TEAM", "PTS", "WINS");
            paddock::put_clipped(grid, inner.x, y, inner.w, &head, INK_LABEL, true);
            y += 1;
            for (rank, line) in career.team_standings().iter().enumerate() {
                if y >= inner.bottom() {
                    break;
                }
                let is_player = line.team == career.team;
                let marker = if is_player { ">" } else { " " };
                let text = format!(
                    "{marker} {:<4} {:<24} {:>4} {:>4}",
                    rank + 1,
                    selected_team(line.team).name,
                    line.points,
                    line.finishes[0]
                );
                let ink = if is_player { INK_ACCENT } else { INK_VALUE };
                paddock::put_clipped(grid, inner.x, y, inner.w, &text, ink, is_player);
                y += 1;
            }
        } else {
            let head = format!(
                "  {:<4} {:<16} {:<22} {:>4} {:>4}",
                "POS", "DRIVER", "TEAM", "PTS", "WINS"
            );
            paddock::put_clipped(grid, inner.x, y, inner.w, &head, INK_LABEL, true);
            y += 1;
            for (rank, line) in career.driver_standings().iter().enumerate() {
                if y >= inner.bottom() {
                    break;
                }
                let is_player = line.driver == career.player_driver();
                let marker = if is_player { ">" } else { " " };
                let text = format!(
                    "{marker} {:<4} {:<16} {:<22} {:>4} {:>4}",
                    rank + 1,
                    line.driver.name(career.team, player_name),
                    line.driver.team_name(),
                    line.points,
                    line.finishes[0]
                );
                let ink = if is_player { INK_ACCENT } else { INK_VALUE };
                paddock::put_clipped(grid, inner.x, y, inner.w, &text, ink, is_player);
                y += 1;
            }
        }
    }

    fn draw_career_season_end(&self, grid: &mut Grid, cols: usize, rows: usize, tab: usize) {
        let profile = self.profile();
        let Some(career) = profile.career.as_ref() else {
            return;
        };
        if !career.is_complete() {
            self.draw_career_hub(grid, cols, rows, tab.min(CAREER_HUB_TABS - 1));
            return;
        }
        if tab == 0 {
            self.draw_standings(grid, cols, rows, false, true);
        } else {
            self.draw_standings(grid, cols, rows, true, true);
        }
    }

    fn draw_career_confirm_new(&self, grid: &mut Grid, cols: usize, rows: usize) {
        let hints = "Y new Career   N keep Career   Esc keep Career";
        let header = self.header();
        let shell = paddock::begin(grid, cols, rows, header.as_ref(), hints);
        let body = shell.body;
        if body.is_empty() {
            return;
        }
        let profile = self.profile();
        paddock::title_row(
            grid,
            body.x,
            body.y,
            body.w,
            "130R - Career - Start a new Career?",
        );
        let mut y = body.y + 1;
        let detail = match &profile.career {
            Some(career) => format!(
                "Active Career: {} in Round {}/{} with {} AI difficulty, {} Race distance.",
                selected_team(career.team).name,
                career.current_round() + 1,
                CAREER_ROUND_COUNT,
                career.difficulty.label(),
                career.distance.label()
            ),
            None => "There is no active Career.".to_string(),
        };
        let lines = vec![
            TextLine::new(detail),
            TextLine::new(""),
            TextLine::new(
                "Starting a new Career overwrites the active Career in your Player profile.",
            ),
        ];
        y = paddock::draw_wrapped(
            grid,
            body.x + 1,
            y,
            body.w.saturating_sub(1),
            body.bottom(),
            &lines,
        );
        y += 1;
        let choices_w = if shell.wide { 46 } else { body.w };
        let panel_rect = paddock::Rect::new(
            body.x,
            y,
            choices_w,
            (4).min(body.bottom().saturating_sub(y)),
        );
        let inner = paddock::panel(grid, panel_rect, "CHOOSE");
        if !inner.is_empty() {
            paddock::put_clipped(
                grid,
                inner.x,
                inner.y,
                inner.w,
                "Y  Start a new Career",
                INK_ACCENT,
                true,
            );
            if inner.y + 1 < inner.bottom() {
                paddock::put_clipped(
                    grid,
                    inner.x,
                    inner.y + 1,
                    inner.w,
                    "N  Keep the active Career",
                    INK_VALUE,
                    false,
                );
            }
        }
        let mut card_lines = Vec::new();
        if let Some(career) = profile.career.as_ref() {
            let team = selected_team(career.team);
            card_lines.push(
                TextLine::with_ink(format!("■ {}", team.name), team_ink_for(career.team)).bold(),
            );
            card_lines.push(TextLine::new(format!("Teammate: {}", team.drivers[1])));
            card_lines.push(TextLine::new(format!(
                "Round {}/{} · {}",
                career.current_round() + 1,
                CAREER_ROUND_COUNT,
                career.difficulty.label()
            )));
            card_lines.push(TextLine::new(format!(
                "{} · {} Race distance",
                career.preset.name(),
                career.distance.label()
            )));
        } else {
            card_lines.push(TextLine::new("No active Career yet."));
        }
        let card = SideCard::new("ACTIVE CAREER", card_lines);
        if shell.wide {
            let card_x = panel_rect.right() + paddock::COLUMN_GAP;
            let card_w = body.right().saturating_sub(card_x);
            if card_w >= paddock::MIN_CARD_WIDTH {
                paddock::draw_side_card(
                    grid,
                    paddock::Rect::new(
                        card_x,
                        panel_rect.y,
                        card_w,
                        (12).min(body.bottom() - panel_rect.y),
                    ),
                    &card,
                );
            }
        } else {
            let card_top = panel_rect.bottom() + 1;
            let remaining = body.bottom().saturating_sub(card_top);
            if remaining >= 4 {
                paddock::draw_side_card(
                    grid,
                    paddock::Rect::new(body.x, card_top, body.w, remaining),
                    &card,
                );
            }
        }
    }

    fn draw_settings(
        &self,
        grid: &mut Grid,
        cols: usize,
        rows: usize,
        selected: usize,
        message: Option<&str>,
    ) {
        let profile = self.profile();
        let selected = selected.min(SETTINGS_ITEMS - 1);
        let on_off = if profile.settings.sound_on {
            "On"
        } else {
            "Off"
        };
        let audio = audio_out::audio_available();
        let sound = if audio {
            format!("Sound: {on_off}")
        } else {
            format!("Sound: {on_off} (audio unavailable)")
        };
        let rows_text = [
            "Rename".to_string(),
            "Key bindings".to_string(),
            format!("Camera: {}", profile.settings.camera.label()),
            format!("Display: {}", profile.settings.display_override.label()),
            format!("Resolution: {}", profile.settings.resolution_tier.label()),
            sound,
            format!("Volume: {}%", profile.settings.volume),
            "Back".to_string(),
        ];
        let items = rows_text.into_iter().map(MenuItem::new).collect();
        let card = settings_card(profile, selected, audio);
        let page = SelectionPage {
            title: "130R - Settings".to_string(),
            panel_title: "SETTINGS",
            note: None,
            context: Vec::new(),
            items,
            selected,
            description: vec![TextLine::new(settings_description(selected))],
            notes: Vec::new(),
            message: message.map(TextLine::good),
            card: Some(card),
            hints: "Up/Down move   Enter change   Left/Right adjust   Esc back".to_string(),
            narrow_hints: None,
        };
        let header = self.header();
        paddock::draw_selection(grid, cols, rows, header.as_ref(), &page);
    }

    fn draw_rename(
        &self,
        grid: &mut Grid,
        cols: usize,
        rows: usize,
        input: &str,
        error: Option<&str>,
    ) {
        let hints = "Enter save   Esc cancel";
        let header = self.header();
        let shell = paddock::begin(grid, cols, rows, header.as_ref(), hints);
        let body = shell.body;
        if body.is_empty() {
            return;
        }
        let panel_w = if shell.wide {
            62.min(
                body.w
                    .saturating_sub(paddock::COLUMN_GAP + paddock::MIN_CARD_WIDTH),
            )
        } else {
            body.w
        };
        let panel_h = 12.min(body.h);
        let top = body.y + usize::from(body.h > panel_h);
        let rect = paddock::Rect::new(body.x, top, panel_w, panel_h);
        let inner = paddock::panel(grid, rect, "RENAME DRIVER");
        if !inner.is_empty() {
            let x = inner.x;
            let w = inner.w;
            let mut y = inner.y;
            paddock::put_clipped(
                grid,
                x,
                y,
                w,
                &format!("Current name: {}", self.profile().name),
                INK_LABEL,
                false,
            );
            y += 2;
            paddock::put_clipped(
                grid,
                x,
                y,
                w,
                "New name (1-16 printable characters):",
                INK_LABEL,
                false,
            );
            y += 1;
            paddock::input_field(grid, x, y, w, input);
            y += 1;
            if let Some(error) = error {
                paddock::put_clipped(grid, x, y, w, error, INK_BAD, true);
            }
            y += 2;
            if y < inner.bottom() {
                paddock::put_clipped(grid, x, y, w, "Enter saves. Esc cancels.", INK_DIM, false);
            }
        }
        let card = SideCard::new(
            "RENAME",
            vec![
                TextLine::new("Enter saves the new name in your Player profile."),
                TextLine::new("Esc cancels and keeps the current name."),
                TextLine::dim(""),
                TextLine::new("Rules: 1-16 printable characters."),
            ],
        );
        if shell.wide {
            let card_x = rect.right() + paddock::COLUMN_GAP;
            let card_w = body.right().saturating_sub(card_x);
            if card_w >= paddock::MIN_CARD_WIDTH {
                paddock::draw_side_card(
                    grid,
                    paddock::Rect::new(card_x, rect.y, card_w, panel_h),
                    &card,
                );
            }
        } else {
            let card_top = rect.bottom() + 1;
            let remaining = body.bottom().saturating_sub(card_top);
            if remaining >= 4 {
                paddock::draw_side_card(
                    grid,
                    paddock::Rect::new(body.x, card_top, body.w, remaining),
                    &card,
                );
            }
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the key-binding screen needs the layout, action, capture state and message"
    )]
    fn draw_key_bindings(
        &self,
        grid: &mut Grid,
        cols: usize,
        rows: usize,
        layout: usize,
        action: usize,
        capturing: bool,
        message: Option<&str>,
    ) {
        let profile = self.profile();
        let hints = "Up/Down action   Left/Right column   Enter rebind   Esc back";
        let header = self.header();
        let shell = paddock::begin(grid, cols, rows, header.as_ref(), hints);
        let body = shell.body;
        if body.is_empty() {
            return;
        }
        let layout = layout.min(Layout::ALL.len() - 1);
        let action = action.min(Action::ALL.len() - 1);
        let visible = body.h.saturating_sub(4).max(1);
        let start = action.saturating_sub(visible - 1);
        let end = (start + visible).min(Action::ALL.len());
        let column = Layout::ALL[layout].label();
        let range = format!("Actions {}-{} of {}", start + 1, end, Action::ALL.len());
        let title = if paddock::is_wide(cols, rows) {
            format!("130R - Settings - Key bindings · Column: {column} · {range}")
        } else {
            format!("Key bindings · Column: {column} · {range}")
        };
        let rect = paddock::Rect::new(body.x, body.y, body.w, body.h);
        let inner = paddock::panel(grid, rect, &title);
        if inner.is_empty() {
            return;
        }
        let mut y = inner.y;
        let head = format!(
            "   {:<21} {:<11} {:<11} {:<11}",
            "Action", "Beginner", "Advanced", "Arrow layout"
        );
        paddock::put_clipped(grid, inner.x, y, inner.w, &head, INK_LABEL, true);
        y += 1;
        for (index, action_value) in Action::ALL.iter().enumerate().take(end).skip(start) {
            if y + 1 >= inner.bottom() {
                break;
            }
            let mut cells = [String::new(), String::new(), String::new()];
            for (column, layout_value) in Layout::ALL.iter().enumerate() {
                let bound = profile
                    .settings
                    .bindings
                    .get(*layout_value, *action_value)
                    .map(|key| key.to_string())
                    .unwrap_or_else(|| "-".to_string());
                cells[column] = if column == layout {
                    format!("[{bound}]")
                } else {
                    bound
                };
            }
            let row = format!(
                "{:<21} {:<11} {:<11} {:<11}",
                action_value.label(),
                cells[0],
                cells[1],
                cells[2]
            );
            if index == action {
                paddock::selection_bar(grid, inner.x, y, inner.w, &row);
            } else {
                let text = format!("   {row}");
                paddock::put_clipped(grid, inner.x, y, inner.w, &text, INK_VALUE, false);
            }
            y += 1;
        }
        let status_y = inner.bottom().saturating_sub(1);
        if capturing {
            let prompt = format!(
                "Press a new key for {} ({}). Esc cancels.",
                Action::ALL[action].label(),
                Layout::ALL[layout].label()
            );
            paddock::put_clipped(grid, inner.x, status_y, inner.w, &prompt, INK_ACCENT, true);
        } else if let Some(message) = message {
            paddock::put_clipped(grid, inner.x, status_y, inner.w, message, INK_GOOD, true);
        }
    }
}

/// Which setup screen a `QuickRaceChoices` page belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SetupKind {
    QuickRace,
    GrandPrix,
}

/// Ink for a team's livery swatch.
fn team_ink_for(team_index: u8) -> Ink {
    textmode::team_ink(selected_team(team_index).palette)
}

/// One-line weather effect shared by pickers, cards and the round intro.
fn weather_effect(weather: WeatherPreset) -> &'static str {
    match weather {
        WeatherPreset::Dry => "Full grip; pick a dry Compound for the start.",
        WeatherPreset::LightRain => {
            "Intermediates fitted for every car; less grip and longer braking."
        }
        WeatherPreset::HeavyRain => "Wets fitted for every car; least grip and longest braking.",
    }
}

/// One-line Compound behaviour for the dry starting Compounds and wet tyres.
fn compound_effect(compound: Compound) -> &'static str {
    match compound {
        Compound::Soft => "Most grip, fastest Tyre wear.",
        Compound::Medium => "Balanced grip and Tyre wear (default).",
        Compound::Hard => "Least dry grip, slowest Tyre wear.",
        Compound::Intermediate => "Fitted in Light rain; more grip than wets, wears faster.",
        Compound::Wet => "Fitted in Heavy rain; most grip in standing water, wears fastest.",
    }
}

/// Scheme description and key summary for info cards.
fn scheme_keys(preset: Preset) -> (&'static str, &'static str) {
    match preset {
        Preset::Beginner => (
            "Aids on: assisted launch, automatic gearbox, braking and steering help, full racing line.",
            "Keys: W throttle · S brake · A/D steer · Space Boost · Esc pause.",
        ),
        Preset::Advanced => (
            "Aids off: manual 8-speed gearbox, Active Aero, Overtake Mode, Boost and pit duties.",
            "Keys: W/S pedals · A/D steer · Q/E gears · Space Boost · X Active Aero · Z Overtake Mode.",
        ),
    }
}

/// One-line description under the highlighted setup row.
fn setup_description(kind: SetupKind, selected: usize) -> &'static str {
    match selected {
        0 => "Pick the circuit for this session.",
        1 => "Beginner keeps the aids on; Advanced gives the full 2026 controls.",
        2 => "Short is 3 laps, Standard is 5 laps, Full is the official lap count.",
        3 => "AI difficulty scales AI base pace and consistency.",
        4 => "Dry, Light rain or Heavy rain, fixed for the session.",
        5 => "Starting tyres; wet Weather presets force the Compound.",
        6 => "Pick a fictional team; teams differ only in name and colour.",
        7 if kind == SetupKind::QuickRace => "1 is pole, 20 is last on the 20-car grid.",
        _ => "Left/Right changes the value.",
    }
}

/// One-line description under the highlighted Career setup row.
fn career_row_description(selected: usize) -> &'static str {
    match selected {
        0 => "Pick a fictional team; locked for the season.",
        1 => "Beginner or Advanced; locked for the season.",
        2 => "Short, Standard or Full official lap count; locked.",
        3 => "Rookie, Pro, Expert or Legend; locked.",
        _ => "Dry starting Compound; wet rounds force Intermediate or Wet.",
    }
}

/// Career Race distance explanation for the info card.
fn career_distance_line(distance: RaceDistance) -> &'static str {
    match distance {
        RaceDistance::Short => "Short: 3 laps at every round.",
        RaceDistance::Standard => "Standard: 5 laps at every round.",
        RaceDistance::Full => {
            "Full: official laps per circuit (Monza 53, Suzuka 53, Monaco 78, COTA 56, Buddh 60)."
        }
    }
}

/// One-line description under the highlighted Settings row.
fn settings_description(selected: usize) -> &'static str {
    match selected {
        0 => "Change your driver name.",
        1 => "Rebind keys for every layout.",
        2 => "Choose the 3D view camera.",
        3 => "Pick 3D view, Textmode or Auto.",
        4 => "Choose the 3D view image size.",
        5 => "Turn sound on or off.",
        6 => "Set the audio volume.",
        _ => "Return to the Paddock main menu.",
    }
}

/// Right-hand info card for the highlighted Settings row.
fn settings_card(profile: &Profile, selected: usize, audio_available: bool) -> SideCard<'static> {
    match selected {
        0 => SideCard::new(
            "RENAME",
            vec![
                TextLine::new(
                    "Change the driver name shown on Records, timing screens and Career standings.",
                ),
                TextLine::new("Rules: 1-16 printable characters."),
            ],
        ),
        1 => SideCard::new(
            "KEY BINDINGS",
            vec![
                TextLine::new("Rebind every action for the Beginner, Advanced and Arrow layouts."),
                TextLine::new("Enter captures a new key; Esc cancels; conflicts are refused."),
            ],
        ),
        2 => SideCard::new(
            format!(
                "CAMERA · {}",
                profile.settings.camera.label().to_uppercase()
            ),
            vec![
                TextLine::new(camera_help(profile.settings.camera)),
                TextLine::new("Enter or Left/Right cycles Chase camera, T-cam and Cockpit camera."),
            ],
        ),
        3 => SideCard::new(
            format!(
                "DISPLAY · {}",
                profile.settings.display_override.label().to_uppercase()
            ),
            vec![
                TextLine::new(
                    "Auto picks the 3D view when the terminal supports it and Textmode otherwise.",
                ),
                TextLine::new(
                    "Textmode always works; 3D view falls back to Textmode when unavailable.",
                ),
            ],
        ),
        4 => SideCard::new(
            format!("RESOLUTION · {}", profile.settings.resolution_tier.label()),
            vec![
                TextLine::new("Image size for 3D view frames."),
                TextLine::new("Textmode scales to the terminal size."),
            ],
        ),
        5 => {
            let mut lines = vec![TextLine::new(if profile.settings.sound_on {
                "Sound is On."
            } else {
                "Sound is Off."
            })];
            lines.push(TextLine::new(if audio_available {
                "Audio output is available on this machine."
            } else {
                "Audio is unavailable on this machine; the game runs silently."
            }));
            lines.push(TextLine::new(
                "Enter or Left/Right switches Sound on or off.",
            ));
            SideCard::new("SOUND", lines)
        }
        6 => SideCard::new(
            format!("VOLUME · {}%", profile.settings.volume),
            vec![
                TextLine::new("Left/Right lowers or raises Volume in 10% steps (0-100%)."),
                TextLine::new(
                    "Volume applies to engine, wind, tyres and radio through the audio output.",
                ),
            ],
        ),
        _ => SideCard::new(
            "BACK",
            vec![
                TextLine::new("Return to the Paddock main menu."),
                TextLine::new("Every change is saved in your Player profile at once."),
            ],
        ),
    }
}

/// Description of each 3D view camera for the Settings card.
fn camera_help(camera: engine::profile::Camera) -> &'static str {
    match camera {
        engine::profile::Camera::Chase => {
            "Chase camera: the default 3D camera, behind and above the car."
        }
        engine::profile::Camera::Tcam => {
            "T-cam: the 3D camera above the airbox, the broadcast view."
        }
        engine::profile::Camera::Cockpit => {
            "Cockpit camera: the 3D camera at the driver's eye position behind the halo."
        }
    }
}

fn format_lap_ms(ms: u64) -> String {
    format!("{}:{:02}.{:03}", ms / 60_000, (ms / 1_000) % 60, ms % 1_000)
}

fn format_sector_ms(ms: u64) -> String {
    format!("{}.{:03}", ms / 1_000, ms % 1_000)
}

fn run_drive(args: &[String]) -> ExitCode {
    let mut preset = Preset::Advanced;
    let mut calibration = SteeringCalibration::X;
    let mut substeps = DEFAULT_SUBSTEPS;
    let mut log_path: Option<PathBuf> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        let value = |index: usize| -> Option<&str> { args.get(index + 1).map(String::as_str) };
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--preset" => {
                let Some(raw) = value(index) else {
                    return usage_error("--preset needs beginner or advanced");
                };
                match raw.to_ascii_lowercase().as_str() {
                    "beginner" => preset = Preset::Beginner,
                    "advanced" => preset = Preset::Advanced,
                    other => return usage_error(&format!("unknown preset '{other}'")),
                }
                index += 2;
            }
            "--steer" => {
                let Some(raw) = value(index) else {
                    return usage_error("--steer needs x or y");
                };
                match raw.to_ascii_lowercase().as_str() {
                    "x" => calibration = SteeringCalibration::X,
                    "y" => calibration = SteeringCalibration::Y,
                    other => return usage_error(&format!("unknown steering profile '{other}'")),
                }
                index += 2;
            }
            "--log" => {
                let Some(raw) = value(index) else {
                    return usage_error("--log needs a file path");
                };
                log_path = Some(PathBuf::from(raw));
                index += 2;
            }
            "--substeps" => {
                let Some(raw) = value(index) else {
                    return usage_error("--substeps needs a number from 1 to 32");
                };
                match raw.parse::<u32>() {
                    Ok(n) if (1..=32).contains(&n) => substeps = n,
                    _ => return usage_error("--substeps needs a number from 1 to 32"),
                }
                index += 2;
            }
            other => return usage_error(&format!("unknown option '{other}'")),
        }
    }

    let options = drive::DriveOptions {
        preset,
        calibration,
        substeps,
        log_path,
    };
    match drive::run(&options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("130r: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_gallery(args: &[String]) -> ExitCode {
    let mut out_dir: Option<PathBuf> = None;
    let mut width = gallery::DEFAULT_WIDTH;
    let mut height = gallery::DEFAULT_HEIGHT;
    let mut index = 0;
    while index < args.len() {
        let value = |index: usize| args.get(index + 1).map(String::as_str);
        match args[index].as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--out" => {
                let Some(raw) = value(index) else {
                    return usage_error("--out needs a directory path");
                };
                out_dir = Some(PathBuf::from(raw));
                index += 2;
            }
            "--width" | "--height" => {
                let Some(raw) = value(index) else {
                    return usage_error("--width and --height need a pixel size");
                };
                let parsed = raw.parse::<u32>();
                let ok = matches!(parsed, Ok(v) if (160..=3840).contains(&v));
                if !ok {
                    return usage_error("--width and --height need a number from 160 to 3840");
                }
                if let Ok(v) = parsed {
                    if args[index].as_str() == "--width" {
                        width = v;
                    } else {
                        height = v;
                    }
                }
                index += 2;
            }
            other => return usage_error(&format!("unknown option '{other}'")),
        }
    }
    let Some(out_dir) = out_dir else {
        return usage_error("gallery needs --out <dir>");
    };
    match gallery::render_gallery(&out_dir, width, height) {
        Ok(files) => {
            for file in files {
                println!("wrote {}", file.display());
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("130r: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_audio_demo(args: &[String]) -> ExitCode {
    let mut out_path: Option<PathBuf> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--out" => {
                let Some(raw) = args.get(index + 1) else {
                    return usage_error("--out needs a WAV file path");
                };
                out_path = Some(PathBuf::from(raw));
                index += 2;
            }
            other => return usage_error(&format!("unknown option '{other}'")),
        }
    }
    let Some(path) = out_path else {
        return usage_error("audio-demo needs --out <file.wav>");
    };
    match audio_demo::write_demo(&path) {
        Ok(()) => {
            println!("wrote {}", path.display());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("130r: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_replay(args: &[String]) -> ExitCode {
    match args {
        [flag] if flag == "-h" || flag == "--help" => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        [path] => {
            let log = match InputLog::load(std::path::Path::new(path)) {
                Ok(log) => log,
                Err(err) => {
                    eprintln!("130r: {path}: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let result = match log.track {
                TrackId::TestTrack => engine::sim::replay_log(&log),
                TrackId::Monza
                | TrackId::Buddh
                | TrackId::Cota
                | TrackId::Suzuka
                | TrackId::Monaco => {
                    let track = match session_ui::load_track(log.track) {
                        Ok(track) => track,
                        Err(err) => {
                            eprintln!("130r: {err}");
                            return ExitCode::FAILURE;
                        }
                    };
                    engine::session::replay_log(&track, &log)
                }
            };
            println!("track: {}", log.track.label());
            println!("ticks: {}", result.ticks);
            println!("history_hash: 0x{:016x}", result.history_hash);
            println!("final_state_hash: 0x{:016x}", result.final_state_hash);
            println!("laps_completed: {}", result.laps_completed);
            println!(
                "last_lap_ms: {}",
                result
                    .last_lap_ms
                    .map(|ms| ms.to_string())
                    .unwrap_or_else(|| "-".to_string())
            );
            println!(
                "best_lap_ms: {}",
                result
                    .best_lap_ms
                    .map(|ms| ms.to_string())
                    .unwrap_or_else(|| "-".to_string())
            );
            println!("off_track_ticks: {}", result.off_track_ticks);
            println!("resets: {}", result.resets);
            ExitCode::SUCCESS
        }
        _ => usage_error("replay needs exactly one log file"),
    }
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("130r: {message}");
    eprint!("{USAGE}");
    ExitCode::from(2)
}
