use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use crossterm::cursor;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::queue;
use crossterm::terminal::{Clear, ClearType};
use engine::car::{Compound, WeatherPreset};
use engine::input::{Action, Key, Layout, Preset, SteeringCalibration};
use engine::log::TrackId;
use engine::profile::{MAX_VOLUME, Profile, VOLUME_STEP, default_config_dir, validate_name};
use engine::race::{AiDifficulty, RaceConfig, RaceDistance, official_lap_count};
use engine::roster::{TEAMS, selected_team};
use engine::sim::DEFAULT_SUBSTEPS;
use engine::teams::{cycle_team, team_name};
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
mod presenter;
mod race_ui;
mod render;
mod session_ui;
mod terminal;
mod textmode;
mod tier;
mod view3d;

use terminal::TerminalGuard;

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

const LOGO_LINES: &[&str] = &[
    r"  _ ____    ___   ____  ",
    r" / |___ \  / _ \ |  _ \ ",
    r" | | __) | | | | || |_) |",
    r" | |/ __/ | |_| ||  _ < ",
    r" |_|_____| \___/ |_| \_\",
    "",
    "  Terminal F1 Racing",
];

const MAIN_ITEMS: &[&str] = &[
    "Time Trial",
    "Quick Race",
    "Grand Prix",
    "Career",
    "Records",
    "Settings",
    "Quit",
];

