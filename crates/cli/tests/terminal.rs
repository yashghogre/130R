//! Seam 2: drives the real `130r` binary inside a pseudo-terminal, parses the
//! emitted bytes with a terminal screen model, and checks what the player sees.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    reason = "integration tests unwrap expected results"
)]

use std::fs;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use engine::ActionState;
use engine::car::{Compound, WeatherPreset};
use engine::career::{CAREER_CALENDAR, Career};
use engine::input::{Action, Key, Layout, Preset, SteeringCalibration};
use engine::log::{InputLog, TrackId};
use engine::profile::{
    Camera, DisplayOverride, DrivingKeys, Profile, ResolutionTier, SteeringResponse, profile_path,
};
use engine::race::{AiDifficulty, RaceDistance};
use engine::roster::{TEAMS, selected_team};
use portable_pty::{Child, CommandBuilder, ExitStatus, PtySize, native_pty_system};
use vt100::Parser;

mod common;
use common::{
    MENU_CAREER, MENU_GRAND_PRIX, MENU_MULTIPLAYER, MENU_QUICK_RACE, MENU_RECORDS, MENU_SETTINGS,
};

const ROWS: u16 = 24;
const COLS: u16 = 120;
const TIMEOUT: Duration = Duration::from_secs(20);

const TITLE: &[&str] = &["Terminal Formula Racing", "Enter your name"];
const NAME_ERROR: &str = "Name must be 1-16 printable characters.";
const DOWN: &[u8] = b"\x1b[B";
const UP: &[u8] = b"\x1b[A";
const RIGHT: &[u8] = b"\x1b[C";
const LEFT: &[u8] = b"\x1b[D";
const ESC: &[u8] = b"\x1b";

/// Row text without leading whitespace or Paddock panel border glyphs, so
/// assertions work whether a row sits on a plain screen or inside a panel.
fn row_text(line: &str) -> &str {
    line.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '│' | '┃' | '║'))
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let number = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("cli-{}-{label}-{number}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp config dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Left panel cell of a row that may hold two columns on wide screens.
fn left_cell(line: &str) -> &str {
    row_text(line).split('│').next().unwrap_or("").trim_end()
}

fn seed_profile(dir: &Path, name: &str) {
    Profile::new(name)
        .expect("valid name")
        .save_to_dir(dir)
        .expect("save the seeded Player profile");
}

fn seed_profile_with_driving_keys(dir: &Path, name: &str, driving_keys: DrivingKeys) {
    let mut profile = Profile::new(name).expect("valid name");
    profile.settings.driving_keys = driving_keys;
    profile
        .save_to_dir(dir)
        .expect("save the seeded Player profile");
}

fn open_settings(session: &mut TerminalSession) {
    // Main menu rows: Time Trial, Quick Race, Grand Prix, Career, Multiplayer,
    // Records, Settings, Quit.
    for _ in 0..MENU_SETTINGS {
        session.send(DOWN);
    }
    session.send(b"\r");
    session.wait_for_screen(&["130R - Settings", "Rename"]);
}

enum Pumped {
    Data,
    Timeout,
    Closed,
}

struct TerminalSession {
    parser: Parser,
    output: Receiver<Vec<u8>>,
    raw: Vec<u8>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
}

impl TerminalSession {
    /// Command for the real binary with audio disabled: PTY tests never open
    /// an audio device unless a test explicitly overrides `130R_NO_AUDIO`.
    fn command() -> CommandBuilder {
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_130r"));
        command.env("130R_NO_AUDIO", "1");
        // A gamepad plugged into the test machine must not press buttons.
        command.env("130R_NO_GAMEPAD", "1");
        // PTY tests never wait on launch splash timing unless they test it.
        command.env("130R_SKIP_SPLASH", "1");
        command
    }

    fn spawn(extra_env: &[(&str, &str)]) -> Self {
        let mut command = Self::command();
        for (key, value) in extra_env {
            command.env(key, value);
        }
        Self::spawn_command(command)
    }

    fn spawn_args(args: &[&str], extra_env: &[(&str, &str)]) -> Self {
        let mut command = Self::command();
        for arg in args {
            command.arg(arg);
        }
        for (key, value) in extra_env {
            command.env(key, value);
        }
        Self::spawn_command(command)
    }

    /// Spawns 130r with `130R_CONFIG_DIR` pointing at `dir`.
    fn spawn_in(dir: &Path) -> Self {
        Self::spawn(&[(
            "130R_CONFIG_DIR",
            dir.to_str().expect("utf-8 temp config dir"),
        )])
    }

    fn spawn_command(command: CommandBuilder) -> Self {
        Self::spawn_sized_command(command, ROWS, COLS)
    }

    /// Spawns with an explicit terminal size (for narrow/wide layout tests).
    fn spawn_sized(extra_env: &[(&str, &str)], rows: u16, cols: u16) -> Self {
        let mut command = Self::command();
        for (key, value) in extra_env {
            command.env(key, value);
        }
        Self::spawn_sized_command(command, rows, cols)
    }

    fn spawn_sized_command(command: CommandBuilder, rows: u16, cols: u16) -> Self {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("open a pseudo-terminal");

        let child = pair
            .slave
            .spawn_command(command)
            .expect("spawn 130r in the pseudo-terminal");
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().expect("clone pty reader");
        let (sender, output) = mpsc::channel();
        thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        if sender.send(buffer[..read].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let writer = pair.master.take_writer().expect("take pty writer");
        Self {
            parser: Parser::new(
                NonZeroU16::new(rows).expect("non-zero rows"),
                NonZeroU16::new(cols).expect("non-zero cols"),
                0,
            ),
            output,
            raw: Vec::new(),
            writer,
            child,
        }
    }

    fn pump(&mut self, wait: Duration) -> Pumped {
        match self.output.recv_timeout(wait) {
            Ok(chunk) => {
                self.raw.extend_from_slice(&chunk);
                self.parser.process(&chunk);
                Pumped::Data
            }
            Err(RecvTimeoutError::Timeout) => Pumped::Timeout,
            Err(RecvTimeoutError::Disconnected) => Pumped::Closed,
        }
    }

    /// Feeds output into the screen model until every needle is visible.
    fn wait_for_screen(&mut self, needles: &[&str]) {
        let label = format!("{needles:?}");
        self.wait_until(&label, |screen| {
            needles.iter().all(|needle| screen.contains(needle))
        });
    }

    /// Feeds output into the screen model until `predicate` holds.
    fn wait_until(&mut self, label: &str, predicate: impl Fn(&str) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let screen = self.parser.screen().contents();
            if predicate(&screen) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {label}; screen was:\n{screen}"
            );
            let wait = (deadline - Instant::now()).min(Duration::from_millis(20));
            if let Pumped::Closed = self.pump(wait) {
                let screen = self.parser.screen().contents();
                panic!("130r exited before {label}; screen was:\n{screen}");
            }
        }
    }

    /// Pumps output for `duration` without needing any screen change.
    fn pump_for(&mut self, duration: Duration) {
        let deadline = Instant::now() + duration;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return;
            }
            if let Pumped::Closed = self.pump(remaining.min(Duration::from_millis(20))) {
                return;
            }
        }
    }

    fn raw_text(&self) -> String {
        String::from_utf8_lossy(&self.raw).into_owned()
    }

    /// Current parsed terminal screen contents.
    fn screen(&self) -> String {
        self.parser.screen().contents()
    }

    fn send(&mut self, bytes: &[u8]) {
        self.writer.write_all(bytes).expect("write to the pty");
        self.writer.flush().expect("flush the pty");
    }

    fn wait_for_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().expect("poll the child") {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for 130r to exit"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Feeds everything still buffered in the pty into the screen model.
    fn drain_output(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return;
            }
            if let Pumped::Closed = self.pump(remaining.min(Duration::from_millis(50))) {
                return;
            }
        }
    }

    fn assert_terminal_restored(&self) {
        let screen = self.parser.screen();
        assert!(
            !screen.alternate_screen(),
            "the alternate screen was not left"
        );
        assert!(
            !screen.hide_cursor(),
            "the cursor is still hidden; screen was:\n{}",
            screen.contents()
        );
    }
}

#[test]
fn title_screen_shows_and_q_quits_with_the_terminal_restored() {
    let dir = TempDir::new("title-quit");
    let mut session = TerminalSession::spawn_in(dir.path());

    session.wait_for_screen(TITLE);
    assert!(
        session.parser.screen().alternate_screen(),
        "the title screen should be drawn on the alternate screen"
    );
    assert!(
        session.parser.screen().hide_cursor(),
        "the title screen should hide the cursor"
    );

    session.send(b"Yash\r");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");

    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn quitting_puts_the_terminal_back_into_cooked_mode() {
    // Run the binary under a shell that prints the pty's termios flags after
    // 130r exits, so raw-mode leftovers show up in the parsed screen.
    let dir = TempDir::new("cooked");
    let mut command = CommandBuilder::new("sh");
    command.arg("-c");
    command.arg(r#""$1"; status=$?; stty -a; exit $status"#);
    command.arg("sh");
    command.arg(env!("CARGO_BIN_EXE_130r"));
    command.env("130R_CONFIG_DIR", dir.path());
    command.env("130R_NO_AUDIO", "1");
    command.env("130R_NO_GAMEPAD", "1");
    let mut session = TerminalSession::spawn_command(command);

    session.wait_for_screen(TITLE);
    session.send(b"Yash\r");
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");

    session.drain_output();
    session.assert_terminal_restored();
    let screen = session.parser.screen().contents();
    let tokens: Vec<&str> = screen.split_whitespace().collect();
    assert!(
        tokens.contains(&"icanon") && tokens.contains(&"echo"),
        "stty output missing from screen: {tokens:?}"
    );
    assert!(
        !tokens.contains(&"-icanon") && !tokens.contains(&"-echo"),
        "terminal left in raw mode: {tokens:?}"
    );
}

#[test]
fn ctrl_c_quits_and_restores_the_terminal() {
    let dir = TempDir::new("ctrl-c");
    let mut session = TerminalSession::spawn_in(dir.path());

    session.wait_for_screen(TITLE);
    session.send(&[0x03]);

    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");

    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn a_panic_inside_the_terminal_ui_restores_the_terminal() {
    let dir = TempDir::new("panic");
    let config_dir = dir.path().to_str().expect("utf-8 temp config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_PANIC_AFTER_TITLE", "1"),
        ("130R_CONFIG_DIR", config_dir),
    ]);

    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 101, "exit status: {status:?}");

    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn first_run_refuses_invalid_names_saves_the_profile_and_shows_the_name() {
    let dir = TempDir::new("first-run");
    let mut session = TerminalSession::spawn_in(dir.path());
    session.wait_for_screen(TITLE);

    // An empty name is refused.
    session.send(b"\r");
    session.wait_for_screen(&[NAME_ERROR]);

    // A 17-character name is refused and stays in the prompt.
    session.send(b"abcdefghijklmnopq\r");
    session.wait_for_screen(&["> abcdefghijklmnopq", NAME_ERROR]);
    assert!(
        !profile_path(dir.path()).exists(),
        "an invalid name must not create a Player profile"
    );

    // Clear the refused input and enter a valid name.
    let mut clear = vec![0x7f; 17];
    clear.extend_from_slice(b"Yash\r");
    session.send(&clear);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit", "Settings"]);

    let saved = Profile::load_from_dir(dir.path())
        .expect("load the saved Player profile")
        .expect("the profile file exists");
    assert_eq!(saved.name, "Yash");

    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn relaunch_loads_the_saved_name_and_rename_in_settings_persists() {
    let dir = TempDir::new("rename");
    seed_profile(dir.path(), "Yash");

    let mut session = TerminalSession::spawn_in(dir.path());
    session.wait_for_screen(&["Player profile: Yash", "Settings"]);
    assert!(
        !session
            .parser
            .screen()
            .contents()
            .contains("Enter your name"),
        "relaunch must skip the name prompt"
    );
    open_settings(&mut session);

    // Rename is the first Settings row.
    session.send(b"\r");
    session.wait_for_screen(&[
        "Current name: Yash",
        "New name (1-16 printable characters):",
    ]);

    // An invalid new name is refused.
    session.send(b"\r");
    session.wait_for_screen(&[NAME_ERROR]);
    session.send(b"  \r");
    session.wait_for_screen(&[NAME_ERROR, ">   "]);

    session.send(b"\x7f\x7fNewName\r");
    session.wait_for_screen(&["Name changed to NewName.", "Player profile: NewName"]);

    session.send(ESC);
    session.wait_for_screen(&["Player profile: NewName", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();

    let saved = Profile::load_from_dir(dir.path())
        .expect("load the saved Player profile")
        .expect("the profile file exists");
    assert_eq!(saved.name, "NewName");

    // A second launch starts on the main menu with the new name.
    let mut second = TerminalSession::spawn_in(dir.path());
    second.wait_for_screen(&["Player profile: NewName", "Press q to quit"]);
    assert!(
        !second
            .parser
            .screen()
            .contents()
            .contains("Enter your name")
    );
    second.send(b"q");
    assert_eq!(second.wait_for_exit().exit_code(), 0);
}

#[test]
fn settings_rebinds_keys_persists_them_and_refuses_conflicts() {
    let dir = TempDir::new("rebind");
    seed_profile(dir.path(), "Yash");

    let mut session = TerminalSession::spawn_in(dir.path());
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    open_settings(&mut session);

    // Second row: Key bindings.
    session.send(DOWN);
    session.send(b"\r");
    let first_page = format!("Actions 1-18 of {}", Action::ALL.len());
    session.wait_for_screen(&[
        "130R - Settings - Key bindings",
        "Column: Beginner",
        "Throttle",
        "Beginner",
        "Advanced",
        "Arrow layout",
        &first_page,
    ]);

    // Throttle is the first row: move to the Advanced column and bind it to K.
    session.send(RIGHT);
    session.wait_for_screen(&["Column: Advanced"]);
    session.send(b"\r");
    session.wait_for_screen(&["Press a new key for Throttle (Advanced). Esc cancels."]);
    session.send(b"k");
    session.wait_for_screen(&["Throttle is now K in Advanced."]);
    session.wait_until("Throttle row shows [K] in Advanced", |screen| {
        screen
            .lines()
            .any(|line| line.contains("Throttle") && line.contains("[K]") && line.contains("Up"))
    });
    let saved = Profile::load_from_dir(dir.path()).unwrap().unwrap();
    assert_eq!(
        saved
            .settings
            .bindings
            .get(Layout::Advanced, Action::Throttle),
        Some(Key::Char('K'))
    );

    // Brake already uses S; binding it to K is refused and S stays in place.
    session.send(DOWN);
    session.send(b"\r");
    session.wait_for_screen(&["Press a new key for Brake (Advanced). Esc cancels."]);
    session.send(b"k");
    session.wait_for_screen(&["K is already bound to Throttle in Advanced. Binding not changed."]);
    session.wait_until("Brake row keeps S", |screen| {
        screen
            .lines()
            .any(|line| line.contains("Brake") && !line.contains("bias") && line.contains("[S]"))
    });
    let saved = Profile::load_from_dir(dir.path()).unwrap().unwrap();
    assert_eq!(
        saved.settings.bindings.get(Layout::Advanced, Action::Brake),
        Some(Key::Char('S'))
    );
    assert_eq!(
        saved
            .settings
            .bindings
            .get(Layout::Advanced, Action::Throttle),
        Some(Key::Char('K'))
    );

    // Up moves back to Throttle, Left selects Beginner; bind Throttle to I there.
    session.send(UP);
    session.send(LEFT);
    session.wait_for_screen(&["Column: Beginner"]);
    session.send(b"\r");
    session.wait_for_screen(&["Press a new key for Throttle (Beginner). Esc cancels."]);
    session.send(b"i");
    session.wait_for_screen(&["Throttle is now I in Beginner."]);
    session.wait_until(
        "Throttle row shows [I] in Beginner and K in Advanced",
        |screen| {
            screen.lines().any(|line| {
                line.contains("Throttle") && line.contains("[I]") && line.contains(" K ")
            })
        },
    );
    let saved = Profile::load_from_dir(dir.path()).unwrap().unwrap();
    assert_eq!(
        saved
            .settings
            .bindings
            .get(Layout::Beginner, Action::Throttle),
        Some(Key::Char('I'))
    );
    assert_eq!(
        saved
            .settings
            .bindings
            .get(Layout::Advanced, Action::Throttle),
        Some(Key::Char('K'))
    );

    // Scroll to the last action to show the list reaches every canonical action.
    for _ in 0..(Action::ALL.len() - 1) {
        session.send(DOWN);
    }
    let last_page = format!(
        "Actions {}-{} of {}",
        Action::ALL.len() - 17,
        Action::ALL.len(),
        Action::ALL.len()
    );
    session.wait_for_screen(&[&last_page, "Camera cycle", "Pause", "Arrow layout"]);

    session.send(ESC);
    session.wait_for_screen(&["Camera: Chase camera"]);
    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();

    // Relaunch: the rebound keys are loaded from the Player profile.
    let mut second = TerminalSession::spawn_in(dir.path());
    second.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    open_settings(&mut second);
    second.send(DOWN);
    second.send(b"\r");
    second.wait_for_screen(&["130R - Settings - Key bindings", "Throttle"]);
    second.wait_until(
        "loaded Throttle row shows [I] in Beginner and K in Advanced",
        |screen| {
            screen.lines().any(|line| {
                line.contains("Throttle") && line.contains("[I]") && line.contains(" K ")
            })
        },
    );
    second.send(ESC);
    second.wait_for_screen(&["Camera: Chase camera"]);
    second.send(ESC);
    second.wait_for_screen(&["Press q to quit"]);
    second.send(b"q");
    assert_eq!(second.wait_for_exit().exit_code(), 0);
}

#[test]
fn settings_camera_display_and_resolution_cycle_and_persist() {
    let dir = TempDir::new("display-settings");
    seed_profile(dir.path(), "Yash");

    let mut session = TerminalSession::spawn_in(dir.path());
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    open_settings(&mut session);

    // Rows: Rename, Key bindings, Driving keys, Steering, Camera, Display,
    // Resolution, Sound, Volume, Back.
    for _ in 0..4 {
        session.send(DOWN);
    }
    session.send(b"\r");
    session.wait_for_screen(&["Camera: T-cam", "Camera set to T-cam."]);
    session.send(b"\r");
    session.wait_for_screen(&["Camera: Cockpit camera", "Camera set to Cockpit camera."]);
    session.send(b"\r");
    session.wait_for_screen(&["Camera: Chase camera", "Camera set to Chase camera."]);
    session.send(b"\r");
    session.wait_for_screen(&["Camera: T-cam"]);

    session.send(DOWN);
    session.send(b"\r");
    session.wait_for_screen(&["Display: 3D view", "Display set to 3D view."]);
    session.send(DOWN);
    session.send(b"\r");
    session.wait_for_screen(&["Resolution: 1280×720", "Resolution set to 1280×720."]);

    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();

    let saved = Profile::load_from_dir(dir.path())
        .expect("load the saved Player profile")
        .expect("the profile file exists");
    assert_eq!(saved.settings.camera, Camera::Tcam);
    assert_eq!(saved.settings.display_override, DisplayOverride::ThreeD);
    assert_eq!(saved.settings.resolution_tier, ResolutionTier::R720);

    // Relaunch shows the saved choices in Settings.
    let mut second = TerminalSession::spawn_in(dir.path());
    second.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    open_settings(&mut second);
    second.wait_for_screen(&["Camera: T-cam", "Display: 3D view", "Resolution: 1280×720"]);
    second.send(ESC);
    second.wait_for_screen(&["Press q to quit"]);
    second.send(b"q");
    assert_eq!(second.wait_for_exit().exit_code(), 0);
}

#[test]
fn a_newer_schema_profile_refuses_to_start_and_is_left_untouched() {
    let dir = TempDir::new("newer-schema");
    let path = profile_path(dir.path());
    let future = "{\n  \"schema_version\": 99,\n  \"name\": \"Future\",\n  \"settings\": {}\n}\n";
    fs::write(&path, future).unwrap();

    let mut session = TerminalSession::spawn_in(dir.path());
    let status = session.wait_for_exit();
    assert!(!status.success(), "exit status: {status:?}");
    session.drain_output();
    assert!(!session.parser.screen().alternate_screen());
    assert_eq!(fs::read_to_string(&path).unwrap(), future);
}

#[test]
fn drive_shows_the_car_feel_hud_and_esc_quits_with_the_terminal_restored() {
    let mut session = TerminalSession::spawn_args(&["drive", "--preset", "beginner"], &[]);

    session.wait_for_screen(&[
        "130R car-feel prototype",
        "steering profile X",
        "Speed",
        "Lap 1",
        "Flags:",
    ]);
    assert!(
        session.parser.screen().alternate_screen(),
        "the drive view should use the alternate screen"
    );
    assert!(
        session.parser.screen().hide_cursor(),
        "the drive view should hide the cursor"
    );

    session.send(&[0x1b]); // Esc quits the prototype view
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");

    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn drive_records_a_log_that_replays_headlessly() {
    let path = std::env::temp_dir().join(format!("130r-pty-log-{}.bin", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let path_text = path.to_str().expect("temp path is valid UTF-8");
    let mut session = TerminalSession::spawn_args(
        &[
            "drive", "--preset", "advanced", "--steer", "y", "--log", path_text,
        ],
        &[],
    );

    session.wait_for_screen(&["130R car-feel prototype", "steering profile Y", "Flags:"]);
    session.send(b"w"); // throttle press; release is inferred by timeout
    // Wait for the session clock to pass 0.1 s, which proves ticks have run.
    session.wait_for_screen(&["Current 0.1"]);
    session.send(b"e"); // upshift pulse
    session.send(&[0x03]); // Ctrl-C quits and saves the log

    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
    assert!(path.exists(), "drive --log should write the input log");
    let saved = engine::InputLog::load(&path).expect("load the recorded log");
    assert!(
        saved.actions.iter().any(|action| action.throttle()),
        "the held throttle key should be recorded in the log"
    );

    let replay = Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(["replay", path_text])
        .output()
        .expect("run 130r replay");
    let _ = std::fs::remove_file(&path);
    assert!(
        replay.status.success(),
        "replay failed: {}",
        String::from_utf8_lossy(&replay.stderr)
    );
    let stdout = String::from_utf8(replay.stdout).expect("utf-8 replay output");
    let ticks: u64 = stdout
        .lines()
        .find_map(|line| line.strip_prefix("ticks: "))
        .and_then(|value| value.parse().ok())
        .expect("replay prints a tick count");
    assert!(ticks > 0, "recorded log should contain ticks");
    assert!(stdout.contains("history_hash: 0x"), "stdout: {stdout}");
}

fn hud_token(screen: &str, label: &str) -> Option<String> {
    screen
        .lines()
        .find(|line| line.contains(label))
        .and_then(|line| {
            let start = line.find(label)? + label.len();
            line[start..].split_whitespace().next().map(str::to_string)
        })
}

fn hud_speed_kmh(screen: &str) -> Option<f64> {
    hud_token(screen, "SPEED").and_then(|value| value.parse().ok())
}

fn hud_gear(screen: &str) -> Option<String> {
    hud_token(screen, "GEAR")
}

fn hud_current_lap(screen: &str) -> Option<String> {
    hud_token(screen, "CURRENT")
}

fn contains_heading_arrow(screen: &str) -> bool {
    screen.chars().any(|ch| "→↗↑↖←↙↓↘".contains(ch))
}

fn enter_circuit_picker(session: &mut TerminalSession) {
    session.wait_for_screen(&["Player profile: Yash", "Time Trial", "Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select circuit",
        "Monza",
        "Buddh",
        "COTA",
        "Suzuka",
        "Monaco",
        "Esc back",
    ]);
}

/// The Textmode map rows of a session screen: below the five HUD rows and
/// above the bottom hint row (whose `[/]` key label contains a slash).
fn map_text(screen: &str) -> String {
    let lines: Vec<&str> = screen.lines().collect();
    let end = lines.len().saturating_sub(1);
    lines
        .iter()
        .take(end)
        .skip(5)
        .copied()
        .collect::<Vec<_>>()
        .join("\n")
}

/// Steps through the weather picker (Dry is highlighted by default) and the
/// dry Compound picker (Medium is highlighted by default) to start a session.
fn step_through_weather_and_compound(
    session: &mut TerminalSession,
    circuit_line: &str,
    scheme_label: &str,
) {
    let scheme_line = format!("Scheme: {scheme_label}");
    session.wait_for_screen(&[
        "Select weather",
        circuit_line,
        &scheme_line,
        "Dry",
        "Light rain",
        "Heavy rain",
        "Enter next",
    ]);
    session.wait_until("Dry highlighted by default", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Dry"))
    });
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select starting Compound",
        circuit_line,
        &scheme_line,
        "Weather: Dry",
        "Soft",
        "Medium",
        "Hard",
        "Enter start",
    ]);
    session.wait_until("Medium highlighted by default", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Medium"))
    });
    session.send(b"\r");
}

fn enter_circuit_session(session: &mut TerminalSession, circuit_label: &str) {
    enter_circuit_picker(session);
    let steps = match circuit_label {
        "Monza" => 0,
        "Buddh" => 1,
        "COTA" => 2,
        "Suzuka" => 3,
        "Monaco" => 4,
        other => panic!("unknown circuit {other}"),
    };
    for _ in 0..steps {
        session.send(DOWN);
    }
    if steps > 0 {
        let marked = format!("> {circuit_label}");
        session.wait_until("circuit highlighted", |screen| {
            screen
                .lines()
                .any(|line| row_text(line).starts_with(&marked))
        });
    }
    session.send(b"\r");
    let circuit_line = format!("Circuit: {circuit_label}");
    session.wait_for_screen(&[
        "Select scheme",
        &circuit_line,
        "Beginner",
        "Advanced",
        "Enter next",
    ]);
    // Beginner is highlighted by default; Down moves to Advanced.
    session.wait_until("Beginner highlighted by default", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Beginner"))
    });
    session.send(DOWN);
    session.wait_for_screen(&["> Advanced"]);
    session.send(b"\r");
    step_through_weather_and_compound(session, &circuit_line, "Advanced");
    let title = format!("130R | {circuit_label} | Time Trial | Advanced");
    session.wait_for_screen(&[
        title.as_str(),
        "SPEED",
        "GEAR",
        "LAP 1",
        "CURRENT 0:",
        "LAST -:--.---",
        "BEST -:--.---",
        "S1 --.---",
        "S2 --.---",
        "S3 --.---",
        "DELTA --.---",
        "Esc pause",
        "R reset to track",
    ]);
}

fn enter_monza_session(session: &mut TerminalSession) {
    enter_circuit_session(session, "Monza");
}

/// Starts a Beginner Time Trial at Monza in Textmode (Beginner is the default
/// highlighted scheme).
fn enter_monza_beginner_session(session: &mut TerminalSession) {
    enter_circuit_picker(session);
    session.send(b"\r");
    let circuit_line = "Circuit: Monza";
    session.wait_for_screen(&[
        "Select scheme",
        circuit_line,
        "Beginner",
        "Advanced",
        "Enter next",
    ]);
    session.wait_until("Beginner highlighted by default", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Beginner"))
    });
    session.send(b"\r");
    step_through_weather_and_compound(session, circuit_line, "Beginner");
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Beginner",
        "SPEED",
        "GEAR",
        "LAP 1",
        "CURRENT 0:",
        "C camera",
    ]);
}

