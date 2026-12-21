//! Bounded snapshot buffer and render-clock interpolation.
//!
//! Both the host (for its local view) and clients keep the most recent
//! snapshots in a small ring ordered by monotonic sequence number. The UI asks
//! for `(prev, current, alpha)` on its render clock and interpolates with the
//! same `interpolate_pose` helper as Quick Race.

use std::collections::VecDeque;

use engine::race::RaceSnapshot;

/// Most snapshots kept for interpolation (0.8 s at 20 Hz).
pub const SNAPSHOT_BUFFER_CAPACITY: usize = 16;

struct StoredSnapshot {
    seq: u32,
    tick: u64,
    received_us: u64,
    snapshot: RaceSnapshot,
}

/// Two snapshots and the blend factor for one rendered frame.
pub struct SnapshotFrame<'a> {
    /// Earlier snapshot (or the same as `current` when only one exists).
    pub prev: &'a RaceSnapshot,
    /// Later snapshot being interpolated towards.
    pub current: &'a RaceSnapshot,
    /// Blend factor in `[0, 1]` from `prev` to `current`.
    pub alpha: f64,
}

pub(crate) struct SnapshotBuffer {
    entries: VecDeque<StoredSnapshot>,
}

impl SnapshotBuffer {
    pub(crate) fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(SNAPSHOT_BUFFER_CAPACITY),
        }
    }

    pub(crate) fn latest(&self) -> Option<&RaceSnapshot> {
        self.entries.back().map(|entry| &entry.snapshot)
    }

    pub(crate) fn latest_tick(&self) -> Option<u64> {
        self.entries.back().map(|entry| entry.tick)
    }

    pub(crate) fn latest_received_us(&self) -> Option<u64> {
        self.entries.back().map(|entry| entry.received_us)
    }

    /// Inserts a snapshot if it is newer than the latest one (latest-wins by
    /// sequence number and tick). Returns `false` for duplicates, stale or
    /// out-of-order arrivals.
    pub(crate) fn insert(
        &mut self,
        seq: u32,
        tick: u64,
        received_us: u64,
        snapshot: RaceSnapshot,
    ) -> bool {
        if let Some(last) = self.entries.back_mut() {
            if seq <= last.seq || tick < last.tick {
                return false;
            }
            if tick == last.tick {
                *last = StoredSnapshot {
                    seq,
                    tick,
                    received_us,
                    snapshot,
                };
                return true;
            }
        }
        self.entries.push_back(StoredSnapshot {
            seq,
            tick,
            received_us,
            snapshot,
        });
        while self.entries.len() > SNAPSHOT_BUFFER_CAPACITY {
            self.entries.pop_front();
        }
        true
    }

    /// Returns the bracketing snapshots and blend factor for `render_tick`
    /// (a fractional race tick on the render clock).
    pub(crate) fn frame_at(&self, render_tick: f64) -> Option<SnapshotFrame<'_>> {
        let count = self.entries.len();
        let first = self.entries.front()?;
        let last = self.entries.back()?;
        if count == 1 {
            return Some(SnapshotFrame {
                prev: &first.snapshot,
                current: &first.snapshot,
                alpha: 0.0,
            });
        }
        if render_tick <= first.tick as f64 {
            let second = self.entries.get(1).unwrap_or(first);
            return Some(SnapshotFrame {
                prev: &first.snapshot,
                current: &second.snapshot,
                alpha: 0.0,
            });
        }
        if render_tick >= last.tick as f64 {
            let prev = self.entries.get(count - 2).unwrap_or(last);
            return Some(SnapshotFrame {
                prev: &prev.snapshot,
                current: &last.snapshot,
                alpha: 1.0,
            });
        }
        for index in 0..count - 1 {
            let (Some(prev), Some(current)) =
                (self.entries.get(index), self.entries.get(index + 1))
            else {
                break;
            };
            let start = prev.tick as f64;
            let end = current.tick as f64;
            if render_tick >= start && render_tick <= end {
                let span = end - start;
                let alpha = if span <= 0.0 {
                    1.0
                } else {
                    ((render_tick - start) / span).clamp(0.0, 1.0)
                };
                return Some(SnapshotFrame {
                    prev: &prev.snapshot,
                    current: &current.snapshot,
                    alpha,
                });
            }
        }
        Some(SnapshotFrame {
            prev: &last.snapshot,
            current: &last.snapshot,
            alpha: 1.0,
        })
    }
}
