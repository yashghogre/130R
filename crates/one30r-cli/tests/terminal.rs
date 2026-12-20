//! Seam 2: drives the real `130r` binary inside a pseudo-terminal, parses the
//! emitted bytes with a terminal screen model, and checks what the player sees.
#![cfg(unix)]

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, ExitStatus, PtySize, native_pty_system};
use vt100::Parser;

const ROWS: u16 = 24;
const COLS: u16 = 120;
const TIMEOUT: Duration = Duration::from_secs(10);

const TITLE: &[&str] = &["Terminal F1 Racing", "Press q to quit"];

enum Pumped {
    Data,
    Timeout,
    Closed,
}

struct TerminalSession {
    parser: Parser,
    output: Receiver<Vec<u8>>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
}

impl TerminalSession {
    fn spawn(extra_env: &[(&str, &str)]) -> Self {
        Self::spawn_args(&[], extra_env)
    }

    fn spawn_args(args: &[&str], extra_env: &[(&str, &str)]) -> Self {
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_130r"));
        for arg in args {
            command.arg(arg);
        }
        for (key, value) in extra_env {
            command.env(key, value);
        }
        Self::spawn_command(command)
    }

    fn spawn_command(command: CommandBuilder) -> Self {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: ROWS,
                cols: COLS,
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
                NonZeroU16::new(ROWS).expect("non-zero rows"),
                NonZeroU16::new(COLS).expect("non-zero cols"),
                0,
            ),
            output,
            writer,
            child,
        }
    }

    fn pump(&mut self, wait: Duration) -> Pumped {
        match self.output.recv_timeout(wait) {
            Ok(chunk) => {
                self.parser.process(&chunk);
                Pumped::Data
            }
            Err(RecvTimeoutError::Timeout) => Pumped::Timeout,
            Err(RecvTimeoutError::Disconnected) => Pumped::Closed,
        }
    }

    /// Feeds output into the screen model until every needle is visible.
    fn wait_for_screen(&mut self, needles: &[&str]) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let screen = self.parser.screen().contents();
            if needles.iter().all(|needle| screen.contains(needle)) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {needles:?}; screen was:\n{screen}"
            );
            let wait = (deadline - Instant::now()).min(Duration::from_millis(50));
            if let Pumped::Closed = self.pump(wait) {
                let screen = self.parser.screen().contents();
                panic!("130r exited before showing {needles:?}; screen was:\n{screen}");
            }
        }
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
    let mut session = TerminalSession::spawn(&[]);

    session.wait_for_screen(TITLE);
    assert!(
        session.parser.screen().alternate_screen(),
        "the title screen should be drawn on the alternate screen"
    );
    assert!(
        session.parser.screen().hide_cursor(),
        "the title screen should hide the cursor"
    );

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
    let mut command = CommandBuilder::new("sh");
    command.arg("-c");
    command.arg(r#""$1"; status=$?; stty -a; exit $status"#);
    command.arg("sh");
    command.arg(env!("CARGO_BIN_EXE_130r"));
    let mut session = TerminalSession::spawn_command(command);

    session.wait_for_screen(TITLE);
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
    let mut session = TerminalSession::spawn(&[]);

    session.wait_for_screen(TITLE);
    session.send(&[0x03]);

    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");

    session.drain_output();
    session.assert_terminal_restored();
}

#[test]
fn a_panic_inside_the_terminal_ui_restores_the_terminal() {
    let mut session = TerminalSession::spawn(&[("130R_PANIC_AFTER_TITLE", "1")]);

    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 101, "exit status: {status:?}");

    session.drain_output();
    session.assert_terminal_restored();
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
    let saved = one30r_core::InputLog::load(&path).expect("load the recorded log");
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