#[test]
fn menu_time_trial_drives_monza_in_textmode_with_pause_and_quit_confirmation() {
    let dir = TempDir::new("monza-drive");
    seed_profile(dir.path(), "Yash");
    let mut session = TerminalSession::spawn_in(dir.path());
    enter_monza_session(&mut session);

    let screen = session.parser.screen().contents();
    assert!(
        session.parser.screen().alternate_screen(),
        "the session should use the alternate screen"
    );
    assert!(
        session.parser.screen().hide_cursor(),
        "the session should hide the cursor"
    );
    assert!(
        screen.contains('█') && screen.contains('▓'),
        "the Textmode map should draw the track and gate lines; screen:\n{screen}"
    );
    assert!(
        contains_heading_arrow(&screen),
        "the Textmode map should show the car heading arrow; screen:\n{screen}"
    );
    assert_eq!(hud_speed_kmh(&screen), Some(0.0));
    assert_eq!(hud_gear(&screen).as_deref(), Some("1"));

    // Hold throttle via repeated presses (the PTY has no key-release events).
    session.send(&[b'w'; 12]);
    session.wait_until("speed above zero", |screen| {
        hud_speed_kmh(screen).is_some_and(|speed| speed > 0.0)
    });

    // Upshift to second gear with the Advanced gear-up key.
    session.send(b"e");
    session.wait_until("gear 2", |screen| hud_gear(screen).as_deref() == Some("2"));

    // Reset to track: the HUD counts the reset and shows the hint.
    session.send(b"r");
    session.wait_for_screen(&["RESETS 1"]);

    // Esc pauses and freezes the session clock.
    session.send(b"\x1b");
    session.wait_for_screen(&[
        "PAUSED",
        "Session clock frozen.",
        "Esc  Resume",
        "Q    Quit session",
    ]);
    let frozen = hud_current_lap(&session.parser.screen().contents()).expect("current lap on HUD");
    session.pump_for(Duration::from_millis(350));
    let still = hud_current_lap(&session.parser.screen().contents()).expect("current lap on HUD");
    assert_eq!(
        still, frozen,
        "the session clock must not advance while paused"
    );
    assert!(session.parser.screen().contents().contains("PAUSED"));

    // Q asks for confirmation; N cancels back to the pause overlay.
    session.send(b"q");
    session.wait_for_screen(&[
        "Quit session?",
        "Your lap times will be lost.",
        "Y    Quit to main menu",
        "N    Keep driving",
    ]);
    session.send(b"n");
    session.wait_until("back to paused", |screen| {
        screen.contains("PAUSED") && !screen.contains("Quit session?")
    });

    // Q then Y quits the session back to the main menu.
    session.send(b"q");
    session.wait_for_screen(&["Quit session?"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    assert!(
        session.parser.screen().alternate_screen(),
        "the main menu stays in the alternate screen"
    );
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn scheme_picker_applies_beginner_with_racing_line_and_advanced_hides_it() {
    let dir = TempDir::new("scheme-beginner");
    seed_profile(dir.path(), "Yash");
    let path = std::env::temp_dir().join(format!("130r-beginner-pty-{}.bin", std::process::id()));
    let _ = fs::remove_file(&path);
    let path_text = path.to_str().expect("temp path is UTF-8").to_string();
    let config_dir = dir.path().to_str().expect("utf-8 temp config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config_dir),
        ("130R_SESSION_LOG", &path_text),
    ]);
    enter_circuit_picker(&mut session);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Time Trial - Select scheme",
        "Circuit: Monza",
        "Beginner",
        "Advanced",
        "Enter next",
    ]);
    // Beginner is highlighted by default; Advanced is one key away (Down),
    // and Up returns to Beginner.
    session.wait_until("Beginner highlighted by default", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Beginner"))
    });
    session.send(DOWN);
    session.wait_until("Advanced highlighted", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Advanced"))
    });
    session.send(UP);
    session.wait_until("Beginner highlighted again", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Beginner"))
    });
    session.send(b"\r");
    step_through_weather_and_compound(&mut session, "Circuit: Monza", "Beginner");

    // Beginner session: title, racing line on the Textmode map and the HUD
    // flag, and only the WASD plus Boost key hints.
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Beginner",
        "SPEED",
        "RACING LINE ON",
        "W throttle",
        "Space Boost",
    ]);
    let screen = session.parser.screen().contents();
    assert!(
        screen.contains('•'),
        "Beginner Textmode map should draw the racing line; screen:\n{screen}"
    );
    for absent in [
        "reset to track",
        "half pedals",
        "shift",
        "aero",
        "overtake",
        "brake bias",
        "MFD",
    ] {
        assert!(
            !screen.contains(absent),
            "Beginner hints should not mention {absent}; screen:\n{screen}"
        );
    }

    // The reduced key set drives: W accelerates and the automatic gearbox shifts.
    session.send(&[b'w'; 12]);
    session.wait_until("Beginner speed above zero", |screen| {
        hud_speed_kmh(screen).is_some_and(|speed| speed > 0.0)
    });
    // Advanced-only keys do nothing harmful in Beginner, and Esc still pauses.
    session.send(b"e");
    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);

    // The saved session log records the chosen Beginner scheme.
    assert!(
        path.exists(),
        "the Beginner session should save its input log"
    );
    let saved = engine::InputLog::load(&path).expect("load the Beginner session log");
    assert_eq!(saved.preset, engine::Preset::Beginner);
    assert!(saved.tick_count() > 0);
    let _ = fs::remove_file(&path);

    // A second session in Advanced hides the racing line and lists the full controls.
    enter_monza_session(&mut session);
    session.wait_for_screen(&["130R | Monza | Time Trial | Advanced", "SPEED"]);
    let screen = session.parser.screen().contents();
    assert!(
        !screen.contains('•') && !screen.contains("RACING LINE ON"),
        "Advanced must hide the racing line; screen:\n{screen}"
    );
    assert!(
        screen.contains('█') && screen.contains("R reset to track"),
        "Advanced keeps its full controls and map; screen:\n{screen}"
    );

    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn ctrl_c_during_a_monza_session_restores_the_terminal() {
    let dir = TempDir::new("monza-ctrl-c");
    seed_profile(dir.path(), "Yash");
    let mut session = TerminalSession::spawn_in(dir.path());
    enter_monza_session(&mut session);

    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn textmode_uses_24_bit_colour_and_a_256_colour_fallback() {
    let dir = TempDir::new("monza-colour");
    seed_profile(dir.path(), "Yash");
    let config_dir = dir.path().to_str().expect("utf-8 temp config dir");

    // 24-bit colour when COLORTERM says truecolor.
    let mut truecolor =
        TerminalSession::spawn(&[("130R_CONFIG_DIR", config_dir), ("COLORTERM", "truecolor")]);
    enter_monza_session(&mut truecolor);
    let raw = truecolor.raw_text();
    assert!(
        raw.contains("\x1b[38;2;"),
        "24-bit colour escapes missing from Textmode output"
    );
    let screen = truecolor.parser.screen().contents();
    assert!(screen.contains('█') && contains_heading_arrow(&screen));
    truecolor.send(&[0x03]);
    assert_eq!(truecolor.wait_for_exit().exit_code(), 0);
    truecolor.drain_output();
    truecolor.assert_terminal_restored();

    // 256-colour fallback when COLORTERM is not truecolor.
    let mut fallback =
        TerminalSession::spawn(&[("130R_CONFIG_DIR", config_dir), ("COLORTERM", "")]);
    enter_monza_session(&mut fallback);
    let raw = fallback.raw_text();
    assert!(
        raw.contains("\x1b[38;5;"),
        "256-colour escapes missing from fallback Textmode output"
    );
    assert!(
        !raw.contains("\x1b[38;2;"),
        "256-colour fallback must not emit 24-bit escapes"
    );
    let screen = fallback.parser.screen().contents();
    assert!(
        screen.contains("SPEED")
            && screen.contains("S1")
            && screen.contains("DELTA")
            && screen.contains('█')
            && contains_heading_arrow(&screen),
        "256-colour Textmode should stay readable; screen:\n{screen}"
    );
    fallback.send(&[0x03]);
    assert_eq!(fallback.wait_for_exit().exit_code(), 0);
    fallback.drain_output();
    fallback.assert_terminal_restored();
}

#[test]
fn a_menu_session_records_a_log_that_replays_headlessly_on_monza() {
    let dir = TempDir::new("monza-log");
    seed_profile(dir.path(), "Yash");
    let path = std::env::temp_dir().join(format!("130r-monza-pty-{}.bin", std::process::id()));
    let _ = fs::remove_file(&path);
    let path_text = path.to_str().expect("temp path is UTF-8").to_string();
    let config_dir = dir.path().to_str().expect("utf-8 temp config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config_dir),
        ("130R_SESSION_LOG", &path_text),
    ]);
    enter_monza_session(&mut session);

    session.send(&[b'w'; 12]);
    session.wait_until("speed above zero", |screen| {
        hud_speed_kmh(screen).is_some_and(|speed| speed > 0.0)
    });
    session.send(b"e");
    session.wait_until("gear 2", |screen| hud_gear(screen).as_deref() == Some("2"));
    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_output();
    session.assert_terminal_restored();

    assert!(path.exists(), "the session should save its input log");
    let saved = engine::InputLog::load(&path).expect("load the session log");
    assert_eq!(saved.track, engine::TrackId::Monza);
    assert_eq!(saved.preset, engine::Preset::Advanced);
    assert_eq!(saved.substeps, engine::DEFAULT_SUBSTEPS);
    assert!(saved.tick_count() > 0);
    assert!(
        saved.actions.iter().any(|action| action.throttle()),
        "the throttle key should be logged as a canonical action"
    );
    assert!(
        saved.actions.iter().any(|action| action.shift_up()),
        "the gear-up key should be logged as a canonical action"
    );

    let first = Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(["replay", &path_text])
        .output()
        .expect("run 130r replay on the Monza log");
    let second = Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(["replay", &path_text])
        .output()
        .expect("run 130r replay again");
    let _ = fs::remove_file(&path);
    assert!(
        first.status.success(),
        "replay failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        first.stdout, second.stdout,
        "Monza replay must be deterministic"
    );
    let stdout = String::from_utf8(first.stdout).expect("utf-8 replay output");
    assert!(stdout.contains("track: monza"), "stdout: {stdout}");
    assert!(
        stdout.contains(&format!("ticks: {}", saved.tick_count())),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("history_hash: 0x"), "stdout: {stdout}");
}

#[test]
fn circuit_picker_lists_all_five_circuits_and_esc_goes_back() {
    let dir = TempDir::new("circuit-picker");
    seed_profile(dir.path(), "Yash");
    let mut session = TerminalSession::spawn_in(dir.path());
    session.wait_for_screen(&["Player profile: Yash", "Time Trial", "Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select circuit",
        "> Monza",
        "Buddh",
        "COTA",
        "Suzuka",
        "Monaco",
        "Up/Down move   Enter start   Esc back",
    ]);
    session.send(DOWN);
    session.wait_for_screen(&["> Buddh"]);
    session.send(DOWN);
    session.wait_for_screen(&["> COTA"]);
    session.send(DOWN);
    session.wait_for_screen(&["> Suzuka"]);
    session.send(DOWN);
    session.wait_for_screen(&["> Monaco"]);
    session.send(ESC);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn circuit_picker_starts_buddh_and_its_log_replays_headlessly() {
    let dir = TempDir::new("buddh-log");
    seed_profile(dir.path(), "Yash");
    let path = std::env::temp_dir().join(format!("130r-buddh-pty-{}.bin", std::process::id()));
    let _ = fs::remove_file(&path);
    let path_text = path.to_str().expect("temp path is UTF-8").to_string();
    let config_dir = dir.path().to_str().expect("utf-8 temp config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config_dir),
        ("130R_SESSION_LOG", &path_text),
    ]);
    enter_circuit_picker(&mut session);
    session.send(b"\x1b[B");
    session.wait_until("Buddh highlighted", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Buddh"))
    });
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select scheme",
        "Circuit: Buddh",
        "Beginner",
        "Advanced",
        "Enter next",
    ]);
    session.send(DOWN);
    session.wait_for_screen(&["> Advanced"]);
    session.send(b"\r");
    step_through_weather_and_compound(&mut session, "Circuit: Buddh", "Advanced");
    session.wait_for_screen(&[
        "130R | Buddh | Time Trial | Advanced",
        "SPEED",
        "GEAR",
        "LAP 1",
        "S1 --.---",
        "Esc pause",
    ]);
    let screen = session.parser.screen().contents();
    assert!(
        screen.contains('█') && contains_heading_arrow(&screen),
        "Buddh Textmode map should draw; screen:\n{screen}"
    );
    session.send(&[b'w'; 12]);
    session.wait_until("speed above zero on Buddh", |screen| {
        hud_speed_kmh(screen).is_some_and(|speed| speed > 0.0)
    });
    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_output();
    session.assert_terminal_restored();

    assert!(path.exists(), "the Buddh session should save its input log");
    let saved = engine::InputLog::load(&path).expect("load the Buddh session log");
    assert_eq!(saved.track, engine::TrackId::Buddh);
    assert!(saved.tick_count() > 0);
    let first = Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(["replay", &path_text])
        .output()
        .expect("run 130r replay on the Buddh log");
    let second = Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(["replay", &path_text])
        .output()
        .expect("run 130r replay again");
    let _ = fs::remove_file(&path);
    assert!(
        first.status.success(),
        "replay failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        first.stdout, second.stdout,
        "Buddh replay must be deterministic"
    );
    let stdout = String::from_utf8(first.stdout).expect("utf-8 replay output");
    assert!(stdout.contains("track: buddh"), "stdout: {stdout}");
    assert!(
        stdout.contains(&format!("ticks: {}", saved.tick_count())),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("history_hash: 0x"), "stdout: {stdout}");
}

#[test]
fn menu_time_trial_lists_cota_and_records_a_replayable_cota_log() {
    let dir = TempDir::new("cota-log");
    seed_profile(dir.path(), "Yash");
    let path = std::env::temp_dir().join(format!("130r-cota-pty-{}.bin", std::process::id()));
    let _ = fs::remove_file(&path);
    let path_text = path.to_str().expect("temp path is UTF-8").to_string();
    let config_dir = dir.path().to_str().expect("utf-8 temp config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config_dir),
        ("130R_SESSION_LOG", &path_text),
    ]);
    session.wait_for_screen(&["Player profile: Yash", "Time Trial", "Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select circuit", "Monza", "Buddh", "COTA", "Esc back"]);

    // Esc backs out of the circuit picker to the main menu.
    session.send(ESC);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);

    // Down twice selects COTA and Enter starts its Time Trial session.
    session.send(b"\r");
    session.wait_for_screen(&["Select circuit", "Monza", "Buddh", "COTA", "Esc back"]);
    session.send(DOWN);
    session.wait_for_screen(&["> Buddh"]);
    session.send(DOWN);
    session.wait_for_screen(&["> COTA"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select scheme",
        "Circuit: COTA",
        "Beginner",
        "Advanced",
        "Enter next",
    ]);
    session.send(DOWN);
    session.wait_for_screen(&["> Advanced"]);
    session.send(b"\r");
    step_through_weather_and_compound(&mut session, "Circuit: COTA", "Advanced");
    session.wait_for_screen(&[
        "130R | COTA | Time Trial | Advanced",
        "SPEED",
        "GEAR",
        "LAP 1",
        "CURRENT 0:",
        "Esc pause",
    ]);
    let screen = session.parser.screen().contents();
    assert!(
        screen.contains('█') && screen.contains('▓') && contains_heading_arrow(&screen),
        "the Textmode map should draw the COTA track, gate lines and car; screen:\n{screen}"
    );

    session.send(&[b'w'; 12]);
    session.wait_until("COTA speed above zero", |screen| {
        hud_speed_kmh(screen).is_some_and(|speed| speed > 0.0)
    });
    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_output();
    session.assert_terminal_restored();

    assert!(path.exists(), "the COTA session should save its input log");
    let saved = engine::InputLog::load(&path).expect("load the COTA session log");
    assert_eq!(saved.track, engine::TrackId::Cota);
    assert!(saved.tick_count() > 0);
    assert!(
        saved.actions.iter().any(|action| action.throttle()),
        "the throttle key should be logged as a canonical action"
    );

    let first = Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(["replay", &path_text])
        .output()
        .expect("run 130r replay on the COTA log");
    let second = Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(["replay", &path_text])
        .output()
        .expect("run 130r replay again");
    let _ = fs::remove_file(&path);
    assert!(
        first.status.success(),
        "COTA replay failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        first.stdout, second.stdout,
        "COTA replay must be deterministic"
    );
    let stdout = String::from_utf8(first.stdout).expect("utf-8 replay output");
    assert!(stdout.contains("track: cota"), "stdout: {stdout}");
    assert!(
        stdout.contains(&format!("ticks: {}", saved.tick_count())),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("history_hash: 0x"), "stdout: {stdout}");
}

#[test]
fn menu_time_trial_drives_suzuka_in_textmode_and_records_a_replayable_log() {
    let dir = TempDir::new("suzuka-drive");
    seed_profile(dir.path(), "Yash");
    let log_path = std::env::temp_dir().join(format!("130r-suzuka-pty-{}.bin", std::process::id()));
    let _ = fs::remove_file(&log_path);
    let log_text = log_path.to_str().expect("temp path is UTF-8").to_string();
    let config_dir = dir.path().to_str().expect("utf-8 temp config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config_dir),
        ("130R_SESSION_LOG", &log_text),
    ]);
    enter_circuit_session(&mut session, "Suzuka");

    let screen = session.parser.screen().contents();
    assert!(
        screen.contains("130R | Suzuka | Time Trial | Advanced"),
        "screen:\n{screen}"
    );
    assert!(
        screen.contains('█') && screen.contains('╬'),
        "the Textmode map should draw the Suzuka circuit and its overpass marker; screen:\n{screen}"
    );
    assert!(
        contains_heading_arrow(&screen),
        "the Textmode map should show the car heading arrow; screen:\n{screen}"
    );
    assert_eq!(hud_speed_kmh(&screen), Some(0.0));
    assert_eq!(hud_gear(&screen).as_deref(), Some("1"));

    session.send(&[b'w'; 12]);
    session.wait_until("speed above zero on Suzuka", |screen| {
        hud_speed_kmh(screen).is_some_and(|speed| speed > 0.0)
    });
    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_output();
    session.assert_terminal_restored();

    assert!(
        log_path.exists(),
        "the Suzuka session should save its input log"
    );
    let saved = engine::InputLog::load(&log_path).expect("load the Suzuka session log");
    assert_eq!(saved.track, engine::TrackId::Suzuka);
    assert!(saved.tick_count() > 0);
    assert!(
        saved.actions.iter().any(|action| action.throttle()),
        "the throttle key should be logged as a canonical action"
    );
    let replay = Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(["replay", &log_text])
        .output()
        .expect("run 130r replay on the Suzuka log");
    let _ = fs::remove_file(&log_path);
    assert!(
        replay.status.success(),
        "Suzuka replay failed: {}",
        String::from_utf8_lossy(&replay.stderr)
    );
    let stdout = String::from_utf8(replay.stdout).expect("utf-8 replay output");
    assert!(stdout.contains("track: suzuka"), "stdout: {stdout}");
    assert!(
        stdout.contains(&format!("ticks: {}", saved.tick_count())),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("history_hash: 0x"), "stdout: {stdout}");
}

/// Token after `label` on the line containing it (for MFD row values).
fn mfd_token(screen: &str, label: &str) -> Option<String> {
    screen
        .lines()
        .find(|line| line.contains(label))
        .and_then(|line| {
            let start = line.find(label)? + label.len();
            line[start..].split_whitespace().next().map(str::to_string)
        })
}

