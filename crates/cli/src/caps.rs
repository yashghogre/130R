//! Terminal capability detection and display path selection.
//!
//! Two halves: pure classification from environment hints (`EnvHints` →
//! `EnvVerdict` → `DisplayPath`), which is unit-tested headlessly, and small
//! active probes that ask the terminal itself (Kitty graphics query and Kitty
//! keyboard flags query). `130r doctor` and the session startup both use this
//! module so they always agree.

#![allow(
    unsafe_code,
    reason = "the terminal capability probe calls libc poll and read directly; every block carries a SAFETY comment"
)]

use std::io;
use std::time::Duration;

use engine::profile::DisplayOverride;

use crate::kitty;

/// How long an active probe waits for the terminal's reply. Generous enough
/// for a just-opened terminal window that is still initialising.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(1200);
/// Short timeout for the once-per-session key-release probe, so a terminal that
/// does not answer adds no noticeable startup delay before the session starts.
pub const KEY_RELEASE_PROBE_TIMEOUT: Duration = Duration::from_millis(200);

/// Terminal environment hints that matter for 3D view selection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvHints {
    pub term: Option<String>,
    pub term_program: Option<String>,
    pub term_program_version: Option<String>,
    pub colorterm: Option<String>,
    pub kitty_window_id: Option<String>,
    pub tmux: Option<String>,
    pub ssh_connection: Option<String>,
    pub stdout_is_tty: bool,
    pub stdin_is_tty: bool,
}

impl EnvHints {
    /// Reads the hints from the process environment.
    pub fn from_env() -> Self {
        Self::from_lookup_with_stdin(
            |key| std::env::var(key).ok(),
            std::io::IsTerminal::is_terminal(&io::stdout()),
            std::io::IsTerminal::is_terminal(&io::stdin()),
        )
    }

    /// Reads the hints from a lookup function (used by tests); stdin is
    /// assumed to be a terminal when stdout is.
    #[cfg(test)]
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>, stdout_is_tty: bool) -> Self {
        Self::from_lookup_with_stdin(lookup, stdout_is_tty, stdout_is_tty)
    }

    /// Reads the hints from a lookup function and explicit terminal flags.
    pub fn from_lookup_with_stdin(
        lookup: impl Fn(&str) -> Option<String>,
        stdout_is_tty: bool,
        stdin_is_tty: bool,
    ) -> Self {
        let non_empty = |key: &str| lookup(key).filter(|value| !value.is_empty());
        Self {
            term: non_empty("TERM"),
            term_program: non_empty("TERM_PROGRAM"),
            term_program_version: non_empty("TERM_PROGRAM_VERSION"),
            colorterm: non_empty("COLORTERM"),
            kitty_window_id: non_empty("KITTY_WINDOW_ID"),
            tmux: non_empty("TMUX"),
            ssh_connection: non_empty("SSH_CONNECTION").or_else(|| non_empty("SSH_TTY")),
            stdout_is_tty,
            stdin_is_tty,
        }
    }
}

/// Terminal family recognised from environment hints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalFamily {
    Ghostty,
    Kitty,
    Other,
}

/// What the environment alone says about the terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvVerdict {
    /// Human-readable terminal name, for `130r doctor`.
    pub terminal_name: String,
    pub family: TerminalFamily,
    /// True when the terminal family supports Kitty graphics animation and the
    /// known version is new enough, so an active probe is worth sending.
    pub graphics_candidate: bool,
    /// True when the active probe is skipped because the version is too old.
    pub needs_newer_ghostty: bool,
    pub truecolour: bool,
    pub tmux: bool,
    pub remote: bool,
}

/// Compares a dotted version string against `(1, 4, 0)`-style triples.
fn parse_version(raw: &str) -> Option<(u32, u32, u32)> {
    let start = raw.find(|c: char| c.is_ascii_digit())?;
    let mut parts = raw[start..].split(|c: char| !c.is_ascii_digit());
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts
        .next()
        .and_then(|p| p.parse::<u32>().ok())
        .unwrap_or(0);
    let patch = parts
        .next()
        .and_then(|p| p.parse::<u32>().ok())
        .unwrap_or(0);
    Some((major, minor, patch))
}

/// First Ghostty release with Kitty graphics animation.
pub const GHOSTTY_MIN_VERSION: (u32, u32, u32) = (1, 4, 0);

