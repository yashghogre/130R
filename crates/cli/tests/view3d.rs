//! Seam 2 (3D view): drives the real `130r` binary inside a pseudo-terminal
//! with a fake Kitty-capable terminal responder that answers the capability
//! query, the first frame on each medium and the keyboard query, and records
//! every graphics escape sequence the game sends.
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

use engine::profile::{DisplayOverride, DrivingKeys, Profile};
use portable_pty::{Child, CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};
use vt100::Parser;

mod common;
use common::{MENU_MULTIPLAYER, MENU_RECORDS, MENU_SETTINGS};

const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TerminalKind {
    /// Answers `OK` to unquiet graphics commands and to the keyboard query.
    FakeKitty {
        keyboard_replies: bool,
        reject_shm: bool,
        reject_frames: bool,
    },
    /// Never answers a probe (a terminal that ignores Kitty graphics).
    Silent,
}

fn fake_kitty() -> TerminalKind {
    TerminalKind::FakeKitty {
        keyboard_replies: true,
        reject_shm: false,
        reject_frames: false,
    }
}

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
            std::env::temp_dir().join(format!("cli3d-{}-{label}-{number}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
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

fn seed_profile(dir: &Path, name: &str, override_display: Option<DisplayOverride>) {
    let mut profile = Profile::new(name).expect("valid name");
    if let Some(display) = override_display {
        profile.settings.display_override = display;
    }
    profile.save_to_dir(dir).expect("save seeded profile");
}

fn seed_profile_with_arrows(dir: &Path, name: &str) {
    let mut profile = Profile::new(name).expect("valid name");
    profile.settings.driving_keys = DrivingKeys::Arrows;
    profile.save_to_dir(dir).expect("save seeded profile");
}

enum Pumped {
    Data,
    Timeout,
    Closed,
}

struct PtyTerminal {
    parser: Parser,
    output: Receiver<Vec<u8>>,
    raw: Vec<u8>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    kind: TerminalKind,
    scan: Vec<u8>,
    master: Box<dyn MasterPty + Send>,
}

impl PtyTerminal {
    fn spawn(
        args: &[&str],
        env: &[(&str, &str)],
        kind: TerminalKind,
        rows: u16,
        cols: u16,
    ) -> Self {
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_130r"));
        for arg in args {
            command.arg(arg);
        }
        for key in ["TMUX", "SSH_CONNECTION", "SSH_TTY", "KITTY_WINDOW_ID"] {
            command.env_remove(key);
        }
        // PTY tests never open a real audio device unless a test overrides this.
        command.env("130R_NO_AUDIO", "1");
        // A gamepad plugged into the test machine must not press buttons.
        command.env("130R_NO_GAMEPAD", "1");
        // PTY tests never wait on launch splash timing unless they test it.
        command.env("130R_SKIP_SPLASH", "1");
        for (key, value) in env {
            command.env(key, value);
        }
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
            let mut buffer = [0u8; 8192];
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
            kind,
            scan: Vec::new(),
            master: pair.master,
        }
    }

    /// Resizes the pseudo-terminal window and the screen model.
    fn resize(&mut self, rows: u16, cols: u16) {
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("resize the pseudo-terminal");
        self.parser.set_size(
            NonZeroU16::new(rows).expect("non-zero rows"),
            NonZeroU16::new(cols).expect("non-zero cols"),
        );
    }

    fn pump(&mut self, wait: Duration) -> Pumped {
        match self.output.recv_timeout(wait) {
            Ok(chunk) => {
                self.raw.extend_from_slice(&chunk);
                self.parser.process(&chunk);
                self.scan.extend_from_slice(&chunk);
                self.respond();
                Pumped::Data
            }
            Err(RecvTimeoutError::Timeout) => Pumped::Timeout,
            Err(RecvTimeoutError::Disconnected) => Pumped::Closed,
        }
    }

    /// Fake terminal behaviour: answer unquiet Kitty graphics commands and the
    /// Kitty keyboard flags query. Quiet frames (`q=2`) get no reply.
    fn respond(&mut self) {
        let (keyboard_replies, reject_shm, reject_frames) = match self.kind {
            TerminalKind::Silent => {
                self.scan.clear();
                return;
            }
            TerminalKind::FakeKitty {
                keyboard_replies,
                reject_shm,
                reject_frames,
            } => (keyboard_replies, reject_shm, reject_frames),
        };
        let mut replies: Vec<Vec<u8>> = Vec::new();
        loop {
            let Some(escape) = self.scan.iter().position(|&byte| byte == 0x1b) else {
                self.scan.clear();
                break;
            };
            if escape > 0 {
                self.scan.drain(..escape);
            }
            if self.scan.len() < 4 {
                break;
            }
            if self.scan.starts_with(b"\x1b[?u") {
                if keyboard_replies {
                    replies.push(b"\x1b[?31u".to_vec());
                }
                self.scan.drain(..4);
                continue;
            }
            if self.scan.starts_with(b"\x1b_G") {
                let Some(relative_end) = self.scan[3..].windows(2).position(|w| w == b"\x1b\\")
                else {
                    break; // sequence not complete yet
                };
                let end = 3 + relative_end;
                let body = self.scan[3..end].to_vec();
                self.scan.drain(..end + 2);
                let text = String::from_utf8_lossy(&body).into_owned();
                let (header, _payload) = text.split_once(';').unwrap_or((text.as_str(), ""));
                if header.contains("q=2") {
                    continue;
                }
                let id = header
                    .split(',')
                    .find_map(|pair| pair.strip_prefix("i="))
                    .unwrap_or("1");
                if header.contains("t=s") && reject_shm {
                    replies.push(
                        format!("\x1b_Gi={id};EINVAL: shared memory disabled\x1b\\").into_bytes(),
                    );
                } else if header.contains("a=T") && reject_frames {
                    replies.push(
                        format!("\x1b_Gi={id};EINVAL: image frames disabled\x1b\\").into_bytes(),
                    );
                } else {
                    replies.push(format!("\x1b_Gi={id};OK\x1b\\").into_bytes());
                }
                continue;
            }
            // Some other escape sequence: skip to the next ESC byte.
            if let Some(next) = self.scan[1..].iter().position(|&byte| byte == 0x1b) {
                self.scan.drain(..1 + next);
            } else {
                self.scan.clear();
                break;
            }
        }
        for reply in replies {
            let _ = self.writer.write_all(&reply);
            let _ = self.writer.flush();
        }
    }

    fn wait_until(&mut self, label: &str, predicate: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if predicate(self) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {label}; screen was:\n{}",
                self.parser.screen().contents()
            );
            let wait = (deadline - Instant::now()).min(Duration::from_millis(20));
            if let Pumped::Closed = self.pump(wait) {
                if predicate(self) {
                    return;
                }
                panic!(
                    "130r exited before {label}; screen was:\n{}",
                    self.parser.screen().contents()
                );
            }
        }
    }

    fn wait_for_screen(&mut self, needles: &[&str]) {
        self.wait_until(&format!("{needles:?}"), |session| {
            let screen = session.parser.screen().contents();
            needles.iter().all(|needle| screen.contains(needle))
        });
    }

    fn wait_for_raw(&mut self, label: &str, predicate: impl Fn(&[u8]) -> bool) {
        self.wait_until(label, |session| predicate(&session.raw));
    }

    fn send(&mut self, bytes: &[u8]) {
        // Kitty terminals encode Escape as CSI 27 u; a bare ESC can merge with
        // a delayed terminal reply and be parsed as a different key sequence.
        let bytes = if matches!(self.kind, TerminalKind::FakeKitty { .. }) && bytes == b"\x1b" {
            b"\x1b[27u".as_slice()
        } else {
            bytes
        };
        self.writer.write_all(bytes).expect("write to the pty");
        self.writer.flush().expect("flush the pty");
    }

    fn wait_for_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let _ = self.pump(Duration::from_millis(20));
            if let Some(status) = self.child.try_wait().expect("poll the child") {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for 130r to exit; screen was:\n{}",
                self.parser.screen().contents()
            );
        }
    }

    fn drain_after_exit(&mut self) {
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

    fn raw_text(&self) -> String {
        String::from_utf8_lossy(&self.raw).into_owned()
    }

    fn screen(&self) -> String {
        self.parser.screen().contents()
    }

    fn assert_terminal_restored(&self) {
        let screen = self.parser.screen();
        assert!(
            !screen.alternate_screen(),
            "the alternate screen was not left"
        );
        assert!(!screen.hide_cursor(), "the cursor is still hidden");
    }
}

fn kitty_env(config_dir: &str) -> Vec<(&str, &str)> {
    vec![
        ("130R_CONFIG_DIR", config_dir),
        ("TERM", "xterm-ghostty"),
        ("TERM_PROGRAM", "ghostty"),
        ("TERM_PROGRAM_VERSION", "1.4.0"),
        ("COLORTERM", "truecolor"),
    ]
}

/// Every complete `a=T` graphics frame header in `raw`, in order.
fn frame_headers(raw: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(raw);
    let mut headers = Vec::new();
    let mut offset = 0usize;
    while let Some(pos) = text[offset..].find("\x1b_G") {
        let start = offset + pos + 3;
        let Some(rel_end) = text[start..].find("\x1b\\") else {
            break;
        };
        let body = &text[start..start + rel_end];
        if let Some((header, _)) = body.split_once(';')
            && header.contains("a=T")
        {
            headers.push(header.to_string());
        }
        offset = start + rel_end + 2;
    }
    headers
}

/// Most recent complete `a=T` frame header containing `needle` (for example
/// `s=960` for a 3D view session frame or `c=68,r=26` for the showroom hero).
fn last_frame_header(raw: &[u8], needle: &str) -> Option<String> {
    frame_headers(raw)
        .into_iter()
        .rev()
        .find(|header| header.contains(needle))
}

fn count_occurrences(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .filter(|w| *w == needle)
        .count()
}

/// Decodes the most recent complete `a=T` temp-file frame in `raw` whose
/// header contains `needle`, reads its RGBA file and returns the header and
/// pixels. None when no such frame is complete or its file is already gone.
fn latest_tmpfile_frame(raw: &[u8], needle: &str) -> Option<(String, Vec<u8>)> {
    use base64::Engine as _;
    let text = String::from_utf8_lossy(raw);
    let mut last: Option<(String, String)> = None;
    let mut offset = 0usize;
    while let Some(pos) = text[offset..].find("\x1b_G") {
        let start = offset + pos + 3;
        let Some(rel_end) = text[start..].find("\x1b\\") else {
            break;
        };
        let body = &text[start..start + rel_end];
        if let Some((header, payload)) = body.split_once(';')
            && header.contains("a=T")
            && header.contains("t=t")
            && header.contains(needle)
        {
            last = Some((header.to_string(), payload.to_string()));
        }
        offset = start + rel_end + 2;
    }
    let (header, payload) = last?;
    let path = String::from_utf8(
        base64::engine::general_purpose::STANDARD
            .decode(payload.as_bytes())
            .ok()?,
    )
    .ok()?;
    let pixels = fs::read(path).ok()?;
    Some((header, pixels))
}

/// Counts saturated red and blue/cyan pixels in an RGBA frame. The car livery
/// fills a large part of the hero, while the studio floor and backdrop are
/// low-saturation slate/navy and the thin accent ring is small, so a team
/// change moves these counts by thousands of pixels.
fn livery_pixel_counts(pixels: &[u8]) -> (usize, usize) {
    let mut red = 0usize;
    let mut blue = 0usize;
    for px in pixels.as_chunks::<4>().0 {
        let (r, g, b) = (i32::from(px[0]), i32::from(px[1]), i32::from(px[2]));
        if r > 110 && r > g * 2 + 20 && r > b * 2 + 20 {
            red += 1;
        } else if b > 110 && b > r + 40 && (g > 60 || b > r * 2) {
            blue += 1;
        }
    }
    (red, blue)
}

/// Temp-directory names matching the presenter's per-process frame folder.
fn frame_temp_leftovers(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .expect("read temp dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("130r-tty-graphics-protocol"))
        .collect()
}

/// Kitty keyboard protocol press, repeat and release sequences for a plain
/// lowercase letter key. Crossterm parses these as Press, Repeat and Release.
fn kitty_key(c: u8, kind: u8) -> Vec<u8> {
    format!("\x1b[{};1:{kind}u", u32::from(c)).into_bytes()
}

fn kitty_press(c: u8) -> Vec<u8> {
    kitty_key(c, 1)
}

fn kitty_repeat(c: u8) -> Vec<u8> {
    kitty_key(c, 2)
}

fn kitty_release(c: u8) -> Vec<u8> {
    kitty_key(c, 3)
}

/// Kitty keyboard protocol press or release for an arrow key (`A` Up, `B`
/// Down, `C` Right, `D` Left) with no modifiers.
fn kitty_arrow(code: u8, kind: u8) -> Vec<u8> {
    format!("\x1b[1;1:{kind}{}", char::from(code)).into_bytes()
}

fn kitty_arrow_press(code: u8) -> Vec<u8> {
    kitty_arrow(code, 1)
}

fn kitty_arrow_release(code: u8) -> Vec<u8> {
    kitty_arrow(code, 3)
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

fn enter_time_trial(session: &mut PtyTerminal) {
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
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select scheme",
        "Circuit: Monza",
        "Beginner",
        "Advanced",
        "Enter next",
    ]);
    // Beginner is highlighted by default; Down moves to Advanced.
    session.wait_until("Beginner highlighted by default", |session| {
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Beginner"))
    });
    session.send(b"\x1b[B");
    session.wait_until("Advanced highlighted", |session| {
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Advanced"))
    });
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select weather",
        "Circuit: Monza",
        "Scheme: Advanced",
        "Dry",
        "Light rain",
        "Heavy rain",
        "Enter next",
    ]);
    // Dry is highlighted by default; continue to the dry Compound picker.
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select starting Compound",
        "Weather: Dry",
        "Soft",
        "Medium",
        "Hard",
        "Enter start",
    ]);
    // Medium is highlighted by default.
    session.send(b"\r");
}