#[test]
fn monza_hud_shows_2026_controls_and_mfd_adjusts_without_pausing() {
    let dir = TempDir::new("monza-controls");
    seed_profile(dir.path(), "Yash");
    let mut session = TerminalSession::spawn_in(dir.path());
    enter_monza_session(&mut session);

    // HUD shows Active Aero, Overtake Mode availability, Boost, battery and
    // brake bias.
    session.wait_for_screen(&[
        "AERO Corner",
        "BOOST off",
        "OVERTAKE --",
        "BATTERY 100%",
        "BIAS 60/40",
        "TYRE Medium 0%",
        "WEATHER Dry",
    ]);

    // Open the MFD and prove the session clock keeps running while it is open.
    let before = hud_current_lap(&session.parser.screen().contents()).expect("current lap");
    session.send(b"o");
    session.wait_for_screen(&[
        "MFD - Brakes",
        "Brake bias (front)",
        "60 / 40 %",
        "Brake migration",
        "0 / 5",
    ]);
    session.wait_until("session clock advances while MFD is open", |screen| {
        hud_current_lap(screen).is_some_and(|now| now != before)
    });
    assert!(!session.parser.screen().contents().contains("PAUSED"));

    // Brakes page: adjust brake bias, select brake migration and raise it.
    session.send(b".");
    session.wait_until("brake bias 61", |screen| {
        mfd_token(screen, "Brake bias (front)").as_deref() == Some("61")
    });
    session.send(b"'");
    session.wait_until("migration row selected", |screen| {
        screen
            .lines()
            .any(|line| line.contains("> Brake migration"))
    });
    for expected in ["1", "2", "3"] {
        session.send(b".");
        let label = format!("brake migration {expected}");
        session.wait_until(&label, |screen| {
            mfd_token(screen, "Brake migration").as_deref() == Some(expected)
        });
    }

    // Differential page: Entry, Mid and Exit lock levels.
    session.send(b"\t");
    session.wait_for_screen(&["MFD - Differential", "Entry", "Mid", "Exit"]);
    session.send(b".");
    session.wait_until("entry 1", |screen| {
        mfd_token(screen, "Entry").as_deref() == Some("1")
    });
    session.send(b"'");
    session.wait_until("mid row selected", |screen| {
        screen.lines().any(|line| line.contains("> Mid"))
    });
    for expected in ["1", "2"] {
        session.send(b".");
        let label = format!("mid {expected}");
        session.wait_until(&label, |screen| {
            mfd_token(screen, "Mid").as_deref() == Some(expected)
        });
    }
    session.send(b"'");
    session.wait_until("exit row selected", |screen| {
        screen.lines().any(|line| line.contains("> Exit"))
    });
    session.send(b".");
    session.wait_until("exit 1", |screen| {
        mfd_token(screen, "Exit").as_deref() == Some("1")
    });

    // Energy page: engine map / fuel mode.
    session.send(b"\t");
    session.wait_for_screen(&["MFD - Energy", "Engine map / fuel", "Fuel used"]);
    session.wait_until("engine map Race", |screen| {
        mfd_token(screen, "Engine map / fuel").as_deref() == Some("Race")
    });
    session.send(b".");
    session.wait_until("engine map Push", |screen| {
        mfd_token(screen, "Engine map / fuel").as_deref() == Some("Push")
    });
    session.send(b",");
    session.wait_until("engine map Race again", |screen| {
        mfd_token(screen, "Engine map / fuel").as_deref() == Some("Race")
    });
    session.send(b",");
    session.wait_until("engine map Save", |screen| {
        mfd_token(screen, "Engine map / fuel").as_deref() == Some("Save")
    });

    // Info page is read-only; the Pit page picks the Compound for the next
    // stop and shows Aero damage; pages wrap and the MFD closes again.
    session.send(b"\t");
    session.wait_for_screen(&[
        "MFD - Info",
        "Active Aero",
        "Overtake Mode",
        "UNAVAILABLE",
        "Compound / Tyre wear",
        "Weather",
        "Aero damage",
        "Battery",
    ]);
    session.send(b".");
    session.pump_for(Duration::from_millis(80));
    session.send(b"\t");
    session.wait_for_screen(&["MFD - Pit", "Pit Compound", "Medium", "Aero damage", "None"]);
    session.wait_until("pit compound Medium", |screen| {
        mfd_token(screen, "Pit Compound").as_deref() == Some("Medium")
    });
    session.send(b".");
    session.wait_until("pit compound Hard", |screen| {
        mfd_token(screen, "Pit Compound").as_deref() == Some("Hard")
    });
    session.send(b",");
    session.wait_until("pit compound Medium again", |screen| {
        mfd_token(screen, "Pit Compound").as_deref() == Some("Medium")
    });
    session.send(b"\t");
    session.wait_for_screen(&["MFD - Brakes"]);
    session.send(b"o");
    session.wait_until("MFD closed", |screen| !screen.contains("MFD - "));

    // Direct brake-bias keys work alongside the MFD (61/39 -> 62/38 -> 61/39).
    session.send(b"]");
    session.wait_for_screen(&["BIAS 62/38"]);
    session.send(b"[");
    session.wait_for_screen(&["BIAS 61/39"]);

    // Active Aero toggle with X while on throttle inside the start zone; the
    // held throttle expires after the fallback timeout, which is a lift, so
    // the wings close automatically.
    session.send(b"wx");
    session.wait_for_screen(&["AERO Straight"]);
    session.wait_until("lifting closes Active Aero", |screen| {
        screen.contains("AERO Corner")
    });

    // Overtake Mode is unavailable before the detection point: Z does nothing.
    session.send(b"z");
    session.pump_for(Duration::from_millis(80));
    let screen = session.parser.screen().contents();
    assert!(screen.contains("OVERTAKE --"), "screen:\n{screen}");

    session.send(&[0x03]);
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn settings_rebinds_overtake_mode_and_persists_the_new_key() {
    let dir = TempDir::new("rebind-overtake");
    seed_profile(dir.path(), "Yash");
    let mut session = TerminalSession::spawn_in(dir.path());
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    open_settings(&mut session);
    session.send(DOWN);
    session.send(b"\r");
    let first_page = format!("Actions 1-18 of {}", Action::ALL.len());
    session.wait_for_screen(&["130R - Settings - Key bindings", &first_page]);

    // Move down to Overtake Mode, select the Advanced column and bind V.
    let action_index = Action::ALL
        .iter()
        .position(|action| *action == Action::OvertakeMode)
        .expect("Overtake Mode is a canonical action");
    for _ in 0..action_index {
        session.send(DOWN);
    }
    session.send(RIGHT);
    session.wait_for_screen(&["Column: Advanced"]);
    session.send(b"\r");
    session.wait_for_screen(&["Press a new key for Overtake Mode (Advanced). Esc cancels."]);
    session.send(b"v");
    session.wait_for_screen(&["Overtake Mode is now V in Advanced."]);

    let saved = Profile::load_from_dir(dir.path()).unwrap().unwrap();
    assert_eq!(
        saved
            .settings
            .bindings
            .get(Layout::Advanced, Action::OvertakeMode),
        Some(Key::Char('V'))
    );
    assert_eq!(
        saved
            .settings
            .bindings
            .get(Layout::Advanced, Action::ActiveAero),
        Some(Key::Char('X'))
    );

    // The new MFD selection actions are listed in Settings at the end of the list.
    for _ in 0..(Action::ALL.len() - 1 - action_index) {
        session.send(DOWN);
    }
    session.wait_for_screen(&[
        "MFD select up",
        "MFD select down",
        "Camera cycle",
        &format!("of {}", Action::ALL.len()),
    ]);

    session.send(ESC);
    session.wait_for_screen(&["Camera: Chase camera"]);
    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn menu_circuit_picker_selects_monaco_and_logs_a_replayable_monaco_track() {
    let dir = TempDir::new("monaco-log");
    seed_profile(dir.path(), "Yash");
    let path = std::env::temp_dir().join(format!("130r-monaco-pty-{}.bin", std::process::id()));
    let _ = fs::remove_file(&path);
    let path_text = path.to_str().expect("temp path is UTF-8").to_string();
    let config_dir = dir.path().to_str().expect("utf-8 temp config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config_dir),
        ("130R_SESSION_LOG", &path_text),
    ]);

    // The Time Trial circuit picker lists all five shipped circuits, defaults
    // to Monza and lets Esc go back to the main menu.
    session.wait_for_screen(&["Player profile: Yash", "Time Trial", "Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select circuit",
        "Monza",
        "Buddh",
        "COTA",
        "Suzuka",
        "Monaco",
        "> Monza",
    ]);
    session.send(ESC);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    assert!(
        !session
            .parser
            .screen()
            .contents()
            .contains("Select circuit"),
        "the circuit picker is gone after Esc:\n{}",
        session.parser.screen().contents()
    );

    enter_circuit_session(&mut session, "Monaco");
    let screen = session.parser.screen().contents();
    assert!(
        screen.contains('█') && contains_heading_arrow(&screen),
        "the Textmode map should draw Monaco's circuit and the car heading arrow; screen:\n{screen}"
    );
    assert_eq!(hud_speed_kmh(&screen), Some(0.0));
    assert_eq!(hud_gear(&screen).as_deref(), Some("1"));
    assert!(
        screen.contains("AERO Corner"),
        "Monaco runs with Active Aero locked in Corner Mode; screen:\n{screen}"
    );

    // Drive a little and toggle Active Aero: the HUD must stay in Corner Mode.
    session.send(&[b'w'; 12]);
    session.wait_until("speed above zero", |screen| {
        hud_speed_kmh(screen).is_some_and(|speed| speed > 0.0)
    });
    session.send(b"x");
    session.pump_for(Duration::from_millis(120));
    assert!(
        session.parser.screen().contents().contains("AERO Corner"),
        "Active Aero must never open on Monaco"
    );

    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_output();
    session.assert_terminal_restored();

    assert!(
        path.exists(),
        "the Monaco session should save its input log"
    );
    let saved = engine::InputLog::load(&path).expect("load the Monaco session log");
    assert_eq!(saved.track, engine::TrackId::Monaco);
    assert!(saved.tick_count() > 0);

    let first = Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(["replay", &path_text])
        .output()
        .expect("run 130r replay on the Monaco log");
    let second = Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(["replay", &path_text])
        .output()
        .expect("run 130r replay again on the Monaco log");
    let _ = fs::remove_file(&path);
    assert!(
        first.status.success(),
        "Monaco replay failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        first.stdout, second.stdout,
        "Monaco replay must be deterministic"
    );
    let stdout = String::from_utf8(first.stdout).expect("utf-8 replay output");
    assert!(stdout.contains("track: monaco"), "stdout: {stdout}");
    assert!(
        stdout.contains(&format!("ticks: {}", saved.tick_count())),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("history_hash: 0x"), "stdout: {stdout}");
}

#[test]
fn setup_light_and_heavy_rain_force_compounds_and_show_wet_textmode_state() {
    let dir = TempDir::new("wet-setup");
    seed_profile(dir.path(), "Yash");
    let log_path = std::env::temp_dir().join(format!("130r-wet-pty-{}.bin", std::process::id()));
    let _ = fs::remove_file(&log_path);
    let log_text = log_path.to_str().expect("temp path is UTF-8").to_string();
    let config_dir = dir.path().to_str().expect("utf-8 temp config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config_dir),
        ("COLORTERM", "truecolor"),
        ("130R_SESSION_LOG", &log_text),
    ]);

    // Time Trial -> Monza -> Advanced (Down from the default Beginner) -> Weather picker.
    enter_circuit_picker(&mut session);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select scheme",
        "Circuit: Monza",
        "Beginner",
        "Advanced",
        "Enter next",
    ]);
    session.send(DOWN);
    session.wait_for_screen(&["> Advanced"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Time Trial - Select weather",
        "Circuit: Monza",
        "Scheme: Advanced",
        "Dry",
        "Light rain",
        "Heavy rain",
        "Enter next",
    ]);
    session.wait_until("Dry highlighted by default", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Dry"))
    });

    // Light rain: Down once, Enter starts at once with intermediates forced.
    session.send(DOWN);
    session.wait_for_screen(&["> Light rain"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Advanced",
        "SPEED",
        "WEATHER Light rain",
        "TYRE Intermediate 0%",
    ]);
    session.wait_until("Light rain session frame fully drawn", |screen| {
        screen.contains("R reset to track")
            && !screen.contains("Enter next")
            && !screen.contains("Select starting Compound")
    });
    let screen = session.parser.screen().contents();
    assert!(
        map_text(&screen).contains('\''),
        "Light rain Textmode map should scatter rain marks; screen:\n{screen}"
    );
    let raw = session.raw_text();
    assert!(
        raw.contains("\x1b[38;2;58;76;102m"),
        "Light rain should draw wet asphalt on the Textmode map"
    );
    assert!(
        !screen.contains("Select starting Compound"),
        "wet weather must not ask for a dry Compound; screen:\n{screen}"
    );

    // The MFD Info page reports Compound, Tyre wear and Weather.
    session.send(b"o");
    session.wait_for_screen(&["MFD - Brakes"]);
    session.send(b"\t");
    session.wait_for_screen(&["MFD - Differential"]);
    session.send(b"\t");
    session.wait_for_screen(&["MFD - Energy"]);
    session.send(b"\t");
    session.wait_for_screen(&[
        "MFD - Info",
        "Compound / Tyre wear",
        "Intermediate 0%",
        "Weather",
        "Active Aero",
    ]);
    session.send(b"o");
    session.wait_until("MFD closed", |screen| !screen.contains("MFD - "));

    // Pause and quit back to the menu.
    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);

    // The saved input log carries the Weather preset and the forced Compound.
    let saved = engine::InputLog::load(&log_path).expect("load the Light rain session log");
    assert_eq!(saved.weather, engine::WeatherPreset::LightRain);
    assert_eq!(saved.compound, engine::Compound::Intermediate);
    let _ = fs::remove_file(&log_path);

    // Heavy rain: Enter on Time Trial, Monza default, Down to Advanced, then
    // Down twice to Heavy rain; Enter starts at once with wets forced.
    session.send(b"\r");
    session.wait_for_screen(&["Select circuit", "> Monza"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select scheme",
        "> Beginner",
        "Circuit: Monza",
        "Enter next",
    ]);
    session.send(DOWN);
    session.wait_for_screen(&["> Advanced"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select weather", "Scheme: Advanced", "Enter next"]);
    session.send(DOWN);
    session.send(DOWN);
    session.wait_for_screen(&["> Heavy rain"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Advanced",
        "SPEED",
        "WEATHER Heavy rain",
        "TYRE Wet 0%",
    ]);
    session.wait_until("Heavy rain session frame fully drawn", |screen| {
        screen.contains("R reset to track") && !screen.contains("Enter next")
    });
    let screen = session.parser.screen().contents();
    assert!(
        map_text(&screen).contains('/'),
        "Heavy rain Textmode map should draw dense rain marks; screen:\n{screen}"
    );
    assert!(
        map_text(&screen).contains('█'),
        "Heavy rain Textmode map should still draw the circuit"
    );

    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn textmode_shows_pit_lane_box_stop_and_release_states_and_damage_repair() {
    let dir = TempDir::new("textmode-pit");
    seed_profile(dir.path(), "Yash");
    let config_dir = dir.path().to_str().expect("utf-8 temp config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config_dir),
        ("COLORTERM", "truecolor"),
        ("130R_TEST_PIT_START", "1"),
    ]);
    enter_circuit_picker(&mut session);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Time Trial - Select scheme",
        "Circuit: Monza",
        "Beginner",
        "Advanced",
        "Enter next",
    ]);
    // Beginner is highlighted by default.
    session.wait_for_screen(&["> Beginner"]);
    session.send(b"\r");
    step_through_weather_and_compound(&mut session, "Circuit: Monza", "Beginner");

    // Pit lane approach: Pit Assist drives, limiter on, box prompt, heavy
    // Aero damage shown in the HUD row and flags.
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Beginner",
        "AERO DMG Front+Floor",
        "AERO DAMAGE",
        "PIT LIMITER ON",
        "PIT ASSIST",
        "STOP IN PIT BOX",
    ]);
    let screen = session.parser.screen().contents();
    let map = map_text(&screen);
    assert!(
        map.contains('▣'),
        "Textmode map should mark the player's pit box; screen:\n{screen}"
    );
    assert!(
        map.contains('▓'),
        "Textmode map should draw the pit lane; screen:\n{screen}"
    );
    let raw = session.raw_text();
    assert!(
        raw.contains("\x1b[38;2;170;180;195m"),
        "Textmode pit lane should use the lighter pit ink"
    );

    // Stationary stop: countdown prompt, car stationary in its box.
    session.wait_for_screen(&["PIT STOP 1."]);
    let stopping = session.parser.screen().contents();
    assert!(
        stopping.contains("AERO DMG Front+Floor"),
        "damage is still present while the stop runs; screen:\n{stopping}"
    );
    assert!(
        stopping.contains("TYRE Medium 0%"),
        "the tyres are replaced only on release; screen:\n{stopping}"
    );

    // Release: fresh tyres fitted (Medium default start), damage repaired.
    session.wait_for_screen(&[
        "PIT RELEASE",
        "AERO DMG None",
        "PIT LIMITER ON",
        "TYRE Medium 0%",
    ]);
    let released = session.parser.screen().contents();
    assert!(
        !released.contains("AERO DAMAGE"),
        "repaired damage should clear the flag; screen:\n{released}"
    );
    assert!(
        released.contains('▣'),
        "the box marker should remain on the map; screen:\n{released}"
    );

    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn dry_setup_defaults_to_medium_and_player_can_pick_soft() {
    let dir = TempDir::new("dry-setup");
    seed_profile(dir.path(), "Yash");
    let mut session = TerminalSession::spawn_in(dir.path());
    enter_circuit_picker(&mut session);
    session.send(b"\r");
    session.wait_for_screen(&["Select scheme", "Circuit: Monza", "Enter next"]);
    session.send(DOWN);
    session.wait_for_screen(&["> Advanced"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select weather", "Scheme: Advanced", "Dry", "Enter next"]);
    session.wait_until("Dry highlighted by default", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Dry"))
    });
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Time Trial - Select starting Compound",
        "Circuit: Monza",
        "Scheme: Advanced",
        "Weather: Dry",
        "Soft",
        "Medium",
        "Hard",
        "Enter start",
    ]);
    session.wait_until("Medium highlighted by default", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Medium"))
    });
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Advanced",
        "SPEED",
        "WEATHER Dry",
        "TYRE Medium 0%",
    ]);
    session.wait_until("Dry session frame fully drawn", |screen| {
        screen.contains("R reset to track")
            && !screen.contains("Enter start")
            && !screen.contains("Select starting Compound")
    });
    let screen = session.parser.screen().contents();
    let map = map_text(&screen);
    assert!(
        map.contains('█') && !map.contains('\'') && !map.contains('/'),
        "Dry Textmode map should draw the circuit with no rain marks; screen:\n{screen}"
    );

    // Pause and quit back to the menu.
    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);

    // Second run: step back through Weather and Scheme with Esc, then pick
    // Soft (Up from the default Medium) in the Compound picker.
    session.send(b"\r");
    session.wait_for_screen(&["Select circuit", "> Monza"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select scheme", "Enter next"]);
    session.send(DOWN);
    session.wait_for_screen(&["> Advanced"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select weather", "Scheme: Advanced", "Enter next"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select starting Compound", "Weather: Dry"]);
    session.send(ESC);
    session.wait_for_screen(&["Select weather", "> Dry"]);
    session.send(ESC);
    session.wait_for_screen(&["Select scheme", "> Advanced"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select weather", "Enter next"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select starting Compound", "> Medium"]);
    session.send(UP);
    session.wait_for_screen(&["> Soft"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Advanced",
        "SPEED",
        "WEATHER Dry",
        "TYRE Soft 0%",
    ]);

    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn settings_sound_and_volume_persist_in_the_player_profile() {
    let dir = TempDir::new("sound-settings");
    seed_profile(dir.path(), "Yash");
    let mut session = TerminalSession::spawn_in(dir.path());
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    open_settings(&mut session);

    // Rows: Rename, Key bindings, Driving keys, Steering, Camera, Display,
    // Resolution, Sound, Volume, Back. Audio is disabled in tests, so Settings
    // says it is unavailable.
    session.wait_for_screen(&["Sound: On (audio unavailable)", "Volume: 50%"]);
    for _ in 0..7 {
        session.send(DOWN);
    }
    session.wait_for_screen(&["> Sound: On (audio unavailable)"]);
    session.send(b"\r");
    session.wait_for_screen(&["Sound: Off (audio unavailable)", "Sound set to Off."]);
    session.send(DOWN);
    session.wait_for_screen(&["> Volume: 50%"]);
    session.send(LEFT);
    session.wait_for_screen(&["Volume: 40%", "Volume set to 40%."]);
    session.send(LEFT);
    session.wait_for_screen(&["Volume: 30%", "Volume set to 30%."]);
    session.send(RIGHT);
    session.wait_for_screen(&["Volume: 40%", "Volume set to 40%."]);

    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();

    let saved = Profile::load_from_dir(dir.path())
        .expect("load the saved Player profile")
        .expect("the profile file exists");
    assert!(!saved.settings.sound_on);
    assert_eq!(saved.settings.volume, 40);

    // Relaunch shows the saved Sound and Volume.
    let mut second = TerminalSession::spawn_in(dir.path());
    second.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    open_settings(&mut second);
    second.wait_for_screen(&["Sound: Off (audio unavailable)", "Volume: 40%"]);
    second.send(ESC);
    second.wait_for_screen(&["Press q to quit"]);
    second.send(b"q");
    assert_eq!(second.wait_for_exit().exit_code(), 0);
}

#[test]
fn settings_driving_keys_toggle_persists_and_arrow_keys_drive_in_textmode() {
    let dir = TempDir::new("driving-keys-arrows");
    seed_profile(dir.path(), "Yash");
    let mut session = TerminalSession::spawn_in(dir.path());
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    open_settings(&mut session);

    // Rows: Rename, Key bindings, Driving keys, Steering, Camera, Display,
    // Resolution, Sound, Volume, Back.
    session.wait_for_screen(&["Driving keys: WASD"]);
    session.send(DOWN);
    session.send(DOWN);
    session.wait_for_screen(&[
        "> Driving keys: WASD",
        "Drive with WASD or the arrow keys.",
        "DRIVING KEYS · WASD",
    ]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Driving keys: Arrows",
        "Driving keys set to Arrows.",
        "DRIVING KEYS · ARROWS",
    ]);
    let saved = Profile::load_from_dir(dir.path()).unwrap().unwrap();
    assert_eq!(saved.settings.driving_keys, DrivingKeys::Arrows);
    assert_eq!(saved.schema_version, 3);

    // Left/Right toggle the setting too, and every change saves at once.
    session.send(LEFT);
    session.wait_for_screen(&["Driving keys: WASD", "Driving keys set to WASD."]);
    let saved = Profile::load_from_dir(dir.path()).unwrap().unwrap();
    assert_eq!(saved.settings.driving_keys, DrivingKeys::Wasd);
    session.send(RIGHT);
    session.wait_for_screen(&["Driving keys: Arrows", "Driving keys set to Arrows."]);
    let saved = Profile::load_from_dir(dir.path()).unwrap().unwrap();
    assert_eq!(saved.settings.driving_keys, DrivingKeys::Arrows);

    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();

    // Relaunch shows the saved setting; Beginner Time Trial then drives with
    // the arrow keys and shows arrow hints.
    let log = dir.path().join("arrows-session.bin");
    let log_text = log.to_str().expect("utf-8 log path").to_string();
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut second =
        TerminalSession::spawn(&[("130R_CONFIG_DIR", config), ("130R_SESSION_LOG", &log_text)]);
    second.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    open_settings(&mut second);
    second.wait_for_screen(&["Driving keys: Arrows"]);
    second.send(ESC);
    second.wait_for_screen(&["> Settings", "Press q to quit"]);
    for _ in 0..MENU_SETTINGS {
        second.send(UP);
    }
    second.wait_until("Time Trial highlighted", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Time Trial"))
    });
    enter_monza_beginner_session(&mut second);
    let hints = second.screen();
    for needle in [
        "↑ throttle",
        "↓ brake",
        "←/→ steer",
        "Space Boost",
        "Esc pause",
        "C camera",
    ] {
        assert!(
            hints.contains(needle),
            "Beginner Arrows hints are missing {needle:?}:\n{hints}"
        );
    }
    for absent in ["W throttle", "S brake", "A/D steer"] {
        assert!(
            !hints.contains(absent),
            "Beginner Arrows hints must not show {absent:?}:\n{hints}"
        );
    }

    // W, E and Q do nothing in Beginner Arrows mode: no throttle, no shift.
    for _ in 0..8 {
        second.send(b"w");
        second.send(b"e");
        second.send(b"q");
        second.pump_for(Duration::from_millis(45));
    }
    let idle = second.screen();
    assert_eq!(
        hud_speed_kmh(&idle),
        Some(0.0),
        "W must not throttle in Arrows mode:\n{idle}"
    );
    assert!(
        !throttle_bar_filled(&idle),
        "W must not fill the throttle bar in Arrows mode:\n{idle}"
    );

    // Repeating arrow Up keeps throttle held through the legacy fallback.
    let up_deadline = Instant::now() + Duration::from_millis(700);
    while Instant::now() < up_deadline {
        second.send(UP);
        second.pump_for(Duration::from_millis(40));
    }
    second.wait_until("arrow Up fills the throttle bar", |screen| {
        throttle_bar_filled(screen)
    });
    assert!(
        hud_speed_kmh(&second.screen()).is_some_and(|speed| speed > 0.0),
        "arrow Up should move the car:\n{}",
        second.screen()
    );

    // Hold Up with Left, then Up with Right, to steer both ways.
    for _ in 0..12 {
        second.send(UP);
        second.send(LEFT);
        second.pump_for(Duration::from_millis(45));
    }
    for _ in 0..12 {
        second.send(UP);
        second.send(RIGHT);
        second.pump_for(Duration::from_millis(45));
    }

    // Pause and quit; the prompt keys follow the active keys.
    second.send(ESC);
    second.wait_for_screen(&[
        "PAUSED",
        "Session clock frozen.",
        "Esc  Resume",
        "Q    Quit session",
    ]);
    second.send(b"q");
    second.wait_for_screen(&["Quit session?"]);
    second.send(b"y");
    second.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    second.send(b"q");
    let status = second.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    second.drain_output();
    second.assert_terminal_restored();

    let saved = engine::InputLog::load(&log).expect("load the session log");
    assert!(
        !bit_blocks(&saved.actions, engine::ActionState::THROTTLE).is_empty(),
        "arrow Up should record throttle ticks"
    );
    assert!(
        !bit_blocks(&saved.actions, engine::ActionState::STEER_LEFT).is_empty(),
        "arrow Left should record steer-left ticks"
    );
    assert!(
        !bit_blocks(&saved.actions, engine::ActionState::STEER_RIGHT).is_empty(),
        "arrow Right should record steer-right ticks"
    );
    assert!(
        bit_blocks(&saved.actions, engine::ActionState::SHIFT_UP).is_empty()
            && bit_blocks(&saved.actions, engine::ActionState::SHIFT_DOWN).is_empty(),
        "E/Q must not shift in Beginner Arrows mode"
    );
}

#[test]
fn settings_steering_response_toggle_persists_and_sets_solo_calibration() {
    let dir = TempDir::new("steering-response");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");

    // New profiles default to Calm (calibration Y), and Time Trial records it.
    let calm_log = dir.path().join("calm-session.bin");
    let calm_log_text = calm_log.to_str().expect("utf-8 log path").to_string();
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_SESSION_LOG", &calm_log_text),
    ]);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    open_settings(&mut session);
    session.wait_for_screen(&["Driving keys: WASD", "Steering: Calm"]);
    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    for _ in 0..MENU_SETTINGS {
        session.send(UP);
    }
    session.wait_until("Time Trial highlighted", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Time Trial"))
    });
    enter_monza_session(&mut session);
    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    let log = InputLog::load(&calm_log).expect("load calm Time Trial log");
    assert_eq!(log.calibration, SteeringCalibration::Y);

    // Switch to Normal in Settings; it persists and toggles with Left/Right.
    let mut second = TerminalSession::spawn_in(dir.path());
    second.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    open_settings(&mut second);
    second.wait_for_screen(&["Driving keys: WASD", "Steering: Calm"]);
    for _ in 0..3 {
        second.send(DOWN);
    }
    second.wait_for_screen(&[
        "> Steering: Calm",
        "Choose Normal or Calm steering response.",
        "STEERING · CALM",
    ]);
    second.send(b"\r");
    second.wait_for_screen(&[
        "Steering: Normal",
        "Steering set to Normal.",
        "STEERING · NORMAL",
    ]);
    let saved = Profile::load_from_dir(dir.path())
        .expect("load saved profile")
        .expect("profile exists");
    assert_eq!(saved.settings.steering_response, SteeringResponse::Normal);

    second.send(LEFT);
    second.wait_for_screen(&["Steering: Calm", "Steering set to Calm."]);
    let saved = Profile::load_from_dir(dir.path())
        .expect("load saved profile")
        .expect("profile exists");
    assert_eq!(saved.settings.steering_response, SteeringResponse::Calm);

    second.send(RIGHT);
    second.wait_for_screen(&["Steering: Normal", "Steering set to Normal."]);
    let saved = Profile::load_from_dir(dir.path())
        .expect("load saved profile")
        .expect("profile exists");
    assert_eq!(saved.settings.steering_response, SteeringResponse::Normal);

    second.send(ESC);
    second.wait_for_screen(&["Press q to quit"]);
    second.send(b"q");
    assert_eq!(second.wait_for_exit().exit_code(), 0);
    second.drain_output();
    second.assert_terminal_restored();

    // Relaunch shows Normal and Time Trial records calibration X.
    let normal_log = dir.path().join("normal-session.bin");
    let normal_log_text = normal_log.to_str().expect("utf-8 log path").to_string();
    let mut third = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_SESSION_LOG", &normal_log_text),
    ]);
    third.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    open_settings(&mut third);
    third.wait_for_screen(&["Steering: Normal"]);
    third.send(ESC);
    third.wait_for_screen(&["Press q to quit"]);
    for _ in 0..MENU_SETTINGS {
        third.send(UP);
    }
    third.wait_until("Time Trial highlighted", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Time Trial"))
    });
    enter_monza_session(&mut third);
    third.send(&[0x03]);
    let status = third.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    third.drain_output();
    let log = InputLog::load(&normal_log).expect("load normal Time Trial log");
    assert_eq!(log.calibration, SteeringCalibration::X);
}

#[test]
fn settings_steering_response_fits_narrow_80x24_terminal() {
    let dir = TempDir::new("steering-narrow");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn_sized(&[("130R_CONFIG_DIR", config)], 24, 80);
    session.wait_for_screen(&["Time Trial", "Press q to quit"]);
    open_settings(&mut session);
    session.wait_for_screen(&[
        "Rename",
        "Key bindings",
        "Driving keys: WASD",
        "Steering: Calm",
        "Camera: Chase camera",
        "Display: Auto",
        "Resolution: 960×540",
        "Sound: On (audio unavailable)",
        "Volume: 50%",
        "Back",
    ]);
    for _ in 0..3 {
        session.send(DOWN);
    }
    session.wait_for_screen(&[
        "> Steering: Calm",
        "Choose Normal or Calm steering response.",
    ]);
    assert!(
        session
            .screen()
            .lines()
            .all(|line| line.chars().count() <= 80),
        "Settings must fit 80 columns:\n{}",
        session.screen()
    );
    session.send(b"\r");
    session.wait_for_screen(&["Steering: Normal", "Steering set to Normal."]);
    assert!(
        session
            .screen()
            .lines()
            .all(|line| line.chars().count() <= 80),
        "Settings message must fit 80 columns:\n{}",
        session.screen()
    );
    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn quick_race_arrow_driving_keeps_start_guidance_and_hints_on_arrows() {
    let dir = TempDir::new("quick-arrows");
    seed_profile_with_driving_keys(dir.path(), "Yash", DrivingKeys::Arrows);
    let mut session = TerminalSession::spawn_in(dir.path());
    open_quick_race_setup(&mut session);
    session.send(b"\r");
    session.wait_for_screen_within(
        Duration::from_secs(5),
        &[
            "130R | Monza | Quick Race | Beginner | Pro | Yash (Asterion Motorsport)",
            "PRE-START",
            "Hold ↑ throttle",
            "launch assist holds the car",
            "↑ throttle",
            "↓ brake",
            "←/→ steer",
            "Space Boost",
            "Esc pause",
            "C camera",
        ],
    );
    let start = session.screen();
    for absent in ["Hold W throttle", "W throttle", "A/D steer"] {
        assert!(
            !start.contains(absent),
            "Arrows Quick Race start must not show {absent:?}:\n{start}"
        );
    }
    // Esc pauses, then Q and Y return to the main menu.
    session.send(ESC);
    session.wait_for_screen(&[
        "PAUSED",
        "Race clock frozen.",
        "Esc  Resume",
        "Q    Quit session",
    ]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?", "Y    Quit to main menu"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn multiplayer_live_arrows_hints_follow_driving_keys() {
    let dir = TempDir::new("mp-arrows");
    seed_profile_with_driving_keys(dir.path(), "Yash", DrivingKeys::Arrows);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_MP_TEST", "host"),
        ("130R_MP_TEST_BOTS", "1"),
        ("130R_RACE_SEED", "130"),
    ]);
    open_multiplayer_hub(&mut session);
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer - Host setup", "Enter open lobby"]);
    session.send(b"\r");
    session.wait_until("host lobby is ready to start", |screen| {
        screen.contains("All ready. Press Enter to start the race.")
    });
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R | Monza | Multiplayer | Beginner | Yash (Asterion Motorsport)",
        "PRE-START",
        "↑ throttle",
        "↓ brake",
        "←/→ steer",
        "Esc leave race",
        "Space Boost",
    ]);
    let race = session.screen();
    for absent in ["W throttle", "A/D steer"] {
        assert!(
            !race.contains(absent),
            "live Arrows hints must not show {absent:?}:\n{race}"
        );
    }
    session.send(ESC);
    session.wait_for_screen(&["Leave race? Y/N", "Y    Leave race"]);
    session.send(b"y");
    session.wait_for_screen(&["You left the live race.", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn audio_disabled_runs_silently_and_settings_reports_it() {
    let dir = TempDir::new("audio-disabled");
    seed_profile(dir.path(), "Yash");
    // The PTY helper sets 130R_NO_AUDIO=1, so no audio device is opened.
    let mut session = TerminalSession::spawn_in(dir.path());
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    open_settings(&mut session);
    session.wait_for_screen(&["Sound: On (audio unavailable)", "Volume: 50%"]);
    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    // Settings returns to its own menu row; move back to Time Trial.
    for _ in 0..MENU_SETTINGS {
        session.send(UP);
    }
    session.wait_until("Time Trial highlighted", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Time Trial"))
    });

    // A full session still starts, drives and quits cleanly with no audio.
    enter_monza_session(&mut session);
    session.send(&[b'w'; 12]);
    session.wait_until("speed above zero with audio disabled", |screen| {
        hud_speed_kmh(screen).is_some_and(|speed| speed > 0.0)
    });
    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED", "Session clock frozen."]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn audio_thread_does_not_block_the_session_or_quit() {
    let dir = TempDir::new("audio-sink");
    seed_profile(dir.path(), "Yash");
    let config_dir = dir.path().to_str().expect("utf-8 temp config dir");
    // The test sink runs the real audio thread, shared snapshot slot and synth
    // rendering without opening an audio device.
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config_dir),
        ("130R_NO_AUDIO", "0"),
        ("130R_AUDIO_TEST_SINK", "1"),
    ]);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    open_settings(&mut session);
    session.wait_for_screen(&["Sound: On", "Volume: 50%"]);
    let settings_screen = session.parser.screen().contents();
    assert!(
        !settings_screen.contains("audio unavailable"),
        "with the test sink audio is available; screen:\n{settings_screen}"
    );
    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    // Settings returns to its own menu row; move back to Time Trial.
    for _ in 0..MENU_SETTINGS {
        session.send(UP);
    }
    session.wait_until("Time Trial highlighted", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Time Trial"))
    });

    enter_monza_session(&mut session);
    session.send(&[b'w'; 12]);
    session.wait_until("speed rises with the audio thread running", |screen| {
        hud_speed_kmh(screen).is_some_and(|speed| speed > 0.0)
    });
    // Pause and quit stay responsive while the audio thread is active.
    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED", "Session clock frozen."]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

// ---------------------------------------------------------------------------
// Quick Race (Textmode): setup screen, start lights, race HUD and results.
// ---------------------------------------------------------------------------

impl TerminalSession {
    /// Like `wait_for_screen` but with a custom deadline (the Quick Race start
    /// sequence takes 9.5-11.5 s before lights out).
    fn wait_for_screen_within(&mut self, duration: Duration, needles: &[&str]) {
        let deadline = Instant::now() + duration;
        loop {
            let screen = self.parser.screen().contents();
            if needles.iter().all(|needle| screen.contains(needle)) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {needles:?}; screen was:\n{screen}"
            );
            let wait = (deadline - Instant::now()).min(Duration::from_millis(20));
            if let Pumped::Closed = self.pump(wait) {
                panic!(
                    "130r exited before {needles:?}; screen was:\n{}",
                    self.parser.screen().contents()
                );
            }
        }
    }

    /// Repeats key presses (legacy terminals report no key releases, so a key
    /// stays held for 250 ms after its last press) until every needle shows.
    fn hold_keys_until(&mut self, keys: &[u8], duration: Duration, needles: &[&str]) {
        let deadline = Instant::now() + duration;
        loop {
            let screen = self.parser.screen().contents();
            if needles.iter().all(|needle| screen.contains(needle)) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out holding {keys:?} for {needles:?}; screen was:\n{screen}"
            );
            for &key in keys {
                self.send(&[key]);
            }
            let slice = Instant::now() + Duration::from_millis(70);
            while Instant::now() < slice {
                let wait = (slice - Instant::now()).min(Duration::from_millis(15));
                if let Pumped::Closed = self.pump(wait) {
                    panic!(
                        "130r exited while holding {keys:?}; screen was:\n{}",
                        self.parser.screen().contents()
                    );
                }
                let screen = self.parser.screen().contents();
                if needles.iter().all(|needle| screen.contains(needle)) {
                    return;
                }
            }
        }
    }
}

fn open_quick_race_setup(session: &mut TerminalSession) {
    session.wait_for_screen(&[
        "Player profile: Yash",
        "Time Trial",
        "Quick Race",
        "Settings",
    ]);
    for _ in 0..MENU_QUICK_RACE {
        session.send(DOWN);
    }
    session.wait_until("Quick Race highlighted on the main menu", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Quick Race"))
    });
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Quick Race - Setup",
        "Player profile: Yash",
        "Grid slot",
        "Enter start race",
    ]);
}