const MENU_TIME_TRIAL: usize = 0;
const MENU_QUICK_RACE: usize = 1;
const MENU_GRAND_PRIX: usize = 2;
const MENU_RECORDS: usize = 4;
const MENU_SETTINGS: usize = 5;
const MENU_QUIT: usize = 6;
const SETTINGS_ITEMS: usize = 8;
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
    let mut app = App {
        dir,
        profile: loaded,
        screen,
    };

    let _guard = TerminalGuard::enter().map_err(|err| format!("terminal error: {err}"))?;
    app.draw().map_err(|err| format!("terminal error: {err}"))?;

    // Test seam: lets the PTY test check that a panic restores the terminal.
    // Compiled out of release builds.
    #[cfg(debug_assertions)]
    if std::env::var_os("130R_PANIC_AFTER_TITLE").is_some() {
        panic!("deliberate test panic inside the terminal UI");
    }

    loop {
        let event = event::read().map_err(|err| format!("terminal error: {err}"))?;
        let flow = match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => app.handle_key(key)?,
            _ => Flow::Continue,
        };
        if flow == Flow::Quit {
            return Ok(());
        }
        app.draw().map_err(|err| format!("terminal error: {err}"))?;
    }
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
    fn handle_key(&mut self, key: KeyEvent) -> Result<Flow, String> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Ok(Flow::Quit);
        }

        let mut start_session: Option<(usize, Preset, WeatherPreset, Compound)> = None;
        let mut start_race: Option<QuickRaceChoices> = None;
        let mut start_grand_prix: Option<QuickRaceChoices> = None;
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
            Screen::MainMenu { selected, message } => match key.code {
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
                    _ => {
                        *message = Some(format!("{} is not available yet.", MAIN_ITEMS[*selected]));
                    }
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
        Ok(Flow::Continue)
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

    fn draw(&self) -> io::Result<()> {
        let lines = match &self.screen {
            Screen::FirstRun { input, error } => self.first_run_lines(input, error.as_deref()),
            Screen::MainMenu { selected, message } => {
                self.main_menu_lines(*selected, message.as_deref())
            }
            Screen::CircuitPicker { selected } => self.circuit_picker_lines(*selected),
            Screen::SchemePicker {
                track_index,
                selected,
            } => self.scheme_picker_lines(*track_index, *selected),
            Screen::Records => self.records_lines(),
            Screen::WeatherPicker {
                track_index,
                preset,
                selected,
            } => self.weather_picker_lines(*track_index, *preset, *selected),
            Screen::CompoundPicker {
                track_index,
                preset,
                selected,
            } => self.compound_picker_lines(*track_index, *preset, *selected),
            Screen::QuickRaceSetup { selected, choices } => {
                self.quick_race_setup_lines(*selected, choices)
            }
            Screen::GrandPrixSetup { selected, choices } => {
                self.grand_prix_setup_lines(*selected, choices)
            }
            Screen::Settings { selected, message } => {
                self.settings_lines(*selected, message.as_deref())
            }
            Screen::Rename { input, error } => self.rename_lines(input, error.as_deref()),
            Screen::KeyBindings {
                layout,
                action,
                capturing,
                message,
            } => self.key_bindings_lines(*layout, *action, *capturing, message.as_deref()),
        };
        draw_lines(&lines)
    }

    fn profile(&self) -> &Profile {
        self.profile
            .as_ref()
            .expect("the Player profile exists on this screen")
    }

    fn first_run_lines(&self, input: &str, error: Option<&str>) -> Vec<String> {
        let mut lines = logo();
        lines.push(String::new());
        lines.push("  Welcome to 130R.".to_string());
        lines.push(String::new());
        lines.push("  Enter your name (1-16 printable characters):".to_string());
        lines.push(format!("  > {input}"));
        if let Some(error) = error {
            lines.push(String::new());
            lines.push(format!("  {error}"));
        }
        lines.push(String::new());
        lines.push("  Enter saves. Ctrl-C quits.".to_string());
        lines
    }

    fn main_menu_lines(&self, selected: usize, message: Option<&str>) -> Vec<String> {
        let mut lines = logo();
        lines.push(String::new());
        lines.push(format!("  Player profile: {}", self.profile().name));
        lines.push(String::new());
        for (index, item) in MAIN_ITEMS.iter().enumerate() {
            let marker = if index == selected { ">" } else { " " };
            lines.push(format!("  {marker} {item}"));
        }
        lines.push(String::new());
        lines.push("  Press q to quit".to_string());
        if let Some(message) = message {
            lines.push(String::new());
            lines.push(format!("  {message}"));
        }
        lines
    }

    fn circuit_picker_lines(&self, selected: usize) -> Vec<String> {
        let mut lines = vec![
            "  130R - Time Trial - Select circuit".to_string(),
            String::new(),
        ];
        for (index, track_id) in TrackId::SHIPPED.iter().enumerate() {
            let marker = if index == selected { ">" } else { " " };
            lines.push(format!("  {marker} {}", track_id.display_name()));
        }
        lines.push(String::new());
        lines.push("  Up/Down move   Enter start   Esc back".to_string());
        lines
    }

    fn scheme_picker_lines(&self, track_index: usize, selected: usize) -> Vec<String> {
        let track_id = TrackId::SHIPPED[track_index.min(TrackId::SHIPPED.len() - 1)];
        let mut lines = vec![
            "  130R - Time Trial - Select scheme".to_string(),
            String::new(),
            format!("  Circuit: {}", track_id.display_name()),
            format!("  Team: {}", team_name(self.profile().settings.team)),
            String::new(),
        ];
        for (index, (name, detail)) in SCHEME_ITEMS.iter().enumerate() {
            let marker = if index == selected { ">" } else { " " };
            lines.push(format!("  {marker} {name:<8}  {detail}"));
        }
        lines.push(String::new());
        lines.push("  Up/Down move   Left/Right team   Enter next   Esc back".to_string());
        lines
    }

    fn weather_picker_lines(
        &self,
        track_index: usize,
        preset: Preset,
        selected: usize,
    ) -> Vec<String> {
        let track_id = TrackId::SHIPPED[track_index.min(TrackId::SHIPPED.len() - 1)];
        let mut lines = vec![
            "  130R - Time Trial - Select weather".to_string(),
            String::new(),
            format!("  Circuit: {}", track_id.display_name()),
            format!("  Team: {}", team_name(self.profile().settings.team)),
            format!("  Scheme: {}", preset.name()),
            String::new(),
        ];
        for (index, (name, detail)) in WEATHER_ITEMS.iter().enumerate() {
            let marker = if index == selected { ">" } else { " " };
            lines.push(format!("  {marker} {name:<10}  {detail}"));
        }
        lines.push(String::new());
        lines.push("  Up/Down move   Enter next   Esc back".to_string());
        lines
    }

    fn compound_picker_lines(
        &self,
        track_index: usize,
        preset: Preset,
        selected: usize,
    ) -> Vec<String> {
        let track_id = TrackId::SHIPPED[track_index.min(TrackId::SHIPPED.len() - 1)];
        let mut lines = vec![
            "  130R - Time Trial - Select starting Compound".to_string(),
            String::new(),
            format!("  Circuit: {}", track_id.display_name()),
            format!("  Team: {}", team_name(self.profile().settings.team)),
            format!("  Scheme: {}", preset.name()),
            format!("  Weather: {}", WeatherPreset::Dry.label()),
            String::new(),
        ];
        for (index, (name, detail)) in COMPOUND_ITEMS.iter().enumerate() {
            let marker = if index == selected { ">" } else { " " };
            lines.push(format!("  {marker} {name:<8}  {detail}"));
        }
        lines.push(String::new());
        lines.push("  Up/Down move   Enter start   Esc back".to_string());
        lines
    }

    fn quick_race_setup_lines(&self, selected: usize, choices: &QuickRaceChoices) -> Vec<String> {
        let mut lines = vec![
            "  130R - Quick Race - Setup".to_string(),
            format!("  Player profile: {}", self.profile().name),
            String::new(),
        ];
        for (index, label) in QUICK_RACE_ROW_LABELS.iter().enumerate() {
            let marker = if index == selected { ">" } else { " " };
            lines.push(format!(
                "  {marker} {label:<18} {}",
                choices.value_text(index)
            ));
        }
        lines.push(String::new());
        lines.push("  Up/Down move   Left/Right change   Enter start race   Esc back".to_string());
        lines
    }

    fn records_lines(&self) -> Vec<String> {
        let profile = self.profile();
        let mut lines = vec![
            "  130R - Records".to_string(),
            format!("  Player profile: {}", profile.name),
            String::new(),
            format!(
                "  {:<10} {:<14} {:>10} {:>10} {:>10} {:>10}",
                "Circuit", "Weather preset", "Best lap", "S1", "S2", "S3"
            ),
        ];
        for track in TrackId::SHIPPED {
            for weather in WeatherPreset::ALL {
                let (lap, sectors) = match profile.records.get(track, weather) {
                    Some(record) => (
                        format_lap_ms(record.lap_ms),
                        record.sector_ms.map(format_sector_ms),
                    ),
                    None => (
                        "-:--.---".to_string(),
                        [
                            "--.---".to_string(),
                            "--.---".to_string(),
                            "--.---".to_string(),
                        ],
                    ),
                };
                lines.push(format!(
                    "  {:<10} {:<14} {:>10} {:>10} {:>10} {:>10}",
                    track.display_name(),
                    weather.label(),
                    lap,
                    sectors[0],
                    sectors[1],
                    sectors[2]
                ));
            }
        }
        lines.push(String::new());
        lines.push("  Esc or Enter back to the main menu".to_string());
        lines
    }

    fn grand_prix_setup_lines(&self, selected: usize, choices: &QuickRaceChoices) -> Vec<String> {
        let mut lines = vec![
            "  130R - Grand Prix - Setup".to_string(),
            format!("  Player profile: {}", self.profile().name),
            String::new(),
        ];
        for (index, label) in QUICK_RACE_ROW_LABELS[..GRAND_PRIX_ROW_COUNT]
            .iter()
            .enumerate()
        {
            let marker = if index == selected { ">" } else { " " };
            lines.push(format!(
                "  {marker} {label:<18} {}",
                choices.value_text(index)
            ));
        }
        lines.push(String::new());
        lines.push(
            "  Qualifying first: one out-lap and one timed flying lap set the grid.".to_string(),
        );
        lines.push(
            "  Up/Down move   Left/Right change   Enter start Qualifying   Esc back".to_string(),
        );
        lines
    }

    fn settings_lines(&self, selected: usize, message: Option<&str>) -> Vec<String> {
        let profile = self.profile();
        let on_off = if profile.settings.sound_on {
            "On"
        } else {
            "Off"
        };
        let sound = if audio_out::audio_available() {
            format!("Sound: {on_off}")
        } else {
            format!("Sound: {on_off} (audio unavailable)")
        };
        let rows = [
            "Rename".to_string(),
            "Key bindings".to_string(),
            format!("Camera: {}", profile.settings.camera.label()),
            format!("Display: {}", profile.settings.display_override.label()),
            format!("Resolution: {}", profile.settings.resolution_tier.label()),
            sound,
            format!("Volume: {}%", profile.settings.volume),
            "Back".to_string(),
        ];
        let mut lines = vec![
            "  130R - Settings".to_string(),
            format!("  Player profile: {}", profile.name),
            String::new(),
        ];
        for (index, row) in rows.iter().enumerate() {
            let marker = if index == selected { ">" } else { " " };
            lines.push(format!("  {marker} {row}"));
        }
        lines.push(String::new());
        lines.push("  Up/Down move   Enter change   Esc back".to_string());
        if let Some(message) = message {
            lines.push(String::new());
            lines.push(format!("  {message}"));
        }
        lines
    }

    fn rename_lines(&self, input: &str, error: Option<&str>) -> Vec<String> {
        let mut lines = vec![
            "  130R - Settings - Rename".to_string(),
            String::new(),
            format!("  Current name: {}", self.profile().name),
            String::new(),
            "  New name (1-16 printable characters):".to_string(),
            format!("  > {input}"),
        ];
        if let Some(error) = error {
            lines.push(String::new());
            lines.push(format!("  {error}"));
        }
        lines.push(String::new());
        lines.push("  Enter saves. Esc cancels.".to_string());
        lines
    }

    fn key_bindings_lines(
        &self,
        layout: usize,
        action: usize,
        capturing: bool,
        message: Option<&str>,
    ) -> Vec<String> {
        let profile = self.profile();
        let (_, rows) = crossterm::terminal::size().unwrap_or((120, 24));
        let visible = (rows as usize).saturating_sub(6).max(1);
        let start = action.saturating_sub(visible - 1);
        let end = (start + visible).min(Action::ALL.len());

        let mut lines = vec![
            "  130R - Settings - Key bindings".to_string(),
            format!(
                "  Column: {}   Actions {}-{} of {}",
                Layout::ALL[layout].label(),
                start + 1,
                end,
                Action::ALL.len()
            ),
            format!(
                "  {:<22} {:<11} {:<11} {}",
                "Action", "Beginner", "Advanced", "Arrow layout"
            ),
        ];
        for (index, action_value) in Action::ALL.iter().enumerate().take(end).skip(start) {
            let marker = if index == action { ">" } else { " " };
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
            lines.push(format!(
                " {marker} {:<21} {:<11} {:<11} {:<11}",
                action_value.label(),
                cells[0],
                cells[1],
                cells[2]
            ));
        }
        if capturing {
            lines.push(format!(
                "  Press a new key for {} ({}). Esc cancels.",
                Action::ALL[action].label(),
                Layout::ALL[layout].label()
            ));
        } else {
            lines
                .push("  Up/Down action   Left/Right column   Enter rebind   Esc back".to_string());
        }
        lines.push(match message {
            Some(message) => format!("  {message}"),
            None => String::new(),
        });
        lines
    }
}

fn format_lap_ms(ms: u64) -> String {
    format!("{}:{:02}.{:03}", ms / 60_000, (ms / 1_000) % 60, ms % 1_000)
}

fn format_sector_ms(ms: u64) -> String {
    format!("{}.{:03}", ms / 1_000, ms % 1_000)
}

fn logo() -> Vec<String> {
    LOGO_LINES.iter().map(|line| (*line).to_string()).collect()
}

fn draw_lines(lines: &[String]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    queue!(out, Clear(ClearType::All), cursor::MoveTo(0, 0))?;
    for line in lines {
        out.write_all(line.as_bytes())?;
        out.write_all(b"\r\n")?;
    }
    out.flush()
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