#[test]
fn fake_kitty_terminal_gets_the_3d_view_with_valid_framing_hud_cameras_and_cleanup() {
    let dir = TempDir::new("3d-view");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);

    // The Paddock hub renders its text in the wide two-column layout; on a
    // 3D-capable terminal the live showroom hero fills the right-hand column
    // instead of the Textmode info card.
    session.wait_for_screen(&[
        "Terminal Formula Racing",
        "Player profile: Yash",
        "DRIVE",
        "GARAGE",
        "Press q to quit",
    ]);
    session.wait_for_raw("showroom hero frame", |raw| {
        last_frame_header(raw, "c=68,r=26").is_some()
    });
    let screen = session.screen();
    assert!(
        !screen.contains("NEXT UP · MONZA") && !screen.contains("Controls tip"),
        "the info card must not be drawn under the active showroom hero:\n{screen}"
    );
    assert!(
        session.raw_text().contains("\x1b_Ga=q,i=31,"),
        "the active graphics probe runs on entering the 3D-capable menu"
    );

    enter_time_trial(&mut session);
    session.wait_for_raw("first 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    // The session frame carries the fixed image id, raw RGBA, the cell
    // rectangle and local shared memory, and is wrapped in DEC 2026 sync.
    let header = last_frame_header(&session.raw, "s=960").expect("a session frame header was sent");
    for key in [
        "a=T", "f=32", "s=960", "v=540", "t=s", "i=1", "C=1", "c=", "r=",
    ] {
        assert!(
            header.contains(key),
            "missing {key} in frame header {header}"
        );
    }
    let raw = session.raw_text();
    assert!(
        raw.contains("\x1b_Ga=q,i=31,"),
        "the active graphics probe must run first"
    );
    assert!(
        raw.contains("\x1b[?2026h"),
        "frames must be wrapped in DEC 2026 sync output"
    );
    assert!(
        raw.contains("\x1b[?2026l"),
        "synchronized output must be closed"
    );

    session.wait_for_screen(&["SPEED", "GEAR", "LAP 1", "Chase camera", "C cycles camera"]);
    let screen = session.screen();
    assert!(
        screen.contains("DELTA"),
        "HUD rows stay as terminal text: {screen}"
    );
    assert!(screen.contains("130R | Monza | Time Trial | Advanced"));
    assert!(session.parser.screen().alternate_screen());

    // Quiet steady-state frames keep flowing; more sync blocks arrive.
    let sync_before = count_occurrences(&session.raw, b"\x1b[?2026h");
    session.wait_for_raw("steady-state frames", |raw| {
        count_occurrences(raw, b"\x1b[?2026h") >= sync_before + 4
    });
    let after = session.raw[session.raw.len().saturating_sub(2048)..].to_vec();
    assert!(
        count_occurrences(&after, b"q=2") > 0,
        "steady-state frames must be quiet (q=2)"
    );

    // Camera cycle key: Chase -> T-cam -> Cockpit -> Chase, HUD text only.
    session.send(b"c");
    session.wait_for_screen(&["Camera: T-cam"]);
    session.send(b"c");
    session.wait_for_screen(&["Camera: Cockpit camera"]);
    session.send(b"c");
    session.wait_for_screen(&["Camera: Chase camera"]);

    // Pause and quit session: images are deleted before the menu redraws.
    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED", "session clock frozen"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?", "Y quit to main menu"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    assert!(
        session.raw_text().contains("\x1b_Ga=d,d=A"),
        "leaving the 3D view must delete its terminal image"
    );

    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn three_d_view_beginner_scheme_shows_racing_line_hud_and_reduced_keys() {
    let dir = TempDir::new("3d-beginner");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);
    session.wait_for_screen(&["Player profile: Yash", "Time Trial", "Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select circuit", "Monza", "Buddh"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select scheme",
        "Circuit: Monza",
        "Beginner",
        "Advanced",
        "Enter next",
    ]);
    session.wait_until("Beginner highlighted by default", |session| {
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Beginner"))
    });
    // Advanced is one key away: Down highlights it, Up returns to Beginner.
    session.send(b"\x1b[B");
    session.wait_until("Advanced highlighted", |session| {
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Advanced"))
    });
    session.send(b"\x1b[A");
    session.wait_until("Beginner highlighted again", |session| {
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Beginner"))
    });
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select weather",
        "Scheme: Beginner",
        "Dry",
        "Light rain",
        "Heavy rain",
        "Enter next",
    ]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select starting Compound",
        "Weather: Dry",
        "Soft",
        "Medium",
        "Hard",
        "Enter start",
    ]);
    session.send(b"\r");
    session.wait_for_raw("first Beginner 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Beginner",
        "RACING LINE ON",
        "Chase camera",
        "W throttle",
        "Space Boost",
    ]);
    let screen = session.screen();
    for absent in ["reset to track", "half pedals", "brake bias", "MFD"] {
        assert!(
            !screen.contains(absent),
            "Beginner 3D view hints should not mention {absent}; screen:\n{screen}"
        );
    }
    session.wait_for_raw("steady-state Beginner 3D frames", |raw| {
        count_occurrences(raw, b"\x1b[?2026h") >= 6
    });
    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED", "session clock frozen"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?", "Y quit to main menu"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn three_d_view_arrow_driving_shows_arrow_hints_and_holds_and_releases_arrows() {
    let dir = TempDir::new("3d-arrows");
    seed_profile_with_arrows(dir.path(), "Yash");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let log = dir.path().join("arrows-3d.bin");
    let log_text = log.to_str().expect("utf-8 log path").to_string();
    let mut env = kitty_env(config);
    env.push(("130R_SESSION_LOG", &log_text));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);
    session.wait_for_screen(&["Player profile: Yash", "Time Trial", "Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select circuit", "Monza", "Buddh", "Esc back"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select scheme", "Circuit: Monza", "Beginner", "Enter next"]);
    session.wait_until("Beginner highlighted by default", |session| {
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Beginner"))
    });
    session.send(b"\r");
    session.wait_for_screen(&["Select weather", "Scheme: Beginner", "Enter next"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select starting Compound", "Enter start"]);
    session.send(b"\r");
    session.wait_for_raw("first Beginner 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Beginner",
        "RACING LINE ON",
        "Camera: Chase camera   C cycles camera",
        "↑ throttle",
        "↓ brake",
        "←/→ steer",
        "Space Boost",
        "Esc pause",
        "C camera",
    ]);
    let screen = session.screen();
    for absent in ["W throttle", "S brake", "A/D steer"] {
        assert!(
            !screen.contains(absent),
            "Beginner 3D view Arrows hints must not show {absent:?}; screen:\n{screen}"
        );
    }

    // W does not throttle in Arrows mode.
    session.send(&kitty_press(b'w'));
    let until = Instant::now() + Duration::from_millis(250);
    while Instant::now() < until {
        session.pump(Duration::from_millis(20));
    }
    assert!(
        !throttle_bar_filled(&session.screen()),
        "W must not fill the throttle bar in Arrows mode:\n{}",
        session.screen()
    );
    session.send(&kitty_release(b'w'));

    // Up arrow holds throttle until its release event arrives.
    session.send(&kitty_arrow_press(b'A'));
    session.wait_until("throttle bar filled by arrow Up", |session| {
        throttle_bar_filled(&session.screen())
    });
    session.send(&kitty_arrow_press(b'D'));
    let until = Instant::now() + Duration::from_millis(350);
    while Instant::now() < until {
        session.pump(Duration::from_millis(20));
    }
    assert!(
        throttle_bar_filled(&session.screen()),
        "arrow Up throttle must stay held until its release:\n{}",
        session.screen()
    );
    session.send(&kitty_arrow_release(b'A'));
    session.wait_until("throttle bar empty after arrow Up release", |session| {
        !throttle_bar_filled(&session.screen())
    });
    session.send(&kitty_arrow_release(b'D'));

    // Pause and resume status lines follow the active keys.
    session.send(b"\x1b");
    session.wait_for_screen(&[
        "PAUSED - session clock frozen.",
        "Esc resume",
        "Q quit session",
    ]);
    session.send(b"\x1b");
    session.wait_until("resumed from pause", |session| {
        session.screen().contains("Camera: Chase camera")
    });
    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED", "session clock frozen"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?", "Y quit to main menu"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();

    let saved = engine::InputLog::load(&log).expect("load the session log");
    let throttle = bit_blocks(&saved.actions, engine::ActionState::THROTTLE);
    assert_eq!(
        throttle.len(),
        1,
        "arrow Up should record exactly one throttle hold, got {throttle:?}"
    );
    let steer = bit_blocks(&saved.actions, engine::ActionState::STEER_LEFT);
    assert_eq!(
        steer.len(),
        1,
        "arrow Left should record one steer-left hold, got {steer:?}"
    );
    assert!(bit_blocks(&saved.actions, engine::ActionState::SHIFT_UP).is_empty());
}

#[test]
fn buddh_is_selectable_in_the_3d_view_with_its_own_scenery_and_hud_title() {
    let dir = TempDir::new("3d-view-buddh");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);

    session.wait_for_screen(&["Player profile: Yash", "Time Trial", "Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select circuit", "Monza", "Buddh"]);
    session.send(b"\x1b[B");
    session.wait_for_screen(&["> Buddh"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select scheme",
        "Circuit: Buddh",
        "Beginner",
        "Advanced",
        "Enter next",
    ]);
    session.send(b"\x1b[B");
    session.wait_for_screen(&["> Advanced"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select weather",
        "Circuit: Buddh",
        "Scheme: Advanced",
        "Dry",
        "Light rain",
        "Heavy rain",
        "Enter next",
    ]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select starting Compound",
        "Weather: Dry",
        "Soft",
        "Medium",
        "Hard",
        "Enter start",
    ]);
    session.send(b"\r");
    session.wait_for_raw("first Buddh 3D view frame", |raw| {
        String::from_utf8_lossy(raw).contains("\x1b_Ga=T")
    });
    session.wait_for_screen(&[
        "130R | Buddh | Time Trial | Advanced",
        "SPEED",
        "Chase camera",
    ]);
    // Wait until the steady-state loop is running so key input is read by the
    // session loop rather than the first-frame handshake.
    session.wait_for_raw("steady-state 3D frames", |raw| {
        count_occurrences(raw, b"\x1b[?2026h") >= 6
    });

    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn ctrl_c_during_the_3d_view_deletes_images_and_restores_the_terminal() {
    let dir = TempDir::new("3d-ctrl-c");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);
    enter_time_trial(&mut session);
    session.wait_for_raw("first 3D view frame", |raw| {
        String::from_utf8_lossy(raw).contains("\x1b_Ga=T")
    });
    session.wait_for_screen(&["Chase camera"]);
    session.wait_for_raw("steady-state frames", |raw| {
        count_occurrences(raw, b"\x1b[?2026h") >= 6
    });

    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
    let raw = session.raw_text();
    assert!(
        raw.contains("\x1b_Ga=d,d=A"),
        "images must be deleted on Ctrl-C"
    );
}

#[test]
fn panic_inside_the_3d_view_deletes_images_and_restores_the_terminal() {
    let dir = TempDir::new("3d-panic");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config);
    env.push(("130R_PANIC_AFTER_FRAMES", "3"));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);
    enter_time_trial(&mut session);

    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 101, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
    let raw = session.raw_text();
    assert!(
        raw.contains("\x1b_Ga=T"),
        "the 3D view rendered before panicking"
    );
    assert!(
        raw.contains("\x1b_Ga=d,d=A"),
        "the panic hook must delete the terminal image"
    );
}

#[test]
fn a_terminal_without_3d_view_support_automatically_uses_textmode() {
    let dir = TempDir::new("fallback-terminal-app");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let env = [
        ("130R_CONFIG_DIR", config),
        ("TERM", "xterm-256color"),
        ("TERM_PROGRAM", "Apple_Terminal"),
        ("TERM_PROGRAM_VERSION", "470"),
        ("COLORTERM", ""),
    ];
    let mut session = PtyTerminal::spawn(&[], &env, TerminalKind::Silent, 30, 120);
    enter_time_trial(&mut session);
    session.wait_for_screen(&["130R | Monza | Time Trial | Advanced", "SPEED", "Esc pause"]);
    let raw = session.raw_text();
    assert_eq!(
        count_occurrences(raw.as_bytes(), b"\x1b_G"),
        0,
        "an unsupported terminal must not receive any Kitty graphics escape"
    );
    let screen = session.screen();
    assert!(
        screen.contains('█'),
        "Textmode map should draw; screen:\n{screen}"
    );

    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn a_ghostty_terminal_that_ignores_the_probe_falls_back_to_textmode() {
    let dir = TempDir::new("fallback-ghostty-silent");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), TerminalKind::Silent, 30, 120);
    enter_time_trial(&mut session);
    session.wait_for_screen(&["130R | Monza | Time Trial | Advanced", "SPEED", "Esc pause"]);
    let raw = session.raw_text();
    assert!(
        raw.contains("\x1b_Ga=q,i=31,"),
        "a Ghostty hint must trigger the active probe"
    );
    assert!(
        !raw.contains("\x1b_Ga=T"),
        "no 3D view frame may be sent when the probe times out"
    );
    assert!(session.screen().contains('█'));

    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?"]);
    session.send(b"y");
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn forced_textmode_in_settings_skips_the_3d_view_on_a_capable_terminal() {
    let dir = TempDir::new("forced-textmode");
    seed_profile(dir.path(), "Yash", Some(DisplayOverride::Textmode));
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);
    enter_time_trial(&mut session);
    session.wait_for_screen(&["130R | Monza | Time Trial | Advanced", "SPEED", "Esc pause"]);
    let raw = session.raw_text();
    assert!(
        !raw.contains("\x1b_G"),
        "forced Textmode must not probe or send graphics escapes"
    );
    assert!(session.screen().contains('█'), "Textmode map should draw");
    session.send(&[0x03]);
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn refused_shared_memory_steps_to_temp_files_and_cleans_them_up() {
    let dir = TempDir::new("fallback-tmpfile");
    seed_profile(dir.path(), "Yash", None);
    let tmp = TempDir::new("tmpfile-root");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let tmp_text = tmp.path().to_str().expect("utf-8 tmp dir");
    let mut env = kitty_env(config);
    env.push(("TMPDIR", tmp_text));
    let kind = TerminalKind::FakeKitty {
        keyboard_replies: true,
        reject_shm: true,
        reject_frames: false,
    };
    let mut session = PtyTerminal::spawn(&[], &env, kind, 30, 120);
    enter_time_trial(&mut session);
    session.wait_for_raw("temp-file frame after shm refusal", |raw| {
        let text = String::from_utf8_lossy(raw);
        text.matches("\x1b_Ga=T").any(|_| true)
            && text.split("\x1b_Ga=T").skip(1).any(|part| {
                part.split("\x1b\\")
                    .next()
                    .is_some_and(|h| h.contains("t=t"))
            })
    });
    session.wait_for_screen(&["SPEED", "Chase camera"]);
    let raw = session.raw_text();
    assert!(raw.contains("t=s,i=1"), "shared memory is tried first");
    assert!(raw.contains("t=t,i=1"), "then temp files");

    session.wait_for_raw("steady-state frames on temp files", |raw| {
        count_occurrences(raw, b"\x1b[?2026h") >= 6
    });
    session.send(&[0x03]);
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_after_exit();
    session.assert_terminal_restored();
    let leftovers: Vec<_> = fs::read_dir(tmp.path())
        .expect("read test tmp dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("130r-tty-graphics-protocol"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "temp frame directory left behind: {leftovers:?}"
    );
}

#[test]
fn bench_hook_writes_frame_stats_and_exits_on_its_own() {
    let dir = TempDir::new("bench-hook");
    let tmp = TempDir::new("bench-tmp");
    let stats = dir.path().join("stats.txt");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let tmp_text = tmp.path().to_str().expect("utf-8 tmp dir");
    let stats_text = stats.to_str().expect("utf-8 stats path");
    let mut env = kitty_env(config);
    env.extend([
        ("130R_AUTOSTART", "1"),
        ("130R_BENCH_FRAMES", "25"),
        ("130R_FRAME_STATS", stats_text),
        ("130R_TRANSPORT", "tmpfile"),
        ("TMPDIR", tmp_text),
    ]);
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);
    let status = session.wait_for_exit();
    assert_eq!(
        status.exit_code(),
        0,
        "bench run should exit cleanly: {status:?}"
    );
    session.drain_after_exit();
    session.assert_terminal_restored();
    let text = fs::read_to_string(&stats).expect("stats file written");
    for key in [
        "transport: temporary file",
        "work_p50_ms:",
        "work_p95_ms:",
        "tier_start: 960x540",
        "image_cells: 81x23",
    ] {
        assert!(text.contains(key), "missing {key} in stats:\n{text}");
    }
    let frames: u64 = text
        .lines()
        .find_map(|line| line.strip_prefix("frames_presented: "))
        .and_then(|value| value.trim().parse().ok())
        .expect("frames presented");
    assert!(frames >= 25, "expected at least 25 frames, got {frames}");
    let leftovers: Vec<_> = fs::read_dir(tmp.path())
        .expect("read tmp dir")
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .contains("130r-tty-graphics-protocol")
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "temp files left behind after bench run"
    );
}