/// Classifies the terminal from environment hints alone.
pub fn classify_env(hints: &EnvHints) -> EnvVerdict {
    let term_lower = hints.term.as_deref().unwrap_or("").to_ascii_lowercase();
    let program_lower = hints
        .term_program
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let version = hints.term_program_version.as_deref();

    let family = if program_lower == "ghostty" || term_lower.contains("ghostty") {
        TerminalFamily::Ghostty
    } else if program_lower == "kitty"
        || hints.kitty_window_id.is_some()
        || term_lower.contains("kitty")
    {
        TerminalFamily::Kitty
    } else {
        TerminalFamily::Other
    };

    let mut needs_newer_ghostty = false;
    let version_ok = match family {
        TerminalFamily::Ghostty => match version.and_then(parse_version) {
            Some(found) if found < GHOSTTY_MIN_VERSION => {
                needs_newer_ghostty = true;
                false
            }
            _ => true,
        },
        TerminalFamily::Kitty => true,
        TerminalFamily::Other => false,
    };

    let tmux = hints.tmux.is_some();
    let remote = hints.ssh_connection.is_some();
    let graphics_candidate =
        hints.stdout_is_tty && hints.stdin_is_tty && version_ok && family != TerminalFamily::Other;

    let colorterm = hints
        .colorterm
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let truecolour = colorterm.contains("truecolor")
        || colorterm.contains("24bit")
        || matches!(family, TerminalFamily::Ghostty | TerminalFamily::Kitty)
        || matches!(
            program_lower.as_str(),
            "wezterm" | "iterm.app" | "vscode" | "rio" | "alacritty" | "foot" | "konsole"
        )
        || term_lower.contains("direct");

    let base_name = match family {
        TerminalFamily::Ghostty => match version {
            Some(found) => format!("Ghostty {found}"),
            None => "Ghostty".to_string(),
        },
        TerminalFamily::Kitty => "kitty".to_string(),
        TerminalFamily::Other => other_terminal_name(hints),
    };
    let mut terminal_name = base_name;
    if tmux {
        terminal_name = format!("{terminal_name} inside tmux");
    }
    if remote {
        terminal_name = format!("{terminal_name} over SSH");
    }

    EnvVerdict {
        terminal_name,
        family,
        graphics_candidate,
        needs_newer_ghostty,
        truecolour,
        tmux,
        remote,
    }
}

fn other_terminal_name(hints: &EnvHints) -> String {
    let program = hints.term_program.as_deref().unwrap_or("");
    let mapped = match program.to_ascii_lowercase().as_str() {
        "apple_terminal" => Some("Terminal.app"),
        "iterm.app" => Some("iTerm2"),
        "wezterm" => Some("WezTerm"),
        "vscode" => Some("Visual Studio Code"),
        "tmux" => Some("tmux"),
        _ => None,
    };
    if let Some(name) = mapped {
        return name.to_string();
    }
    match hints.term.as_deref() {
        Some(term) if !term.is_empty() => term.to_string(),
        _ => "unknown terminal".to_string(),
    }
}

/// Active probe results. `None` means the probe was not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capability {
    pub env: EnvVerdict,
    pub graphics_probe: Option<bool>,
    /// Result of the Kitty keyboard flags query: `Some(true)` when the terminal
    /// answered and therefore reports key releases.
    pub key_release_probe: Option<bool>,
}

impl Capability {
    /// True only when the terminal family is supported and the active graphics
    /// probe was answered with `OK`.
    pub fn has_3d_view(&self) -> bool {
        self.graphics_probe == Some(true)
    }

    /// True when the terminal answered the keyboard flags query and reports
    /// key presses, repeats and releases.
    pub fn reports_key_release(&self) -> bool {
        self.key_release_probe == Some(true)
    }
}

/// The display path chosen for a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayPath {
    ThreeDView,
    Textmode { truecolour: bool },
}

impl DisplayPath {
    pub fn label(self) -> &'static str {
        match self {
            DisplayPath::ThreeDView => "3D view",
            DisplayPath::Textmode { truecolour: true } => "Textmode (truecolour)",
            DisplayPath::Textmode { truecolour: false } => "Textmode (256-colour)",
        }
    }
}

