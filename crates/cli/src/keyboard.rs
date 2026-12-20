//! Shared keyboard helpers for the terminal views: held-key tracking for the
//! canonical action bits and the Kitty keyboard enhancement guard.

use std::io;
use std::time::{Duration, Instant};

use crossterm::event::KeyboardEnhancementFlags;
use crossterm::event::{
    DisableFocusChange, EnableFocusChange, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use engine::input::ActionState;

/// Time a held key stays active after its last press or repeat event when the
/// terminal does not report key releases, s.
pub const HOLD_TTL: Duration = Duration::from_millis(250);
/// Longest a held key stays active in release-reporting mode without a fresh
/// press, repeat or release, s (tuned safety cap: longer than any straight or
/// corner hold, short enough that a lost Release clears within a minute; pause,
/// quit and focus loss also clear held keys).
pub const HOLD_SAFETY_CAP: Duration = Duration::from_secs(60);

/// How the terminal reports a key that is being held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldMode {
    /// The terminal reports key Release events (Kitty keyboard protocol): a
    /// held key stays active until its Release arrives, bounded by
    /// `HOLD_SAFETY_CAP` in case a Release is lost.
    ReleaseEvents,
    /// The terminal only sends press and auto-repeat events: a held key stays
    /// active until `HOLD_TTL` after its last press or repeat.
    AutoRepeat,
}

impl HoldMode {
    /// Picks the mode from the per-session key-release probe result.
    pub fn from_release_reporting(reports_release: bool) -> Self {
        if reports_release {
            Self::ReleaseEvents
        } else {
            Self::AutoRepeat
        }
    }
}

/// Tracks held keys by canonical action bit. Press and Repeat refresh the
/// timestamp; Release clears it immediately. In release-reporting mode a key
/// stays active until Release (or `HOLD_SAFETY_CAP`), so holding one key while
/// another auto-repeats does not expire the first key. In auto-repeat mode a
/// key expires `HOLD_TTL` after its last press or repeat event.
pub struct HeldKeys {
    mode: HoldMode,
    slots: [(u32, Option<Instant>); 7],
}

impl HeldKeys {
    pub fn new(mode: HoldMode) -> Self {
        Self {
            mode,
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

    pub fn mode(&self) -> HoldMode {
        self.mode
    }

    pub fn press(&mut self, bit: u32, now: Instant) {
        for (slot_bit, seen) in &mut self.slots {
            if *slot_bit == bit {
                *seen = Some(now);
            }
        }
    }

    pub fn release(&mut self, bit: u32) {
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
        let window = match self.mode {
            HoldMode::ReleaseEvents => HOLD_SAFETY_CAP,
            HoldMode::AutoRepeat => HOLD_TTL,
        };
        let mut result = actions;
        for (bit, seen) in &self.slots {
            if let Some(stamp) = seen
                && now.saturating_duration_since(*stamp) < window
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
        // Focus reporting lets a session clear held keys when the window loses
        // focus, so a lost key Release cannot leave a key stuck.
        let active = crossterm::execute!(
            io::stdout(),
            PushKeyboardEnhancementFlags(flags),
            EnableFocusChange
        )
        .is_ok();
        Self { active }
    }
}

impl Drop for KeyboardEnhancement {
    fn drop(&mut self) {
        if self.active {
            let _ = crossterm::execute!(
                io::stdout(),
                DisableFocusChange,
                PopKeyboardEnhancementFlags
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HOLD_SAFETY_CAP, HOLD_TTL, HeldKeys, HoldMode};
    use engine::input::ActionState;
    use std::time::{Duration, Instant};

    #[test]
    fn auto_repeat_mode_expires_a_key_after_the_hold_timeout() {
        let t0 = Instant::now();
        let mut held = HeldKeys::new(HoldMode::AutoRepeat);
        held.press(ActionState::THROTTLE, t0);
        assert!(
            held.apply(t0 + Duration::from_millis(249), ActionState::default())
                .throttle(),
            "the key stays active inside the 250 ms window"
        );
        assert!(
            !held.apply(t0 + HOLD_TTL, ActionState::default()).throttle(),
            "the key expires at the 250 ms timeout without a repeat"
        );

        // A repeat refreshes the timestamp.
        held.press(ActionState::THROTTLE, t0 + Duration::from_millis(200));
        assert!(
            held.apply(t0 + Duration::from_millis(400), ActionState::default())
                .throttle(),
            "a repeat event keeps the key held"
        );
        assert!(
            !held
                .apply(t0 + Duration::from_millis(450), ActionState::default())
                .throttle(),
            "the key expires 250 ms after the repeat"
        );

        // Release clears the key at once.
        held.press(ActionState::THROTTLE, t0);
        held.release(ActionState::THROTTLE);
        assert!(
            !held.apply(t0, ActionState::default()).throttle(),
            "release clears the key immediately"
        );
    }

    #[test]
    fn release_mode_keeps_a_key_held_until_release_without_repeats() {
        let t0 = Instant::now();
        let mut held = HeldKeys::new(HoldMode::ReleaseEvents);
        held.press(ActionState::THROTTLE, t0);
        // Another key auto-repeats for over a second; W is never repeated.
        for step in 1..=60u64 {
            held.press(
                ActionState::STEER_LEFT,
                t0 + Duration::from_millis(step * 20),
            );
            let actions = held.apply(
                t0 + Duration::from_millis(step * 20),
                ActionState::default(),
            );
            assert!(
                actions.throttle(),
                "throttle must stay active while steering repeats without a W release"
            );
            assert!(actions.steer_left(), "the repeating key stays active");
        }
        assert!(
            held.apply(t0 + Duration::from_secs(10), ActionState::default())
                .throttle(),
            "a held key does not expire after the auto-repeat timeout"
        );

        held.release(ActionState::THROTTLE);
        let after = held.apply(t0 + Duration::from_secs(10), ActionState::default());
        assert!(!after.throttle(), "release clears the key immediately");
        assert!(after.steer_left(), "the other key is unaffected");
    }

    #[test]
    fn release_mode_clears_a_key_at_the_safety_cap_and_on_clear() {
        let t0 = Instant::now();
        let mut held = HeldKeys::new(HoldMode::ReleaseEvents);
        held.press(ActionState::THROTTLE, t0);
        assert!(
            held.apply(
                t0 + HOLD_SAFETY_CAP - Duration::from_millis(1),
                ActionState::default()
            )
            .throttle(),
            "the key stays held just below the safety cap"
        );
        assert!(
            !held
                .apply(t0 + HOLD_SAFETY_CAP, ActionState::default())
                .throttle(),
            "a lost release cannot keep the key held past the safety cap"
        );
        // A repeat refreshes the safety cap.
        held.press(ActionState::THROTTLE, t0 + Duration::from_secs(30));
        assert!(
            held.apply(
                t0 + HOLD_SAFETY_CAP + Duration::from_secs(1),
                ActionState::default()
            )
            .throttle(),
            "a fresh event restarts the safety cap"
        );
        held.clear();
        assert!(
            !held
                .apply(t0 + Duration::from_secs(31), ActionState::default())
                .throttle(),
            "clear drops every held key"
        );
        assert_eq!(
            HoldMode::from_release_reporting(true),
            HoldMode::ReleaseEvents
        );
        assert_eq!(
            HoldMode::from_release_reporting(false),
            HoldMode::AutoRepeat
        );
    }
}