#[test]
fn quick_race_setup_lists_and_changes_every_option() {
    let dir = TempDir::new("quick-setup");
    seed_profile(dir.path(), "Yash");
    let mut session = TerminalSession::spawn_in(dir.path());
    open_quick_race_setup(&mut session);
    let screen = session.parser.screen().contents();
    for needle in [
        "Circuit",
        "Monza",
        "Scheme",
        "Beginner",
        "Race distance",
        "Short",
        "3 laps",
        "AI difficulty",
        "Pro",
        "Weather preset",
        "Dry",
        "Starting Compound",
        "Medium",
        "Team",
        "Asterion Motorsport",
        "teammate M. Quintero",
        "Grid slot",
        "20 of 20 (last)",
        "Enter start race",
    ] {
        assert!(
            screen.contains(needle),
            "Quick Race setup is missing {needle:?}; screen:\n{screen}"
        );
    }
    assert!(
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Circuit")),
        "the first row is highlighted; screen:\n{screen}"
    );

    // Circuit: Right cycles Monza -> Buddh; with Buddh selected, Full shows
    // the official Buddh lap count (60).
    session.send(RIGHT);
    session.wait_for_screen(&["Buddh"]);
    session.send(DOWN); // Scheme
    session.send(DOWN); // Race distance
    session.send(RIGHT); // Standard
    session.wait_for_screen(&["Standard", "5 laps"]);
    session.send(RIGHT); // Full
    session.wait_for_screen_within(Duration::from_secs(3), &["Full", "60 laps (official)"]);

    // AI difficulty cycles Rookie <-> Pro <-> Expert <-> Legend.
    session.send(DOWN);
    session.send(LEFT);
    session.wait_for_screen(&["Rookie"]);
    // Weather: Dry -> Light rain forces intermediates.
    session.send(DOWN);
    session.send(RIGHT);
    session.wait_for_screen(&["Light rain", "Intermediate", "forced by Light rain"]);
    // Starting Compound is forced in the wet: Left/Right changes nothing.
    session.send(DOWN);
    session.send(LEFT);
    session.wait_for_screen(&["Intermediate", "forced by Light rain"]);
    // Heavy rain forces wets.
    session.send(UP);
    session.send(RIGHT);
    session.wait_for_screen(&["Heavy rain", "Wet", "forced by Heavy rain"]);
    // Move from Weather preset to Starting Compound and then Team: default
    // Asterion Motorsport with teammate M. Quintero, Right moves to Boreal
    // Racing with teammate K. Vale.
    session.send(DOWN);
    session.send(DOWN);
    session.wait_for_screen(&["> Team", "Asterion Motorsport", "teammate M. Quintero"]);
    session.send(RIGHT);
    session.wait_for_screen(&["Boreal Racing", "teammate K. Vale"]);
    // Grid slot: default last (20), Left moves it forward one place.
    session.send(DOWN);
    session.send(LEFT);
    session.wait_for_screen(&["19 of 20 (grid)"]);
    // Scheme: Beginner -> Advanced (move from row 7 Grid slot to row 1).
    for _ in 0..6 {
        session.send(UP);
    }
    session.send(RIGHT);
    session.wait_for_screen(&["Advanced", "aids off, full 2026 controls"]);

    // Back to Dry (Heavy rain -> Dry wraps around) brings the dry Compound
    // picker back; Soft can be chosen.
    for _ in 0..3 {
        session.send(DOWN);
    }
    session.send(RIGHT);
    session.wait_for_screen(&["Dry", "Medium"]);
    session.send(DOWN);
    session.send(LEFT);
    session.wait_for_screen(&["Soft", "most grip, fastest Tyre wear"]);

    // Esc returns to the main menu with Quick Race still highlighted.
    session.send(ESC);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn quick_race_beginner_textmode_shows_lights_race_hud_and_results() {
    let dir = TempDir::new("quick-textmode");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_RACE_FINAL_LAP", "1"),
        ("130R_RACE_SEED", "130"),
    ]);
    open_quick_race_setup(&mut session);
    // The Scheme row defaults to Beginner, so the assisted launch works with W.
    session.send(DOWN);
    session.wait_for_screen(&[
        "Scheme",
        "Beginner",
        "aids on, full racing line, WASD plus Boost",
    ]);
    // Enter starts the race from any row.
    session.send(b"\r");

    // Pre-start window: banner, guidance and the five unlit lights. The
    // title names the Player profile driver and the chosen team.
    session.wait_for_screen_within(
        Duration::from_secs(5),
        &[
            "130R | Monza | Quick Race | Beginner | Pro | Yash (Asterion Motorsport)",
            "PRE-START",
            "START",
            "LIGHTS",
            "○ ○ ○ ○ ○",
            "Hold W throttle",
            "launch assist holds the car",
        ],
    );
    // Esc pauses the race clock during the start sequence and resumes it.
    session.send(ESC);
    session.wait_for_screen(&["PAUSED", "Race clock frozen.", "Q    Quit session"]);
    assert!(session.parser.screen().contents().contains("PRE-START"));
    session.send(ESC);
    session.wait_until("resumed from pause", |screen| {
        screen.contains("PRE-START") && !screen.contains("PAUSED")
    });

    // Hold W through the five red lights one per second and the seeded hold:
    // the race HUD appears once the race is under way.
    session.hold_keys_until(
        b"w",
        Duration::from_secs(14),
        &["POS", "LAP", "TIME", "GAP", "LIGHTS OUT"],
    );
    let screen = session.parser.screen().contents();
    assert!(
        screen.contains("POS 20/20"),
        "race HUD shows the player's position of 20; screen:\n{screen}"
    );
    assert!(
        screen.contains("LAP 3/3"),
        "final-lap diagnostic start shows the final lap; screen:\n{screen}"
    );
    assert!(
        screen.contains("FINAL LAP"),
        "final-lap notice; screen:\n{screen}"
    );
    assert!(
        screen.contains("TYRE Medium"),
        "tyre Compound on the race HUD; screen:\n{screen}"
    );
    assert!(
        screen.contains('→')
            || screen.contains('↑')
            || screen.contains('↗')
            || screen.contains('↖')
            || screen.contains('↓')
            || screen.contains('←')
            || screen.contains('↙')
            || screen.contains('↘'),
        "the Textmode map draws the cars; screen:\n{screen}"
    );

    // Keep W held: the player crosses the line on the final lap and the
    // Paddock results screen lists the finishing order and times.
    session.hold_keys_until(
        b"w",
        Duration::from_secs(10),
        &[
            "Quick Race · Results · Monza",
            "Press Enter to return to the main menu.",
        ],
    );
    let results = session.parser.screen().contents();
    for needle in [
        "Terminal Formula Racing",
        "Player profile: Yash",
        "■ Asterion Motorsport",
        "Sound: On",
        "Quick Race · Results · Monza",
        "RACE SUMMARY",
        "Circuit: Monza",
        "Race distance: Short (3 laps)",
        "AI difficulty: Pro",
        "Weather preset: Dry",
        "POS",
        "DRIVER",
        "TEAM",
        "TIME / GAP",
        "BEST LAP",
        "TYRE",
        "STOPS",
        "PEN",
        "Yash",
        "M. Quintero",
        "K. Vale",
        "R. Mendez",
        "T. Okafor",
        "L. Brandt",
        "N. Castell",
        "Boreal Racing",
        "Cinder Motorsport",
        "Verdant Competition",
        "Violet Aero Works",
        "Tidewater Racing",
        "PODIUM",
        "YOUR RACE",
        "FASTEST LAP",
        "Press Enter to return to the main menu.",
        "Esc/Q menu",
        "Ctrl-C quit",
    ] {
        assert!(
            results.contains(needle),
            "results screen is missing {needle:?}; screen:\n{results}"
        );
    }
    // The player's row is marked with `>`; unfinished AI cars show a lap gap.
    assert!(
        results
            .lines()
            .any(|line| row_text(line).starts_with('>') && line.contains("Yash")),
        "the player's results row carries a marker; screen:\n{results}"
    );
    assert!(
        results.contains("+1 lap") || results.contains("+2 laps"),
        "unfinished AI cars show a lap gap; screen:\n{results}"
    );
    assert!(
        results.contains(" s ") || results.contains("0:0"),
        "finished cars show times or gaps; screen:\n{results}"
    );

    // Enter returns to the main menu; q quits and restores the terminal.
    session.send(b"\r");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

/// True when the HUD throttle bar (between the `THR` label and `BRK` label on
/// the speed row) has at least one filled cell.
fn throttle_bar_filled(screen: &str) -> bool {
    screen.lines().any(|line| {
        let Some(rest) = line.find("THR").map(|index| &line[index..]) else {
            return false;
        };
        let end = rest.find("BRK").unwrap_or(rest.len());
        rest[..end].contains('█')
    })
}

/// Every contiguous run of ticks where `bit` is set, as inclusive `(first, last)`
/// tick indices into the session input log.
fn bit_blocks(actions: &[engine::ActionState], bit: u32) -> Vec<(usize, usize)> {
    let mut blocks = Vec::new();
    let mut start: Option<usize> = None;
    for (index, action) in actions.iter().enumerate() {
        let on = action.bits() & bit != 0;
        match (on, start) {
            (true, None) => start = Some(index),
            (false, Some(first)) => {
                blocks.push((first, index - 1));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(first) = start {
        blocks.push((first, actions.len() - 1));
    }
    blocks
}

#[test]
fn plain_terminal_expires_a_held_key_after_the_250_ms_timeout_while_steering_repeats() {
    let dir = TempDir::new("held-keys-plain");
    seed_profile(dir.path(), "Yash");
    let log = dir.path().join("session.bin");
    let log_text = log.to_str().expect("utf-8 log path").to_string();
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("TERM", "xterm-256color"),
        ("TERM_PROGRAM", "Apple_Terminal"),
        ("TERM_PROGRAM_VERSION", "470"),
        ("COLORTERM", ""),
        ("130R_SESSION_LOG", &log_text),
    ]);
    enter_monza_session(&mut session);

    // Press W once (no W repeats): on a terminal without key-release reporting
    // the throttle falls back to expiring 250 ms after the last W event.
    session.send(b"w");
    session.wait_until("throttle bar filled after W press", |screen| {
        throttle_bar_filled(screen)
    });
    // Now hold A by repeating its plain key press for 600 ms while W stays
    // physically held but never repeats.
    session.send(b"a");
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(600) {
        session.pump_for(Duration::from_millis(25));
        session.send(b"a");
    }
    session.wait_until("throttle bar empty after the 250 ms timeout", |screen| {
        !throttle_bar_filled(screen)
    });
    // A fresh W repeat reactivates throttle; the fallback still works.
    session.send(b"w");
    session.wait_until("throttle bar filled after W repeat", |screen| {
        throttle_bar_filled(screen)
    });
    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();

    let saved = engine::InputLog::load(&log).expect("load the session log");
    assert_eq!(saved.preset, engine::Preset::Advanced);
    let throttle = bit_blocks(&saved.actions, engine::ActionState::THROTTLE);
    assert!(
        throttle.len() >= 2,
        "two separate W presses should make two throttle blocks, got {throttle:?}"
    );
    let first = throttle[0];
    let first_ticks = first.1 - first.0 + 1;
    // The generous upper bound covers scheduler stalls on loaded CI runners;
    // a stuck key lasts far longer than the 600 ms steering hold below.
    assert!(
        (60..=250).contains(&first_ticks),
        "without W repeats the throttle should expire about 250 ms after the press, lasted {first_ticks} ticks"
    );
    for (start, end) in &throttle {
        let ticks = end - start + 1;
        assert!(
            ticks <= 250,
            "a plain terminal must expire a held key after 250 ms, block lasted {ticks} ticks"
        );
    }
    let steer = bit_blocks(&saved.actions, engine::ActionState::STEER_LEFT);
    assert_eq!(
        steer.len(),
        1,
        "repeated A presses should keep steering in one block, got {steer:?}"
    );
    let steer_ticks = steer[0].1 - steer[0].0 + 1;
    assert!(
        steer_ticks >= 200,
        "steering repeats should keep steering active, lasted {steer_ticks} ticks"
    );
}

#[test]
fn quick_race_advanced_reset_shows_penalty_notice_and_results_penalty() {
    let dir = TempDir::new("quick-reset-penalty");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_RACE_FINAL_LAP", "1"),
        ("130R_RACE_SEED", "130"),
    ]);
    open_quick_race_setup(&mut session);
    // Switch the Scheme row from its Beginner default to Advanced and start
    // from pole so the blind full-throttle run to the flag does not rear-end
    // the 19-car pack ahead. Enter starts the race from any row.
    session.send(DOWN);
    session.send(RIGHT);
    session.wait_for_screen(&["Advanced", "aids off, full 2026 controls"]);
    for _ in 0..6 {
        session.send(DOWN);
    }
    session.wait_for_screen(&["> Grid slot"]);
    for _ in 0..19 {
        session.send(LEFT);
    }
    session.wait_for_screen(&["1 of 20 (pole)"]);
    session.send(b"\r");

    // Hold the clutch (S) and half throttle (F) through the start sequence
    // until the race HUD appears on the final-lap diagnostic start.
    session.hold_keys_until(
        b"sf",
        Duration::from_secs(14),
        &["POS", "LAP 3/3", "FINAL LAP", "LIGHTS OUT"],
    );
    let race_screen = session.parser.screen().contents();
    assert!(
        race_screen
            .contains("130R | Monza | Quick Race | Advanced | Pro | Yash (Asterion Motorsport)"),
        "race title on the HUD; screen:\n{race_screen}"
    );

    // Press R (reset to track): race control serves +5 s and the Textmode
    // race HUD shows the penalty notice in its top rows.
    session.send(b"r");
    session.wait_for_screen(&["+5s RESET TO TRACK", "FLAGS"]);
    let screen = session.parser.screen().contents();
    assert!(
        screen.contains("+5s RESET TO TRACK"),
        "Textmode race HUD shows the reset penalty notice; screen:\n{screen}"
    );

    // Hold throttle to the flag: the results screen shows the penalty in the
    // PEN column of the player's row.
    session.hold_keys_until(
        b"w",
        Duration::from_secs(12),
        &[
            "Quick Race · Results · Monza",
            "Press Enter to return to the main menu.",
        ],
    );
    let results = session.parser.screen().contents();
    assert!(
        results.contains("PEN") && results.contains("Penalty: +5s"),
        "results screen shows the player's penalty in the table and summary; screen:\n{results}"
    );
    assert!(
        results.lines().any(|line| row_text(line).starts_with('>')
            && line.contains("Yash")
            && line.contains("+5s")),
        "the player's results row shows the +5s penalty; screen:\n{results}"
    );

    session.send(b"\r");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn quick_race_team_picker_sets_livery_teammate_and_excludes_the_players_seat_driver() {
    let dir = TempDir::new("quick-team");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_RACE_FINAL_LAP", "1"),
        ("130R_RACE_SEED", "130"),
    ]);
    open_quick_race_setup(&mut session);
    // Move from Circuit to the Team row and pick Boreal Racing (team 1), whose
    // teammate is K. Vale and whose other seat is taken by the player.
    for _ in 0..6 {
        session.send(DOWN);
    }
    session.wait_for_screen(&["> Team", "Asterion Motorsport", "teammate M. Quintero"]);
    session.send(RIGHT);
    session.wait_for_screen(&["Boreal Racing", "teammate K. Vale"]);
    // Back to Scheme: Beginner is the default, so the assisted launch works.
    for _ in 0..5 {
        session.send(UP);
    }
    session.wait_for_screen(&["> Scheme", "Beginner", "Boreal Racing"]);
    session.send(b"\r");

    session.wait_for_screen_within(
        Duration::from_secs(5),
        &[
            "130R | Monza | Quick Race | Beginner | Pro | Yash (Boreal Racing)",
            "PRE-START",
            "○ ○ ○ ○ ○",
        ],
    );
    session.hold_keys_until(
        b"w",
        Duration::from_secs(14),
        &["POS", "LAP 3/3", "FINAL LAP"],
    );
    let hud = session.parser.screen().contents();
    assert!(
        hud.contains("POS 20/20"),
        "race HUD shows the player starts P20 of 20; screen:\n{hud}"
    );
    assert!(
        hud.contains("Yash (Boreal Racing)"),
        "race title shows the Player profile name and chosen team; screen:\n{hud}"
    );

    session.hold_keys_until(
        b"w",
        Duration::from_secs(10),
        &[
            "Quick Race · Results · Monza",
            "Press Enter to return to the main menu.",
        ],
    );
    let results = session.parser.screen().contents();
    for needle in [
        "Player profile: Yash",
        "■ Boreal Racing",
        "Sound: On",
        "TEAM",
        "K. Vale",
        "Boreal Racing",
        "Asterion Motorsport",
        "M. Quintero",
        "FASTEST LAP",
    ] {
        assert!(
            results.contains(needle),
            "team-race results are missing {needle:?}; screen:\n{results}"
        );
    }
    assert!(
        !results.contains("D. Kowalski"),
        "the displaced Boreal Racing seat driver must not race; screen:\n{results}"
    );
    assert!(
        results.lines().any(|line| row_text(line).starts_with('>')
            && line.contains("Yash")
            && line.contains("Boreal Racing")),
        "the player's row shows the Player profile name and chosen team; screen:\n{results}"
    );

    session.send(b"\r");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn narrow_80x24_race_results_show_all_twenty_rows_and_player_highlight() {
    let dir = TempDir::new("quick-narrow-results");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn_sized(
        &[
            ("130R_CONFIG_DIR", config),
            ("130R_RACE_FAST_START", "1"),
            ("130R_RACE_SEED", "130"),
            ("COLORTERM", "truecolor"),
        ],
        24,
        80,
    );
    // Narrow main menu: compact header without the "Player profile:" label.
    session.wait_for_screen(&[
        "Terminal Formula Racing",
        "Quick Race",
        "Press q to quit",
        "Ctrl-C quit",
    ]);
    session.send(DOWN);
    session.wait_until("Quick Race highlighted on the main menu", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Quick Race"))
    });
    session.send(b"\r");
    session.wait_for_screen(&["130R - Quick Race - Setup", "Enter start race", "Esc back"]);
    session.send(b"\r");
    session.wait_for_screen(&["POS", "LAP 3/3"]);
    let before_results = session.raw.len();
    session.hold_keys_until(
        b"w",
        Duration::from_secs(12),
        &[
            "Quick Race · Results · Monza",
            "Press Enter to return to the main menu.",
        ],
    );
    let results = session.screen();
    let lines: Vec<&str> = results.lines().collect();
    assert_eq!(lines.len(), 24, "80x24 stays 24 rows:\n{results}");
    assert!(
        lines.iter().all(|line| line.chars().count() <= 80),
        "80x24 lines must fit 80 columns:\n{results}"
    );
    // The whole title, header, 20 classification rows, compact summary and
    // footer stay on screen without scrolling.
    for needle in [
        "Terminal Formula Racing",
        "Yash",
        "■ Asterion Motorsport",
        "Sound: On",
        "Quick Race · Results · Monza",
        "POS",
        "DRIVER",
        "TEAM",
        "TIME / GAP",
        "PEN",
        "SUMMARY",
        "PODIUM",
        "YOUR RACE",
        "TYRE · STOPS",
        "FASTEST LAP",
        "Press Enter to return to the main menu.",
        "Esc/Q menu",
        "Ctrl-C quit",
    ] {
        assert!(
            results.contains(needle),
            "80x24 results screen is missing {needle:?}; screen:\n{results}"
        );
    }
    assert!(
        !results.contains("RACE SUMMARY"),
        "80x24 uses one column with the compact summary:\n{results}"
    );
    let header_index = lines
        .iter()
        .position(|line| line.contains("POS") && line.contains("DRIVER"))
        .expect("classification header row");
    let rows = &lines[header_index + 1..header_index + 21];
    assert_eq!(rows.len(), 20, "all 20 classification rows fit:\n{results}");
    let expected_names: Vec<&str> = std::iter::once("Yash")
        .chain(
            TEAMS
                .iter()
                .flat_map(|team| team.drivers.iter().copied())
                .enumerate()
                .filter(|(index, _)| *index != 0)
                .map(|(_, name)| name),
        )
        .collect();
    for (index, line) in rows.iter().enumerate() {
        assert!(
            line.contains(&format!("{}", index + 1)),
            "row {} shows its position: {line}",
            index + 1
        );
        assert!(
            expected_names.iter().any(|name| line.contains(*name)),
            "row {} shows its driver: {line}",
            index + 1
        );
        assert!(
            TEAMS.iter().any(|team| line.contains(team.name)),
            "row {} shows its team: {line}",
            index + 1
        );
    }
    let rows_text = rows.join("\n");
    for name in &expected_names {
        assert!(
            rows_text.contains(name),
            "driver {name} is visible in the 80x24 classification:\n{results}"
        );
    }
    for team in &TEAMS {
        assert!(
            rows_text.contains(team.name),
            "team {} is visible in the 80x24 classification:\n{results}",
            team.name
        );
    }
    let player_row = rows
        .iter()
        .find(|line| row_text(line).starts_with('>'))
        .expect("player row carries the > marker at 80x24");
    assert!(
        player_row.contains("Yash") && player_row.contains("Asterion Motorsport"),
        "player row names the Player profile driver and team: {player_row}"
    );
    // The player's row is highlighted with the 24-bit red selection background
    // and bold white text, not only the `>` marker.
    let tail = String::from_utf8_lossy(&session.raw[before_results..]).into_owned();
    assert!(
        tail.contains("\x1b[48;2;190;28;36m"),
        "24-bit red highlight background missing from the 80x24 results"
    );
    assert!(
        tail.contains("\x1b[38;2;255;255;255m"),
        "24-bit white highlight text missing from the 80x24 results"
    );
    assert!(
        !tail.contains("\x1b_G"),
        "results screens draw no Kitty graphics"
    );

    session.send(b"\r");
    session.wait_for_screen(&["Terminal Formula Racing", "Quick Race", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn narrow_256_colour_results_are_readable_and_use_the_colour_fallback() {
    let dir = TempDir::new("quick-narrow-256-results");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn_sized(
        &[
            ("130R_CONFIG_DIR", config),
            ("130R_RACE_FAST_START", "1"),
            ("130R_RACE_SEED", "130"),
            ("COLORTERM", ""),
        ],
        24,
        80,
    );
    session.wait_for_screen(&["Terminal Formula Racing", "Quick Race", "Press q to quit"]);
    for _ in 0..MENU_QUICK_RACE {
        session.send(DOWN);
    }
    session.wait_until("Quick Race highlighted on the main menu", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Quick Race"))
    });
    session.send(b"\r");
    session.wait_for_screen(&["130R - Quick Race - Setup", "Enter start race"]);
    session.send(b"\r");
    session.wait_for_screen(&["POS", "LAP 3/3"]);
    let before_results = session.raw.len();
    session.hold_keys_until(
        b"w",
        Duration::from_secs(12),
        &[
            "Quick Race · Results · Monza",
            "Press Enter to return to the main menu.",
        ],
    );
    let results = session.screen();
    for needle in [
        "Terminal Formula Racing",
        "Yash",
        "■ Asterion Motorsport",
        "Sound: On",
        "Quick Race · Results · Monza",
        "POS",
        "DRIVER",
        "TEAM",
        "TIME / GAP",
        "PEN",
        "SUMMARY",
        "PODIUM",
        "YOUR RACE",
        "FASTEST LAP",
        "Press Enter to return to the main menu.",
        "Esc/Q menu",
        "Ctrl-C quit",
    ] {
        assert!(
            results.contains(needle),
            "256-colour results screen is missing {needle:?}; screen:\n{results}"
        );
    }
    assert!(
        results.lines().any(|line| row_text(line).starts_with('>')
            && line.contains("Yash")
            && line.contains("Asterion Motorsport")),
        "the player row carries the > marker in 256-colour mode:\n{results}"
    );
    let rows = results
        .lines()
        .filter(|line| TEAMS.iter().any(|team| line.contains(team.name)))
        .count();
    assert!(
        rows >= 20,
        "all 20 classification rows with team names stay visible in 256 colours:\n{results}"
    );
    let tail = String::from_utf8_lossy(&session.raw[before_results..]).into_owned();
    assert!(
        tail.contains("\x1b[48;5;160m"),
        "256-colour red highlight background missing from the results screen"
    );
    assert!(
        !tail.contains("\x1b[38;2;") && !tail.contains("\x1b[48;2;"),
        "256-colour fallback must not emit 24-bit escapes on results screens"
    );
    assert!(
        tail.contains("\x1b[38;5;"),
        "256-colour foreground escapes missing from the results screen"
    );

    session.send(b"\r");
    session.wait_for_screen(&["Terminal Formula Racing", "Quick Race", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

/// Seeds a Player profile with two Time Trial records and their Ghosts:
/// Monza Dry 1:42.345 and Monaco Heavy rain 1:32.500. Every other circuit and
/// Weather preset slot stays empty.
fn seed_records_profile(dir: &Path, name: &str) {
    let mut profile = Profile::new(name).expect("valid name");
    for (track, weather, lap_ms, sectors, ticks) in [
        (
            TrackId::Monza,
            WeatherPreset::Dry,
            102_345u64,
            [34_123u64, 38_456, 29_766],
            8usize,
        ),
        (
            TrackId::Monaco,
            WeatherPreset::HeavyRain,
            92_500,
            [30_100, 32_200, 30_200],
            12,
        ),
    ] {
        let log = InputLog {
            preset: Preset::Advanced,
            calibration: SteeringCalibration::X,
            substeps: engine::DEFAULT_SUBSTEPS,
            seed: 130,
            track,
            weather,
            compound: weather.starting_compound(Compound::Medium),
            actions: vec![ActionState::default(); ticks],
        };
        assert!(
            profile
                .records
                .submit_lap(track, weather, true, lap_ms, sectors, &log)
                .expect("record stored in the seeded profile")
        );
    }
    profile
        .save_to_dir(dir)
        .expect("save the seeded Player profile");
}

fn open_records(session: &mut TerminalSession) {
    session.wait_for_screen(&["Player profile: Yash", "Records", "Settings"]);
    for _ in 0..MENU_RECORDS {
        session.send(DOWN);
    }
    session.wait_until("Records highlighted on the main menu", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Records"))
    });
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Records",
        "Player profile: Yash",
        "Circuit",
        "Weather preset",
        "Best lap",
        "S1",
        "S2",
        "S3",
        "Esc or Enter back to the main menu",
    ]);
}

#[test]
fn records_screen_lists_every_circuit_and_weather_preset_from_the_profile() {
    let dir = TempDir::new("records-screen");
    seed_records_profile(dir.path(), "Yash");
    let mut session = TerminalSession::spawn_in(dir.path());
    open_records(&mut session);
    let screen = session.parser.screen().contents();

    // Every shipped circuit and Weather preset has a row, in the agreed order.
    for circuit in ["Monza", "Buddh", "COTA", "Suzuka", "Monaco"] {
        let rows = screen
            .lines()
            .filter(|line| row_text(line).starts_with(circuit))
            .count();
        assert_eq!(
            rows, 3,
            "three Weather preset rows for {circuit}:\n{screen}"
        );
    }
    for weather in ["Dry", "Light rain", "Heavy rain"] {
        let rows = screen
            .lines()
            .filter(|line| {
                let row = row_text(line);
                let left = row.split('│').next().unwrap_or(row);
                ["Monza", "Buddh", "COTA", "Suzuka", "Monaco"]
                    .iter()
                    .any(|circuit| left.starts_with(circuit))
                    && left.contains(weather)
            })
            .count();
        assert_eq!(rows, 5, "five rows for {weather}:\n{screen}");
    }

    // Seeded records show their lap and sector times on one row.
    let monza_dry = screen
        .lines()
        .find(|line| {
            let left = left_cell(line);
            left.starts_with("Monza") && left.contains("Dry")
        })
        .expect("Monza Dry row");
    for value in ["1:42.345", "34.123", "38.456", "29.766"] {
        assert!(
            monza_dry.contains(value),
            "Monza Dry row missing {value}: {monza_dry}"
        );
    }
    let monaco_heavy = screen
        .lines()
        .find(|line| {
            let left = left_cell(line);
            left.starts_with("Monaco") && left.contains("Heavy rain")
        })
        .expect("Monaco Heavy rain row");
    for value in ["1:32.500", "30.100", "32.200", "30.200"] {
        assert!(
            monaco_heavy.contains(value),
            "Monaco Heavy rain row missing {value}: {monaco_heavy}"
        );
    }
    // Empty slots show dashes for the best lap and every sector.
    let buddh_dry = screen
        .lines()
        .find(|line| {
            let left = left_cell(line);
            left.starts_with("Buddh") && left.contains("Dry")
        })
        .expect("Buddh Dry row");
    assert!(buddh_dry.contains("-:--.---"), "{buddh_dry}");
    let sector_dashes = buddh_dry.replace("-:--.---", "");
    assert_eq!(sector_dashes.matches("--.---").count(), 3, "{buddh_dry}");

    // Esc returns to the main menu with Records still highlighted.
    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    assert!(
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Records")),
        "Records row stays selected:\n{}",
        session.screen()
    );
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn records_and_ghost_persist_across_restarts_in_textmode() {
    let dir = TempDir::new("records-persist-textmode");
    seed_records_profile(dir.path(), "Yash");

    // First launch: the records screen reads the profile, and the Monza Dry
    // Time Trial loads the stored Ghost alongside the player.
    let mut first = TerminalSession::spawn_in(dir.path());
    open_records(&mut first);
    assert!(first.screen().contains("1:42.345"));
    first.send(ESC);
    first.wait_for_screen(&["Press q to quit"]);
    // Records stays selected after Esc; move back up to Time Trial.
    for _ in 0..MENU_RECORDS {
        first.send(UP);
    }
    first.wait_until("Time Trial highlighted", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Time Trial"))
    });
    enter_monza_session(&mut first);
    first.wait_for_screen(&["GHOST", "FLAGS"]);
    assert!(
        first
            .screen()
            .contains("130R | Monza | Time Trial | Advanced | Asterion Motorsport"),
        "HUD title names the chosen team:\n{}",
        first.screen()
    );
    first.send(ESC);
    first.wait_for_screen(&["PAUSED", "Session clock frozen."]);
    first.send(b"q");
    first.wait_for_screen(&["Quit session?"]);
    first.send(b"y");
    first.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    first.send(b"q");
    let status = first.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    first.drain_output();
    first.assert_terminal_restored();

    // Second launch from the same config directory: records and Ghost are
    // still there.
    let saved = Profile::load_from_dir(dir.path())
        .expect("load saved profile")
        .expect("profile exists");
    assert_eq!(
        saved
            .records
            .best_lap_ms(TrackId::Monza, WeatherPreset::Dry),
        Some(102_345)
    );
    let mut second = TerminalSession::spawn_in(dir.path());
    open_records(&mut second);
    let screen = second.screen();
    assert!(screen.contains("1:42.345"), "{screen}");
    assert!(screen.contains("1:32.500"), "{screen}");
    second.send(ESC);
    second.wait_for_screen(&["Press q to quit"]);
    for _ in 0..MENU_RECORDS {
        second.send(UP);
    }
    second.wait_until("Time Trial highlighted", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Time Trial"))
    });
    enter_monza_session(&mut second);
    second.wait_for_screen(&["GHOST", "FLAGS"]);
    second.send(ESC);
    second.wait_for_screen(&["PAUSED", "Session clock frozen."]);
    second.send(b"q");
    second.wait_for_screen(&["Quit session?"]);
    second.send(b"y");
    second.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    second.send(b"q");
    let status = second.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    second.drain_output();
    second.assert_terminal_restored();
}

