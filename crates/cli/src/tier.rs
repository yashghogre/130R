//! Resolution tiers and the adaptive resolution controller for the 3D view.
//!
//! Pure logic: the 3D view loop feeds it the measured frame work time and
//! switches renderer size when the controller reports a new tier.

use engine::profile::ResolutionTier;

/// Frame budget at 60 fps, ms (1000 / 60 rounded up to one decimal).
pub const FRAME_BUDGET_MS: f64 = 16.7;
/// p95 below this counts as headroom for stepping up. Spike 1 suggested about
/// 12 ms; it leaves ~4.7 ms of slack under the budget for jitter.
pub const STEP_UP_MS: f64 = 12.0;
/// Rolling window of frame work samples, frames (about one second at 60 fps).
pub const WINDOW_FRAMES: usize = 60;
/// Consecutive low-p95 frames needed before stepping up (about 3 s at 60 fps).
/// Spike 1 recommended "several seconds"; three seconds is our choice.
pub const STEP_UP_HOLD_FRAMES: usize = 180;
/// Frames to wait after a tier change before another change (about 2 s).
pub const COOLDOWN_FRAMES: usize = 120;

/// Pixel size of a resolution tier.
pub fn dims(tier: ResolutionTier) -> (u32, u32) {
    match tier {
        ResolutionTier::R360 => (640, 360),
        ResolutionTier::R540 => (960, 540),
        ResolutionTier::R720 => (1280, 720),
    }
}

/// Watches frame work times and picks the resolution tier.
///
/// Steps down when the p95 over the last [`WINDOW_FRAMES`] frames exceeds the
/// 16.7 ms budget, and steps up only after the p95 stays under
/// [`STEP_UP_MS`] for [`STEP_UP_HOLD_FRAMES`] consecutive frames. A cooldown
/// after each change stops the tier from oscillating.
#[derive(Debug, Clone)]
pub struct AdaptiveResolution {
    tier: ResolutionTier,
    floor: ResolutionTier,
    ceiling: ResolutionTier,
    samples: [f64; WINDOW_FRAMES],
    next: usize,
    filled: usize,
    low_streak: usize,
    cooldown: usize,
}

impl AdaptiveResolution {
    /// Starts at `start`, clamped to the v1 ladder (640×360 floor, 1280×720 ceiling).
    pub fn new(start: ResolutionTier) -> Self {
        Self {
            tier: start,
            floor: ResolutionTier::R360,
            ceiling: ResolutionTier::R720,
            samples: [0.0; WINDOW_FRAMES],
            next: 0,
            filled: 0,
            low_streak: 0,
            cooldown: 0,
        }
    }

    pub fn tier(&self) -> ResolutionTier {
        self.tier
    }

    /// p95 of the current window, or `None` before the first sample.
    pub fn p95(&self) -> Option<f64> {
        if self.filled == 0 {
            return None;
        }
        let mut sorted = self.samples;
        sorted[..self.filled].sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let rank = ((self.filled as f64) * 0.95).ceil() as usize;
        Some(sorted[rank.clamp(1, self.filled) - 1])
    }

    /// Records one frame's work time in milliseconds. Returns the new tier
    /// when this sample caused a change.
    pub fn record(&mut self, work_ms: f64) -> Option<ResolutionTier> {
        let sample = if work_ms.is_finite() {
            work_ms.max(0.0)
        } else {
            0.0
        };
        self.samples[self.next] = sample;
        self.next = (self.next + 1) % WINDOW_FRAMES;
        self.filled = (self.filled + 1).min(WINDOW_FRAMES);
        if self.cooldown > 0 {
            self.cooldown -= 1;
        }
        if self.filled < WINDOW_FRAMES {
            return None;
        }
        let p95 = self.p95().unwrap_or(0.0);
        if p95 > FRAME_BUDGET_MS {
            self.low_streak = 0;
            if self.tier != self.floor && self.cooldown == 0 {
                return Some(self.change(self.step_down(self.tier)));
            }
        } else if p95 < STEP_UP_MS {
            self.low_streak += 1;
            if self.low_streak >= STEP_UP_HOLD_FRAMES
                && self.tier != self.ceiling
                && self.cooldown == 0
            {
                return Some(self.change(self.step_up(self.tier)));
            }
        } else {
            self.low_streak = 0;
        }
        None
    }

    fn change(&mut self, tier: ResolutionTier) -> ResolutionTier {
        self.tier = tier;
        self.filled = 0;
        self.next = 0;
        self.low_streak = 0;
        self.cooldown = COOLDOWN_FRAMES;
        tier
    }

