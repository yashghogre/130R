//! Shared keyboard helpers for the terminal views: held-key tracking for the
//! canonical action bits and the Kitty keyboard enhancement guard.

use std::io;
use std::time::{Duration, Instant};

use crossterm::event::KeyboardEnhancementFlags;
use crossterm::event::{PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags};
use one30r_core::input::ActionState;

/// Time a held key stays active after its last press or repeat event when the
/// terminal does not report key releases, s.
pub const HOLD_TTL: Duration = Duration::from_millis(250);

/// Tracks held keys by canonical action bit. Press and Repeat refresh the
/// timestamp; Release clears it immediately (Kitty keyboard protocol). On
/// terminals without key-release reporting the key is held until `HOLD_TTL`
/// after the last press or repeat event.
pub struct HeldKeys {
    slots: [(u16, Option<Instant>); 7],
}

impl HeldKeys {
    pub fn new() -> Self {
        Self {
            slots: [
                (ActionState::THROTTLE, None),
                (ActionState::BRAKE, None),
                (ActionState::STEER_LEFT, None),
                (ActionState::STEER_RIGHT, None),
                (ActionState::HALF_THROTTLE, None),
                (ActionState::HALF_BRAKE, None),
                (ActionState::BOOST, None),
            ],
        }
    }

    pub fn press(&mut self, bit: u16, now: Instant) {
        for (slot_bit, seen) in &mut self.slots {
            if *slot_bit == bit {
                *seen = Some(now);
            }
        }
    }

    pub fn release(&mut self, bit: u16) {
        for (slot_bit, seen) in &mut self.slots {
            if *slot_bit == bit {
                *seen = None;
            }
        }
    }

    pub fn clear(&mut self) {
        for (_, seen) in &mut self.slots {
            *seen = None;
        }
    }

    pub fn apply(&self, now: Instant, actions: ActionState) -> ActionState {
        let mut result = actions;
        for (bit, seen) in &self.slots {
            if let Some(stamp) = seen
                && now.saturating_duration_since(*stamp) < HOLD_TTL
            {
                result = result.with(*bit, true);
            }
        }
        result
    }
}

pub struct KeyboardEnhancement {
    active: bool,
}

impl KeyboardEnhancement {
    pub fn enable() -> Self {
        let flags = KeyboardEnhancementFlags::REPORT_EVENT_TYPES
            | KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES;
        let active = crossterm::execute!(io::stdout(), PushKeyboardEnhancementFlags(flags)).is_ok();
        Self { active }
    }
}

impl Drop for KeyboardEnhancement {
    fn drop(&mut self) {
        if self.active {
            let _ = crossterm::execute!(io::stdout(), PopKeyboardEnhancementFlags);
        }
    }
}