/// Top-right minimap square for a 3D view frame (`height / 6` side, small margin).
fn minimap_rect(width: u32, height: u32) -> (u32, u32, u32) {
    let side = height / 6;
    let margin = height / 48;
    (width - side - margin, margin, side)
}

/// Counts dark under-stroke and yellow player-arrow pixels inside the
/// transparent top-right minimap rectangle of a 3D view frame.
fn minimap_panel_counts(pixels: &[u8], width: u32, height: u32) -> (usize, usize, usize, usize) {
    let (x0, y0, side) = minimap_rect(width, height);
    let mut area = 0usize;
    let mut dark = 0usize;
    let mut yellow = 0usize;
    let mut yellow_near_anchor = 0usize;
    let anchor_x = x0 as i32 + (side / 2) as i32;
    let anchor_y = y0 as i32 + (side as f32 * 0.70) as i32;
    for y in y0..y0 + side {
        for x in x0..x0 + side {
            let index = ((y * width + x) * 4) as usize;
            let (r, g, b) = (pixels[index], pixels[index + 1], pixels[index + 2]);
            area += 1;
            let luminance = u32::from(r) + u32::from(g) + u32::from(b);
            if luminance < 180 {
                dark += 1;
            }
            if r > 170 && g > 140 && b < 120 && r > b + 70 {
                yellow += 1;
                let dx = x as i32 - anchor_x;
                let dy = y as i32 - anchor_y;
                if dx.abs() <= 12 && dy.abs() <= 12 {
                    yellow_near_anchor += 1;
                }
            }
        }
    }
    (area, dark, yellow, yellow_near_anchor)
}

/// Copies the minimap crop out of a 960x540 RGBA frame for mode comparison.
fn minimap_crop(pixels: &[u8], width: u32, height: u32) -> Vec<u8> {
    let (x0, y0, side) = minimap_rect(width, height);
    let mut out = Vec::with_capacity((side * side * 4) as usize);
    for y in y0..y0 + side {
        let start = ((y * width + x0) * 4) as usize;
        out.extend_from_slice(&pixels[start..start + (side * 4) as usize]);
    }
    out
}

fn crop_changed_pixels(before: &[u8], after: &[u8]) -> usize {
    let before = before.as_chunks::<4>().0;
    let after = after.as_chunks::<4>().0;
    before
        .iter()
        .zip(after.iter())
        .filter(|(a, b)| (0..3).any(|channel| a[channel].abs_diff(b[channel]) > 8))
        .count()
}

#[test]
fn time_trial_minimap_draws_transparently_in_the_top_right_of_a_real_frame() {
    let dir = TempDir::new("minimap-pty");
    let tmp = TempDir::new("minimap-tmp");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let tmp_text = tmp.path().to_str().expect("utf-8 tmp dir");
    let mut env = kitty_env(config);
    env.extend([
        ("130R_AUTOSTART", "1"),
        ("130R_TRANSPORT", "tmpfile"),
        ("TMPDIR", tmp_text),
    ]);
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);
    session.wait_for_raw("readable 960x540 temp-file frame", |raw| {
        latest_tmpfile_frame(raw, "s=960,v=540").is_some()
    });
    let (header, pixels) = latest_tmpfile_frame(&session.raw, "s=960,v=540")
        .expect("a real 3D view temp-file frame is readable");
    assert!(header.contains("t=t,i=1,C=1"), "frame header: {header}");
    assert_eq!(pixels.len(), 960 * 540 * 4);
    let (x0, y0, side) = minimap_rect(960, 540);
    assert_eq!((x0, y0, side), (859, 11, 90));
    let (area, dark, yellow, yellow_near_anchor) = minimap_panel_counts(&pixels, 960, 540);
    assert!(
        dark > 10,
        "minimap dark under-stroke/marker outlines should be visible: dark={dark}"
    );
    assert!(
        dark * 100 < area * 35,
        "minimap must be transparent with no dark panel fill: dark={dark}/{area}"
    );
    assert!(
        yellow > 4,
        "yellow player arrow should appear inside the panel: yellow={yellow}"
    );
    assert!(
        yellow_near_anchor > 2,
        "default local map should place the upward player arrow below centre: {yellow_near_anchor}"
    );
    // Sky corner pixels stay visible through the transparent overlay.
    for (x, y) in [(x0 + 2, y0 + 2), (x0 + side - 3, y0 + 2)] {
        let index = ((y * 960 + x) * 4) as usize;
        let luminance =
            u32::from(pixels[index]) + u32::from(pixels[index + 1]) + u32::from(pixels[index + 2]);
        assert!(
            luminance > 250,
            "corner ({x}, {y}) should remain the sky view, luminance={luminance}"
        );
    }
    // The terminal HUD rows stay as text around the image.
    session.wait_for_screen(&["SPEED", "130R | Monza | Time Trial | Advanced"]);
    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
    let leftovers = frame_temp_leftovers(tmp.path());
    assert!(
        leftovers.is_empty(),
        "minimap run left temp frames behind: {leftovers:?}"
    );
}

#[test]
fn m_toggles_between_the_local_and_full_minimap_in_the_3d_view() {
    let dir = TempDir::new("minimap-toggle");
    let tmp = TempDir::new("minimap-toggle-tmp");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let tmp_text = tmp.path().to_str().expect("utf-8 tmp dir");
    let mut env = kitty_env(config);
    env.extend([
        ("130R_AUTOSTART", "1"),
        ("130R_TRANSPORT", "tmpfile"),
        ("TMPDIR", tmp_text),
    ]);
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);
    session.wait_for_raw("readable local minimap frame", |raw| {
        latest_tmpfile_frame(raw, "s=960,v=540").is_some()
    });
    let (_, before) = latest_tmpfile_frame(&session.raw, "s=960,v=540")
        .expect("initial 3D view frame is readable");
    let before_crop = minimap_crop(&before, 960, 540);

    let mark = session.raw.len();
    session.send(b"m");
    session.wait_for_raw("readable full minimap frame after M", |raw| {
        raw.len() > mark && latest_tmpfile_frame(&raw[mark..], "s=960,v=540").is_some()
    });
    let (_, after) = latest_tmpfile_frame(&session.raw[mark..], "s=960,v=540")
        .expect("frame after M is readable");
    let after_crop = minimap_crop(&after, 960, 540);
    let changed = crop_changed_pixels(&before_crop, &after_crop);
    assert!(
        changed > 100,
        "M should switch the minimap from local zoom to the full map: changed={changed}"
    );

    // The session keeps running normally after the transient toggle.
    session.wait_for_screen(&["SPEED", "GEAR", "130R | Monza | Time Trial | Advanced"]);
    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
    let leftovers = frame_temp_leftovers(tmp.path());
    assert!(
        leftovers.is_empty(),
        "toggle run left temp frames behind: {leftovers:?}"
    );
}

fn run_doctor(
    args: &[&str],
    env: &[(&str, &str)],
    kind: TerminalKind,
) -> (ExitStatus, String, String, bool, bool) {
    let mut session = PtyTerminal::spawn(args, env, kind, 40, 120);
    let status = session.wait_for_exit();
    session.drain_after_exit();
    let screen = session.screen();
    let alternate = session.parser.screen().alternate_screen();
    let hidden_cursor = session.parser.screen().hide_cursor();
    (status, screen, session.raw_text(), alternate, hidden_cursor)
}

#[test]
fn doctor_reports_terminal_name_support_chosen_path_and_guidance_without_changing_anything() {
    let dir = TempDir::new("doctor-kitty");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let (status, screen, _raw, alternate, hidden) =
        run_doctor(&["doctor"], &kitty_env(config), fake_kitty());
    assert_eq!(status.exit_code(), 0, "doctor exit status: {status:?}");
    assert!(!alternate, "doctor must not switch to the alternate screen");
    assert!(!hidden, "doctor must not hide the cursor");
    for needle in [
        "Terminal: Ghostty 1.4.0",
        "3D view support: yes",
        "Truecolour: yes",
        "Key-release support: Kitty keyboard protocol",
        "Chosen display path: 3D view",
        "nothing to install",
        "changed nothing",
    ] {
        assert!(
            screen.contains(needle),
            "missing {needle:?} in doctor output:\n{screen}"
        );
    }
    assert!(
        fs::read_dir(dir.path())
            .expect("read config dir")
            .next()
            .is_none(),
        "doctor must not create or change any file"
    );

    // Old Ghostty: no 3D view yet and an explicit upgrade command.
    let dir_old = TempDir::new("doctor-old");
    let config_old = dir_old.path().to_str().expect("utf-8 config dir");
    let old_env = [
        ("130R_CONFIG_DIR", config_old),
        ("TERM", "xterm-ghostty"),
        ("TERM_PROGRAM", "ghostty"),
        ("TERM_PROGRAM_VERSION", "1.3.1"),
        ("COLORTERM", "truecolor"),
    ];
    let (status, screen, raw, _, _) = run_doctor(&["doctor"], &old_env, TerminalKind::Silent);
    assert_eq!(status.exit_code(), 0);
    for needle in [
        "Terminal: Ghostty 1.3.1",
        "3D view support: no",
        "Ghostty 1.4.0",
        "brew upgrade --cask ghostty",
        "Chosen display path: Textmode (truecolour)",
    ] {
        assert!(
            screen.contains(needle),
            "missing {needle:?} in doctor output:\n{screen}"
        );
    }
    assert!(
        !raw.contains("\x1b_Ga=q"),
        "an old Ghostty must not be probed"
    );

    // 256-colour terminal: Textmode with install guidance for both terminals.
    let dir_plain = TempDir::new("doctor-terminal-app");
    let config_plain = dir_plain.path().to_str().expect("utf-8 config dir");
    let plain_env = [
        ("130R_CONFIG_DIR", config_plain),
        ("TERM", "xterm-256color"),
        ("TERM_PROGRAM", "Apple_Terminal"),
        ("TERM_PROGRAM_VERSION", "470"),
        ("COLORTERM", ""),
    ];
    let (status, screen, raw, _, _) = run_doctor(&["doctor"], &plain_env, TerminalKind::Silent);
    assert_eq!(status.exit_code(), 0);
    for needle in [
        "Terminal: Terminal.app",
        "3D view support: no",
        "Truecolour: no",
        "Key-release support: auto-repeat fallback",
        "use a terminal that reports key releases, such as Ghostty 1.4+ or kitty",
        "Chosen display path: Textmode (256-colour)",
        "brew install --cask ghostty",
        "brew install --cask kitty",
    ] {
        assert!(
            screen.contains(needle),
            "missing {needle:?} in doctor output:\n{screen}"
        );
    }
    assert!(
        !raw.contains("\x1b_G"),
        "an unsupported terminal must not be probed"
    );
}

#[test]
fn doctor_reflects_a_forced_textmode_setting() {
    let dir = TempDir::new("doctor-forced");
    seed_profile(dir.path(), "Yash", Some(DisplayOverride::Textmode));
    let config = dir.path().to_str().expect("utf-8 config dir");
    let (status, screen, _raw, _, _) = run_doctor(&["doctor"], &kitty_env(config), fake_kitty());
    assert_eq!(status.exit_code(), 0);
    assert!(
        screen.contains("Chosen display path: Textmode (truecolour) — forced in Settings"),
        "{screen}"
    );
    assert!(screen.contains("nothing to install"), "{screen}");
    assert!(screen.contains("Settings > Display"), "{screen}");
}

#[test]
fn doctor_in_a_pipe_is_read_only_and_reports_no_probe() {
    let dir = TempDir::new("doctor-pipe");
    let output = Command::new(env!("CARGO_BIN_EXE_130r"))
        .arg("doctor")
        .env("130R_CONFIG_DIR", dir.path())
        .env("TERM", "xterm-ghostty")
        .env("TERM_PROGRAM", "ghostty")
        .env("TERM_PROGRAM_VERSION", "1.4.0")
        .env_remove("TMUX")
        .env_remove("SSH_CONNECTION")
        .output()
        .expect("run 130r doctor with piped output");
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8 doctor output");
    assert!(stdout.contains("Terminal: Ghostty 1.4.0"), "{stdout}");
    assert!(stdout.contains("3D view support: no — not run"), "{stdout}");
    assert!(
        stdout.contains("Chosen display path: Textmode (truecolour)"),
        "{stdout}"
    );
    assert!(stdout.contains("changed nothing"), "{stdout}");
    assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
}

