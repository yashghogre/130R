//! Own-car prediction, reconciliation and visual correction smoothing.
//!
//! The client keeps a local production [`Session`] built on its shipped track
//! pack. Every host [`HumanCarState`] checkpoint restores that session and the
//! client replays its own sampled inputs from the checkpoint tick through the
//! predicted present (`estimated host tick + input lead`), so a held key moves
//! the predicted car on the next local tick independent of RTT while the host
//! stays the single referee. Disagreement (contact, wall, penalty or a lost
//! input frame) is resolved by rebasing on the next host checkpoint; the
//! resulting pose correction is blended over a few frames or snapped when it
//! is large. Host snapshots remain authoritative for positions, gaps, timing,
//! flags, penalties and all remote cars.

use std::collections::{BTreeMap, VecDeque};

use engine::car::{Compound, WeatherPreset};
use engine::input::{ActionState, Preset, SteeringCalibration};
use engine::log::TrackId;
use engine::race::HumanCarState;
use engine::session::{Pose, Session, SessionConfig, SessionSnapshot, interpolate_pose};
use engine::sim::DEFAULT_SUBSTEPS;
use engine::track::TrackGeometry;

use crate::codec::hold_repeat;

/// Input ticks kept for checkpoint replay, ticks (1.024 s at 500 Hz).
pub const PREDICTION_INPUT_HISTORY_TICKS: u64 = 512;
/// Exponential blend time constant for visual pose corrections, s (about 3-5
/// rendered frames at 60 Hz).
pub const PREDICTION_POSE_BLEND_TAU_S: f64 = 0.05;
/// Correction distance above which the visual pose snaps instead of blending, m.
pub const PREDICTION_SNAP_DISTANCE_M: f64 = 4.0;
/// Correction heading above which the visual pose snaps instead of blending, rad.
pub const PREDICTION_SNAP_YAW_RAD: f64 = 0.5;
/// The predicted render runs this many ticks behind `estimated host tick +
/// input lead`, so the next tick's state is always known for interpolation.
const PREDICTION_RENDER_MARGIN_TICKS: u64 = 1;
/// Predicted per-tick snapshots kept for interpolation and pose lookup.
const PREDICTION_SNAPSHOT_HISTORY: usize = 128;
/// Current visual offset (and residual correction) of the predicted pose.
const OFFSET_EPSILON: f64 = 1e-4;

/// Measured prediction counters for tests and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PredictionStats {
    /// True while a host checkpoint has been restored and prediction drives
    /// the own car.
    pub active: bool,
    /// Host checkpoints restored and replayed.
    pub rebases: u64,
    /// Pose corrections small enough to blend visually.
    pub smoothed_corrections: u64,
    /// Pose corrections large enough to snap immediately.
    pub snapped_corrections: u64,
    /// Size in metres of the most recent pose correction.
    pub last_correction_m: f64,
    /// Largest pose correction applied, m.
    pub max_correction_m: f64,
    /// Magnitude of the visual pose offset still blending out, m.
    pub residual_offset_m: f64,
    /// Engine tick of the most recent restored host checkpoint.
    pub base_tick: u64,
    /// Engine tick the predicted session has been simulated to.
    pub predicted_tick: u64,
    /// Total `Session::tick` calls run for prediction (rebases + advance).
    pub simulated_ticks: u64,
}

pub(crate) struct Prediction {
    track: Option<TrackGeometry>,
    circuit: Option<TrackId>,
    session_config: Option<SessionConfig>,
    started: bool,
    session: Option<Session>,
    base_tick: u64,
    pred_tick: u64,
    has_base: bool,
    /// Unacked and recently acked own inputs by engine race tick.
    inputs: BTreeMap<u64, ActionState>,
    newest_input_tick: u64,
    /// Latest host checkpoint not yet restored (keeps the highest tick only).
    pending_checkpoint: Option<(u64, HumanCarState)>,
    latest_checkpoint_seen: u64,
    /// Predicted snapshots by engine race tick, increasing, bounded.
    snapshots: VecDeque<(u64, SessionSnapshot)>,
    offset_x: f64,
    offset_z: f64,
    offset_yaw: f64,
    rendered: Option<SessionSnapshot>,
    last_render_tick: f64,
    last_update_us: Option<u64>,
    stats: PredictionStats,
}

impl Prediction {
    pub(crate) fn new() -> Self {
        Self {
            track: None,
            circuit: None,
            session_config: None,
            started: false,
            session: None,
            base_tick: 0,
            pred_tick: 0,
            has_base: false,
            inputs: BTreeMap::new(),
            newest_input_tick: 0,
            pending_checkpoint: None,
            latest_checkpoint_seen: 0,
            snapshots: VecDeque::with_capacity(PREDICTION_SNAPSHOT_HISTORY + 1),
            offset_x: 0.0,
            offset_z: 0.0,
            offset_yaw: 0.0,
            rendered: None,
            last_render_tick: 0.0,
            last_update_us: None,
            stats: PredictionStats::default(),
        }
    }

