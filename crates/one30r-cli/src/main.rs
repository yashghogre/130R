use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use crossterm::cursor;
use crossterm::event;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::queue;
use crossterm::terminal::{Clear, ClearType};
use one30r_core::InputLog;
use one30r_core::input::{Preset, SteeringCalibration};
use one30r_core::sim::DEFAULT_SUBSTEPS;

mod drive;
mod terminal;

use terminal::TerminalGuard;

const USAGE: &str = "\
130R - a formula racing game for the terminal

Usage:
  130r                          Start the game
  130r drive [options]          Drive the car-feel prototype on the flat test track
  130r replay <log>             Replay a recorded input log headlessly
  130r spike2                   Print the Spike 2 car-feel evidence tables
  130r --help                   Print this help
  130r --version                Print the version

Drive options:
  --preset beginner|advanced    Control scheme (default advanced)
  --steer x|y                   Steering calibration A/B profile (default x)
  --log <file>                  Save the canonical per-tick input log on exit
  --substeps <1..=32>           Tyre-force substeps per 2 ms tick (default 4)

Options:
  -h, --help      Print this help
  -V, --version   Print the version
";

const TITLE_LINES: &[&str] = &[
    r"  _ ____    ___   ____  ",
    r" / |___ \  / _ \ |  _ \ ",
    r" | | __) | | | | || |_) |",
    r" | |/ __/ | |_| ||  _ < ",
    r" |_|_____| \___/ |_| \_\",
    "",
    "  Terminal F1 Racing",
    "",
    "  Press q to quit",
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
        None => run_title_screen(),
        Some("-h") | Some("--help") if args.len() == 1 => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("-V") | Some("--version") if args.len() == 1 => {
            println!("130r {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("drive") => run_drive(&args[1..]),
        Some("replay") => run_replay(&args[1..]),
        Some("spike2") if args.len() == 1 => {
            print!("{}", one30r_core::eval::spike2_evidence());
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

fn run_title_screen() -> ExitCode {
    match title_ui() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("130r: {err}");
            ExitCode::FAILURE
        }
    }
}

fn title_ui() -> io::Result<()> {
    let _guard = TerminalGuard::enter()?;
    draw_title()?;

    // Test seam: lets the PTY test check that a panic restores the terminal.
    // Compiled out of release builds.
    #[cfg(debug_assertions)]
    if std::env::var_os("130R_PANIC_AFTER_TITLE").is_some() {
        panic!("deliberate test panic inside the terminal UI");
    }

    loop {
        match event::read()? {
            Event::Key(key) if key.kind == KeyEventKind::Press && is_quit_key(&key) => {
                return Ok(());
            }
            Event::Resize(_, _) => draw_title()?,
            _ => {}
        }
    }
}

fn is_quit_key(key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Char('q') | KeyCode::Char('Q') => true,
        KeyCode::Char('c') | KeyCode::Char('C') => key.modifiers.contains(KeyModifiers::CONTROL),
        _ => false,
    }
}

fn draw_title() -> io::Result<()> {
    let mut out = io::stdout().lock();
    queue!(out, Clear(ClearType::All), cursor::MoveTo(0, 0))?;
    for line in TITLE_LINES {
        write!(out, "{line}\r\n")?;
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
            let result = one30r_core::sim::replay_log(&log);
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