/// Picks the display path: 3D view when the terminal is capable and the
/// player has not forced Textmode; Textmode otherwise. Forcing 3D view on a
/// terminal that cannot show it falls back to Textmode automatically.
pub fn chosen_display(capability: &Capability, display_override: DisplayOverride) -> DisplayPath {
    match display_override {
        DisplayOverride::Textmode => DisplayPath::Textmode {
            truecolour: capability.env.truecolour,
        },
        DisplayOverride::Auto | DisplayOverride::ThreeD => {
            if capability.has_3d_view() {
                DisplayPath::ThreeDView
            } else {
                DisplayPath::Textmode {
                    truecolour: capability.env.truecolour,
                }
            }
        }
    }
}

/// Runs the active Kitty graphics probe when the terminal is a graphics
/// candidate and `active_probe` allows it; `None` when no probe was sent.
fn graphics_probe_for(env: &EnvVerdict, active_probe: bool) -> Option<bool> {
    if active_probe && env.graphics_candidate {
        let started = std::time::Instant::now();
        let answer = probe_graphics(PROBE_TIMEOUT);
        crate::debug_log::log(&format!(
            "graphics probe for {}: {} in {:.0} ms",
            env.terminal_name,
            if answer { "OK" } else { "no reply or error" },
            started.elapsed().as_secs_f64() * 1000.0
        ));
        Some(answer)
    } else {
        crate::debug_log::log(&format!(
            "graphics probe skipped: candidate={} active_probe={} terminal={}",
            env.graphics_candidate, active_probe, env.terminal_name
        ));
        None
    }
}

/// Classifies the environment and runs only the active Kitty graphics probe
/// when the terminal looks capable and `active_probe` is allowed. The keyboard
/// flags probe is skipped: the Paddock showroom reads no held driving keys.
pub fn detect_graphics(hints: &EnvHints, active_probe: bool) -> Capability {
    let env = classify_env(hints);
    let graphics_probe = graphics_probe_for(&env, active_probe);
    Capability {
        env,
        graphics_probe,
        key_release_probe: None,
    }
}

/// Classifies the environment and, when the terminal looks capable and
/// `active_probe` is allowed, asks the terminal for a Kitty graphics reply.
pub fn detect(hints: &EnvHints, active_probe: bool) -> Capability {
    let env = classify_env(hints);
    let graphics_probe = graphics_probe_for(&env, active_probe);
    // The keyboard probe is independent of the display path: Textmode players
    // on release-reporting terminals also get release-aware held keys. It runs
    // once per session with a short timeout so silent terminals do not stall.
    let key_release_probe = if hints.stdout_is_tty && hints.stdin_is_tty {
        let started = std::time::Instant::now();
        let answer = probe_key_release(KEY_RELEASE_PROBE_TIMEOUT);
        crate::debug_log::log(&format!(
            "key-release probe: {} in {:.0} ms",
            if answer {
                "supported"
            } else {
                "no reply or error"
            },
            started.elapsed().as_secs_f64() * 1000.0
        ));
        Some(answer)
    } else {
        None
    };
    Capability {
        env,
        graphics_probe,
        key_release_probe,
    }
}

/// Sends the Kitty graphics query and waits for the terminal's reply.
/// `true` only for an `OK` reply from the queried image id.
pub fn probe_graphics(timeout: Duration) -> bool {
    let query = kitty::encode_graphics_query(kitty::GRAPHICS_QUERY_ID);
    let done = |bytes: &[u8]| {
        let mut copy = bytes.to_vec();
        kitty::parse_replies(&mut copy)
            .iter()
            .any(|reply| reply.id == Some(kitty::GRAPHICS_QUERY_ID))
    };
    let Some(reply_bytes) = exchange(&query, timeout, done) else {
        return false;
    };
    let mut copy = reply_bytes;
    kitty::parse_replies(&mut copy)
        .iter()
        .any(|reply| reply.id == Some(kitty::GRAPHICS_QUERY_ID) && reply.is_ok())
}

/// Asks the terminal for its Kitty keyboard protocol flags.
pub fn probe_key_release(timeout: Duration) -> bool {
    let Some(reply) = exchange(kitty::KEYBOARD_QUERY, timeout, |bytes| {
        kitty::has_keyboard_flags_reply(bytes)
    }) else {
        return false;
    };
    kitty::has_keyboard_flags_reply(&reply)
}