#[test]
fn time_trial_setup_offers_team_selection_and_persists_it() {
    let dir = TempDir::new("time-trial-team");
    seed_profile(dir.path(), "Yash");
    let mut session = TerminalSession::spawn_in(dir.path());
    session.wait_for_screen(&["Player profile: Yash", "Time Trial", "Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select circuit", "> Monza"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select scheme",
        "Circuit: Monza",
        "Team: Asterion Motorsport",
        "Left/Right team",
    ]);

    // Right cycles to the next fictional team and saves the choice.
    session.send(RIGHT);
    session.wait_for_screen(&["Team: Boreal Racing"]);
    let saved = Profile::load_from_dir(dir.path())
        .expect("load profile")
        .expect("profile exists");
    assert_eq!(saved.settings.team, 1);
    // Left cycles back; Right again returns to Boreal for this session.
    session.send(LEFT);
    session.wait_for_screen(&["Team: Asterion Motorsport"]);
    session.send(RIGHT);
    session.wait_for_screen(&["Team: Boreal Racing"]);

    // The team carries through Weather and Compound pickers into the session.
    session.send(b"\r");
    session.wait_for_screen(&["Select weather", "Team: Boreal Racing", "Enter next"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select starting Compound",
        "Team: Boreal Racing",
        "Enter start",
    ]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Beginner | Boreal Racing",
        "SPEED",
    ]);
    session.send(ESC);
    session.wait_for_screen(&["PAUSED", "Session clock frozen."]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();

    // Relaunch: the Scheme picker shows the saved team.
    let mut second = TerminalSession::spawn_in(dir.path());
    second.wait_for_screen(&["Press q to quit"]);
    second.send(b"\r");
    second.wait_for_screen(&["Select circuit", "> Monza"]);
    second.send(b"\r");
    second.wait_for_screen(&["Select scheme", "Team: Boreal Racing"]);
    second.send(ESC);
    second.wait_for_screen(&["Select circuit"]);
    second.send(ESC);
    second.wait_for_screen(&["Press q to quit"]);
    second.send(b"q");
    assert_eq!(second.wait_for_exit().exit_code(), 0);
}

#[test]
fn completed_valid_lap_writes_the_record_and_ghost_to_the_profile_for_the_next_run() {
    let dir = TempDir::new("record-write-restart");
    seed_profile(dir.path(), "Yash");
    let config_dir = dir.path().to_str().expect("utf-8 temp config dir");
    // Debug-build hook: start 30 m before the line rolling, so a valid lap
    // completes in under a second through the real Time Trial loop.
    let mut first = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config_dir),
        ("130R_TEST_LAP_START", "1"),
    ]);
    enter_monza_session(&mut first);
    first.wait_for_screen(&["LAST 0:00.", "BEST 0:00."]);
    // The record and Ghost are saved atomically as soon as the lap completes,
    // while the session is still running.
    let saved = Profile::load_from_dir(dir.path())
        .expect("load saved profile")
        .expect("profile written");
    let record = saved
        .records
        .get(TrackId::Monza, WeatherPreset::Dry)
        .expect("Monza Dry record stored by the Time Trial session");
    assert!(
        (400..=1_500).contains(&record.lap_ms),
        "short rolling lap time {}",
        record.lap_ms
    );
    assert_eq!(record.sector_ms.iter().sum::<u64>(), record.lap_ms);
    let ghost_log = record.ghost.to_log().expect("stored Ghost decompresses");
    assert_eq!(ghost_log.track, TrackId::Monza);
    assert_eq!(ghost_log.weather, WeatherPreset::Dry);
    assert_eq!(ghost_log.actions.len() as u64 * 2, record.lap_ms);
    assert!(
        fs::read_to_string(profile_path(dir.path()))
            .expect("read profile")
            .contains("\"records\"")
    );
    // No temporary or sidecar file is left in the config directory.
    let entries: Vec<String> = fs::read_dir(dir.path())
        .expect("read config dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("utf-8")
        })
        .collect();
    assert_eq!(entries, vec!["profile.json".to_string()]);

    first.send(ESC);
    first.wait_for_screen(&["PAUSED", "Session clock frozen."]);
    first.send(b"q");
    first.wait_for_screen(&["Quit session?"]);
    first.send(b"y");
    first.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    first.send(b"q");
    let status = first.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    first.drain_output();
    first.assert_terminal_restored();

    // Fresh process with no hook: the Records screen shows the saved lap and
    // sectors, and the Monza Dry Time Trial loads the saved Ghost.
    let mut second = TerminalSession::spawn_in(dir.path());
    open_records(&mut second);
    let screen = second.screen();
    let monza_dry = screen
        .lines()
        .find(|line| {
            let left = left_cell(line);
            left.starts_with("Monza") && left.contains("Dry")
        })
        .expect("Monza Dry row");
    assert!(
        monza_dry.contains("0:00."),
        "saved lap time on the records row: {monza_dry}"
    );
    assert!(
        !monza_dry.contains("--.---"),
        "saved sectors replace the dashes: {monza_dry}"
    );
    second.send(ESC);
    second.wait_for_screen(&["Press q to quit"]);
    for _ in 0..MENU_RECORDS {
        second.send(UP);
    }
    second.wait_until("Time Trial highlighted", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Time Trial"))
    });
    enter_monza_session(&mut second);
    second.wait_for_screen(&["GHOST", "FLAGS"]);
    second.send(ESC);
    second.wait_for_screen(&["PAUSED", "Session clock frozen."]);
    second.send(b"q");
    second.wait_for_screen(&["Quit session?"]);
    second.send(b"y");
    second.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    second.send(b"q");
    let status = second.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    second.drain_output();
    second.assert_terminal_restored();
}

// ---------------------------------------------------------------------------
// Grand Prix (Textmode): setup, Qualifying, qualifying results, grid, race
// and both classifications.
// ---------------------------------------------------------------------------

fn open_grand_prix_setup(session: &mut TerminalSession) {
    session.wait_for_screen(&[
        "Player profile: Yash",
        "Time Trial",
        "Quick Race",
        "Grand Prix",
        "Settings",
    ]);
    for _ in 0..MENU_GRAND_PRIX {
        session.send(DOWN);
    }
    session.wait_until("Grand Prix highlighted on the main menu", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Grand Prix"))
    });
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Grand Prix - Setup",
        "Player profile: Yash",
        "Qualifying first",
        "Enter start Qualifying",
    ]);
}

#[test]
fn grand_prix_setup_lists_quick_race_options_without_grid_slot_and_changes_them() {
    let dir = TempDir::new("grand-prix-setup");
    seed_profile(dir.path(), "Yash");
    let mut session = TerminalSession::spawn_in(dir.path());
    open_grand_prix_setup(&mut session);
    let screen = session.parser.screen().contents();
    for needle in [
        "Circuit",
        "Monza",
        "Scheme",
        "Beginner",
        "Race distance",
        "Short",
        "3 laps",
        "AI difficulty",
        "Pro",
        "Weather preset",
        "Dry",
        "Starting Compound",
        "Medium",
        "Team",
        "Asterion Motorsport",
        "teammate M. Quintero",
        "one out-lap and one timed flying lap set the grid",
        "Enter start Qualifying",
    ] {
        assert!(
            screen.contains(needle),
            "Grand Prix setup is missing {needle:?}; screen:\n{screen}"
        );
    }
    assert!(
        !screen.contains("Grid slot"),
        "Grand Prix setup has no Grid slot row (Qualifying sets the grid); screen:\n{screen}"
    );
    assert!(
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Circuit")),
        "the first row is highlighted; screen:\n{screen}"
    );

    // Circuit: Right cycles Monza -> Buddh; Full on Buddh shows 60 laps.
    session.send(RIGHT);
    session.wait_for_screen(&["Buddh"]);
    session.send(DOWN); // Scheme
    session.send(DOWN); // Race distance
    session.send(RIGHT); // Standard
    session.wait_for_screen(&["Standard", "5 laps"]);
    session.send(RIGHT); // Full
    session.wait_for_screen_within(Duration::from_secs(3), &["Full", "60 laps (official)"]);
    session.send(DOWN); // AI difficulty
    session.send(LEFT); // Rookie
    session.wait_for_screen(&["Rookie"]);
    session.send(DOWN); // Weather preset
    session.send(RIGHT); // Light rain forces intermediates
    session.wait_for_screen(&["Light rain", "Intermediate", "forced by Light rain"]);
    session.send(DOWN); // Starting Compound is forced in the wet
    session.send(LEFT);
    session.wait_for_screen(&["Intermediate", "forced by Light rain"]);
    session.send(UP);
    session.send(RIGHT); // Heavy rain forces wets
    session.wait_for_screen(&["Heavy rain", "Wet", "forced by Heavy rain"]);
    session.send(DOWN);
    session.send(DOWN); // Team
    session.wait_for_screen(&["> Team", "Asterion Motorsport", "teammate M. Quintero"]);
    session.send(RIGHT);
    session.wait_for_screen(&["Boreal Racing", "teammate K. Vale"]);
    // Down from Team stops on Team: there is no Grid slot row below it.
    session.send(DOWN);
    session.wait_for_screen(&["> Team", "Boreal Racing"]);
    // Back to Scheme (row 1): switch Beginner -> Advanced.
    for _ in 0..5 {
        session.send(UP);
    }
    session.wait_for_screen(&["> Scheme", "Beginner"]);
    session.send(RIGHT);
    session.wait_for_screen(&["Advanced", "aids off, full 2026 controls"]);

    // Esc returns to the main menu with Grand Prix still highlighted.
    session.send(ESC);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    assert!(
        session
            .parser
            .screen()
            .contents()
            .lines()
            .any(|line| row_text(line).starts_with("> Grand Prix")),
        "Grand Prix stays highlighted on the main menu"
    );
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn grand_prix_qualifying_pause_freezes_the_clock_and_quit_abandons_the_grand_prix() {
    let dir = TempDir::new("grand-prix-qualify-quit");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session =
        TerminalSession::spawn(&[("130R_CONFIG_DIR", config), ("130R_QUALIFY_SHORT", "1")]);
    open_grand_prix_setup(&mut session);
    session.send(b"\r");
    session.wait_for_screen_within(Duration::from_secs(5), &["PHASE OUT LAP", "LAP 1/2"]);

    // Pause: the Qualifying clock freezes and the pause panel shows.
    session.send(ESC);
    session.wait_for_screen(&["PAUSED", "Qualifying clock frozen.", "Q    Quit session"]);
    let paused_before = session.parser.screen().contents();
    assert!(paused_before.contains("PHASE OUT LAP"));
    session.pump_for(Duration::from_millis(400));
    let paused_after = session.parser.screen().contents();
    assert_eq!(
        paused_before, paused_after,
        "the Qualifying clock and screen stay frozen while paused"
    );

    // Esc resumes; Esc again pauses and Q then Y abandons the Grand Prix.
    session.send(ESC);
    session.wait_until("resumed from pause", |screen| {
        screen.contains("PHASE OUT LAP") && !screen.contains("PAUSED")
    });
    session.send(ESC);
    session.wait_for_screen(&["PAUSED"]);
    session.send(b"q");
    session.wait_for_screen(&[
        "Quit session?",
        "Your Qualifying time will be lost.",
        "Y    Quit to main menu",
    ]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    assert!(
        session
            .parser
            .screen()
            .contents()
            .lines()
            .any(|line| row_text(line).starts_with("> Grand Prix")),
        "quitting Qualifying returns to the main menu with Grand Prix highlighted"
    );
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn grand_prix_textmode_runs_qualifying_out_lap_flying_lap_results_grid_race_and_both_classifications()
 {
    let dir = TempDir::new("grand-prix-textmode");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_QUALIFY_SHORT", "1"),
        ("130R_RACE_FINAL_LAP", "1"),
        ("130R_RACE_SEED", "130"),
    ]);
    open_grand_prix_setup(&mut session);
    // Defaults: Monza, Beginner, Short, Pro, Dry, Medium, Asterion Motorsport.
    session.send(b"\r");

    // Qualifying HUD: the title, the out-lap phase, lap 1/2 and the running
    // out-lap timer (80 km/h rolling start at the pit exit, shortened by the
    // debug hook to 70 m before the line).
    session.wait_for_screen_within(
        Duration::from_secs(5),
        &[
            "130R | Monza | Grand Prix Qualifying | Beginner | Pro | Yash (Asterion Motorsport)",
            "PHASE OUT LAP",
            "LAP 1/2",
            "TIME 0:0",
            "OUT LAP -:--.---",
            "TYRE Medium 0%",
            "WEATHER Dry",
        ],
    );
    let out_lap_screen = session.parser.screen().contents();
    assert!(
        out_lap_screen
            .lines()
            .any(|line| line.contains("FLAGS  OUT LAP")),
        "the Qualifying flags row marks the out-lap; screen:\n{out_lap_screen}"
    );
    assert!(
        !out_lap_screen.contains("LAP INVALID"),
        "a clean out-lap is not invalid; screen:\n{out_lap_screen}"
    );

    // Hold W: the out-lap ends at the line and the flying lap starts. The
    // timer restarts from zero and the completed out-lap time is shown.
    session.hold_keys_until(
        b"w",
        Duration::from_secs(8),
        &["PHASE FLYING LAP", "LAP 2/2", "FLAGS  FLYING LAP"],
    );
    let flying_screen = session.parser.screen().contents();
    assert!(
        flying_screen.contains("OUT LAP 0:0"),
        "the flying lap HUD keeps the out-lap time; screen:\n{flying_screen}"
    );
    assert!(
        flying_screen.contains("TIME 0:0"),
        "the flying lap timer runs from zero; screen:\n{flying_screen}"
    );

    // Hold W to the line: the flying lap completes and the Qualifying
    // classification screen lists all 20 cars; the player's short clean flying
    // lap takes pole.
    session.hold_keys_until(
        b"w",
        Duration::from_secs(8),
        &[
            "Grand Prix · Qualifying classification · Monza",
            "Press Enter to start the race.",
            "Esc/Q menu",
            "Ctrl-C quit",
        ],
    );
    let qualifying = session.parser.screen().contents();
    for needle in [
        "Terminal Formula Racing",
        "Player profile: Yash",
        "■ Asterion Motorsport",
        "Sound: On",
        "Grand Prix · Qualifying classification · Monza",
        "QUALIFYING SUMMARY",
        "Circuit: Monza",
        "Race distance: Short (3 laps)",
        "AI difficulty: Pro",
        "Weather preset: Dry",
        "GRID",
        "DRIVER",
        "TEAM",
        "TIME",
        "Yash",
        "Y. Takeda",
        "Onyx Competition",
        "M. Quintero",
        "Asterion Motorsport",
        "POLE SITTER",
        "YOUR GRID",
        "Grid slot: P1 of 20",
        "Press Enter to start the race.",
        "Esc/Q menu",
        "Ctrl-C quit",
    ] {
        assert!(
            qualifying.contains(needle),
            "Qualifying classification is missing {needle:?}; screen:\n{qualifying}"
        );
    }
    let player_row = qualifying
        .lines()
        .find(|line| row_text(line).starts_with('>'))
        .expect("the player's Qualifying row carries the > marker");
    assert!(
        row_text(player_row).starts_with("> 1 ") && player_row.contains("Yash"),
        "the clean flying lap puts the player on pole; row:\n{player_row}"
    );
    assert!(
        player_row.contains("0:0"),
        "the pole row shows the flying lap time; row:\n{player_row}"
    );

    // Enter starts the race from the Qualifying grid: the player is P1.
    session.send(b"\r");
    session.wait_for_screen_within(
        Duration::from_secs(5),
        &[
            "130R | Monza | Grand Prix | Beginner | Pro | Yash (Asterion Motorsport)",
            "PRE-START",
            "○ ○ ○ ○ ○",
        ],
    );
    session.hold_keys_until(
        b"w",
        Duration::from_secs(14),
        &["POS", "LAP 3/3", "FINAL LAP", "LIGHTS OUT"],
    );
    let race_hud = session.parser.screen().contents();
    assert!(
        race_hud.contains("POS 1/20"),
        "the Grand Prix race starts the player on pole from Qualifying; screen:\n{race_hud}"
    );

    // Hold W to the flag: the race results screen shows the Grand Prix race
    // classification and leads on to the Qualifying classification.
    session.hold_keys_until(
        b"w",
        Duration::from_secs(12),
        &[
            "Grand Prix · Results · Monza",
            "Press Enter for the Qualifying classification.",
        ],
    );
    let results = session.parser.screen().contents();
    for needle in [
        "Terminal Formula Racing",
        "Player profile: Yash",
        "■ Asterion Motorsport",
        "Grand Prix · Results · Monza",
        "RACE SUMMARY",
        "Circuit: Monza",
        "Race distance: Short (3 laps)",
        "AI difficulty: Pro",
        "Weather preset: Dry",
        "POS",
        "DRIVER",
        "TEAM",
        "TIME / GAP",
        "BEST LAP",
        "Yash",
        "R. Delacroix",
        "Meridian Motori",
        "FASTEST LAP",
        "Press Enter for the Qualifying classification.",
    ] {
        assert!(
            results.contains(needle),
            "Grand Prix race results are missing {needle:?}; screen:\n{results}"
        );
    }
    assert!(
        results
            .lines()
            .any(|line| row_text(line).starts_with('>') && line.contains("Yash")),
        "the player's race row carries the > marker; screen:\n{results}"
    );

    // Enter shows the Qualifying classification again after the race.
    session.send(b"\r");
    session.wait_for_screen(&[
        "Grand Prix · Qualifying classification · Monza",
        "Press Enter to return to the main menu.",
        "Esc/Q menu",
        "Ctrl-C quit",
    ]);
    let qualifying_after = session.parser.screen().contents();
    assert!(
        qualifying_after.contains("Y. Takeda")
            && qualifying_after
                .lines()
                .any(|line| row_text(line).starts_with("> 1 ") && line.contains("Yash")),
        "the Qualifying classification after the race shows the same grid; screen:\n{qualifying_after}"
    );

    // Enter returns to the main menu with Grand Prix highlighted; q quits.
    session.send(b"\r");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    assert!(
        session
            .parser
            .screen()
            .contents()
            .lines()
            .any(|line| row_text(line).starts_with("> Grand Prix")),
        "Grand Prix stays highlighted on the main menu"
    );
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn grand_prix_invalidated_flying_lap_shows_warning_no_time_and_starts_last() {
    let dir = TempDir::new("grand-prix-invalid-lap");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_QUALIFY_SHORT", "1"),
        ("130R_QUALIFY_INVALID", "1"),
        ("130R_RACE_FINAL_LAP", "1"),
        ("130R_RACE_SEED", "130"),
    ]);
    open_grand_prix_setup(&mut session);
    session.send(b"\r");
    session.wait_for_screen_within(
        Duration::from_secs(5),
        &["PHASE OUT LAP", "LAP 1/2", "FLAGS  OUT LAP"],
    );

    // Hold W through the out-lap. The flying-lap start is off the track, so
    // Track limits invalidate the flying lap: the HUD shows the invalid
    // warning and the timer turns to the invalid state.
    session.hold_keys_until(
        b"w",
        Duration::from_secs(8),
        &["PHASE FLYING LAP", "LAP 2/2", "LAP INVALID - NO TIME"],
    );
    let invalid_screen = session.parser.screen().contents();
    assert!(
        invalid_screen.contains("FLYING LAP")
            && invalid_screen.contains("LAP INVALID - NO TIME")
            && invalid_screen.contains("OFF TRACK"),
        "the flying-lap HUD warns that the invalidated lap gives no time; screen:\n{invalid_screen}"
    );

    // Keep holding W across the line: the Qualifying classification gives the
    // player no time and grid position 20.
    session.hold_keys_until(
        b"w",
        Duration::from_secs(8),
        &[
            "Grand Prix · Qualifying classification · Monza",
            "Press Enter to start the race.",
            "NO TIME",
            "Esc/Q menu",
            "Ctrl-C quit",
        ],
    );
    let qualifying = session.parser.screen().contents();
    for needle in [
        "Grid slot: P20 of 20",
        "Time: NO TIME",
        "Lap invalidated by Track limits",
    ] {
        assert!(
            qualifying.contains(needle),
            "the invalidated Qualifying summary is missing {needle:?}; screen:\n{qualifying}"
        );
    }
    let player_row = qualifying
        .lines()
        .find(|line| row_text(line).starts_with('>'))
        .expect("the player's Qualifying row carries the > marker");
    assert!(
        row_text(player_row).starts_with(">20 ") && player_row.contains("Yash"),
        "an invalidated flying lap starts the player last (P20); row:\n{player_row}"
    );
    assert!(
        player_row.contains("NO TIME"),
        "the invalidated lap shows NO TIME; row:\n{player_row}"
    );
    assert!(
        !qualifying
            .lines()
            .any(|line| row_text(line).starts_with('>')
                && line.contains("Yash")
                && line.contains("0:")),
        "no counted time appears on the player's row; screen:\n{qualifying}"
    );

    // Enter starts the race from P20 on the grid.
    session.send(b"\r");
    session.wait_for_screen_within(
        Duration::from_secs(5),
        &[
            "130R | Monza | Grand Prix | Beginner | Pro | Yash (Asterion Motorsport)",
            "PRE-START",
        ],
    );
    session.hold_keys_until(
        b"w",
        Duration::from_secs(14),
        &["POS", "LAP 3/3", "FINAL LAP", "LIGHTS OUT"],
    );
    let race_hud = session.parser.screen().contents();
    assert!(
        race_hud.contains("POS 20/20"),
        "with no Qualifying time the player starts P20 of 20; screen:\n{race_hud}"
    );

    // Ctrl-C quits the app cleanly from the race and restores the terminal.
    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

// ---------------------------------------------------------------------------
// Career
// ---------------------------------------------------------------------------

/// Highlights the Career row (fourth) on the main menu.
fn highlight_career_menu(session: &mut TerminalSession) {
    session.wait_for_screen(&[
        "Player profile: Yash",
        "Time Trial",
        "Quick Race",
        "Grand Prix",
        "Career",
        "Records",
        "Settings",
        "Quit",
    ]);
    for _ in 0..MENU_CAREER {
        session.send(DOWN);
    }
    session.wait_until("Career highlighted on the main menu", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Career"))
    });
}

fn open_career_menu(session: &mut TerminalSession) {
    highlight_career_menu(session);
    session.send(b"\r");
}

fn read_career_profile(dir: &Path) -> Career {
    Profile::load_from_dir(dir)
        .expect("profile loads")
        .expect("profile exists")
        .career
        .expect("an active Career is saved")
}