#[test]
fn three_d_view_shows_pit_box_stop_release_hud_and_damage_repair() {
    let dir = TempDir::new("3d-pit");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config);
    env.push(("130R_TEST_PIT_START", "1"));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);

    session.wait_for_screen(&["Player profile: Yash", "Time Trial", "Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select circuit", "> Monza"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select scheme", "Circuit: Monza", "Enter next"]);
    // Beginner is highlighted by default, then Dry and Medium are the defaults
    // in the next two steps.
    session.wait_for_screen(&["> Beginner"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select weather", "Scheme: Beginner", "Enter next"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select starting Compound", "Weather: Dry", "Enter start"]);
    session.send(b"\r");

    session.wait_for_raw("first pit 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    // Top HUD rows around the image: title, pit prompts, limiter, damage.
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Beginner",
        "AERO DMG Front+Floor",
        "AERO DAMAGE",
        "PIT LIMITER ON",
        "PIT ASSIST",
        "STOP IN PIT BOX",
        "Chase camera",
    ]);
    session.wait_for_screen(&["PIT STOP 1."]);
    session.wait_for_screen(&[
        "PIT RELEASE",
        "AERO DMG None",
        "PIT LIMITER ON",
        "TYRE Medium 0%",
    ]);
    let frames = count_occurrences(&session.raw, b"\x1b[?2026h");
    assert!(
        frames >= 10,
        "the 3D view should keep presenting frames through the pit stop, saw {frames}"
    );

    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn three_d_view_hud_shows_2026_controls_and_mfd_rows() {
    let dir = TempDir::new("3d-controls");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);
    enter_time_trial(&mut session);
    session.wait_for_raw("first 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    session.wait_for_screen(&[
        "Chase camera",
        "AERO Corner",
        "BOOST off",
        "OVERTAKE --",
        "BATTERY 100%",
        "BIAS 60/40",
        "TYRE Medium 0%",
        "WEATHER Dry",
    ]);
    let advanced_screen = session.screen();
    assert!(
        !advanced_screen.contains("RACING LINE ON"),
        "Advanced HUD must hide the racing line indicator: {advanced_screen}"
    );
    // Wait until the steady-state loop is running so key input is read by the
    // session loop rather than the first-frame handshake.
    session.wait_for_raw("steady-state 3D frames", |raw| {
        count_occurrences(raw, b"\x1b[?2026h") >= 6
    });

    // The MFD opens in the bottom HUD rows around the 3D view and adjusts
    // without pausing the session.
    session.send(b"o");
    session.wait_for_screen(&["MFD Brakes", "Brake bias 60/40", "Brake migration 0/5"]);
    session.send(b".");
    session.wait_for_screen(&["MFD Brakes", "Brake bias 61/39"]);
    session.send(b"\t");
    session.wait_for_screen(&["MFD Differential", ">Entry 0/4", "Mid 0/4", "Exit 0/4"]);
    session.send(b"\t");
    session.wait_for_screen(&["MFD Energy", ">Engine map Race"]);
    session.send(b"\t");
    session.wait_for_screen(&[
        "MFD Info",
        "Overtake UNAVAILABLE",
        "Aero Corner",
        "Tyre Medium 0%",
    ]);
    session.send(b"o");
    session.wait_until("MFD closed", |session| {
        !session.screen().contains("MFD Info")
    });

    // Active Aero toggles Straight Mode with X while on throttle inside the
    // start zone, and closes again when W is released (the terminal reports
    // key releases, so the lift arrives as a Release event).
    session.send(b"wx");
    session.wait_for_screen(&["AERO Straight"]);
    session.send(kitty_release(b'w').as_slice());
    session.wait_until("lifting closes Active Aero", |session| {
        session.screen().contains("AERO Corner")
    });

    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED", "session clock frozen"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?", "Y quit to main menu"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn monaco_can_be_selected_from_the_circuit_picker_and_renders_in_the_3d_view() {
    let dir = TempDir::new("3d-view-monaco");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);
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
    for _ in 0..4 {
        session.send(b"\x1b[B");
    }
    session.wait_for_screen(&["> Monaco"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select scheme",
        "Circuit: Monaco",
        "Beginner",
        "Advanced",
        "Enter next",
    ]);
    // Beginner is highlighted by default; Down moves to Advanced.
    session.send(b"\x1b[B");
    session.wait_for_screen(&["> Advanced"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select weather",
        "Circuit: Monaco",
        "Scheme: Advanced",
        "Dry",
        "Light rain",
        "Heavy rain",
        "Enter next",
    ]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select starting Compound",
        "Weather: Dry",
        "Soft",
        "Medium",
        "Hard",
        "Enter start",
    ]);
    session.send(b"\r");
    session.wait_for_raw("first Monaco 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    session.wait_for_screen(&[
        "130R | Monaco | Time Trial | Advanced",
        "SPEED",
        "Chase camera",
        "C cycles camera",
    ]);
    let header = last_frame_header(&session.raw, "s=960").expect("a session frame header was sent");
    for key in ["a=T", "f=32", "s=960", "v=540", "i=1"] {
        assert!(
            header.contains(key),
            "missing {key} in frame header {header}"
        );
    }
    // Wait until the steady-state loop is running so key input is read by the
    // session loop rather than the first-frame reply handshake.
    session.wait_for_raw("steady-state 3D frames", |raw| {
        count_occurrences(raw, b"\x1b[?2026h") >= 6
    });
    session.send(b"c");
    session.wait_for_screen(&["Camera: T-cam"]);
    session.send(b"c");
    session.wait_for_screen(&["Camera: Cockpit camera"]);
    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn three_d_view_heavy_rain_selection_shows_wet_hud_and_wet_scene_stats() {
    let dir = TempDir::new("3d-view-heavy-rain");
    seed_profile(dir.path(), "Yash", None);
    let stats = dir.path().join("stats.txt");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let stats_text = stats.to_str().expect("utf-8 stats path").to_string();
    let mut env = kitty_env(config);
    env.push(("130R_FRAME_STATS", &stats_text));
    env.push(("130R_BENCH_FRAMES", "30"));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);

    session.wait_for_screen(&["Player profile: Yash", "Time Trial", "Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select circuit", "> Monza"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select scheme", "Circuit: Monza", "Enter next"]);
    session.send(b"\x1b[B");
    session.wait_for_screen(&["> Advanced"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select weather",
        "Circuit: Monza",
        "Scheme: Advanced",
        "Dry",
        "Light rain",
        "Heavy rain",
        "Enter next",
    ]);
    // Down twice selects Heavy rain; Enter starts the 3D view with wets forced.
    session.send(b"\x1b[B");
    session.send(b"\x1b[B");
    session.wait_for_screen(&["> Heavy rain"]);
    session.send(b"\r");

    session.wait_for_raw("first Heavy rain 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Advanced",
        "SPEED",
        "WEATHER Heavy rain",
        "TYRE Wet 0%",
        "Chase camera",
    ]);
    // With 30 benchmark frames the 3D view returns to the menu and writes the
    // frame stats: the scene look must be the Heavy rain preset (wetness 1).
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
    let text = fs::read_to_string(&stats).expect("stats file written");
    assert!(text.contains("weather: Heavy rain"), "stats:\n{text}");
    assert!(text.contains("wetness: 1.00"), "stats:\n{text}");
}

#[test]
fn autostart_with_light_rain_selects_the_light_rain_scene_and_shows_wet_hud() {
    let dir = TempDir::new("3d-view-light-rain");
    let tmp = TempDir::new("light-rain-tmp");
    let stats = dir.path().join("stats.txt");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let tmp_text = tmp.path().to_str().expect("utf-8 tmp dir");
    let stats_text = stats.to_str().expect("utf-8 stats path").to_string();
    let mut env = kitty_env(config);
    env.extend([
        ("130R_AUTOSTART", "1"),
        ("130R_WEATHER", "light"),
        ("130R_BENCH_FRAMES", "20"),
        ("130R_FRAME_STATS", &stats_text),
        ("130R_TRANSPORT", "tmpfile"),
        ("TMPDIR", tmp_text),
    ]);
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
    let text = fs::read_to_string(&stats).expect("stats file written");
    assert!(text.contains("weather: Light rain"), "stats:\n{text}");
    assert!(text.contains("wetness: 0.55"), "stats:\n{text}");
    // HUD rows are coloured runs, so each value is checked as its own run.
    let raw = session.raw_text();
    for needle in [
        "WEATHER",
        "Light rain",
        "TYRE",
        "Intermediate",
        "130R | Monza | Time Trial | Advanced",
    ] {
        assert!(
            raw.contains(needle),
            "HUD text {needle:?} missing from raw 3D view output"
        );
    }
}

// ---------------------------------------------------------------------------
// Quick Race in the 3D view (fake Kitty terminal): grid, lights, race HUD,
// all 20 cars rendered, and the results screen.
// ---------------------------------------------------------------------------

impl PtyTerminal {
    /// Repeats key presses until every needle is on the screen model, pumping
    /// terminal output between presses (held keys expire after 250 ms without
    /// a repeat on a legacy keyboard, and the start sequence is timed).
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

#[test]
fn three_d_view_quick_race_shows_grid_lights_twenty_cars_hud_and_results() {
    let dir = TempDir::new("3d-race");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config);
    env.push(("130R_RACE_FINAL_LAP", "1"));
    env.push(("130R_RACE_SEED", "130"));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);

    // Main menu -> Quick Race setup -> switch the Scheme row to Advanced -> start.
    session.wait_for_screen(&[
        "Player profile: Yash",
        "Time Trial",
        "Quick Race",
        "Settings",
    ]);
    session.send(b"\x1b[B");
    session.wait_until("Quick Race highlighted", |session| {
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Quick Race"))
    });
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Quick Race - Setup",
        "Player profile: Yash",
        "Team",
        "Asterion Motorsport",
        "teammate M. Quintero",
        "Grid slot",
        "20 of 20 (last)",
        "Enter start race",
    ]);
    // The Scheme row defaults to Beginner; move down to it and switch to Advanced.
    session.send(b"\x1b[B");
    session.send(b"\x1b[C");
    session.wait_for_screen(&["Advanced", "aids off, full 2026 controls"]);
    session.send(b"\r");

    session.wait_for_raw("first race 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    // Top HUD rows around the image show the Quick Race title and the start
    // sequence: pre-start window, five lights one per second, launch guidance.
    session.wait_for_screen(&[
        "130R | Monza | Quick Race | Advanced | Pro | Yash (Asterion Motorsport)",
        "PRE-START",
        "START",
        "LIGHTS",
        "○ ○ ○ ○ ○",
        "Hold S clutch",
        "release S at lights out",
        "REVS  4000 rpm",
    ]);
    // Hold the brake (clutch) and half throttle through the red lights until
    // lights out: the revs climb into the optimal launch window.
    session.hold_keys_until(b"sf", Duration::from_secs(14), &["RED LIGHTS 3 OF 5"]);
    session.hold_keys_until(b"sf", Duration::from_secs(8), &["RED LIGHTS 5 OF 5"]);
    let lit_screen = session.screen();
    assert!(
        lit_screen.contains("OPTIMAL"),
        "half throttle should show optimal launch revs; screen:\n{lit_screen}"
    );
    // Keep holding the clutch until lights out: the race HUD appears with
    // position, lap counter, final-lap notice and the lights out flash.
    session.hold_keys_until(
        b"sf",
        Duration::from_secs(8),
        &["POS", "LAP 3/3", "FINAL LAP", "LIGHTS OUT"],
    );
    let race_screen = session.screen();
    for needle in [
        "POS 20/20",
        "LAP 3/3",
        "TIME ",
        "GAP ",
        "TYRE Medium",
        "FINAL LAP",
        "LIGHTS OUT",
    ] {
        assert!(
            race_screen.contains(needle),
            "3D view race HUD is missing {needle:?}; screen:\n{race_screen}"
        );
    }
    assert!(
        race_screen
            .contains("130R | Monza | Quick Race | Advanced | Pro | Yash (Asterion Motorsport)"),
        "race title stays on the top row; screen:\n{race_screen}"
    );
    // Press R (reset to track): race control adds +5 s and the race HUD shows
    // the penalty notice in the top text rows around the image.
    session.send(b"r");
    session.wait_for_screen(&["+5s RESET TO TRACK"]);
    assert!(
        session.screen().contains("+5s RESET TO TRACK"),
        "3D view race HUD shows the reset penalty notice; screen:\n{}",
        session.screen()
    );
    // Release the clutch (S) and the half-throttle key (F) with key-release
    // events, let the reset penalty notice clear while the field moves away,
    // then hold throttle until the player crosses the line on the final lap:
    // the results screen lists the classification and times.
    let mut releases = kitty_release(b's');
    releases.extend_from_slice(&kitty_release(b'f'));
    session.send(&releases);
    session.wait_until("reset penalty notice clears", |session| {
        !session.screen().contains("+5s RESET TO TRACK")
    });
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
        "YOUR RACE",
        "Penalty: +5s",
        "FASTEST LAP",
        "Press Enter to return to the main menu.",
        "Esc/Q menu",
        "Ctrl-C quit",
    ] {
        assert!(
            results.contains(needle),
            "3D view results screen is missing {needle:?}; screen:\n{results}"
        );
    }
    assert!(
        session.raw_text().contains("\x1b_Ga=d,d=A"),
        "leaving the 3D view for the results screen must delete its terminal image"
    );
    assert!(
        results.lines().any(|line| line.contains("PEN"))
            && results.lines().any(|line| row_text(line).starts_with('>')
                && line.contains("Yash")
                && line.contains("+5s")),
        "3D view results show the player's +5s reset penalty; screen:\n{results}"
    );

    // Enter returns to the main menu; q quits cleanly with the terminal restored.
    session.send(b"\r");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn three_d_view_grand_prix_shows_qualifying_out_lap_flying_lap_and_results_from_the_grid() {
    let dir = TempDir::new("3d-grand-prix");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config);
    env.push(("130R_QUALIFY_SHORT", "1"));
    env.push(("130R_RACE_FINAL_LAP", "1"));
    env.push(("130R_RACE_SEED", "130"));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);

    // Main menu -> Grand Prix setup (no Grid slot row) -> start Qualifying.
    session.wait_for_screen(&[
        "Player profile: Yash",
        "Time Trial",
        "Quick Race",
        "Grand Prix",
        "Settings",
    ]);
    session.send(b"\x1b[B\x1b[B");
    session.wait_until("Grand Prix highlighted", |session| {
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Grand Prix"))
    });
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Grand Prix - Setup",
        "Player profile: Yash",
        "Circuit",
        "Monza",
        "Scheme",
        "Beginner",
        "Race distance",
        "Short",
        "AI difficulty",
        "Pro",
        "Weather preset",
        "Dry",
        "Starting Compound",
        "Medium",
        "Team",
        "Asterion Motorsport",
        "teammate M. Quintero",
        "Enter start Qualifying",
    ]);
    assert!(
        !session.screen().contains("Grid slot"),
        "Grand Prix setup has no Grid slot row; screen:\n{}",
        session.screen()
    );
    session.send(b"\r");

    // Qualifying in the 3D view: the first frame is a valid Kitty image and the
    // top HUD rows show the out-lap phase and the running out-lap timer.
    session.wait_for_raw("first Qualifying 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    session.wait_for_screen(&[
        "130R | Monza | Grand Prix Qualifying | Beginner | Pro | Yash (Asterion Motorsport)",
        "PHASE OUT LAP",
        "LAP 1/2",
        "TIME 0:0",
        "FLAGS  OUT LAP",
        "WEATHER Dry",
    ]);
    let out_lap = session.screen();
    assert!(
        !out_lap.contains("LAP INVALID"),
        "a clean out-lap shows no invalid warning; screen:\n{out_lap}"
    );

    // Hold W across the line: the flying lap starts and its timer runs from zero
    // while the out-lap time stays visible.
    session.hold_keys_until(
        b"w",
        Duration::from_secs(8),
        &["PHASE FLYING LAP", "LAP 2/2", "FLAGS  FLYING LAP"],
    );
    let flying = session.screen();
    assert!(
        flying.contains("OUT LAP 0:0") && flying.contains("TIME 0:0"),
        "3D view flying-lap HUD shows the out-lap time and the flying timer; screen:\n{flying}"
    );

    // Hold W to the line: the Qualifying classification appears in terminal
    // text and the 3D view image is deleted.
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
    let qualifying = session.screen();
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
    ] {
        assert!(
            qualifying.contains(needle),
            "3D view Qualifying classification is missing {needle:?}; screen:\n{qualifying}"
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
        session.raw_text().contains("\x1b_Ga=d,d=A"),
        "leaving Qualifying for its classification must delete the 3D view image"
    );

    // Enter starts the Grand Prix race in the 3D view from the Qualifying
    // grid: the player is on pole.
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R | Monza | Grand Prix | Beginner | Pro | Yash (Asterion Motorsport)",
        "PRE-START",
        "START",
        "○ ○ ○ ○ ○",
    ]);
    session.hold_keys_until(
        b"w",
        Duration::from_secs(14),
        &["POS", "LAP 3/3", "FINAL LAP", "LIGHTS OUT"],
    );
    let race_hud = session.screen();
    for needle in [
        "POS 1/20",
        "LAP 3/3",
        "FINAL LAP",
        "LIGHTS OUT",
        "TYRE Medium",
        "130R | Monza | Grand Prix | Beginner | Pro | Yash (Asterion Motorsport)",
    ] {
        assert!(
            race_hud.contains(needle),
            "3D view Grand Prix race HUD is missing {needle:?}; screen:\n{race_hud}"
        );
    }

    // Hold W to the flag: the race results appear, lead on to the Qualifying
    // classification, and Enter returns to the main menu.
    session.hold_keys_until(
        b"w",
        Duration::from_secs(12),
        &[
            "Grand Prix · Results · Monza",
            "Press Enter for the Qualifying classification.",
        ],
    );
    let results = session.screen();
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
            "3D view Grand Prix results are missing {needle:?}; screen:\n{results}"
        );
    }
    session.send(b"\r");
    session.wait_for_screen(&[
        "Grand Prix · Qualifying classification · Monza",
        "Press Enter to return to the main menu.",
        "Esc/Q menu",
        "Ctrl-C quit",
    ]);
    assert!(
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> 1 ") && line.contains("Yash")),
        "the Qualifying classification after the race still shows the player on pole; screen:\n{}",
        session.screen()
    );
    session.send(b"\r");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

