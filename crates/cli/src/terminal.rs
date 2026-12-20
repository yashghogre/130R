//! Terminal lifecycle: raw mode, the alternate screen and the hidden cursor
//! are switched on together and always put back together. The same restore
//! path removes 3D view images, closes an open synchronized update, pops the
//! keyboard enhancement flags and removes frame shared-memory/temp files, so
//! normal exit, Ctrl-C and a panic all clean up the same way.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::cursor::{Hide, Show};
use crossterm::event::{DisableFocusChange, PopKeyboardEnhancementFlags};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};

use crate::kitty;
use crate::presenter;

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Deletes 3D view images, closes synchronized output, shows the cursor,
/// leaves the alternate screen, turns raw mode off and removes frame files.
/// Safe to call more than once and from the panic hook.
pub fn restore() {
    if ACTIVE.swap(false, Ordering::SeqCst) {
        let mut out = io::stdout();
        let _ = out.write_all(b"\x1b[?2026l");
        let _ = out.write_all(kitty::DELETE_ALL_IMAGES);
        let _ = execute!(
            out,
            DisableFocusChange,
            PopKeyboardEnhancementFlags,
            Show,
            LeaveAlternateScreen
        );
        let _ = disable_raw_mode();
        presenter::cleanup_process_resources();
    }
}

/// Holds the terminal in game mode until dropped, including during a panic.
pub struct TerminalGuard;

impl TerminalGuard {
    pub fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        ACTIVE.store(true, Ordering::SeqCst);
        if let Err(err) = execute!(io::stdout(), EnterAlternateScreen, Hide) {
            restore();
            return Err(err);
        }
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore();
    }
}