#[test]
fn career_setup_offers_all_teams_difficulties_and_distances_and_esc_returns_to_the_menu() {
    let dir = TempDir::new("career-setup");
    seed_profile(dir.path(), "Yash");
    let mut session = TerminalSession::spawn_in(dir.path());
    open_career_menu(&mut session);
    session.wait_for_screen(&[
        "130R - Career - New Career setup",
        "Player profile: Yash",
        "Asterion Motorsport",
        "teammate M. Quintero",
        "Beginner",
        "Short",
        "3 laps",
        "Pro",
        "Medium",
        "Locked for the season",
        "Calendar: Monza, Suzuka, Monaco, COTA, Buddh",
        "Dry 60%, Light rain 20%, Heavy rain 20%",
        "Enter start Career   Esc back",
    ]);
    assert!(
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Team")),
        "Team is highlighted by default; screen:\n{}",
        session.screen()
    );

    // All ten fictional teams cycle on the Team row.
    for team in TEAMS.iter().skip(1) {
        session.send(RIGHT);
        session.wait_for_screen(&[team.name, team.drivers[1]]);
    }
    session.send(RIGHT);
    session.wait_for_screen(&["Asterion Motorsport", "teammate M. Quintero"]);

    // Scheme.
    session.send(DOWN);
    session.wait_for_screen(&["> Scheme"]);
    session.send(RIGHT);
    session.wait_for_screen(&["Advanced", "aids off, full 2026 controls"]);
    session.send(LEFT);
    session.wait_for_screen(&["Beginner", "aids on, full racing line, WASD plus Boost"]);

    // Race distance: Short, Standard, Full (official lap count per circuit).
    session.send(DOWN);
    session.wait_for_screen(&["> Race distance", "Short", "3 laps"]);
    session.send(RIGHT);
    session.wait_for_screen(&["Standard", "5 laps"]);
    session.send(RIGHT);
    session.wait_for_screen(&["Full", "official lap count per circuit"]);
    session.send(RIGHT);
    session.wait_for_screen(&["Short", "3 laps"]);

    // AI difficulty: Rookie, Pro, Expert, Legend.
    session.send(DOWN);
    session.wait_for_screen(&["> AI difficulty", "Pro", "balanced (default)"]);
    session.send(RIGHT);
    session.wait_for_screen(&["Expert", "faster, more consistent"]);
    session.send(RIGHT);
    session.wait_for_screen(&["Legend", "fastest, most consistent"]);
    session.send(RIGHT);
    session.wait_for_screen(&["Rookie", "slower, less consistent, more mistakes"]);
    session.send(RIGHT);
    session.wait_for_screen(&["Pro", "balanced (default)"]);

    // Dry Starting Compound.
    session.send(DOWN);
    session.wait_for_screen(&[
        "> Starting Compound",
        "Medium",
        "balanced grip and wear (default)",
    ]);
    session.send(RIGHT);
    session.wait_for_screen(&["Hard", "least dry grip, slowest Tyre wear"]);
    session.send(LEFT);
    session.wait_for_screen(&["Medium", "balanced grip and wear (default)"]);

    // Esc leaves setup without creating a Career and keeps Career highlighted.
    session.send(ESC);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    assert!(
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Career")),
        "Career stays highlighted on the main menu"
    );
    assert!(
        Profile::load_from_dir(dir.path())
            .unwrap()
            .unwrap()
            .career
            .is_none(),
        "backing out of setup creates no Career"
    );
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn career_textmode_runs_setup_intro_weather_qualifying_classification_race_results_and_standings() {
    let dir = TempDir::new("career-textmode");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_QUALIFY_SHORT", "1"),
        ("130R_RACE_FINAL_LAP", "1"),
        ("130R_RACE_SEED", "130"),
    ]);
    open_career_menu(&mut session);
    session.wait_for_screen(&[
        "130R - Career - New Career setup",
        "Asterion Motorsport",
        "Enter start Career   Esc back",
    ]);
    session.send(b"\r");

    // Round intro reveals the seeded weather (Career seed 130 round 1 is
    // Light rain) before Qualifying and shows every locked setting.
    session.wait_for_screen(&[
        "130R - Career - Round 1/5",
        "Player profile: Yash",
        "Circuit: Monza",
        "Weather preset: Light rain (drawn for this round)",
        "Team: Asterion Motorsport (teammate M. Quintero)",
        "Scheme: Beginner",
        "Race distance: Short (3 laps)",
        "AI difficulty: Pro",
        "Starting Compound: Medium (dry rounds; wet rounds force Intermediate or Wet)",
        "Locked for the season",
        "Enter start Qualifying   Esc back to the Career calendar",
    ]);
    let saved = read_career_profile(dir.path());
    assert_eq!(saved.seed, 130);
    assert_eq!(saved.team, 0);
    assert_eq!(saved.difficulty, AiDifficulty::Pro);
    assert_eq!(saved.distance, RaceDistance::Short);
    assert_eq!(saved.current_round(), 0);
    assert_eq!(saved.current_weather(), Some(WeatherPreset::LightRain));
    assert!(saved.rounds.is_empty());
    let raw = fs::read_to_string(profile_path(dir.path())).unwrap();
    assert!(raw.contains("\"schema_version\": 3"), "{raw}");
    assert!(raw.contains("\"pending_weather\": \"light_rain\""), "{raw}");

    // Enter starts Qualifying in the drawn Light rain: intermediates fitted.
    session.send(b"\r");
    session.wait_for_screen_within(
        Duration::from_secs(5),
        &[
            "130R | Monza | Career Qualifying | Beginner | Pro | Yash (Asterion Motorsport)",
            "PHASE OUT LAP",
            "LAP 1/2",
            "TYRE Intermediate 0%",
            "WEATHER Light rain",
        ],
    );
    session.hold_keys_until(
        b"w",
        Duration::from_secs(8),
        &["PHASE FLYING LAP", "LAP 2/2", "FLAGS  FLYING LAP"],
    );
    session.hold_keys_until(
        b"w",
        Duration::from_secs(8),
        &[
            "Career Round 1/5 · Qualifying classification · Monza",
            "Press Enter to start the race.",
            "Esc/Q menu",
            "Ctrl-C quit",
        ],
    );
    let qualifying = session.screen();
    for needle in [
        "Terminal Formula Racing",
        "Player profile: Yash",
        "■ Asterion Motorsport",
        "Sound: On",
        "Career Round 1/5 · Qualifying classification · Monza",
        "QUALIFYING SUMMARY",
        "Circuit: Monza",
        "Race distance: Short (3 laps)",
        "AI difficulty: Pro",
        "Weather preset: Light rain",
        "GRID",
        "DRIVER",
        "TEAM",
        "TIME",
        "Y. Takeda",
        "Onyx Competition",
        "POLE SITTER",
        "YOUR GRID",
        "Grid slot: P1 of 20",
        "Press Enter to start the race.",
    ] {
        assert!(
            qualifying.contains(needle),
            "Career Qualifying classification is missing {needle:?}; screen:\n{qualifying}"
        );
    }
    let player_row = qualifying
        .lines()
        .find(|line| row_text(line).starts_with('>'))
        .expect("the player's Qualifying row carries the > marker");
    assert!(
        row_text(player_row).starts_with("> 1 ") && player_row.contains("Yash"),
        "the clean sprint flying lap puts the player on pole; row:\n{player_row}"
    );

    // Enter starts the Career race from the Qualifying grid with the same
    // Light rain Weather preset (still intermediates).
    session.send(b"\r");
    session.wait_for_screen_within(
        Duration::from_secs(6),
        &[
            "130R | Monza | Career | Beginner | Pro | Yash (Asterion Motorsport)",
            "PRE-START",
            "○ ○ ○ ○ ○",
        ],
    );
    session.hold_keys_until(
        b"w",
        Duration::from_secs(20),
        &["POS", "LAP 3/3", "FINAL LAP", "LIGHTS OUT"],
    );
    let race_hud = session.screen();
    for needle in [
        "POS 1/20",
        "TYRE Intermediate",
        "WEATHER Light rain",
        "130R | Monza | Career | Beginner | Pro | Yash (Asterion Motorsport)",
    ] {
        assert!(
            race_hud.contains(needle),
            "Career race HUD is missing {needle:?}; screen:\n{race_hud}"
        );
    }
    session.hold_keys_until(
        b"w",
        Duration::from_secs(20),
        &[
            "Career Round 1/5 · Results · Monza",
            "Press Enter for the standings.",
        ],
    );
    let results = session.screen();
    for needle in [
        "Terminal Formula Racing",
        "Player profile: Yash",
        "■ Asterion Motorsport",
        "Career Round 1/5 · Results · Monza",
        "RACE SUMMARY",
        "Circuit: Monza",
        "Race distance: Short (3 laps)",
        "AI difficulty: Pro",
        "Weather preset: Light rain",
        "POS",
        "DRIVER",
        "TEAM",
        "TIME / GAP",
        "BEST LAP",
        "Yash",
        "YOUR RACE",
        "Points: +25 pts",
        "FASTEST LAP",
        "Press Enter for the standings.",
    ] {
        assert!(
            results.contains(needle),
            "Career race results are missing {needle:?}; screen:\n{results}"
        );
    }

    // The completed round was locked and auto-saved at the flag, before the
    // results screen: the player won on pole and scored 25 points.
    let saved = read_career_profile(dir.path());
    assert_eq!(saved.current_round(), 1);
    assert_eq!(saved.pending_weather, None);
    let round = saved.round_result(0).expect("round 1 is locked");
    assert_eq!(round.circuit, TrackId::Monza);
    assert_eq!(round.weather, WeatherPreset::LightRain);
    assert_eq!(round.classification.len(), 20);
    assert_eq!(round.classification[0].driver, saved.player_driver());
    assert_eq!(round.classification[0].points, 25);
    let player_line = saved
        .driver_standings()
        .iter()
        .find(|line| line.driver == saved.player_driver())
        .expect("player is in the standings");
    assert_eq!(player_line.points, 25);
    assert_eq!(player_line.finishes[0], 1);
    assert_eq!(saved.champion(), None);

    // Enter moves on to the Career calendar between rounds, then Right cycles
    // the standings tabs.
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Career - Calendar",
        "Player: Yash   Round 2/5 next",
        "Team: Asterion Motorsport (teammate M. Quintero)   Scheme: Beginner",
        "Race distance: Short   AI difficulty: Pro   Starting Compound: Medium (dry)",
        "Calendar: Monza, Suzuka, Monaco, COTA, Buddh (locked in this order)",
        "Round 1/5  Monza",
        "Complete",
        "Winner: Yash",
        "Player: P1 +25 pts",
        "Round 2/5  Suzuka",
        "Upcoming",
        "Championship leader: Yash (25 pts)",
        "Enter start Round 2/5   N new Career   Esc back",
    ]);
    let calendar = session.screen();
    for needle in [
        "Light rain",
        "Round 1/5",
        "Round 2/5  Suzuka",
        "Round 3/5  Monaco",
        "Round 4/5  COTA",
        "Round 5/5  Buddh",
        "Points 25-18-15-12-10-8-6-4-2-1 to the top 10; no fastest-lap point.",
    ] {
        assert!(
            calendar.contains(needle),
            "Career calendar is missing {needle:?}; screen:\n{calendar}"
        );
    }
    session.send(RIGHT);
    session.wait_for_screen(&[
        "130R - Career - Drivers' standings",
        "Round 2/5 next   Player: Yash",
        "POS",
        "DRIVER",
        "TEAM",
        "PTS",
        "WINS",
        "M. Quintero",
        "Asterion Motorsport",
        "Ties: countback",
        "Enter start next round",
    ]);
    let drivers = session.screen();
    assert!(
        drivers.lines().any(|line| row_text(line).starts_with("> 1")
            && line.contains("Yash")
            && line.contains("25")),
        "the player leads the drivers' standings with 25 points; screen:\n{drivers}"
    );
    session.send(RIGHT);
    session.wait_for_screen(&[
        "130R - Career - Teams' standings",
        "Round 2/5 next   Player: Yash",
        "POS",
        "TEAM",
        "PTS",
        "WINS",
        "Enter start next round",
    ]);
    let teams = session.screen();
    assert!(
        teams
            .lines()
            .any(|line| row_text(line).starts_with("> 1") && line.contains("Asterion Motorsport")),
        "Asterion Motorsport leads the teams' standings; screen:\n{teams}"
    );
    session.send(LEFT);
    session.send(LEFT);
    session.wait_for_screen(&["130R - Career - Calendar"]);
    session.send(ESC);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    assert!(
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Career")),
        "leaving the Career calendar returns to the main menu with Career highlighted"
    );
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn career_quit_mid_round_saves_nothing_and_restart_keeps_weather_and_seed() {
    let dir = TempDir::new("career-quit");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_QUALIFY_SHORT", "1"),
        ("130R_RACE_FINAL_LAP", "1"),
        ("130R_RACE_SEED", "130"),
    ]);
    open_career_menu(&mut session);
    session.wait_for_screen(&["130R - Career - New Career setup"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Career - Round 1/5",
        "Circuit: Monza",
        "Weather preset: Light rain (drawn for this round)",
        "Enter start Qualifying",
    ]);
    let revealed_bytes = fs::read(profile_path(dir.path())).unwrap();
    let initial = read_career_profile(dir.path());
    assert_eq!(initial.current_round(), 0);
    assert_eq!(initial.current_weather(), Some(WeatherPreset::LightRain));

    // Enter Qualifying, pause immediately and quit mid-round.
    session.send(b"\r");
    session.wait_for_screen_within(
        Duration::from_secs(5),
        &[
            "PHASE OUT LAP",
            "WEATHER Light rain",
            "TYRE Intermediate 0%",
        ],
    );
    session.send(ESC);
    session.wait_for_screen(&["PAUSED", "Qualifying clock frozen.", "Quit session"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?", "Your Qualifying time will be lost."]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    assert!(
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Career")),
        "quitting Qualifying returns to the main menu with Career highlighted"
    );
    assert_eq!(
        fs::read(profile_path(dir.path())).unwrap(),
        revealed_bytes,
        "quitting mid-round leaves the saved Career untouched"
    );

    // Career reopens on the calendar with Round 1's revealed weather kept;
    // the round intro and Qualifying restart with the same weather and seed.
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Career - Calendar",
        "Round 1/5  Monza",
        "Light rain",
        "Next round (weather drawn)",
        "Enter start Round 1/5",
    ]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Career - Round 1/5",
        "Circuit: Monza",
        "Weather preset: Light rain (drawn for this round)",
        "Enter start Qualifying",
    ]);
    assert_eq!(
        read_career_profile(dir.path()),
        initial,
        "restarting the round keeps the same weather and seed"
    );
    session.send(b"\r");
    session.wait_for_screen_within(
        Duration::from_secs(5),
        &[
            "PHASE OUT LAP",
            "WEATHER Light rain",
            "TYRE Intermediate 0%",
        ],
    );
    // Finish the short Qualifying and quit mid-race from the pre-start.
    session.hold_keys_until(
        b"w",
        Duration::from_secs(8),
        &[
            "Career Round 1/5 · Qualifying classification · Monza",
            "Press Enter to start the race.",
            "Esc/Q menu",
            "Ctrl-C quit",
        ],
    );
    session.send(b"\r");
    session.wait_for_screen_within(
        Duration::from_secs(6),
        &[
            "130R | Monza | Career | Beginner | Pro | Yash (Asterion Motorsport)",
            "PRE-START",
        ],
    );
    session.send(ESC);
    session.wait_for_screen(&["PAUSED", "Race clock frozen."]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?", "The race result will be lost."]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    assert_eq!(
        fs::read(profile_path(dir.path())).unwrap(),
        revealed_bytes,
        "quitting mid-race saves nothing: no round result was locked"
    );
    let after = read_career_profile(dir.path());
    assert_eq!(after.current_round(), 0);
    assert!(after.rounds.is_empty());
    assert_eq!(after.current_weather(), Some(WeatherPreset::LightRain));
    assert_eq!(after, initial);

    // Re-entering still shows the same drawn weather before Qualifying.
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Career - Calendar",
        "Round 1/5  Monza",
        "Light rain",
        "Next round (weather drawn)",
    ]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Career - Round 1/5",
        "Weather preset: Light rain (drawn for this round)",
    ]);
    session.send(ESC);
    session.wait_for_screen(&["130R - Career - Calendar"]);
    session.send(ESC);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn career_new_career_asks_before_overwriting_the_active_career() {
    let dir = TempDir::new("career-overwrite");
    let mut profile = Profile::new("Yash").unwrap();
    let active = Career::new(
        130,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    profile.start_career(active.clone(), false).unwrap();
    profile.save_to_dir(dir.path()).unwrap();

    let mut session = TerminalSession::spawn_in(dir.path());
    open_career_menu(&mut session);
    session.wait_for_screen(&[
        "130R - Career - Calendar",
        "Round 1/5 next",
        "Team: Asterion Motorsport (teammate M. Quintero)",
        "Enter start Round 1/5   N new Career   Esc back",
    ]);
    session.send(b"n");
    session.wait_for_screen(&[
        "130R - Career - Start a new Career?",
        "Active Career: Asterion Motorsport in Round 1/5 with Pro AI difficulty, Short Race distance.",
        "Starting a new Career overwrites the active Career in your Player profile.",
        "Y  Start a new Career",
        "N  Keep the active Career",
    ]);

    // N cancels and keeps the active Career.
    session.send(b"n");
    session.wait_for_screen(&["130R - Career - Calendar", "Asterion Motorsport"]);
    assert_eq!(read_career_profile(dir.path()), active);

    // Y opens setup with a note that it replaces the active Career. Esc backs
    // out without touching the saved Career.
    session.send(b"n");
    session.wait_for_screen(&["130R - Career - Start a new Career?"]);
    session.send(b"y");
    session.wait_for_screen(&[
        "130R - Career - New Career setup",
        "This replaces the active Career in your Player profile after confirmation.",
        "Asterion Motorsport",
        "Enter start Career   Esc back",
    ]);
    session.send(ESC);
    session.wait_for_screen(&["130R - Career - Calendar", "Asterion Motorsport"]);
    assert_eq!(
        read_career_profile(dir.path()),
        active,
        "backing out of setup keeps the active Career"
    );

    // Confirm again, pick a new team and locked settings, then start: the new
    // Career replaces the active one and its Round 1 weather is drawn.
    session.send(b"n");
    session.wait_for_screen(&["130R - Career - Start a new Career?"]);
    session.send(b"y");
    session.wait_for_screen(&["130R - Career - New Career setup"]);
    session.send(RIGHT);
    session.wait_for_screen(&["Boreal Racing", "teammate K. Vale"]);
    session.send(DOWN); // Scheme stays Beginner
    session.send(DOWN); // Race distance
    session.send(RIGHT);
    session.wait_for_screen(&["Standard", "5 laps"]);
    session.send(DOWN); // AI difficulty
    session.send(RIGHT);
    session.wait_for_screen(&["Expert", "faster, more consistent"]);
    session.send(DOWN); // Starting Compound
    session.send(RIGHT);
    session.wait_for_screen(&["Hard", "least dry grip, slowest Tyre wear"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Career - Round 1/5",
        "Circuit: Monza",
        "Weather preset: Light rain (drawn for this round)",
        "Team: Boreal Racing (teammate K. Vale)",
        "Scheme: Beginner",
        "Race distance: Standard (5 laps)",
        "AI difficulty: Expert",
        "Starting Compound: Hard",
    ]);
    let replaced = read_career_profile(dir.path());
    assert_ne!(replaced, active);
    assert_eq!(replaced.seed, 130);
    assert_eq!(replaced.team, 1);
    assert_eq!(replaced.difficulty, AiDifficulty::Expert);
    assert_eq!(replaced.distance, RaceDistance::Standard);
    assert_eq!(replaced.preset, Preset::Beginner);
    assert_eq!(replaced.compound, Compound::Hard);
    assert_eq!(replaced.current_round(), 0);
    assert!(replaced.rounds.is_empty());
    assert_eq!(replaced.current_weather(), Some(WeatherPreset::LightRain));

    // Back to the calendar shows the new locked settings; Esc goes to the
    // main menu and q quits cleanly.
    session.send(ESC);
    session.wait_for_screen(&[
        "130R - Career - Calendar",
        "Team: Boreal Racing (teammate K. Vale)   Scheme: Beginner",
        "Race distance: Standard   AI difficulty: Expert   Starting Compound: Hard (dry)",
    ]);
    session.send(ESC);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn career_full_short_season_completes_five_rounds_with_a_champion() {
    let dir = TempDir::new("career-season");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_QUALIFY_SPRINT", "1"),
        ("130R_RACE_FAST_START", "1"),
        ("130R_RACE_SEED", "9"),
    ]);
    let weather = [
        (WeatherPreset::HeavyRain, "Heavy rain"),
        (WeatherPreset::Dry, "Dry"),
        (WeatherPreset::Dry, "Dry"),
        (WeatherPreset::HeavyRain, "Heavy rain"),
        (WeatherPreset::LightRain, "Light rain"),
    ];
    let circuits = ["Monza", "Suzuka", "Monaco", "COTA", "Buddh"];

    open_career_menu(&mut session);
    session.wait_for_screen(&[
        "130R - Career - New Career setup",
        "Asterion Motorsport",
        "Short",
        "Pro",
        "Enter start Career   Esc back",
    ]);
    session.send(b"\r");

    for (round, ((expected_weather, weather_label), circuit)) in
        weather.iter().zip(circuits).enumerate()
    {
        if round > 0 {
            // The calendar between rounds shows completed results and locks.
            let next_label = format!("Round {}/5 next", round + 1);
            let enter_label = format!(
                "Enter start Round {}/5   N new Career   Esc back",
                round + 1
            );
            session.wait_for_screen(&["130R - Career - Calendar", &next_label, &enter_label]);
            session.send(b"\r");
        }
        let round_title = format!("130R - Career - Round {}/5", round + 1);
        let circuit_line = format!("Circuit: {circuit}");
        let weather_line = format!("Weather preset: {weather_label} (drawn for this round)");
        session.wait_for_screen(&[
            &round_title,
            &circuit_line,
            &weather_line,
            "Team: Asterion Motorsport (teammate M. Quintero)",
            "Scheme: Beginner",
            "Race distance: Short (3 laps)",
            "AI difficulty: Pro",
            "Starting Compound: Medium (dry rounds; wet rounds force Intermediate or Wet)",
            "Enter start Qualifying   Esc back to the Career calendar",
        ]);
        let at_intro = read_career_profile(dir.path());
        assert_eq!(at_intro.current_round(), round);
        assert_eq!(at_intro.current_weather(), Some(*expected_weather));
        assert_eq!(at_intro.rounds.len(), round);

        // Qualifying: shortened laps with the debug sprint hook.
        session.send(b"\r");
        let qualifying_title = format!(
            "130R | {circuit} | Career Qualifying | Beginner | Pro | Yash (Asterion Motorsport)"
        );
        let weather_hud = format!("WEATHER {weather_label}");
        session.wait_for_screen_within(Duration::from_secs(5), &[&qualifying_title, &weather_hud]);
        let classification_title = format!(
            "Career Round {}/5 · Qualifying classification · {circuit}",
            round + 1
        );
        session.hold_keys_until(
            b"w",
            Duration::from_secs(10),
            &[
                &classification_title,
                "Press Enter to start the race.",
                "Esc/Q menu",
                "Ctrl-C quit",
            ],
        );
        let classification = session.screen();
        for needle in [
            format!("Circuit: {circuit}"),
            "Race distance: Short (3 laps)".to_string(),
            "AI difficulty: Pro".to_string(),
            format!("Weather preset: {weather_label}"),
            "Grid slot: P1 of 20".to_string(),
        ] {
            assert!(
                classification.contains(&needle),
                "Qualifying classification is missing {needle:?}; screen:\n{classification}"
            );
        }
        assert!(
            classification
                .lines()
                .any(|line| row_text(line).starts_with("> 1 ") && line.contains("Yash")),
            "the clean sprint lap takes pole; screen:\n{classification}"
        );

        // Race: the fast-start hook puts the player 20 m from the line on the
        // final lap, so the race finishes shortly after Enter.
        session.send(b"\r");
        let results_title = format!("Career Round {}/5 · Results · {circuit}", round + 1);
        let results_weather = format!("Weather preset: {weather_label}");
        session.wait_for_screen_within(
            Duration::from_secs(10),
            &[
                &results_title,
                "Press Enter for the standings.",
                &results_weather,
            ],
        );
        let results = session.screen();
        for needle in [
            "Player profile: Yash",
            "■ Asterion Motorsport",
            "Points: +25 pts",
            "FASTEST LAP",
        ] {
            assert!(
                results.contains(needle),
                "Career results are missing {needle:?}; screen:\n{results}"
            );
        }
        assert!(
            results
                .lines()
                .any(|line| row_text(line).starts_with('>') && line.contains("Yash")),
            "the player's race row carries the > marker; screen:\n{results}"
        );

        // The round was auto-saved and locked before the results appeared.
        let saved = read_career_profile(dir.path());
        assert_eq!(saved.current_round(), round + 1);
        assert_eq!(saved.rounds.len(), round + 1);
        assert_eq!(saved.pending_weather, None);
        let locked = saved.round_result(round).expect("locked round");
        assert_eq!(locked.circuit, CAREER_CALENDAR[round]);
        assert_eq!(locked.weather, *expected_weather);
        assert_eq!(locked.classification[0].driver, saved.player_driver());
        assert_eq!(locked.classification[0].points, 25);
        let player_line = saved
            .driver_standings()
            .iter()
            .find(|line| line.driver == saved.player_driver())
            .expect("player standing");
        assert_eq!(player_line.points, 25 * (round as u32 + 1));
        assert_eq!(player_line.finishes[0], round as u16 + 1);
        assert_eq!(saved.champion().is_some(), round == 4);

        session.send(b"\r");
    }

    // After Round 5 the season end screen shows the champion and the final
    // drivers' standings; Right shows the teams' final standings.
    let finished = read_career_profile(dir.path());
    assert!(finished.is_complete());
    assert_eq!(finished.champion(), Some(finished.player_driver()));
    let team_champion = finished.team_champion().expect("team champion");
    let team_champion_name = selected_team(team_champion).name;
    let teams_champion_line = format!("Teams' champion: {team_champion_name}");
    session.wait_for_screen(&[
        "130R - Career - Season complete",
        "Champion: Yash (125 pts)",
        &teams_champion_line,
        "POS",
        "DRIVER",
        "TEAM",
        "PTS",
        "WINS",
        "Ties: countback   Left/Right standings   Enter back to the main menu   N new Career",
    ]);
    let drivers = session.screen();
    assert!(
        drivers.lines().any(|line| row_text(line).starts_with("> 1")
            && line.contains("Yash")
            && line.contains("125")),
        "the champion leads the final drivers' standings with 125 points; screen:\n{drivers}"
    );
    for team in TEAMS {
        assert!(
            drivers.contains(team.name),
            "the final drivers' standings name every team; missing {}; screen:\n{drivers}",
            team.name
        );
    }
    session.send(RIGHT);
    session.wait_for_screen(&[
        "130R - Career - Season complete",
        "Champion: Yash (125 pts)",
        &teams_champion_line,
        "POS",
        "TEAM",
        "PTS",
        "WINS",
        "Ties: countback (both cars)",
    ]);
    let teams = session.screen();
    let champion_row = teams
        .lines()
        .find(|line| {
            let trimmed = row_text(line);
            (trimmed.starts_with("1 ") || trimmed.starts_with("> 1 "))
                && line.contains(team_champion_name)
        })
        .unwrap_or("");
    assert!(
        !champion_row.is_empty(),
        "the team champion leads the final teams' standings; screen:\n{teams}"
    );
    assert!(
        teams
            .lines()
            .any(|line| row_text(line).starts_with(">") && line.contains("Asterion Motorsport")),
        "the player's team is marked in the teams' standings; screen:\n{teams}"
    );
    let raw = fs::read_to_string(profile_path(dir.path())).unwrap();
    assert!(raw.contains("\"rounds\""), "{raw}");
    assert!(raw.contains("\"standings\""), "{raw}");
    assert!(!raw.contains("\"pending_weather\""), "{raw}");

    session.send(LEFT);
    session.wait_for_screen(&["130R - Career - Season complete", "DRIVER"]);
    session.send(b"\r");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    assert!(
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Career")),
        "the season end screen returns to the main menu with Career highlighted"
    );
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

// ---------------------------------------------------------------------------
// Paddock UI: launch splash, main-menu hub, layout and colour fallback.
// ---------------------------------------------------------------------------

#[test]
fn launch_splash_shows_branding_skips_on_any_key_and_skip_env_skips_it_completely() {
    let dir = TempDir::new("splash");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 temp config dir");

    // With the skip hook off the splash is the first screen; any key skips it.
    let mut session =
        TerminalSession::spawn(&[("130R_CONFIG_DIR", config), ("130R_SKIP_SPLASH", "0")]);
    session.wait_for_screen(&["Terminal Formula Racing", "Press any key to skip"]);
    let splash = session.screen();
    assert!(
        splash.contains('●') || splash.contains('○'),
        "start-light strip missing from the splash:\n{splash}"
    );
    assert!(
        splash.contains('█'),
        "checkered stripe and wordmark blocks missing from the splash:\n{splash}"
    );
    assert!(
        !splash.contains("Time Trial"),
        "the splash must not show the menu yet:\n{splash}"
    );
    session.send(b"x");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit", "DRIVE"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();

    // It also ends on its own after the short animation.
    let mut timed =
        TerminalSession::spawn(&[("130R_CONFIG_DIR", config), ("130R_SKIP_SPLASH", "0")]);
    timed.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    assert!(
        timed.raw_text().contains("Press any key to skip"),
        "the splash must run before auto-advancing to the menu"
    );
    timed.send(b"q");
    assert_eq!(timed.wait_for_exit().exit_code(), 0);
    timed.drain_output();
    timed.assert_terminal_restored();

    // With 130R_SKIP_SPLASH=1 the splash never draws at all.
    let mut skipped =
        TerminalSession::spawn(&[("130R_CONFIG_DIR", config), ("130R_SKIP_SPLASH", "1")]);
    skipped.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    assert!(
        !skipped.raw_text().contains("Press any key to skip"),
        "130R_SKIP_SPLASH=1 must skip the splash completely"
    );
    skipped.send(b"q");
    assert_eq!(skipped.wait_for_exit().exit_code(), 0);
    skipped.drain_output();
    skipped.assert_terminal_restored();
}

#[test]
fn paddock_main_menu_shows_groups_descriptions_live_context_and_info_card() {
    let dir = TempDir::new("paddock-menu");
    seed_records_profile(dir.path(), "Yash");
    let mut session = TerminalSession::spawn_in(dir.path());
    session.wait_for_screen(&[
        "Terminal Formula Racing",
        "Player profile: Yash",
        "■ Asterion Motorsport",
        "Sound: On",
        "DRIVE",
        "GARAGE",
        "Time Trial",
        "Quick Race",
        "Grand Prix",
        "Career",
        "Records",
        "Settings",
        "Quit",
        "A solo session against the clock. Your best",
        "lap is saved as a Ghost.",
        "Career: Start a season",
        "Records: 2/15 records",
        "Sound: On (audio unavailable)",
        "NEXT UP · MONZA",
        "5.793 km · 8 corners · clockwise",
        "Official race distance: 53 laps",
        "Next up: Time Trial at Monza",
        "Controls tip",
        "Press q to quit",
    ]);
    let screen = session.screen();
    assert!(
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Time Trial")),
        "Time Trial is highlighted by default:\n{screen}"
    );
    assert!(
        screen.contains("██") || screen.contains("▓"),
        "the info card draws the mini track map from the track pack:\n{screen}"
    );

    // Moving highlights each hub item and swaps its one-line description.
    session.send(DOWN);
    session.wait_for_screen(&[
        "> Quick Race",
        "Pick circuit, Race distance, AI difficulty and",
        "grid slot, then go straight to lights out.",
    ]);
    session.send(DOWN);
    session.wait_for_screen(&[
        "> Grand Prix",
        "Qualifying sets the grid, then comes the race.",
    ]);
    session.send(DOWN);
    session.wait_for_screen(&[
        "> Career",
        "One season of five Grand Prix rounds with your",
        "team.",
        "Career: Start a season",
    ]);
    session.send(DOWN);
    session.wait_for_screen(&[
        "> Multiplayer",
        "Host or join a live race with 2 to 8 human",
    ]);
    session.send(DOWN);
    session.wait_for_screen(&[
        "> Records",
        "Best laps and sector times for every circuit",
        "Weather preset.",
    ]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();

    // An active Career turns the live context and info card into next-up info.
    let career_dir = TempDir::new("paddock-career-context");
    let mut profile = Profile::new("Yash").expect("valid name");
    let mut career = Career::new(
        130,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    career.reveal_weather();
    profile.start_career(career, false).expect("start Career");
    profile
        .save_to_dir(career_dir.path())
        .expect("save seeded profile");
    let mut career_session = TerminalSession::spawn_in(career_dir.path());
    career_session.wait_for_screen(&[
        "Career: Round 1/5 · Monza · Light rain",
        "Records: 0/15 records",
        "NEXT UP · MONZA",
        "Next up: Career Round 1/5 · Monza · Light rain",
        "> Time Trial",
    ]);
    career_session.send(b"q");
    assert_eq!(career_session.wait_for_exit().exit_code(), 0);
    career_session.drain_output();
    career_session.assert_terminal_restored();
}

#[test]
fn narrow_80x24_menus_keep_every_essential_line_and_use_the_colour_fallback() {
    let dir = TempDir::new("paddock-narrow");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 temp config dir");
    let mut session = TerminalSession::spawn_sized(
        &[("130R_CONFIG_DIR", config), ("COLORTERM", "truecolor")],
        24,
        80,
    );
    session.wait_for_screen(&[
        "Terminal Formula Racing",
        "Yash",
        "■ Asterion Motorsport",
        "Sound: On",
        "DRIVE",
        "GARAGE",
        "Time Trial",
        "Quick Race",
        "Grand Prix",
        "Career",
        "Records",
        "Settings",
        "Quit",
        "A solo session against the clock. Your best lap is saved as a Ghost.",
        "Career: Start a season",
        "Records: 0/15 records",
        "Sound: On (audio unavailable)",
        "Next up: Time Trial at Monza · 5.793 km · 8 corners",
        "Tip: Esc pauses a session; Q then Y returns to the Paddock.",
        "Press q to quit   Ctrl-C quit",
        "> Time Trial",
    ]);
    let screen = session.screen();
    assert!(
        !screen.contains("NEXT UP"),
        "the narrow layout is single column with no right-hand card:\n{screen}"
    );
    assert!(
        screen.lines().all(|line| line.chars().count() <= 80),
        "narrow screen must fit 80 columns:\n{screen}"
    );
    assert!(
        session.raw_text().contains("\x1b[48;2;190;28;36m"),
        "24-bit red selection background missing from the Paddock menu"
    );

    // Circuit picker keeps its mini map, stats, footer hints and all five circuits.
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Time Trial - Select circuit",
        "> Monza",
        "Buddh",
        "COTA",
        "Suzuka",
        "Monaco",
        "5.793 km · 8 corners · clockwise",
        "Official race distance: 53 laps",
        "Up/Down move   Enter start   Esc back",
    ]);
    let picker = session.screen();
    assert!(
        picker.contains("██") || picker.contains("▓"),
        "the narrow circuit card keeps the mini map:\n{picker}"
    );
    for _ in 0..4 {
        session.send(DOWN);
    }
    session.wait_for_screen(&["> Monaco"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Time Trial - Select scheme",
        "Circuit: Monaco",
        "Team: Asterion Motorsport",
        "> Beginner",
        "Advanced",
        "aids on, full racing line, WASD plus Boost",
        "aids off, full 2026 controls",
        "Up/Down move   Left/Right team   Enter next   Esc back",
    ]);
    session.send(ESC);
    session.wait_for_screen(&["Select circuit", "> Monaco"]);
    session.send(ESC);
    session.wait_for_screen(&["Terminal Formula Racing", "Press q to quit"]);
    for _ in 0..MENU_QUICK_RACE {
        session.send(DOWN);
    }
    session.wait_for_screen(&["> Quick Race"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Quick Race - Setup",
        "> Circuit",
        "Monza",
        "Starting Compound",
        "Medium    balanced grip and wear (default)",
        "Pick the circuit for this session.",
        "5.793 km · 8 corners · clockwise",
        "Up/Down move   Left/Right change   Enter start race   Esc back",
    ]);
    session.send(ESC);
    session.wait_for_screen(&["> Quick Race"]);
    for _ in 0..(MENU_SETTINGS - MENU_QUICK_RACE) {
        session.send(DOWN);
    }
    session.wait_for_screen(&["> Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Settings",
        "Rename",
        "Key bindings",
        "Driving keys: WASD",
        "Steering: Calm",
        "Camera: Chase camera",
        "Display: Auto",
        "Resolution: 960×540",
        "Sound: On (audio unavailable)",
        "Volume: 50%",
        "Back",
    ]);
    for _ in 0..2 {
        session.send(DOWN);
    }
    session.wait_for_screen(&["> Driving keys: WASD", "Drive with WASD or the arrow keys."]);
    for _ in 0..5 {
        session.send(DOWN);
    }
    session.wait_for_screen(&["> Sound: On (audio unavailable)"]);
    session.send(b"\r");
    session.wait_for_screen(&["Sound set to Off.", "Sound: Off (audio unavailable)"]);
    session.send(&[0x03]);
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_output();
    session.assert_terminal_restored();

    // 256-colour fallback: no 24-bit escapes, red selection bar uses xterm-256.
    let mut fallback =
        TerminalSession::spawn_sized(&[("130R_CONFIG_DIR", config), ("COLORTERM", "")], 24, 80);
    fallback.wait_for_screen(&["Terminal Formula Racing", "Press q to quit", "DRIVE"]);
    let raw = fallback.raw_text();
    assert!(
        raw.contains("\x1b[48;5;160m"),
        "256-colour selection background missing from the Paddock menu"
    );
    assert!(
        !raw.contains("\x1b[38;2;") && !raw.contains("\x1b[48;2;"),
        "256-colour fallback must not emit 24-bit escapes"
    );
    fallback.send(b"q");
    assert_eq!(fallback.wait_for_exit().exit_code(), 0);
    fallback.drain_output();
    fallback.assert_terminal_restored();
}

#[test]
fn narrow_first_run_records_and_career_tables_fit_80x24() {
    // First run at 80x24: the welcome panel, validation error and field fit.
    let dir = TempDir::new("paddock-narrow-first-run");
    let config = dir.path().to_str().expect("utf-8 temp config dir");
    let mut first = TerminalSession::spawn_sized(&[("130R_CONFIG_DIR", config)], 24, 80);
    first.wait_for_screen(&[
        "Terminal Formula Racing",
        "WELCOME TO 130R",
        "Enter your name (1-16 printable characters):",
        "Enter save   Ctrl-C quit",
    ]);
    first.send(b"\r");
    first.wait_for_screen(&[NAME_ERROR]);
    first.send(b"Yash\r");
    first.wait_for_screen(&["Yash", "DRIVE", "GARAGE", "Press q to quit"]);
    first.send(b"q");
    assert_eq!(first.wait_for_exit().exit_code(), 0);
    first.drain_output();
    first.assert_terminal_restored();

    // Records at 80x24: all 15 circuit × Weather preset rows plus the summary.
    let rec_dir = TempDir::new("paddock-narrow-records");
    seed_records_profile(rec_dir.path(), "Yash");
    let rec_config = rec_dir.path().to_str().expect("utf-8 temp config dir");
    let mut records = TerminalSession::spawn_sized(&[("130R_CONFIG_DIR", rec_config)], 24, 80);
    records.wait_for_screen(&["Terminal Formula Racing", "Records"]);
    for _ in 0..MENU_RECORDS {
        records.send(DOWN);
    }
    records.wait_for_screen(&["> Records"]);
    records.send(b"\r");
    records.wait_for_screen(&[
        "130R - Records",
        "Circuit",
        "Weather preset",
        "Best lap",
        "Monza",
        "Buddh",
        "COTA",
        "Suzuka",
        "Monaco",
        "1:42.345",
        "1:32.500",
        "2/15 records set",
        "Best lap: 1:32.500 (Monaco, Heavy rain)",
        "Esc or Enter back to the main menu",
    ]);
    let screen = records.screen();
    let rows = screen
        .lines()
        .filter(|line| {
            let left = left_cell(line);
            ["Monza", "Buddh", "COTA", "Suzuka", "Monaco"]
                .iter()
                .any(|circuit| left.starts_with(circuit))
        })
        .count();
    assert_eq!(rows, 15, "all 15 table rows fit 80x24:\n{screen}");
    records.send(ESC);
    records.wait_for_screen(&["Press q to quit"]);
    records.send(b"q");
    assert_eq!(records.wait_for_exit().exit_code(), 0);
    records.drain_output();
    records.assert_terminal_restored();

    // Career calendar and 20-row standings at 80x24.
    let career_dir = TempDir::new("paddock-narrow-career");
    let mut profile = Profile::new("Yash").expect("valid name");
    let mut career = Career::new(
        130,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    career.reveal_weather();
    profile.start_career(career, false).expect("start Career");
    profile
        .save_to_dir(career_dir.path())
        .expect("save seeded profile");
    let career_config = career_dir.path().to_str().expect("utf-8 temp config dir");
    let mut hub = TerminalSession::spawn_sized(&[("130R_CONFIG_DIR", career_config)], 24, 80);
    hub.wait_for_screen(&["Terminal Formula Racing", "DRIVE", "GARAGE"]);
    for _ in 0..MENU_CAREER {
        hub.send(DOWN);
    }
    hub.wait_for_screen(&["> Career"]);
    hub.send(b"\r");
    hub.wait_for_screen(&[
        "130R - Career - Calendar",
        "Round 1/5 Monza · Light rain · Next round (weather drawn)",
        "Points 25-18-15-12-10-8-6-4-2-1 to the top 10; no fastest-lap point.",
        "Enter start Round 1/5   N new Career   Esc back",
    ]);
    hub.send(RIGHT);
    hub.wait_for_screen(&[
        "130R - Career - Drivers' standings",
        "Round 1/5 next   Player: Yash",
        "POS",
        "DRIVER",
        "TEAM",
        "PTS",
        "WINS",
        "T. Almeida",
        "Ties: countback",
    ]);
    let standings = hub.screen();
    assert!(
        standings
            .lines()
            .any(|line| row_text(line).starts_with("> 1") && line.contains("Yash")),
        "the player row is marked inside the panel:\n{standings}"
    );
    hub.send(RIGHT);
    hub.wait_for_screen(&[
        "130R - Career - Teams' standings",
        "Asterion Motorsport",
        "Onyx Competition",
        "Enter next round",
    ]);
    hub.send(ESC);
    hub.wait_for_screen(&["> Career", "Press q to quit"]);
    hub.send(b"q");
    assert_eq!(hub.wait_for_exit().exit_code(), 0);
    hub.drain_output();
    hub.assert_terminal_restored();
}

#[test]
fn narrow_completed_season_end_shows_champion_rows_and_tabs_at_80x24() {
    use engine::career::DriverId;

    let dir = TempDir::new("paddock-narrow-season-end");
    let mut profile = Profile::new("Yash").expect("valid name");
    let mut career = Career::new(
        130,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    let player = career.player_driver();
    let mut order = vec![player];
    for team in 0..TEAMS.len() as u8 {
        for seat in 0..2u8 {
            let driver = DriverId::new(team, seat);
            if driver != player {
                order.push(driver);
            }
        }
    }
    while !career.is_complete() {
        let weather = career.reveal_weather().expect("round weather");
        career
            .record_classification(weather, &order)
            .expect("record round");
    }
    profile.start_career(career, false).expect("start Career");
    profile
        .save_to_dir(dir.path())
        .expect("save completed profile");

    let config = dir.path().to_str().expect("utf-8 temp config dir");
    let mut session = TerminalSession::spawn_sized(&[("130R_CONFIG_DIR", config)], 24, 80);
    session.wait_for_screen(&["Terminal Formula Racing", "DRIVE", "GARAGE"]);
    for _ in 0..MENU_CAREER {
        session.send(DOWN);
    }
    session.wait_for_screen(&["> Career"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Career - Season complete · Champion: Yash (125 pts)",
        "POS",
        "DRIVER",
        "TEAM",
        "PTS",
        "WINS",
        "125",
        "T. Almeida",
        "Ties: countback  ←→ standings  Enter menu  N new Career",
    ]);
    let drivers = session.screen();
    assert!(
        drivers.lines().any(|line| row_text(line).starts_with("> 1")
            && line.contains("Yash")
            && line.contains("125")),
        "champion row inside the panel at 80x24:\n{drivers}"
    );
    session.send(RIGHT);
    session.wait_for_screen(&[
        "130R - Career - Season complete · Teams' champion:",
        "POS",
        "TEAM",
        "Asterion Motorsport",
        "Ties: countback (both cars)",
    ]);
    session.send(b"\r");
    session.wait_for_screen(&["> Career", "Press q to quit"]);
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_output();
    session.assert_terminal_restored();
}

// ---------------------------------------------------------------------------
// Multiplayer: menu and 80x24 layout, host flow, client flow, join errors,
// live leave confirmation and live link tags (Textmode, in-memory test
// transport; no sockets).
// ---------------------------------------------------------------------------

/// Opens the Multiplayer hub from the main menu (Time Trial is highlighted on
/// entry).
fn open_multiplayer_hub(session: &mut TerminalSession) {
    session.wait_for_screen(&[
        "Terminal Formula Racing",
        "Time Trial",
        "Quick Race",
        "Grand Prix",
        "Career",
        "Multiplayer",
        "Records",
        "Settings",
        "Quit",
        "Press q to quit",
    ]);
    for _ in 0..MENU_MULTIPLAYER {
        session.send(DOWN);
    }
    session.wait_until("Multiplayer highlighted on the main menu", |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with("> Multiplayer"))
    });
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer", "Host race", "Join race"]);
}

/// Base64 payloads of every OSC 52 clipboard sequence in raw PTY output, in order.
fn osc52_payloads(raw: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(raw);
    let mut payloads = Vec::new();
    let mut rest = text.as_ref();
    while let Some(start) = rest.find("\x1b]52;c;") {
        let after = &rest[start + "\x1b]52;c;".len()..];
        let Some(end) = after.find('\x07') else {
            break;
        };
        payloads.push(after[..end].to_string());
        rest = &after[end + 1..];
    }
    payloads
}

/// Tickets decoded from the app's OSC 52 clipboard sequences, in order.
fn copied_tickets(session: &TerminalSession) -> Vec<String> {
    osc52_payloads(&session.raw)
        .into_iter()
        .map(|payload| {
            let bytes = BASE64.decode(&payload).expect("OSC 52 base64 payload");
            String::from_utf8(bytes).expect("ticket text")
        })
        .collect()
}

/// Pumps output until the app emitted exactly the expected clipboard copies.
fn wait_for_copied_tickets(session: &mut TerminalSession, expected: &[&str]) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let copied = copied_tickets(session);
        if copied.len() == expected.len()
            && copied.iter().zip(expected).all(|(got, want)| got == want)
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for clipboard copies {expected:?}; got {copied:?}"
        );
        if let Pumped::Closed = session.pump(Duration::from_millis(20)) {
            panic!("130r exited before clipboard copies {expected:?}; got {copied:?}");
        }
    }
}