// ---------------------------------------------------------------------------
// Career in the 3D view
// ---------------------------------------------------------------------------

#[test]
fn three_d_view_career_runs_round_intro_qualifying_race_results_and_standings() {
    let dir = TempDir::new("3d-career");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config);
    env.push(("130R_QUALIFY_SPRINT", "1"));
    env.push(("130R_RACE_FINAL_LAP", "1"));
    env.push(("130R_RACE_SEED", "130"));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);

    // Main menu: Career is the fourth row.
    session.wait_for_screen(&["Player profile: Yash", "Grand Prix", "Career", "Settings"]);
    session.send(b"\x1b[B\x1b[B\x1b[B");
    session.wait_until("Career highlighted", |session| {
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Career"))
    });
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Career - New Career setup",
        "Player profile: Yash",
        "Asterion Motorsport",
        "teammate M. Quintero",
        "Locked for the season",
        "Enter start Career   Esc back",
    ]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Career - Round 1/5",
        "Circuit: Monza",
        "Weather preset: Light rain (drawn for this round)",
        "Team: Asterion Motorsport (teammate M. Quintero)",
        "Scheme: Beginner",
        "Race distance: Short (3 laps)",
        "AI difficulty: Pro",
        "Starting Compound: Medium",
        "Enter start Qualifying   Esc back to the Career calendar",
    ]);
    session.send(b"\r");

    // Qualifying renders in the 3D view with the Career Qualifying title.
    session.wait_for_raw("first Career Qualifying 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    session.wait_for_screen(&[
        "130R | Monza | Career Qualifying | Beginner | Pro | Yash (Asterion Motorsport)",
        "PHASE OUT LAP",
        "LAP 1/2",
        "WEATHER Light rain",
    ]);
    session.hold_keys_until(
        b"w",
        Duration::from_secs(10),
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
        "Career Round 1/5 · Qualifying classification · Monza",
        "Circuit: Monza",
        "Race distance: Short (3 laps)",
        "AI difficulty: Pro",
        "Weather preset: Light rain",
        "POLE SITTER",
        "YOUR GRID",
    ] {
        assert!(
            qualifying.contains(needle),
            "3D view Career Qualifying classification is missing {needle:?}; screen:\n{qualifying}"
        );
    }
    assert!(
        qualifying
            .lines()
            .any(|line| row_text(line).starts_with("> 1 ") && line.contains("Yash")),
        "the player takes pole in the 3D view Career Qualifying; screen:\n{qualifying}"
    );
    assert!(
        session.raw_text().contains("\x1b_Ga=d,d=A"),
        "leaving Career Qualifying for its classification deletes the 3D view image"
    );

    // The Career race starts from the Qualifying grid in the 3D view with the
    // same Light rain Weather preset and Career title.
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R | Monza | Career | Beginner | Pro | Yash (Asterion Motorsport)",
        "PRE-START",
        "○ ○ ○ ○ ○",
    ]);
    session.hold_keys_until(
        b"w",
        Duration::from_secs(20),
        &["POS", "LAP 3/3", "FINAL LAP", "LIGHTS OUT"],
    );
    let race_hud = session.screen();
    for needle in [
        "POS 1/20",
        "LAP 3/3",
        "FINAL LAP",
        "LIGHTS OUT",
        "TYRE Intermediate",
        "WEATHER Light rain",
        "130R | Monza | Career | Beginner | Pro | Yash (Asterion Motorsport)",
    ] {
        assert!(
            race_hud.contains(needle),
            "3D view Career race HUD is missing {needle:?}; screen:\n{race_hud}"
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
        "YOUR RACE",
        "Points: +25 pts",
        "FASTEST LAP",
        "Press Enter for the standings.",
    ] {
        assert!(
            results.contains(needle),
            "3D view Career results are missing {needle:?}; screen:\n{results}"
        );
    }
    assert!(
        results
            .lines()
            .any(|line| row_text(line).starts_with('>') && line.contains("Yash")),
        "the player's Career race row carries the > marker; screen:\n{results}"
    );

    // Enter moves on to the Career calendar and Right opens the drivers'
    // standings from the round just saved.
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Career - Calendar",
        "Round 1/5  Monza",
        "Complete",
        "Winner: Yash",
        "Player: P1 +25 pts",
        "Enter start Round 2/5",
    ]);
    session.send(b"\x1b[C");
    session.wait_for_screen(&[
        "130R - Career - Drivers' standings",
        "Round 2/5 next   Player: Yash",
        "POS",
        "DRIVER",
        "TEAM",
        "PTS",
        "WINS",
    ]);
    let standings = session.screen();
    assert!(
        standings
            .lines()
            .any(|line| row_text(line).starts_with("> 1")
                && line.contains("Yash")
                && line.contains("25")),
        "the player leads the 3D view Career drivers' standings; screen:\n{standings}"
    );
    session.send(b"\x1b");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    assert!(
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Career")),
        "leaving the Career standings returns to the main menu with Career highlighted"
    );
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

// ---------------------------------------------------------------------------
// Release-aware held keys (fake Kitty terminal reports key releases).
// ---------------------------------------------------------------------------

/// Presses W, waits until the HUD shows throttle, holds A with repeat events
/// for `hold` without repeating or releasing W, checks throttle stays on,
/// then releases W and A and checks throttle clears. Returns the number of A
/// repeats sent.
fn hold_w_while_a_repeats(session: &mut PtyTerminal, hold: Duration) -> u32 {
    session.send(&kitty_press(b'w'));
    session.wait_until("throttle bar filled after W press", |session| {
        throttle_bar_filled(&session.screen())
    });
    session.send(&kitty_press(b'a'));
    let started = Instant::now();
    let deadline = started + hold;
    let mut repeats = 0u32;
    while Instant::now() < deadline {
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(25));
        if wait.is_zero() {
            break;
        }
        let _ = session.pump(wait);
        session.send(&kitty_repeat(b'a'));
        repeats += 1;
    }
    assert!(
        repeats >= 10,
        "expected repeated steering keys over {} ms, sent {repeats}",
        hold.as_millis()
    );
    let screen = session.screen();
    assert!(
        throttle_bar_filled(&screen),
        "W throttle must stay active while A repeats for {} ms with no W repeat and no W release:\n{screen}",
        hold.as_millis()
    );
    session.send(&kitty_release(b'w'));
    session.send(&kitty_release(b'a'));
    session.wait_until("throttle bar empty after W release", |session| {
        !throttle_bar_filled(&session.screen())
    });
    repeats
}

/// Asserts the session log shows one long, continuous throttle hold (well past
/// the 250 ms fallback timeout) and one continuous steering hold.
fn assert_throttle_held_until_release(log: &engine::InputLog) {
    let throttle = bit_blocks(&log.actions, engine::ActionState::THROTTLE);
    assert_eq!(
        throttle.len(),
        1,
        "expected one continuous throttle hold, got {throttle:?}"
    );
    let (first, last) = throttle[0];
    let held_ticks = last - first + 1;
    assert!(
        held_ticks >= 250,
        "throttle stayed active for only {held_ticks} ticks (~{} ms); a held key must survive past the 250 ms fallback",
        held_ticks as u64 * engine::TICK_MS
    );
    let steer = bit_blocks(&log.actions, engine::ActionState::STEER_LEFT);
    assert_eq!(
        steer.len(),
        1,
        "expected one continuous steering hold, got {steer:?}"
    );
    let held_steer = steer[0].1 - steer[0].0 + 1;
    assert!(
        held_steer >= 250,
        "steering repeats should keep steering active, lasted {held_steer} ticks"
    );
}

#[test]
fn release_reporting_terminal_keeps_held_throttle_active_while_steering_repeats_textmode() {
    let dir = TempDir::new("held-keys-textmode");
    seed_profile(dir.path(), "Yash", Some(DisplayOverride::Textmode));
    let log = dir.path().join("session.bin");
    let log_text = log.to_str().expect("utf-8 log path").to_string();
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config);
    env.push(("130R_SESSION_LOG", &log_text));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);

    // Time Trial -> Monza -> Advanced (Down from the default Beginner).
    session.wait_for_screen(&["Player profile: Yash", "Time Trial", "Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select circuit", "> Monza"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select scheme",
        "> Beginner",
        "Circuit: Monza",
        "Enter next",
    ]);
    session.send(b"\x1b[B");
    session.wait_for_screen(&["> Advanced"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select weather", "Scheme: Advanced", "Enter next"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select starting Compound", "Weather: Dry", "Enter start"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Advanced",
        "SPEED",
        "R reset to track",
    ]);
    assert!(
        session.raw_text().contains("\x1b[?u"),
        "session startup must send the Kitty keyboard flags query"
    );

    let repeats = hold_w_while_a_repeats(&mut session, Duration::from_millis(700));
    assert!(repeats >= 10);
    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();

    let saved = engine::InputLog::load(&log).expect("load the session log");
    assert_eq!(saved.preset, engine::Preset::Advanced);
    assert_throttle_held_until_release(&saved);
}

#[test]
fn release_reporting_terminal_keeps_held_throttle_active_while_steering_repeats_in_3d_view() {
    let dir = TempDir::new("held-keys-3d");
    seed_profile(dir.path(), "Yash", None);
    let log = dir.path().join("session.bin");
    let log_text = log.to_str().expect("utf-8 log path").to_string();
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config);
    env.push(("130R_SESSION_LOG", &log_text));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);

    // Time Trial -> Monza -> Beginner (default) -> Dry -> Medium -> 3D view.
    session.wait_for_screen(&["Player profile: Yash", "Time Trial", "Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select circuit", "> Monza"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "Select scheme",
        "> Beginner",
        "Circuit: Monza",
        "Enter next",
    ]);
    session.send(b"\r");
    session.wait_for_screen(&["Select weather", "Scheme: Beginner", "Enter next"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select starting Compound", "Weather: Dry", "Enter start"]);
    session.send(b"\r");
    session.wait_for_raw("first 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Beginner",
        "SPEED",
        "RACING LINE ON",
        "Chase camera",
    ]);
    session.wait_for_raw("steady-state 3D frames", |raw| {
        count_occurrences(raw, b"\x1b[?2026h") >= 6
    });

    let repeats = hold_w_while_a_repeats(&mut session, Duration::from_millis(700));
    assert!(repeats >= 10);
    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();

    let saved = engine::InputLog::load(&log).expect("load the 3D view session log");
    assert_eq!(saved.preset, engine::Preset::Beginner);
    assert_throttle_held_until_release(&saved);
}

// ---------------------------------------------------------------------------
// Look back camera (hold B): render-only latch, fake Kitty release reporting
// and the legacy 250 ms auto-repeat fallback.
// ---------------------------------------------------------------------------

