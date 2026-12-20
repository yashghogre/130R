use std::io::{self, Write};
use std::process::ExitCode;

use crossterm::cursor;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::queue;
use crossterm::terminal::{Clear, ClearType};

mod terminal;

use terminal::TerminalGuard;

const USAGE: &str = "\
130R - a formula racing game for the terminal

Usage:
  130r            Start the game
  130r --help     Print this help
  130r --version  Print the version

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
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => run_title_screen(),
        [arg] if arg == "-h" || arg == "--help" => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        [arg] if arg == "-V" || arg == "--version" => {
            println!("130r {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        [arg] => {
            eprintln!("130r: unknown argument '{arg}'");
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
        _ => {
            eprintln!("130r: too many arguments");
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn run_title_screen() -> ExitCode {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Put the terminal back before the default hook prints the panic.
        terminal::restore();
        default_hook(info);
    }));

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
