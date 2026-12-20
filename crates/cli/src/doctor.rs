//! `130r doctor`: prints the terminal's 3D view capabilities, the display path
//! 130R will choose, and how to install or upgrade Ghostty or kitty. It only
//! reads the environment and the Player profile; it never writes anything.

use engine::profile::{DisplayOverride, Profile, ResolutionTier};

use crate::caps::{
    self, Capability, DisplayPath, EnvHints, EnvVerdict, PROBE_TIMEOUT, TerminalFamily,
    chosen_display, classify_env,
};

/// Runs the diagnostics and returns the full report text.
pub fn report() -> String {
    let hints = EnvHints::from_env();
    let env = classify_env(&hints);

    // Probe only when both ends are a terminal; raw mode keeps the reply out
    // of the line buffer and stops the terminal from echoing it.
    let can_probe = hints.stdout_is_tty && hints.stdin_is_tty;
    let mut key_release: Option<bool> = None;
    let graphics_probe = if can_probe && env.graphics_candidate {
        let _raw = RawModeGuard::enter();
        let graphics = caps::probe_graphics(PROBE_TIMEOUT);
        key_release = Some(caps::probe_key_release(PROBE_TIMEOUT));
        Some(graphics)
    } else if can_probe {
        let _raw = RawModeGuard::enter();
        key_release = Some(caps::probe_key_release(PROBE_TIMEOUT));
        None
    } else {
        None
    };
    let capability = Capability {
        env: env.clone(),
        graphics_probe,
        key_release_probe: key_release,
    };

    let (display_override, tier) = read_profile_choice();
    let path = chosen_display(&capability, display_override);
    build_report(
        &hints,
        &env,
        &capability,
        key_release,
        display_override,
        path,
        tier,
        can_probe,
    )
}

/// Reads only the display choices from the Player profile; never saves.
fn read_profile_choice() -> (DisplayOverride, ResolutionTier) {
    let dir = engine::profile::default_config_dir();
    match Profile::load_from_dir(&dir) {
        Ok(Some(profile)) => (
            profile.settings.display_override,
            profile.settings.resolution_tier,
        ),
        _ => (DisplayOverride::Auto, ResolutionTier::R540),
    }
}

struct RawModeGuard {
    active: bool,
}

impl RawModeGuard {
    fn enter() -> Self {
        let active = crossterm::terminal::enable_raw_mode().is_ok();
        Self { active }
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = crossterm::terminal::disable_raw_mode();
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the doctor report takes each environment hint and verdict explicitly"
)]
fn build_report(
    hints: &EnvHints,
    env: &EnvVerdict,
    capability: &Capability,
    key_release: Option<bool>,
    display_override: DisplayOverride,
    path: DisplayPath,
    tier: ResolutionTier,
    can_probe: bool,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push("130r doctor".to_string());
    lines.push(String::new());

    // Terminal name and the hints it was read from.
    let mut hint_parts: Vec<String> = Vec::new();
    if let Some(program) = &hints.term_program {
        hint_parts.push(format!("TERM_PROGRAM={program}"));
    }
    if let Some(term) = &hints.term {
        hint_parts.push(format!("TERM={term}"));
    }
    if hint_parts.is_empty() {
        lines.push(format!("Terminal: {}", env.terminal_name));
    } else {
        lines.push(format!(
            "Terminal: {} ({})",
            env.terminal_name,
            hint_parts.join(", ")
        ));
    }

    // 3D view support.
    let support = match capability.graphics_probe {
        Some(true) => {
            "yes — the terminal answered OK to the Kitty graphics query (animation capable)"
                .to_string()
        }
        Some(false) => "no — the Kitty graphics query got no OK reply".to_string(),
        None if env.needs_newer_ghostty => format!(
            "no — {} is older than Ghostty 1.4.0, the first release with Kitty graphics animation",
            env.terminal_name
                .split(" inside ")
                .next()
                .unwrap_or("this Ghostty")
        ),
        None if !can_probe => {
            "no — not run, because 130R is not attached to a terminal (piped input/output)"
                .to_string()
        }
        None => {
            "no — this terminal family is not known to support Kitty graphics animation".to_string()
        }
    };
    lines.push(format!("3D view support: {support}"));

    // Truecolour.
    lines.push(format!(
        "Truecolour: {}",
        if env.truecolour {
            "yes — 24-bit colour"
        } else {
            "no — Textmode falls back to 256 colours"
        }
    ));

    // Key-release support.
    let key_text = match key_release {
        Some(true) => "Kitty keyboard protocol — the terminal answered the flags query; key presses and releases are reported".to_string(),
        Some(false) => "auto-repeat fallback — no Kitty keyboard flags reply; held keys are inferred from key repeat with a short timeout".to_string(),
        None => "unknown — no terminal to query; the game would use the auto-repeat fallback".to_string(),
    };
    lines.push(format!("Key-release support: {key_text}"));
    if key_release != Some(true) {
        lines.push(
            "To hold several keys at once (for example throttle while steering), use a terminal that reports key releases, such as Ghostty 1.4+ or kitty.".to_string(),
        );
    }

    // Chosen display path.
    let path_detail = match path {
        DisplayPath::ThreeDView => {
            let medium = if env.remote || env.tmux {
                "inline zlib, best effort"
            } else {
                "shared memory, temp-file fallback"
            };
            if display_override == DisplayOverride::Textmode {
                format!("{} — forced in Settings", path.label())
            } else {
                format!("{} — {medium}, starting at {}", path.label(), tier.label())
            }
        }
        DisplayPath::Textmode { .. } => {
            if display_override == DisplayOverride::Textmode && capability.has_3d_view() {
                format!("{} — forced in Settings", path.label())
            } else {
                path.label().to_string()
            }
        }
    };
    lines.push(format!("Chosen display path: {path_detail}"));

    // Install or upgrade guidance.
    lines.push(String::new());
    lines.push("How to get the 3D view:".to_string());
    for line in guidance(env, capability, display_override) {
        lines.push(format!("  {line}"));
    }

    lines.push(String::new());
    lines.push("130r doctor only reports; it changed nothing on this system.".to_string());
    lines.join("\n")
}