#[test]
fn three_d_view_hold_b_look_back_release_returns_and_throttle_stays_active() {
    let dir = TempDir::new("3d-look-back");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);
    enter_time_trial(&mut session);
    session.wait_for_raw("first 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    session.wait_for_screen(&[
        "130R | Monza | Time Trial | Advanced",
        "Camera: Chase camera   C cycles camera   hold B Look back",
    ]);
    session.wait_for_raw("steady-state 3D frames", |raw| {
        count_occurrences(raw, b"\x1b[?2026h") >= 6
    });

    session.send(&kitty_press(b'b'));
    session.wait_for_screen(&["Camera: Look back   release B to return to Chase camera"]);
    // A release-reporting terminal keeps look back active past the 250 ms
    // legacy timeout without any repeat events.
    let until = Instant::now() + Duration::from_millis(350);
    while Instant::now() < until {
        session.pump(Duration::from_millis(20));
    }
    assert!(
        session
            .screen()
            .contains("Camera: Look back   release B to return to Chase camera"),
        "look back must stay active until B is released:\n{}",
        session.screen()
    );

    // Driving keys keep working while looking back.
    session.send(&kitty_press(b'w'));
    session.wait_until("throttle bar filled while looking back", |session| {
        throttle_bar_filled(&session.screen())
    });
    session.send(&kitty_release(b'b'));
    session.wait_until("normal camera status after B release", |session| {
        let screen = session.screen();
        screen.contains("Camera: Chase camera   C cycles camera")
            && !screen.contains("Camera: Look back")
    });
    assert!(
        throttle_bar_filled(&session.screen()),
        "throttle must stay active after releasing B:\n{}",
        session.screen()
    );
    session.send(&kitty_release(b'w'));
    session.wait_until("throttle bar empty after W release", |session| {
        !throttle_bar_filled(&session.screen())
    });

    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn three_d_view_gamepad_cycles_the_camera_and_holds_look_back() {
    let dir = TempDir::new("3d-gamepad");
    seed_profile(dir.path(), "Yash", None);
    let pad = dir.path().join("pad.txt");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config).to_vec();
    env.push(("130R_TEST_GAMEPAD", pad.to_str().expect("utf-8 pad path")));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);
    enter_time_trial(&mut session);
    session.wait_for_raw("first 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    session.wait_for_screen(&["Camera: Chase camera   C cycles camera   hold B Look back"]);

    let mut script = String::new();
    let mut send = |line: &str| {
        script.push_str(line);
        script.push('\n');
        fs::write(&pad, &script).expect("write the pad script");
    };
    send("view 1");
    send("view 0");
    session.wait_for_screen(&[
        "Camera: T-cam   View cycles camera   hold B Look back",
        "Start pause",
        "LB/RB shift",
    ]);
    send("b 1");
    session.wait_for_screen(&["Camera: Look back   release B to return to T-cam"]);
    send("rt 1");
    session.wait_until("throttle bar filled while looking back", |session| {
        throttle_bar_filled(&session.screen())
    });
    // An unplugged pad lets go of Look back and the throttle.
    send("disconnect");
    session.wait_until("keyboard hints and released controls", |session| {
        let screen = session.screen();
        screen.contains("Camera: T-cam   C cycles camera") && !throttle_bar_filled(&screen)
    });
    send("connect");
    send("start");
    session.wait_for_screen(&["PAUSED - session clock frozen.   Start resume   View quit"]);
    send("view 1");
    send("view 0");
    session.wait_for_screen(&["Quit session?", "A quit to main menu   B keep driving"]);

    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn three_d_view_look_back_cycles_underlying_camera_and_clears_on_pause() {
    let dir = TempDir::new("3d-look-back-pause");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);
    enter_time_trial(&mut session);
    session.wait_for_raw("first 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    session.wait_for_screen(&["Camera: Chase camera   C cycles camera"]);
    session.wait_for_raw("steady-state 3D frames", |raw| {
        count_occurrences(raw, b"\x1b[?2026h") >= 6
    });

    session.send(&kitty_press(b'b'));
    session.wait_for_screen(&["Camera: Look back   release B to return to Chase camera"]);
    // C still cycles the underlying camera while B is held.
    session.send(&kitty_press(b'c'));
    session.send(&kitty_release(b'c'));
    session.wait_for_screen(&["Camera: Look back   release B to return to T-cam"]);
    session.send(&kitty_press(b'c'));
    session.send(&kitty_release(b'c'));
    session.wait_for_screen(&["Camera: Look back   release B to return to Cockpit camera"]);

    // Pausing clears the latch even though B is still physically held; resume
    // returns to the underlying Cockpit camera, not look back.
    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED - session clock frozen."]);
    session.send(b"\x1b");
    session.wait_until("resumed to the underlying Cockpit camera", |session| {
        let screen = session.screen();
        screen.contains("Camera: Cockpit camera   C cycles camera")
            && !screen.contains("Camera: Look back")
    });
    session.send(&kitty_release(b'b'));

    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn three_d_view_look_back_clears_when_the_live_leave_dialog_opens() {
    let dir = TempDir::new("3d-look-back-live");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config);
    env.push(("130R_MP_TEST", "host"));
    env.push(("130R_MP_TEST_BOTS", "1"));
    env.push(("130R_MP_TEST_PATH", "direct"));
    env.push(("130R_RACE_SEED", "130"));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);
    open_ready_host_lobby_3d(&mut session);
    session.send(b"\r");
    session.wait_for_raw("live race 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    session.wait_for_screen(&[
        "130R | Monza | Multiplayer | Beginner | Yash (Asterion Motorsport)",
        "Camera: Chase camera   C cycles camera   hold B Look back",
    ]);
    session.wait_for_raw("steady-state live 3D frames", |raw| {
        count_occurrences(raw, b"\x1b[?2026h") >= 6
    });

    session.send(&kitty_press(b'b'));
    session.wait_for_screen(&["Camera: Look back   release B to return to Chase camera"]);
    // Esc opens the live Leave race dialog while B is still held; the latch
    // clears, and B events while the dialog is open are ignored.
    session.send(b"\x1b");
    session.wait_for_screen(&["Leave race? Y/N", "Y leave race", "N keep racing"]);
    session.send(&kitty_release(b'b'));
    session.send(&kitty_press(b'b'));
    session.send(b"n");
    session.wait_until("leave dialog closes on N without look back", |session| {
        let screen = session.screen();
        !screen.contains("Leave race? Y/N")
            && screen.contains("Camera: Chase camera   C cycles camera")
            && !screen.contains("Camera: Look back")
    });
    session.send(&kitty_release(b'b'));

    session.send(b"\x1b");
    session.wait_for_screen(&["Leave race? Y/N"]);
    session.send(b"y");
    session.wait_for_screen(&["You left the live race.", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn three_d_view_legacy_terminal_repeats_refresh_look_back_and_expire_after_250_ms() {
    let dir = TempDir::new("3d-look-back-legacy");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let kind = TerminalKind::FakeKitty {
        keyboard_replies: false,
        reject_shm: false,
        reject_frames: false,
    };
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), kind, 30, 120);
    enter_time_trial(&mut session);
    session.wait_for_raw("first 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    session.wait_for_screen(&["Camera: Chase camera   C cycles camera   hold B Look back"]);
    session.wait_for_raw("steady-state 3D frames", |raw| {
        count_occurrences(raw, b"\x1b[?2026h") >= 6
    });

    // Legacy terminal: no release events, so plain key repeats refresh the
    // 250 ms auto-repeat window.
    session.send(b"b");
    session.wait_for_screen(&["Camera: Look back   release B to return to Chase camera"]);
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(400) {
        session.pump(Duration::from_millis(25));
        session.send(b"b");
    }
    assert!(
        session
            .screen()
            .contains("Camera: Look back   release B to return to Chase camera"),
        "repeats must keep look back active past 250 ms:\n{}",
        session.screen()
    );
    session.wait_until(
        "look back expires after 250 ms without repeats",
        |session| {
            let screen = session.screen();
            screen.contains("Camera: Chase camera   C cycles camera")
                && !screen.contains("Camera: Look back")
        },
    );

    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

/// Measured probe (not a pass/fail test): runs the 20-car Quick Race in the
/// fake Kitty PTY with the frame-stat hook and prints the stats file.
/// Run with:
/// `cargo test --release -p cli --test view3d measured_probe_twenty_car_frame_budget -- --ignored --nocapture`
#[test]
#[ignore = "measured probe: run explicitly with --release --ignored --nocapture"]
fn measured_probe_twenty_car_frame_budget() {
    let dir = TempDir::new("bench-race");
    let stats_path = dir.path().join("stats.txt");
    let stats_text = stats_path.to_str().expect("utf-8 stats path").to_string();
    // 230 frames stay at the default 960x540 tier (the step-up needs ~240
    // low-p95 frames); 900 frames cover lights out and the race start.
    let frames = std::env::var("BENCH_FRAMES").unwrap_or_else(|_| "900".to_string());
    let env = vec![
        ("TERM", "xterm-ghostty"),
        ("TERM_PROGRAM", "ghostty"),
        ("TERM_PROGRAM_VERSION", "1.4.0"),
        ("COLORTERM", "truecolor"),
        ("130R_AUTOSTART_RACE", "1"),
        ("130R_BENCH_FRAMES", frames.as_str()),
        ("130R_FRAME_STATS", stats_text.as_str()),
        ("130R_NO_AUDIO", "1"),
    ];
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 42, 130);
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        let _ = session.pump(Duration::from_millis(20));
        if let Some(status) = session.child.try_wait().expect("poll the child") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = session.child.kill();
            panic!("the 20-car benchmark did not exit within 60 s");
        }
    };
    assert_eq!(
        status.exit_code(),
        0,
        "benchmark exit status: {status:?}; screen:\n{}",
        session.screen()
    );
    let stats = fs::read_to_string(&stats_path).expect("frame stats file was written");
    println!("{stats}");
}

/// Seeds a Player profile with a Monza Dry record and Ghost and a Monaco
/// Heavy rain record and Ghost for the 3D view Records/Ghost checks.
fn seed_records_for_3d(dir: &Path) {
    let mut profile = Profile::new("Yash").expect("valid name");
    for (track, weather, lap_ms, sectors, ticks) in [
        (
            engine::TrackId::Monza,
            engine::car::WeatherPreset::Dry,
            102_345u64,
            [34_123u64, 38_456, 29_766],
            8usize,
        ),
        (
            engine::TrackId::Monaco,
            engine::car::WeatherPreset::HeavyRain,
            92_500,
            [30_100, 32_200, 30_200],
            12,
        ),
    ] {
        let log = engine::InputLog {
            preset: engine::Preset::Advanced,
            calibration: engine::SteeringCalibration::X,
            substeps: engine::DEFAULT_SUBSTEPS,
            seed: 130,
            track,
            weather,
            compound: weather.starting_compound(engine::car::Compound::Medium),
            actions: vec![engine::ActionState::default(); ticks],
        };
        assert!(
            profile
                .records
                .submit_lap(track, weather, true, lap_ms, sectors, &log)
                .expect("record stored")
        );
    }
    profile.save_to_dir(dir).expect("save seeded profile");
}

#[test]
fn three_d_view_time_trial_ghost_and_records_survive_restarts() {
    let dir = TempDir::new("3d-ghost-records");
    seed_records_for_3d(dir.path());
    let config = dir.path().to_str().expect("utf-8 config dir");

    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);
    enter_time_trial(&mut session);
    session.wait_for_screen(&[
        "GHOST",
        "SPEED",
        "130R | Monza | Time Trial | Advanced | Asterion Motorsport",
    ]);
    session.wait_for_raw("ghost 3D view frames", |raw| {
        last_frame_header(raw, "s=960").is_some() && String::from_utf8_lossy(raw).contains("GHOST")
    });
    assert!(
        session.screen().contains("GHOST"),
        "the 3D view HUD flags row marks the Ghost active:\n{}",
        session.screen()
    );

    // Pause and quit the Time Trial back to the main menu; the Ghost image is
    // deleted and the text Records screen shows the profile's records.
    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED - session clock frozen.", "Q quit session"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?", "Y quit to main menu"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    for _ in 0..MENU_RECORDS {
        session.send(b"\x1b[B");
    }
    session.wait_for_screen(&["> Records"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Records",
        "1:42.345",
        "34.123",
        "1:32.500",
        "30.100",
        "-:--.---",
    ]);
    session.send(b"\x1b");
    session.wait_for_screen(&["Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();

    // Relaunch: the same record loads and the Ghost drives alongside again in
    // the 3D view.
    let mut second = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);
    enter_time_trial(&mut second);
    second.wait_for_screen(&["GHOST", "SPEED"]);
    second.wait_for_raw("relaunched ghost 3D view frames", |raw| {
        last_frame_header(raw, "s=960").is_some() && String::from_utf8_lossy(raw).contains("GHOST")
    });
    second.send(b"\x1b");
    second.wait_for_screen(&["PAUSED - session clock frozen.", "Q quit session"]);
    second.send(b"q");
    second.wait_for_screen(&["Quit session?", "Y quit to main menu"]);
    second.send(b"y");
    second.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    second.send(b"q");
    let status = second.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    second.drain_after_exit();
    second.assert_terminal_restored();
}

#[test]
fn three_d_view_completed_lap_writes_the_record_and_ghost_to_the_profile() {
    let dir = TempDir::new("3d-record-write");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config);
    // Debug-build hook: roll 30 m before the line so a valid lap completes
    // through the 3D view loop in under a second.
    env.push(("130R_TEST_LAP_START", "1"));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);
    enter_time_trial(&mut session);
    session.wait_for_screen(&["LAST 0:00.", "BEST 0:00."]);
    session.wait_for_raw("3D view frames before the lap", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    let saved = Profile::load_from_dir(dir.path())
        .expect("load saved profile")
        .expect("profile exists");
    let record = saved
        .records
        .get(engine::TrackId::Monza, engine::car::WeatherPreset::Dry)
        .expect("record stored by the 3D view Time Trial loop");
    assert!(
        (400..=1_500).contains(&record.lap_ms),
        "short rolling lap time {}",
        record.lap_ms
    );
    assert_eq!(record.sector_ms.iter().sum::<u64>(), record.lap_ms);
    let ghost_log = record.ghost.to_log().expect("stored Ghost decompresses");
    assert_eq!(ghost_log.track, engine::TrackId::Monza);
    assert_eq!(ghost_log.weather, engine::car::WeatherPreset::Dry);
    assert_eq!(ghost_log.actions.len() as u64 * 2, record.lap_ms);

    session.send(b"\x1b");
    session.wait_for_screen(&["PAUSED - session clock frozen.", "Q quit session"]);
    session.send(b"q");
    session.wait_for_screen(&["Quit session?", "Y quit to main menu"]);
    session.send(b"y");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

// ---------------------------------------------------------------------------
// 3D showroom hero on the opening screens (first run and main menu).
// ---------------------------------------------------------------------------

/// Main-menu hero frame header at 120x30 cells: the 68x26 right column renders
/// at 680x520 pixels and travels over shared memory by default.
const SHOWROOM_MAIN_KEYS: [&str; 9] = [
    "a=T", "f=32", "s=680", "v=520", "t=s", "i=1", "C=1", "c=68", "r=26",
];

#[test]
fn showroom_hero_animates_at_a_fixed_rectangle_and_cleans_up_on_quit() {
    let dir = TempDir::new("showroom-anim");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);

    session.wait_for_screen(&[
        "Terminal Formula Racing",
        "Player profile: Yash",
        "DRIVE",
        "GARAGE",
        "Press q to quit",
    ]);
    session.wait_for_raw("first showroom hero frame", |raw| {
        last_frame_header(raw, "c=68,r=26").is_some()
    });
    let first = last_frame_header(&session.raw, "c=68,r=26").expect("a showroom frame header");
    for key in SHOWROOM_MAIN_KEYS {
        assert!(
            first.contains(key),
            "missing {key} in showroom frame header {first}"
        );
    }
    assert!(
        !first.contains("q=2"),
        "the first frame on a medium is unquiet for the reply handshake: {first}"
    );

    // Placement: DEC 2026 sync, cursor at the right-column top-left cell (row
    // 3, column 52), then the image escape. The info card is not drawn under
    // the active hero; the menu text stays as terminal text.
    let raw = session.raw_text();
    assert!(
        raw.contains("\x1b[?2026h\x1b[3;52H\x1b_Ga=T"),
        "showroom frames must place the image at the showroom rectangle inside DEC 2026 sync"
    );
    assert!(
        raw.contains("\x1b_Ga=q,i=31,"),
        "the 3D-capable menu runs the active graphics probe"
    );
    let screen = session.screen();
    assert!(screen.contains("Time Trial") && screen.contains("Settings"));
    assert!(
        !screen.contains("NEXT UP · MONZA") && !screen.contains("Controls tip"),
        "the Textmode info card must not be drawn under the active hero:\n{screen}"
    );

    // Frames keep arriving while the menu is idle, quiet after the handshake,
    // and never re-send the text grid.
    let frames_before = count_occurrences(&session.raw, b"c=68,r=26");
    let clears_before = count_occurrences(&session.raw, b"\x1b[2J");
    session.wait_for_raw("steady-state showroom frames", |raw| {
        count_occurrences(raw, b"c=68,r=26") >= frames_before + 6
    });
    let after = session.raw[session.raw.len().saturating_sub(1024)..].to_vec();
    assert!(
        count_occurrences(&after, b"q=2") > 0,
        "steady-state showroom frames must be quiet (q=2)"
    );
    assert_eq!(
        count_occurrences(&session.raw, b"\x1b[2J"),
        clears_before,
        "hero frames must not re-send the full text grid"
    );

    // Keys still work while the hero animates: Down moves the selection and
    // redraws the text once, then the hero resumes at the same rectangle.
    session.send(b"\x1b[B");
    session.wait_for_screen(&[
        "> Quick Race",
        "Pick circuit, Race distance, AI difficulty and",
    ]);
    assert_eq!(
        count_occurrences(&session.raw, b"\x1b[2J"),
        clears_before + 1,
        "a key redraws the text grid once, not on every hero frame"
    );
    let frames_after_key = count_occurrences(&session.raw, b"c=68,r=26");
    session.wait_for_raw("hero frames continue after a key", |raw| {
        count_occurrences(raw, b"c=68,r=26") >= frames_after_key + 4
    });

    // Quit: delete the image after the last frame and restore the terminal.
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
    let raw = session.raw_text();
    let last_frame = raw.rfind("\x1b_Ga=T").expect("showroom frames were sent");
    let last_delete = raw
        .rfind("\x1b_Ga=d,d=A")
        .expect("the showroom image must be deleted on quit");
    assert!(
        last_delete > last_frame,
        "delete-all must follow the last showroom frame"
    );
}