/// Writes `query` to stdout and reads stdin until `done(buffer)` holds or the
/// timeout expires. The caller must be in raw mode so the terminal neither
/// echoes nor buffers the reply.
#[cfg(unix)]
fn exchange(query: &[u8], timeout: Duration, done: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
    use std::io::Write as _;
    use std::time::Instant;

    let mut out = io::stdout().lock();
    out.write_all(query).ok()?;
    out.flush().ok()?;
    let deadline = Instant::now() + timeout;
    let mut buffer: Vec<u8> = Vec::with_capacity(256);
    let mut chunk = [0u8; 128];
    loop {
        if done(&buffer) {
            return Some(buffer);
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let remaining_ms = (deadline - now).as_millis().clamp(1, i32::MAX as u128) as i32;
        let mut poll_fd = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `poll_fd` is a valid, initialised pollfd for this call.
        let ready = unsafe { libc::poll(&mut poll_fd, 1, remaining_ms) };
        if ready < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return None;
        }
        if ready == 0 {
            return None;
        }
        // SAFETY: `chunk` is a valid writable buffer for `chunk.len()` bytes.
        let read = unsafe { libc::read(0, chunk.as_mut_ptr().cast(), chunk.len()) };
        if read <= 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read as usize]);
        if buffer.len() > 4096 {
            let keep_from = buffer.len() - 256;
            buffer.drain(..keep_from);
        }
    }
}