/// Raw screen frames (split at the app's clear-screen prefix) showing `needle`.
fn raw_frames_containing(session: &TerminalSession, needle: &str) -> Vec<String> {
    session
        .raw_text()
        .split("\x1b[2J")
        .filter(|frame| frame.contains(needle))
        .map(str::to_string)
        .collect()
}

fn run_host_lobby_copy(rows: u16, cols: u16, colourterm: &str) {
    let dir = TempDir::new("mp-host-copy");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn_sized(
        &[
            ("130R_CONFIG_DIR", config),
            ("COLORTERM", colourterm),
            ("TERM_PROGRAM", "ghostty"),
            ("130R_MP_TEST", "host"),
            ("130R_MP_TEST_BOTS", "1"),
            ("130R_MP_TEST_PATH", "direct"),
        ],
        rows,
        cols,
    );
    open_multiplayer_hub(&mut session);
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer - Host setup"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Multiplayer - Host lobby",
        "TICKET",
        "inmem:1",
        "PLAYERS 2/8",
        "C copy",
    ]);
    session.wait_until("host lobby is ready to start", |screen| {
        screen.contains("All ready. Press Enter to start the race.")
    });
    assert!(
        copied_tickets(&session).is_empty(),
        "no OSC 52 clipboard sequence is emitted before a copy key"
    );
    session.send(b"C");
    session.wait_for_screen(&[
        "Ticket copied to clipboard.",
        "C copy",
        "All ready. Press Enter to start the race.",
    ]);
    assert_eq!(copied_tickets(&session), ["inmem:1"]);
    assert!(
        session.raw_text().contains("\x1b]52;c;aW5tZW06MQ==\x07"),
        "host lobby copy emits the OSC 52 sequence for the exact ticket inmem:1"
    );
    // Lowercase c copies too.
    session.send(b"c");
    wait_for_copied_tickets(&mut session, &["inmem:1", "inmem:1"]);
    session.send(ESC);
    session.wait_for_screen(&["130R - Multiplayer", "> Host race", "Join race"]);
    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn multiplayer_host_lobby_copy_key_copies_exact_ticket_in_narrow_and_wide() {
    run_host_lobby_copy(24, 80, "");
    run_host_lobby_copy(30, 120, "truecolor");
}

#[test]
fn multiplayer_client_lobby_copies_ticket_while_joining_and_after_join_80x24() {
    let dir = TempDir::new("mp-client-copy");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn_sized(
        &[
            ("130R_CONFIG_DIR", config),
            ("COLORTERM", ""),
            ("TERM_PROGRAM", "ghostty"),
            ("130R_MP_TEST", "client"),
            ("130R_MP_TEST_HOST", "ok"),
            ("130R_MP_TEST_PATH", "direct"),
        ],
        24,
        80,
    );
    open_multiplayer_hub(&mut session);
    session.send(DOWN);
    session.wait_for_screen(&["> Join race"]);
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer - Join race", "JOIN A LIVE RACE"]);
    // Enter joins and C is read before the first idle tick, while the
    // JOINING panel is still showing.
    session.send(b"inmem:1\rC");
    session.wait_for_screen(&[
        "130R - Multiplayer - Join lobby",
        "Ticket copied to clipboard.",
        "C copy",
    ]);
    assert_eq!(copied_tickets(&session), ["inmem:1"]);
    assert!(
        session.raw_text().contains("\x1b]52;c;aW5tZW06MQ==\x07"),
        "client lobby copy emits the OSC 52 sequence for the exact ticket inmem:1"
    );
    let copied_frames = raw_frames_containing(&session, "Ticket copied to clipboard.");
    assert!(
        copied_frames
            .iter()
            .any(|frame| frame.contains("JOINING") && frame.contains("Connecting to host...")),
        "the copy confirmation is drawn on the JOINING panel:\n{copied_frames:?}"
    );
    session.wait_until("client joins the lobby with the copy message", |screen| {
        screen.contains("Steering calibration") && screen.contains("Ticket copied to clipboard.")
    });
    // Lowercase c copies again in the joined lobby.
    session.send(b"c");
    wait_for_copied_tickets(&mut session, &["inmem:1", "inmem:1"]);
    session.send(ESC);
    session.wait_for_screen(&["130R - Multiplayer", "> Join race", "Join race"]);
    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn multiplayer_join_race_typing_c_enters_input_without_osc52() {
    let dir = TempDir::new("mp-join-c");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn_sized(
        &[
            ("130R_CONFIG_DIR", config),
            ("COLORTERM", ""),
            ("TERM_PROGRAM", "ghostty"),
            ("130R_MP_TEST", "client"),
        ],
        24,
        80,
    );
    open_multiplayer_hub(&mut session);
    session.send(DOWN);
    session.wait_for_screen(&["> Join race"]);
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer - Join race", "JOIN A LIVE RACE"]);
    session.send(b"cC");
    session.wait_for_screen(&["> cC"]);
    assert!(
        osc52_payloads(&session.raw).is_empty() && !session.raw_text().contains("\x1b]52;c;"),
        "typing c/C on Join race emits no OSC 52 clipboard sequence"
    );
    assert!(
        session.screen().contains("130R - Multiplayer - Join race"),
        "c/C stay in the Join race input field:\n{}",
        session.screen()
    );
    session.send(ESC);
    session.wait_for_screen(&["130R - Multiplayer", "Host race", "Join race"]);
    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn multiplayer_menu_host_setup_and_lobby_fit_80x24_with_256_colours() {
    let dir = TempDir::new("mp-narrow-menu");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn_sized(
        &[
            ("130R_CONFIG_DIR", config),
            ("COLORTERM", ""),
            ("130R_MP_TEST", "host"),
            ("130R_MP_TEST_BOTS", "1"),
            ("130R_MP_TEST_PATH", "direct"),
        ],
        24,
        80,
    );
    session.wait_for_screen(&[
        "Terminal Formula Racing",
        "DRIVE",
        "GARAGE",
        "Time Trial",
        "Quick Race",
        "Grand Prix",
        "Career",
        "Multiplayer",
        "Records",
        "Settings",
        "Quit",
        "Press q to quit",
    ]);
    let menu = session.screen();
    let line_of = |needle: &str| {
        menu.lines()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("main menu is missing {needle:?}:\n{menu}"))
    };
    assert!(
        line_of("DRIVE") < line_of("Time Trial")
            && line_of("Career") < line_of("Multiplayer")
            && line_of("Multiplayer") < line_of("GARAGE")
            && line_of("GARAGE") < line_of("Records"),
        "Multiplayer sits under DRIVE after Career and before GARAGE:\n{menu}"
    );
    for _ in 0..MENU_MULTIPLAYER {
        session.send(DOWN);
    }
    session.wait_for_screen(&["> Multiplayer"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Multiplayer",
        "> Host race",
        "Join race",
        "Live races have 2 to 8 human drivers and no AI cars.",
        "Esc back",
    ]);
    assert!(
        session.raw_text().contains("\x1b[48;5;"),
        "256-colour fallback uses the xterm-256 selection bar"
    );
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Multiplayer - Host setup",
        "HOST SETUP",
        "Circuit",
        "Monza",
        "Race distance",
        "Short (3 laps)",
        "Weather preset",
        "Dry",
        "Connection",
        "Online (relay fallback)",
        "Enter open lobby",
    ]);
    let setup = session.screen();
    assert!(
        setup.contains("5.793 km") || setup.contains("CIRCUIT · MONZA"),
        "host setup keeps its circuit card visible at 80x24:\n{setup}"
    );
    // The fourth row switches between Online (N0 relays) and Direct at 80x24.
    for _ in 0..3 {
        session.send(DOWN);
    }
    session.wait_for_screen(&["> Connection"]);
    session.send(RIGHT);
    session.wait_for_screen(&[
        "Direct (LAN or VPN)",
        "CONNECTION · DIRECT (LAN OR VPN)",
        "Enter open lobby",
    ]);
    let direct_setup = session.screen();
    assert!(
        direct_setup.contains("Esc back")
            && direct_setup.contains("Race distance")
            && direct_setup.contains("on the network."),
        "the Direct connection card fits the 80x24 host setup:\n{direct_setup}"
    );
    session.send(LEFT);
    session.wait_for_screen(&["Online (relay fallback)"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Multiplayer - Host lobby",
        "TICKET inmem:1",
        "PLAYERS 2/8",
        "Yash",
        "Guest One",
        "All ready. Press Enter to start the race.",
    ]);
    let lobby = session.screen();
    assert!(
        lobby.contains("Direct"),
        "host lobby shows the client path when reported:\n{lobby}"
    );
    // Esc leaves the lobby (sends Bye to the clients) and returns to the hub.
    session.send(ESC);
    session.wait_for_screen(&["130R - Multiplayer", "> Host race", "Join race"]);
    session.send(ESC);
    session.wait_for_screen(&[
        "Terminal Formula Racing",
        "> Multiplayer",
        "Press q to quit",
    ]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn multiplayer_join_screen_validates_inline_and_tail_scrolls_long_tickets() {
    let dir = TempDir::new("mp-join-input");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn_sized(
        &[("130R_CONFIG_DIR", config), ("130R_MP_TEST", "client")],
        24,
        80,
    );
    open_multiplayer_hub(&mut session);
    session.send(DOWN);
    session.wait_for_screen(&["> Join race"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Multiplayer - Join race",
        "JOIN A LIVE RACE",
        "Paste the host's ticket or Direct address",
        "Enter join",
        "Esc back",
    ]);

    // Empty input: inline error, stays on the join screen.
    session.send(b"\r");
    session.wait_for_screen(&["Paste the host's ticket first."]);
    // Whitespace inside a ticket is rejected.
    session.send(b"bad ticket");
    session.wait_for_screen(&["> bad ticket"]);
    session.send(b"\r");
    session.wait_for_screen(&["A ticket cannot contain spaces."]);
    for _ in 0..10 {
        session.send(b"\x7f");
    }
    session.wait_until("typing clears the inline error", |screen| {
        !screen.contains("A ticket cannot contain spaces.")
    });

    // A long ticket keeps its latest characters visible (tail scroll).
    let mut long_ticket = String::from("endpoint");
    long_ticket.push_str(&"a".repeat(260));
    long_ticket.push_str("TAILMARK");
    session.send(long_ticket.as_bytes());
    session.wait_for_screen(&["TAILMARK"]);
    let screen = session.screen();
    assert!(
        !screen.contains("endpoint"),
        "the start of a long ticket scrolls off the input field:\n{screen}"
    );
    assert!(
        screen.contains(&"a".repeat(20)),
        "the tail of the ticket is visible:\n{screen}"
    );
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Multiplayer - Join race",
        "That is not a valid ticket or Direct address.",
    ]);
    session.send(ESC);
    session.wait_for_screen(&["130R - Multiplayer", "Host race", "Join race"]);
    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn multiplayer_host_setup_lobby_race_and_results_textmode() {
    let dir = TempDir::new("mp-host-textmode");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let profile_path = dir.path().join("profile.json");
    let profile_before = fs::read(&profile_path).expect("seeded profile file");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_MP_TEST", "host"),
        ("130R_MP_TEST_BOTS", "1"),
        ("130R_MP_FAST_START", "1"),
        ("130R_RACE_SEED", "130"),
        ("130R_MP_TEST_PATH", "direct"),
    ]);
    open_multiplayer_hub(&mut session);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Multiplayer - Host setup",
        "Circuit",
        "Race distance",
        "Short (3 laps)",
        "Weather preset",
        "Dry",
        "Enter open lobby",
    ]);
    // Race distance: Short -> Standard.
    session.send(DOWN);
    session.send(RIGHT);
    session.wait_for_screen(&["Standard (5 laps)"]);
    session.send(b"\r");

    // Host lobby: ticket, joined simulated client, ready and the start hint.
    session.wait_for_screen(&[
        "130R - Multiplayer - Host lobby",
        "TICKET",
        "inmem:1",
        "PLAYERS 2/8",
        "Yash",
        "Guest One",
        "Standard (5 laps)",
    ]);
    session.wait_until("host lobby shows the joined client ready", |screen| {
        screen.contains("Guest One") && screen.contains("All ready. Press Enter to start the race.")
    });
    let lobby = session.screen();
    assert!(
        lobby.contains("Direct") && lobby.contains("ms"),
        "wide host lobby shows the client path and ping:\n{lobby}"
    );
    assert!(
        lobby.lines().any(|line| line.contains("Guest One")
            && line.contains("Helios Racing")
            && line.contains("Yes")),
        "lobby row shows name, team, ready flag and ping:\n{lobby}"
    );

    // Enter starts the race from a fresh live RaceSession: same race screen
    // as Quick Race, live title + own seat name/team.
    session.send(b"\r");
    session.wait_for_screen_within(
        Duration::from_secs(5),
        &[
            "130R | Monza | Multiplayer | Beginner | Yash (Asterion Motorsport)",
            "POS",
            "LAP 5/5",
            "FINAL LAP",
        ],
    );
    assert!(
        session.screen().contains("DIRECT"),
        "live HUD shows the DIRECT link tag:\n{}",
        session.screen()
    );
    session.hold_keys_until(
        b"w",
        Duration::from_secs(12),
        &[
            "Multiplayer · Results · Monza",
            "Press Enter to return to the main menu.",
        ],
    );
    let results = session.screen();
    for needle in [
        "Multiplayer · Results · Monza",
        "RACE SUMMARY",
        "Yash",
        "Guest One",
        "Helios Racing",
        "Weather preset: Dry",
    ] {
        assert!(
            results.contains(needle),
            "live results are missing {needle:?}; screen:\n{results}"
        );
    }
    assert!(
        !results.contains("AI difficulty"),
        "live results hide the AI difficulty line:\n{results}"
    );
    assert!(
        !results.contains("Points:"),
        "live results show no Career points:\n{results}"
    );
    session.send(b"\r");
    session.wait_for_screen(&["Player profile: Yash", "> Multiplayer", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();

    let profile_after = fs::read(&profile_path).expect("profile still exists");
    assert_eq!(
        profile_before, profile_after,
        "a live race writes nothing to Records, Ghosts or Career"
    );
}

#[test]
fn multiplayer_host_kicks_a_waiting_client_from_the_lobby() {
    let dir = TempDir::new("mp-host-kick");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn_sized(
        &[
            ("130R_CONFIG_DIR", config),
            ("130R_MP_TEST", "host"),
            ("130R_MP_TEST_BOTS", "2"),
            ("130R_MP_FAST_START", "1"),
            ("130R_RACE_SEED", "130"),
        ],
        24,
        80,
    );
    open_multiplayer_hub(&mut session);
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer - Host setup"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Multiplayer - Host lobby",
        "PLAYERS 3/8",
        "Guest One",
        "Guest Two",
    ]);
    session.wait_until("both clients are ready", |screen| {
        screen.contains("All ready. Press Enter to start the race.")
    });
    // The first client row is selected by default; K removes it and seats
    // renumber.
    session.wait_for_screen(&["> 1 ■ Guest One"]);
    session.send(b"k");
    session.wait_until("first client removed and lobby updated", |screen| {
        screen.contains("Removed Guest One.")
            && screen.contains("PLAYERS 2/8")
            && screen.contains("Guest Two")
    });
    let lobby = session.screen();
    assert!(
        !lobby
            .lines()
            .any(|line| line.contains("Guest One") && !line.contains("Removed Guest One.")),
        "the kicked client is gone from the player list:\n{lobby}"
    );
    session.wait_until("remaining client is ready to start", |screen| {
        screen.contains("All ready. Press Enter to start the race.")
    });
    session.send(b"\r");
    session.wait_for_screen_within(
        Duration::from_secs(5),
        &[
            "130R | Monza | Multiplayer | Beginner | Yash (Asterion Motorsport)",
            "POS",
            "FINAL LAP",
        ],
    );
    session.hold_keys_until(
        b"w",
        Duration::from_secs(12),
        &[
            "Multiplayer · Results · Monza",
            "Press Enter to return to the main menu.",
        ],
    );
    let results = session.screen();
    assert!(
        results.contains("Guest Two") && !results.contains("Guest One"),
        "results list the remaining client only:\n{results}"
    );
    session.send(b"\r");
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn multiplayer_join_rejections_show_the_reason_back_on_the_join_screen() {
    for (scenario, reason) in [
        ("racing", "The race is already in progress."),
        ("full", "The lobby is full."),
    ] {
        let dir = TempDir::new(&format!("mp-reject-{scenario}"));
        seed_profile(dir.path(), "Yash");
        let config = dir.path().to_str().expect("utf-8 config dir");
        let mut session = TerminalSession::spawn(&[
            ("130R_CONFIG_DIR", config),
            ("130R_MP_TEST", "client"),
            ("130R_MP_TEST_HOST", scenario),
        ]);
        open_multiplayer_hub(&mut session);
        session.send(DOWN);
        session.wait_for_screen(&["> Join race"]);
        session.send(b"\r");
        session.wait_for_screen(&["130R - Multiplayer - Join race"]);
        session.send(b"inmem:1");
        session.wait_for_screen(&["> inmem:1"]);
        session.send(b"\r");
        session.wait_for_screen(&["130R - Multiplayer - Join race", reason, "Enter join"]);
        // The join screen is clean: Esc goes back to the hub, then the menu.
        session.send(ESC);
        session.wait_for_screen(&["130R - Multiplayer", "Host race", "Join race"]);
        session.send(ESC);
        session.wait_for_screen(&["Press q to quit"]);
        session.send(b"q");
        let status = session.wait_for_exit();
        assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
        session.drain_output();
        session.assert_terminal_restored();
    }
}