#[test]
fn showroom_hero_stops_before_pickers_and_restores_on_return() {
    let dir = TempDir::new("showroom-pickers");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.wait_for_raw("showroom frames on the main menu", |raw| {
        count_occurrences(raw, b"c=68,r=26") >= 2
    });

    // Enter opens the Time Trial circuit picker: the image is deleted before
    // the picker text is drawn, and no showroom frame follows it.
    session.send(b"\r");
    session.wait_for_screen(&["Select circuit", "> Monza", "Esc back"]);
    let raw = session.raw_text();
    let last_frame = raw
        .rfind("\x1b_Ga=T")
        .expect("showroom frames before the picker");
    let delete_pos = raw
        .rfind("\x1b_Ga=d,d=A")
        .expect("delete-all when leaving the menu for a picker");
    let picker_text = raw.rfind("Select circuit").expect("picker text");
    assert!(
        delete_pos > last_frame,
        "the showroom image must be deleted when entering the picker"
    );
    assert!(
        picker_text > delete_pos,
        "delete-all happens before the picker screen is drawn"
    );
    assert!(
        !raw[delete_pos..].contains("\x1b_Ga=T"),
        "no showroom frame may be sent while a picker is open"
    );

    // Esc returns to the main menu: a fresh hero starts and animates again.
    let before_return = session.raw.len();
    session.send(b"\x1b");
    session.wait_for_screen(&["Player profile: Yash", "DRIVE", "Press q to quit"]);
    session.wait_until("restored showroom frames", |session| {
        frame_headers(&session.raw[before_return..])
            .iter()
            .filter(|header| header.contains("c=68,r=26"))
            .count()
            >= 3
    });
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn showroom_livery_follows_the_team_chosen_in_time_trial() {
    let dir = TempDir::new("showroom-livery");
    seed_profile(dir.path(), "Yash", None);
    let tmp = TempDir::new("showroom-livery-tmp");
    let log_path = dir.path().join("showroom.log");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let tmp_text = tmp.path().to_str().expect("utf-8 tmp dir");
    let log_text = log_path.to_str().expect("utf-8 log path");
    let mut env = kitty_env(config);
    env.extend([
        ("TMPDIR", tmp_text),
        ("130R_TRANSPORT", "tmpfile"),
        ("130R_DEBUG_LOG", log_text),
    ]);
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);
    session.wait_for_screen(&["Player profile: Yash", "■ Asterion Motorsport"]);

    // Team 0 (Asterion Motorsport) is red: read the newest temp-file hero
    // frame's real RGBA pixels and count saturated livery colours.
    session.wait_until("readable temp-file showroom frame for team 0", |session| {
        latest_tmpfile_frame(&session.raw, "c=68,r=26").is_some()
    });
    let (header, before_pixels) =
        latest_tmpfile_frame(&session.raw, "c=68,r=26").expect("team 0 hero frame");
    assert!(header.contains("t=t,i=1,C=1,c=68,r=26"), "header {header}");
    assert_eq!(before_pixels.len(), 680 * 520 * 4);
    let (red_before, blue_before) = livery_pixel_counts(&before_pixels);
    assert!(
        red_before > blue_before * 3 + 2000,
        "team 0 livery should be red: red={red_before} blue={blue_before}"
    );

    // Time Trial circuit picker -> scheme picker, Right cycles the team once
    // (0 Asterion Motorsport -> 1 Boreal Racing), then Esc twice to the menu.
    session.send(b"\r");
    session.wait_for_screen(&["Select circuit", "> Monza"]);
    session.send(b"\r");
    session.wait_for_screen(&["Select scheme", "Team: Asterion Motorsport", "> Beginner"]);
    session.send(b"\x1b[C");
    session.wait_for_screen(&["Team: Boreal Racing", "Left/Right team"]);
    session.send(b"\x1b");
    session.wait_for_screen(&["Select circuit", "> Monza"]);
    let before_return = session.raw.len();
    session.send(b"\x1b");
    session.wait_for_screen(&["Player profile: Yash", "Boreal Racing", "Press q to quit"]);

    // The hero restarts with the new livery; its pixels are now blue/cyan.
    session.wait_until("readable temp-file showroom frame for team 1", |session| {
        latest_tmpfile_frame(&session.raw[before_return..], "c=68,r=26").is_some()
    });
    let (_, after_pixels) = latest_tmpfile_frame(&session.raw[before_return..], "c=68,r=26")
        .expect("team 1 hero frame");
    assert_eq!(after_pixels.len(), 680 * 520 * 4);
    let (red_after, blue_after) = livery_pixel_counts(&after_pixels);
    assert!(
        blue_after > red_after * 2 + 2000 && blue_after > blue_before + 2000,
        "team 1 livery should be blue/cyan: before red={red_before} blue={blue_before}, after red={red_after} blue={blue_after}"
    );
    assert!(
        red_after * 3 < red_before,
        "red livery pixels should drop after the team change: before red={red_before}, after red={red_after}"
    );

    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
    let log = fs::read_to_string(&log_path).expect("debug log written");
    for needle in [
        "showroom: start cell=68x26 at 51,2 px=680x520 team=0 primary=0.86,0.06,0.05",
        "showroom: start cell=68x26 at 51,2 px=680x520 team=1 primary=0.05,0.16,0.48",
        "showroom: stop frames=",
    ] {
        assert!(log.contains(needle), "missing {needle:?} in log:\n{log}");
    }
    assert!(
        frame_temp_leftovers(tmp.path()).is_empty(),
        "temp frames left behind: {:?}",
        frame_temp_leftovers(tmp.path())
    );
}

#[test]
fn first_run_shows_the_showroom_hero_with_the_default_team_then_restarts_on_the_menu() {
    let dir = TempDir::new("showroom-first-run");
    let log_path = dir.path().join("showroom.log");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let log_text = log_path.to_str().expect("utf-8 log path");
    let mut env = kitty_env(config);
    env.push(("130R_DEBUG_LOG", log_text));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);

    // First run: no Player profile yet, hero shows the default team (0) in the
    // 54x26 right-hand column at column 66, row 3.
    session.wait_for_screen(&["WELCOME TO 130R", "Enter your name", "Enter save"]);
    session.wait_for_raw("first-run showroom frame", |raw| {
        last_frame_header(raw, "c=54,r=26").is_some()
    });
    let raw = session.raw_text();
    assert!(
        raw.contains("\x1b[?2026h\x1b[3;66H\x1b_Ga=T"),
        "first-run hero must be placed at the wide welcome right column"
    );
    let header = last_frame_header(&session.raw, "c=54,r=26").expect("first-run hero header");
    for key in [
        "a=T", "f=32", "s=540", "v=520", "i=1", "C=1", "c=54", "r=26",
    ] {
        assert!(
            header.contains(key),
            "missing {key} in first-run hero header {header}"
        );
    }
    assert!(
        !session.screen().contains("PLAYER PROFILE"),
        "the Player profile card is not drawn under the active hero:\n{}",
        session.screen()
    );

    // Enter saves the profile and opens the main menu: the hero restarts in
    // the 68x26 main-menu column with the same default team.
    let before_menu = session.raw.len();
    session.send(b"Yash\r");
    session.wait_for_screen(&["Player profile: Yash", "DRIVE", "Press q to quit"]);
    session.wait_until("main-menu hero after first run", |session| {
        frame_headers(&session.raw[before_menu..])
            .iter()
            .filter(|header| header.contains("c=68,r=26"))
            .count()
            >= 2
    });
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_after_exit();
    session.assert_terminal_restored();
    let log = fs::read_to_string(&log_path).expect("debug log written");
    assert!(
        log.contains("showroom: start cell=54x26 at 65,2 px=540x520 team=0"),
        "log:\n{log}"
    );
    assert!(
        log.contains("showroom: start cell=68x26 at 51,2 px=680x520 team=0"),
        "log:\n{log}"
    );
}

#[test]
fn forced_textmode_keeps_the_info_card_and_sends_no_graphics() {
    let dir = TempDir::new("showroom-forced-textmode");
    seed_profile(dir.path(), "Yash", Some(DisplayOverride::Textmode));
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);
    session.wait_for_screen(&[
        "Player profile: Yash",
        "NEXT UP · MONZA",
        "Controls tip",
        "Press q to quit",
    ]);
    assert!(
        !session.raw_text().contains("\x1b_G"),
        "forced Textmode must neither probe nor send any graphics escape"
    );
    session.send(b"\x1b[B");
    session.wait_for_screen(&["> Quick Race"]);
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn unsupported_terminal_keeps_the_info_card_with_no_graphics_and_stays_usable() {
    let dir = TempDir::new("showroom-unsupported");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let env = [
        ("130R_CONFIG_DIR", config),
        ("TERM", "xterm-256color"),
        ("TERM_PROGRAM", "Apple_Terminal"),
        ("TERM_PROGRAM_VERSION", "470"),
        ("COLORTERM", ""),
    ];
    let mut session = PtyTerminal::spawn(&[], &env, TerminalKind::Silent, 30, 120);
    session.wait_for_screen(&[
        "Player profile: Yash",
        "NEXT UP · MONZA",
        "5.793 km · 8 corners · clockwise",
        "Controls tip",
        "Press q to quit",
    ]);
    assert_eq!(
        count_occurrences(&session.raw, b"\x1b_G"),
        0,
        "an unsupported terminal must not receive any Kitty graphics escape"
    );
    session.send(b"\x1b[B");
    session.wait_for_screen(&["> Quick Race"]);
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn narrow_and_short_terminals_skip_the_hero_and_show_the_single_column_menu() {
    for (label, rows, cols) in [("narrow", 24u16, 80u16), ("short", 20, 120)] {
        let dir = TempDir::new(&format!("showroom-{label}"));
        seed_profile(dir.path(), "Yash", None);
        let config = dir.path().to_str().expect("utf-8 config dir");
        let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), rows, cols);
        session.wait_for_screen(&[
            "Asterion Motorsport  Sound: On",
            "Next up: Time Trial at Monza",
            "Press q to quit",
        ]);
        assert_eq!(
            count_occurrences(&session.raw, b"\x1b_G"),
            0,
            "{label} {cols}x{rows} must not probe or send hero frames"
        );
        session.send(b"q");
        assert_eq!(session.wait_for_exit().exit_code(), 0);
        session.drain_after_exit();
        session.assert_terminal_restored();
    }
}

#[test]
fn renderer_failure_falls_back_to_the_info_card_with_no_error_exit() {
    let dir = TempDir::new("showroom-no-gpu");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config);
    env.push(("130R_SHOWROOM_NO_GPU", "1"));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);
    session.wait_for_screen(&[
        "Player profile: Yash",
        "NEXT UP · MONZA",
        "Controls tip",
        "Press q to quit",
    ]);
    let raw = session.raw_text();
    assert!(
        raw.contains("\x1b_Ga=q,i=31,"),
        "the graphics probe still classifies the terminal before the renderer fails"
    );
    assert!(
        frame_headers(&session.raw).is_empty(),
        "no showroom frame may be sent when the renderer fails"
    );
    assert!(
        !raw.contains("\x1b_Ga=d,d=A"),
        "no image was placed, so nothing needs deleting while the menu runs"
    );
    // The menu stays fully usable.
    session.send(b"\x1b[B");
    session.wait_for_screen(&["> Quick Race"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn all_frame_media_refused_falls_back_to_the_info_card() {
    let dir = TempDir::new("showroom-all-refused");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config);
    env.push(("130R_TRANSPORT", "inline"));
    let kind = TerminalKind::FakeKitty {
        keyboard_replies: true,
        reject_shm: false,
        reject_frames: true,
    };
    let mut session = PtyTerminal::spawn(&[], &env, kind, 30, 120);
    session.wait_for_screen(&[
        "Player profile: Yash",
        "NEXT UP · MONZA",
        "Controls tip",
        "Press q to quit",
    ]);
    let raw = session.raw_text();
    let frame = raw
        .find("\x1b_Ga=T")
        .expect("the inline first frame was tried");
    assert!(
        raw[frame..].contains("t=d") && raw[frame..].contains("c=68,r=26"),
        "the forced inline medium was tried with the showroom rectangle"
    );
    let delete_pos = raw
        .rfind("\x1b_Ga=d,d=A")
        .expect("the refused frame is deleted before falling back");
    assert!(
        delete_pos > frame,
        "delete-all must follow the refused first frame"
    );
    assert_eq!(
        count_occurrences(&session.raw, b"\x1b_Ga=T"),
        1,
        "a refused presenter is not retried on every key press"
    );
    session.send(b"\x1b[B");
    session.wait_for_screen(&["> Quick Race"]);
    assert_eq!(
        count_occurrences(&session.raw, b"\x1b_Ga=T"),
        1,
        "the menu keeps the info card after navigation"
    );
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn showroom_refused_shared_memory_steps_to_temp_files_and_cleans_up() {
    let dir = TempDir::new("showroom-tmpfile");
    seed_profile(dir.path(), "Yash", None);
    let tmp = TempDir::new("showroom-tmpfile-root");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let tmp_text = tmp.path().to_str().expect("utf-8 tmp dir");
    let mut env = kitty_env(config);
    env.push(("TMPDIR", tmp_text));
    let kind = TerminalKind::FakeKitty {
        keyboard_replies: true,
        reject_shm: true,
        reject_frames: false,
    };
    let mut session = PtyTerminal::spawn(&[], &env, kind, 30, 120);
    session.wait_until(
        "temp-file showroom frame after shared memory refusal",
        |session| {
            let headers = frame_headers(&session.raw);
            headers
                .iter()
                .any(|h| h.contains("t=s,i=1") && h.contains("c=68,r=26"))
                && headers
                    .iter()
                    .any(|h| h.contains("t=t,i=1") && h.contains("c=68,r=26"))
        },
    );
    let raw = session.raw_text();
    assert!(raw.contains("t=s,i=1"), "shared memory is tried first");
    assert!(raw.contains("t=t,i=1"), "then temp files");
    session.wait_until("steady-state showroom frames on temp files", |session| {
        frame_headers(&session.raw)
            .iter()
            .filter(|h| h.contains("t=t,i=1") && h.contains("c=68,r=26") && h.contains("q=2"))
            .count()
            >= 4
    });
    assert!(
        !frame_temp_leftovers(tmp.path()).is_empty(),
        "temp-file frames should exist while the hero runs"
    );
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
    let raw = session.raw_text();
    let last_frame = raw.rfind("\x1b_Ga=T").expect("showroom frames were sent");
    let last_delete = raw.rfind("\x1b_Ga=d,d=A").expect("image deleted on quit");
    assert!(last_delete > last_frame);
    let leftovers = frame_temp_leftovers(tmp.path());
    assert!(
        leftovers.is_empty(),
        "temp frame directory left behind: {leftovers:?}"
    );
}

#[test]
fn ctrl_c_with_the_showroom_active_cleans_up_temp_frames_and_restores_the_terminal() {
    let dir = TempDir::new("showroom-ctrl-c");
    seed_profile(dir.path(), "Yash", None);
    let tmp = TempDir::new("showroom-ctrl-c-tmp");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let tmp_text = tmp.path().to_str().expect("utf-8 tmp dir");
    let mut env = kitty_env(config);
    env.extend([("TMPDIR", tmp_text), ("130R_TRANSPORT", "tmpfile")]);
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);
    session.wait_until("temp-file showroom frames", |session| {
        frame_headers(&session.raw)
            .iter()
            .filter(|h| h.contains("t=t,i=1") && h.contains("c=68,r=26"))
            .count()
            >= 2
    });
    session.send(&[0x03]);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
    let raw = session.raw_text();
    let last_frame = raw.rfind("\x1b_Ga=T").expect("showroom frames were sent");
    let last_delete = raw
        .rfind("\x1b_Ga=d,d=A")
        .expect("images deleted on Ctrl-C");
    assert!(
        last_delete > last_frame,
        "images must be deleted after the last showroom frame on Ctrl-C"
    );
    let leftovers = frame_temp_leftovers(tmp.path());
    assert!(
        leftovers.is_empty(),
        "temp frames left behind: {leftovers:?}"
    );
}

#[test]
fn panic_after_title_with_the_showroom_active_deletes_images_and_restores_the_terminal() {
    let dir = TempDir::new("showroom-panic");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config);
    env.push(("130R_PANIC_AFTER_TITLE", "1"));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 101, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
    let raw = session.raw_text();
    let last_frame = raw
        .rfind("\x1b_Ga=T")
        .expect("the showroom rendered before panicking");
    let last_delete = raw
        .rfind("\x1b_Ga=d,d=A")
        .expect("the panic hook must delete the showroom image");
    assert!(
        last_delete > last_frame,
        "delete-all must come after the last showroom frame"
    );
    let header = last_frame_header(&session.raw, "c=68,r=26").expect("showroom frame header");
    assert!(header.contains("i=1") && header.contains("C=1"));
}