/// Install or upgrade guidance for the 3D view.
pub fn guidance(
    env: &EnvVerdict,
    capability: &Capability,
    display_override: DisplayOverride,
) -> Vec<String> {
    let mut out = Vec::new();
    if capability.has_3d_view() {
        out.push("This terminal supports the 3D view; nothing to install.".to_string());
        if display_override == DisplayOverride::Textmode {
            out.push("Your Player profile forces Textmode. Set Settings > Display to Auto or 3D view to use it.".to_string());
        }
        if env.tmux {
            out.push("Inside tmux the 3D view is best effort: run tmux 3.3+ with `set -g allow-passthrough on`, and keep Ghostty 1.4+ or kitty as the outer terminal.".to_string());
        }
        if env.remote {
            out.push("Over SSH the 3D view sends inline zlib frames and is best effort; run 130R in a local Ghostty 1.4+ or kitty window for 60 fps.".to_string());
        }
        return out;
    }
    match env.family {
        TerminalFamily::Ghostty if env.needs_newer_ghostty => {
            out.push(
                "Your Ghostty is older than 1.4.0. Upgrade it with: brew upgrade --cask ghostty"
                    .to_string(),
            );
            out.push(
                "Or download Ghostty 1.4.0 or newer from https://ghostty.org/download".to_string(),
            );
            out.push(
                "Then start 130R in the new Ghostty window and run `130r doctor` again."
                    .to_string(),
            );
        }
        TerminalFamily::Ghostty | TerminalFamily::Kitty => {
            out.push(
                "This looks like Ghostty or kitty, but the Kitty graphics probe got no OK reply."
                    .to_string(),
            );
            out.push("Use Ghostty 1.4.0+ (brew upgrade --cask ghostty) or kitty 0.51+ (brew upgrade --cask kitty), and run 130R directly in it, not through a multiplexer that blocks images.".to_string());
            out.push("Then run `130r doctor` again.".to_string());
        }
        TerminalFamily::Other => {
            out.push("Install Ghostty 1.4.0 or newer: brew install --cask ghostty".to_string());
            out.push("Or install kitty: brew install --cask kitty".to_string());
            out.push("Start 130R inside that terminal on the same machine; Textmode keeps working here in the meantime.".to_string());
        }
    }
    if env.needs_newer_ghostty && env.family != TerminalFamily::Ghostty {
        out.push("Upgrade Ghostty to 1.4.0 or newer (brew upgrade --cask ghostty).".to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::guidance;
    use crate::caps::{Capability, EnvHints, chosen_display, classify_env};
    use engine::profile::{DisplayOverride, ResolutionTier};

    fn hints(pairs: &[(&str, &str)]) -> EnvHints {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        let mut out = EnvHints::from_lookup(|key| map.get(key).cloned(), true);
        out.stdin_is_tty = true;
        out
    }

    #[test]
    fn old_ghostty_gets_an_upgrade_command() {
        let env = classify_env(&hints(&[
            ("TERM_PROGRAM", "ghostty"),
            ("TERM_PROGRAM_VERSION", "1.3.1"),
        ]));
        let cap = Capability {
            env: env.clone(),
            graphics_probe: None,
            key_release_probe: None,
        };
        let lines = guidance(&env, &cap, DisplayOverride::Auto);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("brew upgrade --cask ghostty"))
        );
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn other_terminals_get_install_commands_for_both_terminals() {
        let env = classify_env(&hints(&[("TERM_PROGRAM", "Apple_Terminal")]));
        let cap = Capability {
            env: env.clone(),
            graphics_probe: None,
            key_release_probe: None,
        };
        let lines = guidance(&env, &cap, DisplayOverride::Auto);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("brew install --cask ghostty"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("brew install --cask kitty"))
        );
    }

    #[test]
    fn capable_terminals_get_no_install_step_and_tmux_notes_when_relevant() {
        let env = classify_env(&hints(&[
            ("TERM_PROGRAM", "ghostty"),
            ("TERM_PROGRAM_VERSION", "1.4.0"),
            ("TMUX", "/tmp/tmux"),
        ]));
        let cap = Capability {
            env: env.clone(),
            graphics_probe: Some(true),
            key_release_probe: Some(true),
        };
        let lines = guidance(&env, &cap, DisplayOverride::Auto);
        assert!(lines[0].contains("nothing to install"));
        assert!(lines.iter().any(|line| line.contains("allow-passthrough")));
    }

    #[test]
    fn display_choice_agrees_between_doctor_and_the_session() {
        let env = classify_env(&hints(&[
            ("TERM_PROGRAM", "ghostty"),
            ("TERM_PROGRAM_VERSION", "1.4.0"),
        ]));
        let cap = Capability {
            env,
            graphics_probe: Some(true),
            key_release_probe: Some(true),
        };
        assert_eq!(
            chosen_display(&cap, DisplayOverride::Auto),
            crate::caps::DisplayPath::ThreeDView
        );
        assert_eq!(ResolutionTier::default().label(), "960×540");
    }
}