    fn step_down(&self, tier: ResolutionTier) -> ResolutionTier {
        match tier {
            ResolutionTier::R720 => ResolutionTier::R540,
            ResolutionTier::R540 => ResolutionTier::R360,
            ResolutionTier::R360 => ResolutionTier::R360,
        }
    }

    fn step_up(&self, tier: ResolutionTier) -> ResolutionTier {
        match tier {
            ResolutionTier::R360 => ResolutionTier::R540,
            ResolutionTier::R540 => ResolutionTier::R720,
            ResolutionTier::R720 => ResolutionTier::R720,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AdaptiveResolution, STEP_UP_HOLD_FRAMES, WINDOW_FRAMES, dims};
    use engine::profile::ResolutionTier;

    fn feed(
        controller: &mut AdaptiveResolution,
        work_ms: f64,
        frames: usize,
    ) -> Vec<ResolutionTier> {
        let mut changes = Vec::new();
        for _ in 0..frames {
            if let Some(tier) = controller.record(work_ms) {
                changes.push(tier);
            }
        }
        changes
    }

    #[test]
    fn tiers_have_the_agreed_pixel_sizes() {
        assert_eq!(dims(ResolutionTier::R360), (640, 360));
        assert_eq!(dims(ResolutionTier::R540), (960, 540));
        assert_eq!(dims(ResolutionTier::R720), (1280, 720));
    }

    #[test]
    fn p95_over_budget_steps_down_only_after_a_full_window() {
        let mut controller = AdaptiveResolution::new(ResolutionTier::R540);
        assert!(
            feed(&mut controller, 20.0, WINDOW_FRAMES - 1).is_empty(),
            "one late frame must not trigger a step down before the window fills"
        );
        assert_eq!(controller.record(20.0), Some(ResolutionTier::R360));
        assert_eq!(controller.tier(), ResolutionTier::R360);
    }

    #[test]
    fn floor_tier_never_steps_down() {
        let mut controller = AdaptiveResolution::new(ResolutionTier::R360);
        assert!(feed(&mut controller, 40.0, WINDOW_FRAMES * 3).is_empty());
        assert_eq!(controller.tier(), ResolutionTier::R360);
    }

    #[test]
    fn headroom_steps_up_only_after_sustained_low_p95() {
        let mut controller = AdaptiveResolution::new(ResolutionTier::R540);
        // Warm the window below the budget but above the headroom threshold.
        let warm = feed(&mut controller, 9.0, WINDOW_FRAMES);
        assert!(
            warm.is_empty(),
            "a full window of low samples is not yet sustained"
        );
        let mut changes = Vec::new();
        for _ in 0..(STEP_UP_HOLD_FRAMES + 5) {
            if let Some(tier) = controller.record(9.0) {
                changes.push(tier);
            }
        }
        assert_eq!(changes, vec![ResolutionTier::R720]);
        assert_eq!(controller.tier(), ResolutionTier::R720);
    }

    #[test]
    fn middle_band_holds_and_resets_the_low_streak() {
        let mut controller = AdaptiveResolution::new(ResolutionTier::R540);
        feed(
            &mut controller,
            9.0,
            WINDOW_FRAMES + STEP_UP_HOLD_FRAMES - 10,
        );
        // Enough hold-band samples (12..=16.7 ms) to move the window's p95
        // there reset the low streak.
        feed(&mut controller, 14.0, 4);
        // The hold samples stay in the window for 60 more frames, so the low
        // streak only restarts once they drain: 200 low frames is not enough.
        let changes = feed(&mut controller, 9.0, 200);
        assert!(
            changes.is_empty(),
            "the low streak must restart after hold-band samples"
        );
        let changes = feed(&mut controller, 9.0, 60);
        assert_eq!(changes, vec![ResolutionTier::R720]);
    }

    #[test]
    fn ceiling_tier_never_steps_up() {
        let mut controller = AdaptiveResolution::new(ResolutionTier::R720);
        assert!(
            feed(
                &mut controller,
                4.0,
                WINDOW_FRAMES + STEP_UP_HOLD_FRAMES + 50
            )
            .is_empty()
        );
        assert_eq!(controller.tier(), ResolutionTier::R720);
    }

    #[test]
    fn stepping_back_up_needs_a_sustained_low_window_not_a_single_good_frame() {
        let mut controller = AdaptiveResolution::new(ResolutionTier::R720);
        assert_eq!(
            feed(&mut controller, 25.0, WINDOW_FRAMES).last(),
            Some(&ResolutionTier::R540)
        );
        // Right after stepping down the fresh window needs 60 frames before it
        // is trusted, and the low streak then needs 180 consecutive frames.
        assert!(feed(&mut controller, 3.0, 200).is_empty());
        let changes = feed(&mut controller, 3.0, 60);
        assert_eq!(changes, vec![ResolutionTier::R720], "then climbs back up");
    }
}