#[cfg(not(unix))]
fn exchange(_query: &[u8], _timeout: Duration, _done: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::{
        Capability, DisplayPath, EnvHints, EnvVerdict, TerminalFamily, chosen_display, classify_env,
    };
    use engine::profile::DisplayOverride;

    fn hints(pairs: &[(&str, &str)], stdout_is_tty: bool) -> EnvHints {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        EnvHints::from_lookup(|key| map.get(key).cloned(), stdout_is_tty)
    }

    #[test]
    fn ghostty_1_4_and_later_are_3d_view_candidates() {
        let verdict = classify_env(&hints(
            &[
                ("TERM", "xterm-ghostty"),
                ("TERM_PROGRAM", "ghostty"),
                ("TERM_PROGRAM_VERSION", "1.4.0"),
            ],
            true,
        ));
        assert_eq!(verdict.family, TerminalFamily::Ghostty);
        assert_eq!(verdict.terminal_name, "Ghostty 1.4.0");
        assert!(verdict.graphics_candidate);
        assert!(verdict.truecolour);
        assert!(!verdict.needs_newer_ghostty);

        let newer = classify_env(&hints(
            &[
                ("TERM_PROGRAM", "ghostty"),
                ("TERM_PROGRAM_VERSION", "2.0.1"),
            ],
            true,
        ));
        assert!(newer.graphics_candidate);

        let missing_version = classify_env(&hints(&[("TERM", "xterm-ghostty")], true));
        assert!(
            missing_version.graphics_candidate,
            "unknown version is probed"
        );
    }

    #[test]
    fn ghostty_older_than_1_4_is_not_a_candidate_and_is_flagged_for_upgrade() {
        let verdict = classify_env(&hints(
            &[
                ("TERM", "xterm-ghostty"),
                ("TERM_PROGRAM", "ghostty"),
                ("TERM_PROGRAM_VERSION", "1.3.1"),
            ],
            true,
        ));
        assert!(!verdict.graphics_candidate);
        assert!(verdict.needs_newer_ghostty);
        assert!(
            verdict.truecolour,
            "old Ghostty is still a truecolour terminal"
        );
        assert_eq!(verdict.terminal_name, "Ghostty 1.3.1");
    }

    #[test]
    fn kitty_is_a_candidate_from_window_id_or_term() {
        let from_window = classify_env(&hints(&[("KITTY_WINDOW_ID", "1")], true));
        assert_eq!(from_window.family, TerminalFamily::Kitty);
        assert!(from_window.graphics_candidate);
        assert_eq!(from_window.terminal_name, "kitty");

        let from_term = classify_env(&hints(&[("TERM", "xterm-kitty")], true));
        assert!(from_term.graphics_candidate);
    }

    #[test]
    fn terminal_app_is_textmode_256_colour_and_never_probed() {
        let verdict = classify_env(&hints(
            &[
                ("TERM", "xterm-256color"),
                ("TERM_PROGRAM", "Apple_Terminal"),
                ("TERM_PROGRAM_VERSION", "470"),
            ],
            true,
        ));
        assert_eq!(verdict.family, TerminalFamily::Other);
        assert!(!verdict.graphics_candidate);
        assert!(!verdict.truecolour);
        assert_eq!(verdict.terminal_name, "Terminal.app");
    }

    #[test]
    fn truecolour_without_kitty_graphics_is_textmode_truecolour() {
        let verdict = classify_env(&hints(
            &[("TERM", "xterm-256color"), ("COLORTERM", "truecolor")],
            true,
        ));
        assert!(!verdict.graphics_candidate);
        assert!(verdict.truecolour);
    }

    #[test]
    fn a_graphics_candidate_needs_a_readable_terminal_for_the_probe() {
        let mut hints = hints(
            &[
                ("TERM_PROGRAM", "ghostty"),
                ("TERM_PROGRAM_VERSION", "1.4.0"),
            ],
            true,
        );
        hints.stdin_is_tty = false;
        assert!(!classify_env(&hints).graphics_candidate);
    }

    #[test]
    fn graphics_candidates_need_a_terminal_stdout() {
        let verdict = classify_env(&hints(
            &[
                ("TERM_PROGRAM", "ghostty"),
                ("TERM_PROGRAM_VERSION", "1.4.0"),
            ],
            false,
        ));
        assert!(
            !verdict.graphics_candidate,
            "piped stdout must not be probed"
        );
    }

    #[test]
    fn tmux_and_ssh_are_noted_in_the_terminal_name() {
        let verdict = classify_env(&hints(
            &[
                ("TERM_PROGRAM", "ghostty"),
                ("TERM_PROGRAM_VERSION", "1.4.0"),
                ("TMUX", "/tmp/tmux-501/default,1,0"),
                ("SSH_CONNECTION", "10.0.0.1 1 10.0.0.2 22"),
            ],
            true,
        ));
        assert!(verdict.tmux && verdict.remote);
        assert_eq!(verdict.terminal_name, "Ghostty 1.4.0 inside tmux over SSH");
        assert!(verdict.graphics_candidate);
    }

    fn capability(verdict: EnvVerdict, graphics_probe: Option<bool>) -> Capability {
        Capability {
            env: verdict,
            graphics_probe,
            key_release_probe: None,
        }
    }

    #[test]
    fn chosen_display_uses_3d_view_only_after_a_successful_probe() {
        let env = classify_env(&hints(
            &[
                ("TERM_PROGRAM", "ghostty"),
                ("TERM_PROGRAM_VERSION", "1.4.0"),
            ],
            true,
        ));
        assert_eq!(
            chosen_display(&capability(env.clone(), Some(true)), DisplayOverride::Auto),
            DisplayPath::ThreeDView
        );
        assert_eq!(
            chosen_display(&capability(env.clone(), Some(false)), DisplayOverride::Auto),
            DisplayPath::Textmode { truecolour: true },
            "a failed probe falls back to Textmode automatically"
        );
        assert_eq!(
            chosen_display(&capability(env.clone(), None), DisplayOverride::Auto),
            DisplayPath::Textmode { truecolour: true },
            "no probe means no 3D view"
        );
        assert_eq!(
            chosen_display(
                &capability(env.clone(), Some(true)),
                DisplayOverride::Textmode
            ),
            DisplayPath::Textmode { truecolour: true },
            "forcing Textmode wins over a capable terminal"
        );
        assert_eq!(
            chosen_display(&capability(env, Some(false)), DisplayOverride::ThreeD),
            DisplayPath::Textmode { truecolour: true },
            "forcing 3D view on an incapable terminal falls back to Textmode"
        );
    }

    #[test]
    fn textmode_256_colour_is_chosen_when_truecolour_is_missing() {
        let env = classify_env(&hints(&[("TERM", "xterm-256color")], true));
        assert_eq!(
            chosen_display(&capability(env, None), DisplayOverride::Auto),
            DisplayPath::Textmode { truecolour: false }
        );
        assert_eq!(DisplayPath::ThreeDView.label(), "3D view");
        assert_eq!(
            DisplayPath::Textmode { truecolour: false }.label(),
            "Textmode (256-colour)"
        );
    }
}