#[test]
fn resizing_wide_to_narrow_to_wide_stops_and_restarts_the_showroom_hero() {
    let dir = TempDir::new("showroom-resize");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.wait_for_raw("wide showroom frames", |raw| {
        frame_headers(raw)
            .iter()
            .filter(|h| h.contains("c=68,r=26"))
            .count()
            >= 2
    });

    // Shrink to 80x24: the hero stops, deletes its image and the narrow menu
    // takes over with the single-column text.
    let before_shrink = session.raw.len();
    session.resize(24, 80);
    session.wait_for_screen(&[
        "Next up: Time Trial at Monza",
        "Tip: Esc pauses a session; Q then Y returns to the Paddock.",
    ]);
    let narrow = session.raw_text();
    let narrow_tail = &narrow[before_shrink.min(narrow.len())..];
    let delete_pos = narrow_tail
        .rfind("\x1b_Ga=d,d=A")
        .expect("leaving the wide layout must delete the hero image");
    assert!(
        !narrow_tail[delete_pos..].contains("\x1b_Ga=T"),
        "no hero frames may follow the delete when the terminal is too narrow"
    );

    // Grow back to 120x30: the hero restarts at the fixed 68x26 rectangle.
    let before_widen = session.raw.len();
    session.resize(30, 120);
    session.wait_until("hero restarts after growing wide again", |session| {
        frame_headers(&session.raw[before_widen.min(session.raw.len())..])
            .iter()
            .filter(|h| h.contains("c=68,r=26"))
            .count()
            >= 2
    });
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn display_override_changes_in_settings_take_effect_on_return_to_the_menu() {
    let dir = TempDir::new("showroom-display-override");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.wait_for_raw("showroom frames before settings", |raw| {
        frame_headers(raw)
            .iter()
            .filter(|h| h.contains("c=68,r=26"))
            .count()
            >= 2
    });
    let probe_count = count_occurrences(&session.raw, b"\x1b_Ga=q,i=31");

    // Enter Settings and open the Display row (sixth row, after Rename, Key
    // bindings, Driving keys, Steering and Camera).
    for _ in 0..MENU_SETTINGS {
        session.send(b"\x1b[B");
    }
    session.wait_for_screen(&["> Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&["130R - Settings", "Display: Auto", "Back"]);
    // The hero stops while Settings is open: the image is deleted and no
    // showroom frame arrives.
    let settings_opened = session.raw.len();
    for _ in 0..5 {
        session.send(b"\x1b[B");
    }
    session.wait_for_screen(&["> Display: Auto"]);
    // Auto -> 3D view -> Textmode.
    session.send(b"\x1b[C");
    session.wait_for_screen(&["Display: 3D view", "Display set to 3D view."]);
    session.send(b"\x1b[C");
    session.wait_for_screen(&["Display: Textmode", "Display set to Textmode."]);
    assert!(
        frame_headers(&session.raw[settings_opened.min(session.raw.len())..]).is_empty(),
        "no showroom frame may be sent while Settings is open"
    );
    assert!(
        session.raw_text().contains("\x1b_Ga=d,d=A"),
        "the showroom image is deleted when Settings opens"
    );

    // Esc back to the menu: forced Textmode keeps the info card, no hero.
    let before_textmode_menu = session.raw.len();
    session.send(b"\x1b");
    session.wait_for_screen(&[
        "Player profile: Yash",
        "NEXT UP · MONZA",
        "Controls tip",
        "Press q to quit",
    ]);
    assert!(
        frame_headers(&session.raw[before_textmode_menu.min(session.raw.len())..]).is_empty(),
        "forced Textmode from Settings must not start the hero"
    );

    // Back to Settings (still highlighted on the menu), Display Textmode ->
    // Auto, Esc: the hero returns at the fixed rectangle without probing again.
    session.wait_for_screen(&["> Settings"]);
    session.send(b"\r");
    session.wait_for_screen(&["130R - Settings", "Display: Textmode", "Back"]);
    for _ in 0..5 {
        session.send(b"\x1b[B");
    }
    session.wait_for_screen(&["> Display: Textmode"]);
    session.send(b"\x1b[C");
    session.wait_for_screen(&["Display: Auto", "Display set to Auto."]);
    let before_auto_menu = session.raw.len();
    session.send(b"\x1b");
    session.wait_for_screen(&["Player profile: Yash", "DRIVE", "GARAGE", "Press q to quit"]);
    session.wait_until(
        "hero returns after Display is set back to Auto",
        |session| {
            frame_headers(&session.raw[before_auto_menu.min(session.raw.len())..])
                .iter()
                .filter(|h| h.contains("c=68,r=26"))
                .count()
                >= 3
        },
    );
    assert_eq!(
        count_occurrences(&session.raw, b"\x1b_Ga=q,i=31"),
        probe_count,
        "returning to the menu reuses the cached graphics capability without re-probing"
    );
    session.send(b"q");
    assert_eq!(session.wait_for_exit().exit_code(), 0);
    session.drain_after_exit();
    session.assert_terminal_restored();
}

/// Measured probe (not a pass/fail test): leaves the showroom hero running in
/// the main menu for a few seconds in the fake-Kitty PTY and prints its
/// sustained frame rate from the debug log. Run with:
/// `cargo test --release -p cli --test view3d measured_probe_showroom_frame_rate -- --ignored --nocapture`
#[test]
#[ignore = "measured probe: run explicitly with --release --ignored --nocapture"]
fn measured_probe_showroom_frame_rate() {
    let dir = TempDir::new("showroom-probe");
    seed_profile(dir.path(), "Yash", None);
    let log_path = dir.path().join("showroom.log");
    let config = dir.path().to_str().expect("utf-8 config dir");
    let log_text = log_path.to_str().expect("utf-8 log path");
    let mut env = kitty_env(config);
    env.extend([("130R_DEBUG_LOG", log_text), ("130R_TRANSPORT", "shm")]);
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);
    session.wait_for_raw("first showroom frame", |raw| {
        last_frame_header(raw, "c=68,r=26").is_some()
    });
    // Let the first frame handshake settle, then count frames over 4 seconds.
    let started = Instant::now();
    let deadline = started + Duration::from_secs(4);
    let frames_start = count_occurrences(&session.raw, b"c=68,r=26");
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let _ = session.pump(remaining.min(Duration::from_millis(20)));
    }
    let frames_end = count_occurrences(&session.raw, b"c=68,r=26");
    let wall_s = started.elapsed().as_secs_f64();
    let measured_fps = (frames_end - frames_start) as f64 / wall_s;
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    assert!(
        measured_fps >= 20.0,
        "measured hero frame rate {measured_fps:.1} fps"
    );
    println!("measured_showroom_fps: {measured_fps:.1} over {wall_s:.2} s");
    let log = fs::read_to_string(&log_path).expect("debug log written");
    for line in log.lines().filter(|line| line.starts_with("showroom:")) {
        println!("{line}");
    }
}

// ---------------------------------------------------------------------------
// Live multiplayer in the 3D view (fake Kitty terminal, in-memory test
// transport, no sockets): host race + results, mid-race fallback continuing
// the same race in Textmode, and the showroom hero lifecycle around the
// Multiplayer screens.
// ---------------------------------------------------------------------------

/// Navigates the main menu -> Multiplayer -> Host race -> Host setup ->
/// Host lobby and waits until the embedded test client is ready.
fn open_ready_host_lobby_3d(session: &mut PtyTerminal) {
    session.wait_for_screen(&["Player profile: Yash", "Time Trial", "Settings"]);
    for _ in 0..MENU_MULTIPLAYER {
        session.send(b"\x1b[B");
    }
    session.wait_until("Multiplayer highlighted on the main menu", |session| {
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Multiplayer"))
    });
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer", "> Host race", "Join race"]);
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer - Host setup", "Enter open lobby"]);
    session.send(b"\r");
    session.wait_for_screen(&[
        "130R - Multiplayer - Host lobby",
        "PLAYERS 2/8",
        "Guest One",
    ]);
    session.wait_until("host lobby is ready to start", |session| {
        session
            .screen()
            .contains("All ready. Press Enter to start the race.")
    });
}

#[test]
fn three_d_view_live_multiplayer_host_race_tag_and_results() {
    let dir = TempDir::new("3d-mp-host");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config);
    env.push(("130R_MP_TEST", "host"));
    env.push(("130R_MP_TEST_BOTS", "1"));
    env.push(("130R_MP_FAST_START", "1"));
    env.push(("130R_MP_FAST_START_LEAD_M", "120"));
    env.push(("130R_MP_TEST_PATH", "direct"));
    env.push(("130R_RACE_SEED", "130"));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);

    open_ready_host_lobby_3d(&mut session);
    session.send(b"\r");
    session.wait_for_raw("live race 3D view frame", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    session.wait_for_screen(&[
        "130R | Monza | Multiplayer | Beginner | Yash (Asterion Motorsport)",
        "POS",
        "LAP 3/3",
        "FINAL LAP",
        "DIRECT",
    ]);
    let race_screen = session.screen();
    assert!(
        race_screen.contains(" ms"),
        "3D live HUD shows the DIRECT link tag with RTT:\n{race_screen}"
    );
    session.hold_keys_until(
        b"w",
        Duration::from_secs(15),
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
        "Circuit: Monza",
    ] {
        assert!(
            results.contains(needle),
            "3D live results missing {needle:?}; screen:\n{results}"
        );
    }
    assert!(
        !results.contains("AI difficulty"),
        "3D live results hide the AI difficulty line:\n{results}"
    );
    assert!(
        session.raw_text().contains("\x1b_Ga=d,d=A"),
        "leaving the 3D view for live results deletes its terminal image"
    );
    session.send(b"\r");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn three_d_view_live_mid_race_failure_continues_the_same_race_in_textmode() {
    let dir = TempDir::new("3d-mp-fallback");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut env = kitty_env(config);
    env.push(("130R_MP_TEST", "host"));
    env.push(("130R_MP_TEST_BOTS", "1"));
    env.push(("130R_MP_FAST_START", "1"));
    env.push(("130R_MP_FAST_START_LEAD_M", "300"));
    env.push(("130R_MP_TEST_PATH", "direct"));
    env.push(("130R_RACE_SEED", "130"));
    env.push(("130R_VIEW3D_FAIL_AFTER_FRAMES", "4"));
    let mut session = PtyTerminal::spawn(&[], &env, fake_kitty(), 30, 120);

    open_ready_host_lobby_3d(&mut session);
    session.send(b"\r");
    session.wait_for_raw("3D live race frames before the failure", |raw| {
        last_frame_header(raw, "s=960").is_some()
    });
    // The 3D loop fails after four presented frames; the Textmode loop takes
    // over the same live race: live title, race HUD (already under way), map
    // arrows and the live hints.
    session.wait_until("Textmode live race after fallback", |session| {
        let screen = session.screen();
        screen.contains("130R | Monza | Multiplayer | Beginner | Yash (Asterion Motorsport)")
            && screen.contains("Esc leave race")
            && screen.contains("POS")
            && screen.contains("LAP 3/3")
            && screen.contains("FINAL LAP")
            && (screen.contains('↑')
                || screen.contains('→')
                || screen.contains('↗')
                || screen.contains('↖'))
    });
    let fallback_raw = session.raw_text();
    assert!(
        fallback_raw.contains("\x1b_Ga=d,d=A"),
        "the failed 3D view deletes its terminal image before Textmode takes over"
    );
    assert!(
        !session.screen().contains("PRE-START"),
        "the live race continues instead of starting a new RaceSession:\n{}",
        session.screen()
    );
    let before_results = session.raw.len();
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
        results.contains("Yash") && results.contains("Guest One"),
        "the same two-seat live race reaches the results screen:\n{results}"
    );
    assert!(
        !results.contains("AI difficulty"),
        "live results hide the AI difficulty line:\n{results}"
    );
    assert!(
        frame_headers(&session.raw[before_results.min(session.raw.len())..]).is_empty(),
        "no 3D view frame is sent once Textmode has taken over"
    );
    session.send(b"\r");
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}

#[test]
fn showroom_hero_stops_before_multiplayer_screens_and_restores_on_return() {
    let dir = TempDir::new("showroom-multiplayer");
    seed_profile(dir.path(), "Yash", None);
    let config = dir.path().to_str().expect("utf-8 config dir");
    let mut session = PtyTerminal::spawn(&[], &kitty_env(config), fake_kitty(), 30, 120);
    session.wait_for_screen(&["Player profile: Yash", "Press q to quit"]);
    session.wait_for_raw("showroom frames on the main menu", |raw| {
        count_occurrences(raw, b"c=68,r=26") >= 2
    });

    for _ in 0..MENU_MULTIPLAYER {
        session.send(b"\x1b[B");
    }
    session.wait_until("Multiplayer highlighted", |session| {
        session
            .screen()
            .lines()
            .any(|line| row_text(line).starts_with("> Multiplayer"))
    });
    session.send(b"\r");
    session.wait_for_screen(&["130R - Multiplayer", "Host race", "Join race"]);
    let raw = session.raw_text();
    let last_frame = raw
        .rfind("\x1b_Ga=T")
        .expect("showroom frames before the Multiplayer hub");
    let delete_pos = raw
        .rfind("\x1b_Ga=d,d=A")
        .expect("delete-all when leaving the main menu for Multiplayer");
    let hub_text = raw
        .rfind("130R - Multiplayer")
        .expect("Multiplayer hub text");
    assert!(
        delete_pos > last_frame,
        "the showroom hero is deleted before the Multiplayer hub is drawn"
    );
    assert!(
        hub_text > delete_pos,
        "delete-all happens before the Multiplayer hub appears"
    );
    assert!(
        !raw[delete_pos..].contains("\x1b_Ga=T"),
        "no showroom frame is sent on the Multiplayer hub"
    );

    // Esc returns to the main menu: the hero starts and animates again.
    let before_return = session.raw.len();
    session.send(b"\x1b");
    session.wait_for_screen(&["Player profile: Yash", "DRIVE", "Press q to quit"]);
    session.wait_until("restored showroom frames after Multiplayer", |session| {
        frame_headers(&session.raw[before_return..])
            .iter()
            .filter(|header| header.contains("c=68,r=26"))
            .count()
            >= 3
    });
    session.send(b"q");
    let status = session.wait_for_exit();
    assert_eq!(status.exit_code(), 0, "exit status: {status:?}");
    session.drain_after_exit();
    session.assert_terminal_restored();
}