    /// Supplies the local track pack geometry used to build the predicted
    /// session. Safe to call before or after the race starts.
    pub(crate) fn set_track(&mut self, track: TrackGeometry) {
        self.track = Some(track);
        self.ensure_session();
    }

    fn ensure_session(&mut self) {
        if self.session.is_some() {
            return;
        }
        let (Some(track), Some(config), Some(circuit)) =
            (self.track.as_ref(), self.session_config, self.circuit)
        else {
            return;
        };
        // Never predict on a track pack that is not the lobby's circuit.
        if !track.pack().circuit.eq_ignore_ascii_case(circuit.label()) {
            return;
        }
        self.session = Some(Session::new(track.clone(), config));
    }

    /// True when prediction was enabled with a local track pack on this
    /// client (it stays `false` for clients that never call
    /// `enable_prediction`, and after leave/host-lost cleanup).
    pub(crate) fn enabled(&self) -> bool {
        self.track.is_some()
    }

    /// Prepares prediction for a race with the viewer's seat configuration.
    pub(crate) fn start(
        &mut self,
        seed: u64,
        weather: WeatherPreset,
        circuit: TrackId,
        preset: Preset,
        calibration: SteeringCalibration,
        compound: Compound,
    ) {
        self.reset_runtime();
        self.started = true;
        self.circuit = Some(circuit);
        let config_compound = weather.starting_compound(compound);
        self.session_config = Some(SessionConfig {
            preset,
            calibration,
            substeps: DEFAULT_SUBSTEPS,
            seed,
            weather,
            compound: config_compound,
        });
        self.session = None;
        self.ensure_session();
    }

    fn reset_runtime(&mut self) {
        self.base_tick = 0;
        self.pred_tick = 0;
        self.has_base = false;
        self.inputs.clear();
        self.newest_input_tick = 0;
        self.pending_checkpoint = None;
        self.latest_checkpoint_seen = 0;
        self.snapshots.clear();
        self.offset_x = 0.0;
        self.offset_z = 0.0;
        self.offset_yaw = 0.0;
        self.rendered = None;
        self.last_render_tick = 0.0;
        self.last_update_us = None;
        self.stats = PredictionStats::default();
    }

    /// Drops prediction state when the client leaves, loses the host or the
    /// race finishes; no simulation state stays resident after the race.
    pub(crate) fn clear(&mut self) {
        self.session = None;
        self.session_config = None;
        self.track = None;
        self.circuit = None;
        self.started = false;
        self.reset_runtime();
    }

    /// True when a host checkpoint has been restored and prediction is driving
    /// the own car.
    pub(crate) fn is_active(&self) -> bool {
        self.has_base && self.rendered.is_some()
    }

    pub(crate) fn stats(&self) -> PredictionStats {
        self.stats
    }

    /// Predicted session snapshot recorded at engine race `tick`, when still
    /// in the bounded recent-tick window; useful for diagnostics and tests.
    pub(crate) fn snapshot_at_tick(&self, tick: u64) -> Option<SessionSnapshot> {
        self.snapshot_at(tick).copied()
    }

    /// Records the sampled actions of one input block (`first_tick` and the
    /// held-only repeats the host will receive for the rest of the block).
    pub(crate) fn record_block(&mut self, first_tick: u64, period: u64, action: ActionState) {
        if !self.started {
            return;
        }
        for offset in 0..period {
            let tick = first_tick + offset;
            let tick_action = if offset == 0 {
                action
            } else {
                hold_repeat(action)
            };
            self.inputs.insert(tick, tick_action);
            if tick > self.newest_input_tick {
                self.newest_input_tick = tick;
            }
        }
        let oldest = self
            .newest_input_tick
            .saturating_sub(PREDICTION_INPUT_HISTORY_TICKS)
            + 1;
        self.inputs.retain(|&tick, _| tick >= oldest);
    }

    /// Accepts a host checkpoint. Duplicate, late and out-of-order checkpoints
    /// are ignored; only a strictly newer tick replaces the pending one.
    pub(crate) fn on_checkpoint(&mut self, tick: u64, state: HumanCarState) {
        if !self.started || tick <= self.latest_checkpoint_seen {
            return;
        }
        self.latest_checkpoint_seen = tick;
        self.pending_checkpoint = Some((tick, state));
    }