#[test]
fn multiplayer_client_lobby_choices_direct_tag_race_and_results_80x24() {
    let dir = TempDir::new("mp-client-direct");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let profile_path = dir.path().join("profile.json");
    let profile_before = fs::read(&profile_path).expect("seeded profile file");
    let mut session = TerminalSession::spawn_sized(
        &[
            ("130R_CONFIG_DIR", config),
            ("130R_MP_TEST", "client"),
            ("130R_MP_TEST_HOST", "ok"),
            ("130R_MP_TEST_PATH", "direct"),
            ("130R_MP_FAST_START", "1"),
            ("130R_RACE_SEED", "130"),
        ],
        24,
        80,
    );
    open_multiplayer_hub(&mut session);
    session.send(DOWN);
    session.wait_for_screen(&["> Join race"]);
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer - Join race"]);
    session.send(b"inmem:1");
    session.wait_for_screen(&["> inmem:1"]);
    session.send(b"\r");

    // Client lobby: host config, players, ticket, ping and path at 80x24.
    session.wait_for_screen(&[
        "130R - Multiplayer - Join lobby",
        "TICKET inmem:1",
        "PLAYERS 2/8",
        "Host",
        "Yash",
        "Monza · Short (3 laps) · Dry · DIRECT",
        "Steering calibration",
        "Starting compound",
    ]);
    session.wait_until("client measures its DIRECT ping", |screen| {
        screen.contains("DIRECT") && screen.contains(" ms")
    });
    // Pick team (Right), scheme (Down, Right), calibration (Down, Right) and
    // starting Compound (Down, Right): Boreal, Advanced, Y, Hard.
    session.send(RIGHT);
    session.wait_for_screen(&["Boreal Racing"]);
    session.send(DOWN);
    session.send(RIGHT);
    session.wait_for_screen(&["Advanced"]);
    session.send(DOWN);
    session.send(RIGHT);
    session.wait_for_screen(&["Steering calibration Y"]);
    session.send(DOWN);
    session.send(RIGHT);
    session.wait_for_screen(&["Hard"]);
    // R toggles Ready; the host starts the race shortly after.
    session.send(b"r");
    session.wait_for_screen(&["Ready. Waiting for the host to start."]);

    session.wait_for_screen_within(
        Duration::from_secs(5),
        &[
            "130R | Monza | Multiplayer | Advanced | Yash (Boreal Racing)",
            "DIRECT",
            "POS",
            "LAP 3/3",
            "FINAL LAP",
        ],
    );
    session.hold_keys_until(
        b"w",
        Duration::from_secs(12),
        &[
            "Multiplayer · Results · Monza",
            "Press Enter to return to the main menu.",
        ],
    );
    let results = session.screen();
    for needle in [
        "Multiplayer · Results · Monza",
        "Yash",
        "Host",
        "Boreal Racing",
        "YOUR RACE",
    ] {
        assert!(
            results.contains(needle),
            "client live results are missing {needle:?}; screen:\n{results}"
        );
    }
    assert!(
        !results.contains("AI difficulty") && !results.contains("Points:"),
        "live results hide AI difficulty and Career points:\n{results}"
    );
    assert!(
        results.lines().any(|line| row_text(line).starts_with('>')
            && line.contains("Yash")
            && line.contains("Boreal Racing")),
        "the client's own row is highlighted with its chosen live team:\n{results}"
    );
    session.send(b"\r");
    session.wait_for_screen(&["Terminal Formula Racing", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
    let profile_after = fs::read(&profile_path).expect("profile still exists");
    assert_eq!(
        profile_before, profile_after,
        "a client live race writes nothing to Records, Ghosts or Career"
    );
}

#[test]
fn multiplayer_client_shows_relay_tag_and_handles_host_closed_messages() {
    // Relay path tag in the lobby; Esc leaves the lobby without a race.
    let dir = TempDir::new("mp-client-relay");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_MP_TEST", "client"),
        ("130R_MP_TEST_HOST", "ok"),
        ("130R_MP_TEST_PATH", "relay"),
    ]);
    open_multiplayer_hub(&mut session);
    session.send(DOWN);
    session.wait_for_screen(&["> Join race"]);
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer - Join race"]);
    session.send(b"inmem:1\r");
    session.wait_until("client lobby shows the RELAY tag", |screen| {
        screen.contains("130R - Multiplayer - Join lobby")
            && screen.contains("RELAY")
            && screen.contains(" ms")
    });
    session.send(ESC);
    session.wait_for_screen(&["130R - Multiplayer", "Host race", "Join race"]);
    session.send(ESC);
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_output();
    session.assert_terminal_restored();

    // The host closes the lobby: clear message and back on the main menu.
    let dir = TempDir::new("mp-client-host-leaves");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_MP_TEST", "client"),
        ("130R_MP_TEST_HOST", "host-leaves"),
    ]);
    open_multiplayer_hub(&mut session);
    session.send(DOWN);
    session.wait_for_screen(&["> Join race"]);
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer - Join race"]);
    session.send(b"inmem:1\r");
    session.wait_for_screen(&["130R - Multiplayer - Join lobby", "Host"]);
    session.wait_for_screen(&["The host closed the lobby.", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();

    // The host closes the race mid-race: clean exit to the menu with message.
    let dir = TempDir::new("mp-client-race-host-leaves");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_MP_TEST", "client"),
        ("130R_MP_TEST_HOST", "race-host-leaves"),
        ("130R_MP_FAST_START", "1"),
        ("130R_MP_FAST_START_LEAD_M", "300"),
        ("130R_RACE_SEED", "130"),
    ]);
    open_multiplayer_hub(&mut session);
    session.send(DOWN);
    session.wait_for_screen(&["> Join race"]);
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer - Join race"]);
    session.send(b"inmem:1\r");
    session.wait_for_screen(&["130R - Multiplayer - Join lobby", "PLAYERS 2/8", "Host"]);
    session.wait_until("client seat is in the lobby", |screen| {
        screen.contains("Steering calibration")
    });
    session.send(b"r");
    session.wait_for_screen_within(
        Duration::from_secs(5),
        &["130R | Monza | Multiplayer | Beginner | Yash (Asterion Motorsport)"],
    );
    session.wait_for_screen(&["The host closed the race.", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

/// Extracts the wrapped ticket from the narrow host lobby screen.
fn ticket_from_host_lobby_screen(screen: &str) -> String {
    let mut ticket = String::new();
    let mut collecting = false;
    for line in screen.lines() {
        let text = line.trim();
        if let Some(rest) = text.strip_prefix("TICKET ") {
            collecting = true;
            ticket.push_str(rest.trim());
        } else if collecting {
            let looks_like_ticket = !text.is_empty()
                && text
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'));
            if !looks_like_ticket {
                break;
            }
            ticket.push_str(text);
        }
    }
    ticket
}

/// Drives two real `130r` processes through Multiplayer: host setup, ticket,
/// client join, lobby path and tag, ready, start, fast-start race to results.
/// `direct` picks `Direct (LAN or VPN)` (no internet); otherwise the Online
/// default runs with the debug `130R_MP_RELAY_ONLY=1` hook on both processes
/// so the traffic uses the N0 public relay only.
fn run_two_process_real_transport(direct: bool) {
    if std::env::var("130R_NET_PROBE").ok().as_deref() != Some("1") {
        return;
    }
    let host_dir = TempDir::new(if direct {
        "mp-real-host"
    } else {
        "mp-relay-host"
    });
    seed_profile(host_dir.path(), "Yash");
    let client_dir = TempDir::new(if direct {
        "mp-real-client"
    } else {
        "mp-relay-client"
    });
    seed_profile(client_dir.path(), "Guest");
    let host_config = host_dir.path().to_str().expect("utf-8 host dir");
    let client_config = client_dir.path().to_str().expect("utf-8 client dir");
    let mut host_env = vec![
        ("130R_CONFIG_DIR", host_config),
        ("130R_MP_FAST_START", "1"),
        ("130R_RACE_SEED", "130"),
    ];
    let mut client_env = vec![
        ("130R_CONFIG_DIR", client_config),
        ("130R_MP_FAST_START", "1"),
        ("130R_RACE_SEED", "130"),
    ];
    if !direct {
        host_env.push(("130R_MP_RELAY_ONLY", "1"));
        client_env.push(("130R_MP_RELAY_ONLY", "1"));
    }

    let mut host = TerminalSession::spawn_sized(&host_env, 24, 80);
    open_multiplayer_hub(&mut host);
    host.send(b"\r");
    host.wait_for_screen(&["130R - Multiplayer - Host setup", "Online (relay fallback)"]);
    if direct {
        for _ in 0..3 {
            host.send(DOWN);
        }
        host.wait_for_screen(&["> Connection"]);
        host.send(RIGHT);
        host.wait_for_screen(&["Direct (LAN or VPN)", "CONNECTION · DIRECT (LAN OR VPN)"]);
    }
    let started = Instant::now();
    host.send(b"\r");
    host.wait_for_screen(&[
        "130R - Multiplayer - Host lobby",
        "TICKET endpoint",
        "Waiting for players (2 to 8). Share the ticket.",
    ]);
    let ticket = ticket_from_host_lobby_screen(&host.screen());
    assert!(
        ticket.starts_with("endpoint") && ticket.len() > 40,
        "host lobby shows a full ticket ({} chars)",
        ticket.len()
    );
    let host_lobby = started.elapsed();

    let mut client = TerminalSession::spawn_sized(&client_env, 24, 80);
    open_multiplayer_hub(&mut client);
    client.send(DOWN);
    client.wait_for_screen(&["> Join race"]);
    client.send(b"\r");
    client.wait_for_screen(&["130R - Multiplayer - Join race"]);
    client.send(ticket.as_bytes());
    client.send(b"\r");
    client.wait_for_screen(&["130R - Multiplayer - Join lobby", "PLAYERS 2/8", "Guest"]);
    let joined = started.elapsed();
    let (path_tag, path_label, mode_label) = if direct {
        ("DIRECT ", "Direct", "Direct")
    } else {
        ("RELAY ", "Relayed", "Online relay-only")
    };
    client.wait_until("client lobby shows its path and RTT", |screen| {
        screen
            .lines()
            .any(|line| line.contains(path_tag) && line.contains(" ms") && !line.contains("--"))
    });
    host.wait_for_screen(&["PLAYERS 2/8", "Guest"]);
    host.wait_until("host lobby shows the client's path and ping", |screen| {
        screen
            .lines()
            .any(|line| line.contains("Guest") && line.contains(path_label) && line.contains(" ms"))
    });
    let lobby_tag = client
        .screen()
        .lines()
        .find(|line| line.contains(path_tag) && !line.contains("--"))
        .map(|line| line.trim().to_string())
        .unwrap_or_default();

    client.send(b"r");
    client.wait_for_screen(&["Ready. Waiting for the host to start."]);
    host.wait_until("host lobby sees the client ready", |screen| {
        screen.contains("All ready. Press Enter to start the race.")
    });
    host.send(b"\r");
    let race_ready = started.elapsed();
    host.wait_for_screen_within(
        Duration::from_secs(5),
        &[
            "130R | Monza | Multiplayer | Beginner | Yash (Asterion Motorsport)",
            "POS",
            "FINAL LAP",
        ],
    );
    client.wait_for_screen_within(
        Duration::from_secs(5),
        &[
            "130R | Monza | Multiplayer | Beginner | Guest (",
            "FINAL LAP",
        ],
    );
    assert!(
        host.screen().contains(path_tag),
        "host live HUD shows the {path_tag}link tag:\n{}",
        host.screen()
    );
    assert!(
        client.screen().contains(path_tag),
        "client live HUD shows the {path_tag}link tag:\n{}",
        client.screen()
    );

    host.hold_keys_until(
        b"w",
        Duration::from_secs(15),
        &[
            "Multiplayer · Results · Monza",
            "Press Enter to return to the main menu.",
        ],
    );
    let finished = started.elapsed();
    client.hold_keys_until(
        b"w",
        Duration::from_secs(15),
        &[
            "Multiplayer · Results · Monza",
            "Press Enter to return to the main menu.",
        ],
    );
    for (role, results) in [("host", host.screen()), ("client", client.screen())] {
        for needle in [
            "Multiplayer · Results · Monza",
            "Yash",
            "Guest",
            "Asterion Motorsport",
        ] {
            assert!(
                results.contains(needle),
                "{role} results are missing {needle:?}:\n{results}"
            );
        }
    }

    for session in [&mut host, &mut client] {
        session.send(b"\r");
        session.wait_for_screen(&["Terminal Formula Racing", "Press q to quit"]);
        session.send(b"q");
        let status = session.wait_for_exit();
        assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
        session.drain_output();
        session.assert_terminal_restored();
    }
    eprintln!(
        "two-process real {mode_label}: ticket {} chars, host lobby {:.0} ms, client joined {:.0} ms, race started {:.0} ms, finished {:.0} ms, total {:.0} ms, client lobby tag `{lobby_tag}`",
        ticket.len(),
        host_lobby.as_secs_f64() * 1000.0,
        joined.as_secs_f64() * 1000.0,
        race_ready.as_secs_f64() * 1000.0,
        finished.as_secs_f64() * 1000.0,
        started.elapsed().as_secs_f64() * 1000.0,
    );
}

#[test]
#[ignore = "real UDP transport between two 130r processes; run with 130R_NET_PROBE=1"]
fn multiplayer_two_process_real_direct_host_and_client_reach_results() {
    run_two_process_real_transport(true);
}

#[test]
#[ignore = "real N0 relay transport between two 130r processes; run with 130R_NET_PROBE=1"]
fn multiplayer_two_process_real_online_relay_only_host_and_client_reach_results() {
    run_two_process_real_transport(false);
}

#[test]
fn multiplayer_leave_confirmation_keeps_the_host_race_running() {
    let dir = TempDir::new("mp-leave-confirm");
    seed_profile(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", config),
        ("130R_MP_TEST", "host"),
        ("130R_MP_TEST_BOTS", "1"),
        ("130R_RACE_SEED", "130"),
    ]);
    open_multiplayer_hub(&mut session);
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer - Host setup"]);
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer - Host lobby"]);
    session.wait_until("host lobby is ready to start", |screen| {
        screen.contains("All ready. Press Enter to start the race.")
    });
    session.send(b"\r");
    session.wait_for_screen(&["130R | Monza | Multiplayer", "PRE-START"]);

    // Esc opens the leave confirmation; the race keeps ticking and sampling
    // while it is open, so the pre-start countdown keeps moving.
    session.send(ESC);
    session.wait_for_screen(&["Leave race? Y/N", "Y    Leave race", "N    Keep racing"]);
    let before = session.screen();
    assert!(
        before.contains("PRE-START"),
        "start HUD stays live:\n{before}"
    );
    session.pump_for(Duration::from_millis(700));
    let after = session.screen();
    assert!(
        after.contains("Leave race? Y/N"),
        "the dialog stays open:\n{after}"
    );
    assert!(
        after.contains("PRE-START"),
        "the HUD is still drawn while leaving is confirmed:\n{after}"
    );
    assert_ne!(
        before, after,
        "the host race keeps ticking while the leave dialog is open"
    );

    // N resumes the race; Esc then Y leaves and ends the race for everyone.
    session.send(b"n");
    session.wait_until("leave dialog closes on N", |screen| {
        !screen.contains("Leave race? Y/N") && screen.contains("PRE-START")
    });
    session.send(ESC);
    session.wait_for_screen(&["Leave race? Y/N"]);
    session.send(b"y");
    session.wait_for_screen(&["You left the live race.", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_output();
    session.assert_terminal_restored();
}

/// A scripted gamepad: the debug build reads the changes from a file.
struct TestPad(PathBuf);

impl TestPad {
    fn new(dir: &Path) -> Self {
        let path = dir.join("pad.txt");
        fs::write(&path, "connect\n").expect("write the pad script");
        Self(path)
    }

    fn env(&self) -> &str {
        self.0.to_str().expect("utf-8 pad path")
    }

    fn send(&self, change: &str) {
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&self.0)
            .expect("open the pad script");
        file.write_all(format!("{change}\n").as_bytes())
            .expect("write the pad script");
    }

    fn tap(&self, button: &str) {
        self.send(&format!("{button} 1"));
        self.send(&format!("{button} 0"));
    }

    /// Sends a change and lets the session run on for `ms`.
    fn hold(&self, session: &mut TerminalSession, change: &str, ms: u64) {
        self.send(change);
        session.pump_for(Duration::from_millis(ms));
    }
}

fn wait_for_highlight(session: &mut TerminalSession, item: &str) {
    let marked = format!("> {item}");
    session.wait_until(&marked, |screen| {
        screen
            .lines()
            .any(|line| row_text(line).starts_with(&marked))
    });
}

/// Goes from the main menu into an Advanced Time Trial at Monza with the pad.
fn enter_monza_session_with_pad(session: &mut TerminalSession, pad: &TestPad) {
    session.wait_for_screen(&["Player profile: Yash"]);
    pad.tap("a");
    session.wait_for_screen(&["Select circuit", "A start"]);
    pad.tap("a");
    session.wait_for_screen(&["Select scheme"]);
    wait_for_highlight(session, "Beginner");
    pad.tap("down");
    wait_for_highlight(session, "Advanced");
    pad.tap("a");
    session.wait_for_screen(&["Select weather"]);
    pad.tap("a");
    session.wait_for_screen(&["Medium"]);
    wait_for_highlight(session, "Medium");
    pad.tap("a");
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Advanced",
        "CURRENT 0:",
        "Start pause",
        "LB/RB shift",
    ]);
}

/// Quits a running session with the pad and returns its input log.
fn quit_with_pad_and_load_log(
    session: &mut TerminalSession,
    pad: &TestPad,
    log: &Path,
) -> Vec<ActionState> {
    pad.send("start");
    session.wait_for_screen(&["PAUSED", "Start  Resume", "View   Quit session"]);
    pad.tap("view");
    session.wait_for_screen(&["Quit session?", "A    Quit to main menu"]);
    pad.tap("a");
    session.wait_for_screen(&["Player profile: Yash", "A select"]);
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_output();
    session.assert_terminal_restored();
    InputLog::load(log).expect("load the session log").actions
}

#[test]
fn gamepad_drives_a_session_with_half_and_full_pedals_and_releases() {
    let dir = TempDir::new("gamepad-drive");
    seed_profile(dir.path(), "Yash");
    let pad = TestPad::new(dir.path());
    let log = dir.path().join("session.bin");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", dir.path().to_str().expect("utf-8 dir")),
        ("130R_SESSION_LOG", log.to_str().expect("utf-8 log path")),
        ("130R_TEST_GAMEPAD", pad.env()),
    ]);
    enter_monza_session_with_pad(&mut session, &pad);

    // The trigger: noise, half, full, back below full but above the lower
    // limit (stays full), half, released.
    for change in ["rt 0.05", "rt 0.4", "rt 0.9", "rt 0.65", "rt 0.4", "rt 0"] {
        pad.hold(&mut session, change, 200);
    }
    // The stick: inside the dead zone, left, between the limits, centred,
    // right, then the D-pad.
    for change in ["lx 0.2", "lx -0.8", "lx -0.3", "lx 0", "lx 1", "lx 0"] {
        pad.hold(&mut session, change, 150);
    }
    pad.hold(&mut session, "left 1", 150);
    pad.hold(&mut session, "left 0", 150);
    pad.hold(&mut session, "lt 0.4", 150);
    pad.hold(&mut session, "lt 1", 150);
    pad.hold(&mut session, "lt 0", 150);
    pad.hold(&mut session, "a 1", 150);
    pad.hold(&mut session, "a 0", 150);
    for button in ["rb", "lb", "x", "y"] {
        pad.hold(&mut session, button, 100);
    }
    pad.send("up 1");
    session.wait_for_screen(&["R3 page"]);
    pad.send("up 0");
    pad.hold(&mut session, "r3", 100);
    pad.hold(&mut session, "ry -1", 100);
    pad.hold(&mut session, "ry 0", 100);
    pad.hold(&mut session, "rx 1", 100);
    pad.hold(&mut session, "rx 0", 100);
    pad.tap("up");
    pad.hold(&mut session, "down 1", 100);
    pad.hold(&mut session, "down 0", 100);
    // A tap of View is the camera; only holding it resets the car.
    pad.tap("view");
    session.pump_for(Duration::from_millis(1000));
    pad.hold(&mut session, "view 1", 1000);
    pad.send("view 0");

    let actions = quit_with_pad_and_load_log(&mut session, &pad, &log);
    let blocks = |bit| bit_blocks(&actions, bit);
    let half = blocks(ActionState::HALF_THROTTLE);
    let full = blocks(ActionState::THROTTLE);
    assert_eq!(half.len(), 2, "half, then half again on the way back");
    assert_eq!(full.len(), 1, "no flicker between the limits");
    assert_eq!(half[0].1 + 1, full[0].0, "half turns into full");
    assert_eq!(full[0].1 + 1, half[1].0, "full turns into half");
    assert_eq!(blocks(ActionState::STEER_LEFT).len(), 2, "stick and D-pad");
    assert_eq!(blocks(ActionState::STEER_RIGHT).len(), 1);
    assert_eq!(blocks(ActionState::HALF_BRAKE).len(), 1);
    assert_eq!(blocks(ActionState::BRAKE).len(), 1);
    assert_eq!(blocks(ActionState::BOOST).len(), 1);
    let pulses = |label: &str, count: usize, pressed: fn(&ActionState) -> bool| {
        let ticks = actions.iter().filter(|action| pressed(action)).count();
        assert_eq!(ticks, count, "{label}");
    };
    pulses("gear up", 1, |a| a.shift_up());
    pulses("gear down", 1, |a| a.shift_down());
    pulses("Active Aero", 1, |a| a.aero_toggle());
    pulses("Overtake Mode", 1, |a| a.overtake_toggle());
    pulses("MFD open and close", 2, |a| a.mfd_open());
    pulses("MFD page", 1, |a| a.mfd_next_page());
    pulses("MFD row", 1, |a| a.mfd_select_down());
    pulses("MFD adjust", 1, |a| a.mfd_adjust_up());
    pulses("pit limiter", 1, |a| a.pit_limiter());
    pulses("reset to track", 1, |a| a.reset());
}

#[test]
fn an_unplugged_gamepad_lets_go_and_the_keyboard_drives_beside_it() {
    let dir = TempDir::new("gamepad-unplug");
    seed_profile(dir.path(), "Yash");
    let pad = TestPad::new(dir.path());
    let log = dir.path().join("session.bin");
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", dir.path().to_str().expect("utf-8 dir")),
        ("130R_SESSION_LOG", log.to_str().expect("utf-8 log path")),
        ("130R_TEST_GAMEPAD", pad.env()),
    ]);
    // Without pad input the hints are the keys, although a pad is connected.
    enter_monza_session(&mut session);
    pad.send("lx -1");
    pad.send("rt 1");
    session.wait_for_screen(&["Start pause"]);
    session.wait_until("throttle bar filled by the trigger", throttle_bar_filled);
    pad.send("disconnect");
    session.wait_until("throttle released and key hints back", |screen| {
        !throttle_bar_filled(screen) && screen.contains("Esc pause")
    });

    // Plugged in again: the keyboard gives throttle while the stick steers.
    pad.send("connect");
    pad.send("lx 1");
    session.wait_for_screen(&["Start pause"]);
    for _ in 0..8 {
        session.send(b"w");
        session.pump_for(Duration::from_millis(60));
    }
    session.wait_for_screen(&["Esc pause"]);
    pad.hold(&mut session, "lx 0", 400);

    let actions = quit_with_pad_and_load_log(&mut session, &pad, &log);
    let throttle = bit_blocks(&actions, ActionState::THROTTLE);
    assert_eq!(
        throttle.len(),
        2,
        "one block from the pad, one from the key"
    );
    let left = bit_blocks(&actions, ActionState::STEER_LEFT);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].1, throttle[0].1, "unplugging releases both at once");
    assert!(
        actions
            .iter()
            .any(|action| action.throttle() && action.steer_right()),
        "both devices drive together"
    );
}

#[test]
fn a_held_gamepad_trigger_does_nothing_while_paused_and_drives_again_after() {
    let dir = TempDir::new("gamepad-pause");
    seed_profile(dir.path(), "Yash");
    let pad = TestPad::new(dir.path());
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", dir.path().to_str().expect("utf-8 dir")),
        ("130R_TEST_GAMEPAD", pad.env()),
    ]);
    enter_monza_session_with_pad(&mut session, &pad);
    pad.send("rt 1");
    session.wait_until("speed above zero", |screen| {
        hud_speed_kmh(screen).is_some_and(|speed| speed > 0.0)
    });
    pad.send("start");
    session.wait_for_screen(&["PAUSED", "Session clock frozen."]);
    let paused = hud_speed_kmh(&session.screen());
    session.pump_for(Duration::from_millis(300));
    assert_eq!(
        hud_speed_kmh(&session.screen()),
        paused,
        "the car is frozen"
    );
    pad.tap("view");
    session.wait_for_screen(&["B    Keep driving"]);
    pad.tap("b");
    session.wait_for_screen(&["PAUSED"]);
    pad.tap("b");
    session.wait_until("driving on with the trigger still held", |screen| {
        !screen.contains("PAUSED") && hud_speed_kmh(screen) > paused
    });

    // Keys answer the dialogs too, and the panel changes to them.
    session.send(ESC);
    session.wait_for_screen(&["Esc  Resume", "Q    Quit session"]);
    session.send(&[0x03]);
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn gamepad_moves_through_the_menus_and_cannot_be_bound_as_a_key() {
    let dir = TempDir::new("gamepad-menus");
    seed_profile(dir.path(), "Yash");
    let pad = TestPad::new(dir.path());
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", dir.path().to_str().expect("utf-8 dir")),
        ("130R_TEST_GAMEPAD", pad.env()),
    ]);
    session.wait_for_screen(&["Player profile: Yash", "Enter select"]);
    // A held stick moves once at first and repeats after a while.
    pad.send("ly -1");
    wait_for_highlight(&mut session, "Quick Race");
    wait_for_highlight(&mut session, "Settings");
    pad.send("ly 0");
    session.pump_for(Duration::from_millis(100));
    while !session
        .screen()
        .lines()
        .any(|line| row_text(line).starts_with("> Settings"))
    {
        pad.tap("up");
        session.pump_for(Duration::from_millis(100));
    }
    session.wait_for_screen(&["A select"]);
    pad.tap("a");
    session.wait_for_screen(&["130R - Settings", "Rename", "B back"]);
    while !session
        .screen()
        .lines()
        .any(|line| row_text(line).starts_with("> Key bindings"))
    {
        pad.tap("down");
        session.pump_for(Duration::from_millis(100));
    }
    pad.tap("a");
    session.wait_for_screen(&["Settings - Key bindings"]);
    pad.tap("a");
    session.wait_for_screen(&["Press a new key"]);
    pad.tap("a");
    pad.tap("down");
    session.pump_for(Duration::from_millis(200));
    assert!(
        session.screen().contains("Press a new key"),
        "pad buttons are not keys:\n{}",
        session.screen()
    );
    pad.tap("b");
    session.wait_for_screen(&["Rebind cancelled."]);

    // The first key press brings the key hints back.
    session.send(ESC);
    session.wait_for_screen(&["130R - Settings", "Esc back"]);
    session.send(&[0x03]);
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn gamepad_leaves_a_live_race_only_after_the_confirmation() {
    let dir = TempDir::new("gamepad-live");
    seed_profile(dir.path(), "Yash");
    let pad = TestPad::new(dir.path());
    let mut session = TerminalSession::spawn(&[
        ("130R_CONFIG_DIR", dir.path().to_str().expect("utf-8 dir")),
        ("130R_TEST_GAMEPAD", pad.env()),
        ("130R_MP_TEST", "host"),
        ("130R_MP_TEST_BOTS", "1"),
        ("130R_RACE_SEED", "130"),
    ]);
    open_multiplayer_hub(&mut session);
    pad.tap("a");
    session.wait_for_screen(&["130R - Multiplayer - Host setup"]);
    pad.tap("a");
    session.wait_until("host lobby is ready to start", |screen| {
        screen.contains("All ready.")
    });
    pad.tap("a");
    session.wait_for_screen(&["PRE-START", "RT throttle", "Start leave race"]);
    pad.send("start");
    session.wait_for_screen(&["Leave race? A/B", "A    Leave race", "B    Keep racing"]);
    pad.tap("b");
    session.wait_until("leave dialog closes on B", |screen| {
        !screen.contains("Leave race? A/B") && screen.contains("PRE-START")
    });
    pad.send("start");
    session.wait_for_screen(&["Leave race? A/B"]);
    pad.tap("a");
    session.wait_for_screen(&["You left the live race."]);
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_output();
    session.assert_terminal_restored();
}