    /// Advances the predicted session to the current estimated host tick plus
    /// input lead, rebasing on a pending host checkpoint when one arrived.
    ///
    /// `engine_tick` is the estimated host engine tick (race ticks since
    /// `Start.start_tick`, fractional); `lead_ticks` is the client input lead;
    /// `racing_from_tick` is the first snapshot tick whose host phase was
    /// Racing; `host_visible_pose` is the pose the renderer showed before
    /// prediction became active (used to blend the first transition).
    #[allow(
        clippy::too_many_arguments,
        reason = "the update needs the host clock estimate, input lead, racing phase boundary, fallback host pose and local time"
    )]
    pub(crate) fn update(
        &mut self,
        engine_tick: f64,
        lead_ticks: u64,
        racing_from_tick: Option<u64>,
        host_visible_pose: Option<Pose>,
        now_us: u64,
    ) -> Option<SessionSnapshot> {
        let dt_us = self
            .last_update_us
            .map_or(0, |last| now_us.saturating_sub(last));
        self.last_update_us = Some(now_us);
        if !self.started || self.session.is_none() {
            self.rendered = None;
            return None;
        }
        let Some(racing_from_tick) = racing_from_tick else {
            self.rendered = None;
            return None;
        };

        // Blend the visual correction out exponentially over time.
        if dt_us > 0 && (self.offset_x != 0.0 || self.offset_z != 0.0 || self.offset_yaw != 0.0) {
            let factor = (-(dt_us as f64) / (PREDICTION_POSE_BLEND_TAU_S * 1_000_000.0)).exp();
            self.offset_x *= factor;
            self.offset_z *= factor;
            self.offset_yaw *= factor;
            if self.offset_yaw.abs() < OFFSET_EPSILON * 1e-2 {
                self.offset_yaw = 0.0;
            }
            if self.offset_x.hypot(self.offset_z) < 1e-5 {
                self.offset_x = 0.0;
                self.offset_z = 0.0;
            }
        }

        let raw_present = engine_tick + lead_ticks as f64;
        let mut render_tick = (raw_present - PREDICTION_RENDER_MARGIN_TICKS as f64).max(0.0);
        if render_tick < self.last_render_tick {
            render_tick = self.last_render_tick;
        }

        // Bring the old prediction up to the render tick so the pose the
        // viewer last saw is known when a new checkpoint rebases us.
        let old_visible_pose = if self.has_base {
            self.advance_to_ceil(render_tick);
            self.pose_at(render_tick).map(|pose| Pose {
                x: pose.x + self.offset_x,
                z: pose.z + self.offset_z,
                yaw: normalize_yaw(pose.yaw + self.offset_yaw),
            })
        } else {
            host_visible_pose
        };

        if let Some((checkpoint_tick, checkpoint)) = self.pending_checkpoint.take() {
            // A checkpoint older than our retained input history cannot be
            // replayed up to the present; keep predicting from the current
            // state and wait for a newer host checkpoint instead of freezing.
            let oldest_input = self.inputs.keys().next().copied().unwrap_or(u64::MAX);
            let can_rebase = checkpoint_tick >= self.pred_tick
                || checkpoint_tick.saturating_add(1) >= oldest_input;
            if checkpoint_tick >= racing_from_tick && can_rebase {
                let Some(session) = self.session.as_mut() else {
                    self.rendered = None;
                    return None;
                };
                if session.restore_checkpoint(&checkpoint.session) {
                    self.base_tick = checkpoint_tick;
                    self.pred_tick = checkpoint_tick;
                    self.has_base = true;
                    self.snapshots.clear();
                    self.snapshots
                        .push_back((checkpoint_tick, session.snapshot()));
                    self.stats.rebases = self.stats.rebases.saturating_add(1);
                    if checkpoint_tick as f64 > render_tick {
                        render_tick = checkpoint_tick as f64;
                    }
                    self.advance_to_ceil(render_tick);
                    if let Some(new_pose) = self.pose_at(render_tick)
                        && let Some(old) = old_visible_pose
                    {
                        let delta_yaw = normalize_yaw(old.yaw - new_pose.yaw);
                        let delta_x = old.x - new_pose.x;
                        let delta_z = old.z - new_pose.z;
                        let distance = delta_x.hypot(delta_z);
                        if distance > PREDICTION_SNAP_DISTANCE_M
                            || delta_yaw.abs() > PREDICTION_SNAP_YAW_RAD
                        {
                            self.offset_x = 0.0;
                            self.offset_z = 0.0;
                            self.offset_yaw = 0.0;
                            self.stats.snapped_corrections =
                                self.stats.snapped_corrections.saturating_add(1);
                        } else {
                            self.offset_x = delta_x;
                            self.offset_z = delta_z;
                            self.offset_yaw = delta_yaw;
                            if distance > 1e-4 || delta_yaw.abs() > 1e-4 {
                                self.stats.smoothed_corrections =
                                    self.stats.smoothed_corrections.saturating_add(1);
                            }
                        }
                        if distance > 1e-4 || delta_yaw.abs() > 1e-4 {
                            self.stats.last_correction_m = distance;
                            self.stats.max_correction_m = self.stats.max_correction_m.max(distance);
                        }
                    }
                }
            }
        } else if self.has_base {
            self.advance_to_ceil(render_tick);
        }

        self.last_render_tick = render_tick;
        if !self.has_base {
            self.rendered = None;
            self.stats.active = false;
            return None;
        }
        let rendered = self.build_rendered(render_tick)?;
        self.rendered = Some(rendered);
        self.stats.active = true;
        self.stats.base_tick = self.base_tick;
        self.stats.predicted_tick = self.pred_tick;
        self.stats.residual_offset_m = self.offset_x.hypot(self.offset_z);
        Some(rendered)
    }

    /// Steps the predicted session with recorded inputs until its state is at
    /// or past the tick needed for interpolation at `render_tick`.
    fn advance_to_ceil(&mut self, render_tick: f64) {
        let floor = render_tick.floor().max(0.0) as u64;
        let goal = if render_tick > floor as f64 {
            floor + 1
        } else {
            floor
        };
        let Some(session) = self.session.as_mut() else {
            return;
        };
        while self.pred_tick < goal {
            let Some(next_tick) = self.pred_tick.checked_add(1) else {
                break;
            };
            let Some(&action) = self.inputs.get(&next_tick) else {
                break;
            };
            session.tick(action);
            self.pred_tick = next_tick;
            self.stats.simulated_ticks = self.stats.simulated_ticks.saturating_add(1);
            self.snapshots.push_back((next_tick, session.snapshot()));
            while self.snapshots.len() > PREDICTION_SNAPSHOT_HISTORY {
                self.snapshots.pop_front();
            }
        }
    }

    fn snapshot_at(&self, tick: u64) -> Option<&SessionSnapshot> {
        self.snapshots
            .iter()
            .rev()
            .find(|(snapshot_tick, _)| *snapshot_tick == tick)
            .map(|(_, snapshot)| snapshot)
    }

    /// Poses at `tick` (fractional) interpolated between adjacent predicted
    /// ticks; falls back to the nearest available predicted state.
    fn pose_at(&self, tick: f64) -> Option<Pose> {
        if tick < 0.0 {
            return None;
        }
        let floor = tick.floor() as u64;
        let frac = tick - floor as f64;
        let floor_snapshot = self.snapshot_at(floor).or_else(|| {
            self.snapshots
                .iter()
                .min_by_key(|(snapshot_tick, _)| snapshot_tick.abs_diff(floor))
                .map(|(_, snapshot)| snapshot)
        })?;
        let pose_from = |snapshot: &SessionSnapshot| Pose {
            x: snapshot.x,
            z: snapshot.z,
            yaw: snapshot.yaw,
        };
        if frac <= 0.0 {
            return Some(pose_from(floor_snapshot));
        }
        let Some(ceil_snapshot) = self.snapshot_at(floor + 1) else {
            return Some(Pose {
                x: floor_snapshot.x,
                z: floor_snapshot.z,
                yaw: floor_snapshot.yaw,
            });
        };
        let interpolated = interpolate_pose(floor_snapshot, ceil_snapshot, frac);
        Some(Pose {
            x: interpolated.x,
            z: interpolated.z,
            yaw: interpolated.yaw,
        })
    }

    fn build_rendered(&self, tick: f64) -> Option<SessionSnapshot> {
        let floor = tick.floor() as u64;
        let frac = tick - floor as f64;
        let floor_snapshot = self.snapshot_at(floor).or_else(|| {
            self.snapshots
                .iter()
                .min_by_key(|(snapshot_tick, _)| snapshot_tick.abs_diff(floor))
                .map(|(_, snapshot)| snapshot)
        })?;
        let mut snapshot = *floor_snapshot;
        let pose = if frac > 0.0
            && let Some(ceil_snapshot) = self.snapshot_at(floor + 1)
        {
            interpolate_pose(floor_snapshot, ceil_snapshot, frac)
        } else {
            Pose {
                x: snapshot.x,
                z: snapshot.z,
                yaw: snapshot.yaw,
            }
        };
        snapshot.x = pose.x + self.offset_x;
        snapshot.z = pose.z + self.offset_z;
        snapshot.yaw = normalize_yaw(pose.yaw + self.offset_yaw);
        Some(snapshot)
    }
}

/// Normalises an angle in radians to `(-PI, PI]`.
pub(crate) fn normalize_yaw(angle: f64) -> f64 {
    use std::f64::consts::PI;
    let mut yaw = angle;
    while yaw > PI {
        yaw -= 2.0 * PI;
    }
    while yaw <= -PI {
        yaw += 2.0 * PI;
    }
    yaw
}
