//! AI drivers: racing-line and speed-profile followers, difficulty presets,
//! seeded per-driver pace and mistakes, and side-by-side avoidance.
//!
//! Every AI car is a Spec car driven through the same [`Car`] physics step as
//! the player, so Compound grip, Tyre wear, the Weather preset, Active Aero
//! downforce and drag all apply unchanged. The controller only chooses pedals,
//! steering angle, gear shifts and the Active Aero mode; it never changes the
//! car's grip or power.

use crate::car::{
    AeroMode, Assists, Car, CarControls, Compound, GEAR_RATIOS, HIGH_WEAR_THRESHOLD, REV_LIMIT_RPM,
    SPEC_WHEELBASE_M, WHEEL_RL, WHEEL_RR, WeatherPreset,
};
use serde::{Deserialize, Serialize};

use crate::input::{InputParams, Preset, SteeringCalibration, steering_lock_angle};
use crate::sim::Fnv;
use crate::track::{Corner, TrackGeometry};

/// Number of AI cars on a Quick Race grid: the player's teammate plus both
/// cars of the nine other teams.
pub const AI_CAR_COUNT: usize = crate::roster::AI_FIELD_COUNT;
/// Total cars on the Quick Race grid: the player plus 19 AI cars.
pub const RACE_CAR_COUNT: usize = 1 + AI_CAR_COUNT;

/// Small seeded pseudo-random generator (SplitMix64) for race draws. The
/// simulation never uses OS randomness or hash order (ADR 0002).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RaceRng {
    state: u64,
}

impl RaceRng {
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9e37_79b9_7f4a_7c15),
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform draw in `[0, 1)`.
    pub fn unit(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) / ((1u64 << 53) as f64)
    }

    /// Uniform draw in `[low, high)`.
    pub fn range(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.unit()
    }

    /// Uniform integer draw in `0..bound` (bound must be non-zero).
    pub fn below(&mut self, bound: u64) -> u64 {
        self.next_u64() % bound.max(1)
    }

    /// Feeds the generator's full state into the shared FNV hasher.
    pub(crate) fn write_hash(&self, fnv: &mut Fnv) {
        fnv.write_u64(self.state);
    }
}

/// Seeded generator for AI driver `index` (0..=18, in roster order) of a
/// session with `seed`. A Grand Prix uses it for the driver's Qualifying time
/// and for its race AI driver in the same draw order, so the seeded pace
/// offset is the same in both sessions.
pub fn ai_driver_rng(seed: u64, index: usize) -> RaceRng {
    RaceRng::new(
        seed.wrapping_add(0x4149_0000_0000_0000)
            .wrapping_add((index as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)),
    )
}

/// AI difficulty presets: each scales base pace (share of the track speed
/// profile), lap-to-lap consistency (form spread), small-mistake chance and
/// launch reaction delay. Tuned game balance; measured in `docs/race.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiDifficulty {
    Rookie,
    #[default]
    Pro,
    Expert,
    Legend,
}

impl AiDifficulty {
    pub const ALL: [AiDifficulty; 4] = [
        AiDifficulty::Rookie,
        AiDifficulty::Pro,
        AiDifficulty::Expert,
        AiDifficulty::Legend,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AiDifficulty::Rookie => "Rookie",
            AiDifficulty::Pro => "Pro",
            AiDifficulty::Expert => "Expert",
            AiDifficulty::Legend => "Legend",
        }
    }

    /// Base pace as a fraction of the track pack's racing-line speed profile
    /// (before the grip factor from Compound, Tyre wear, weather and Active
    /// Aero). Tuned game balance so the four presets order by lap time with
    /// clean laps across all five circuits.
    pub fn base_pace(self) -> f64 {
        match self {
            AiDifficulty::Rookie => 0.655,
            AiDifficulty::Pro => 0.710,
            AiDifficulty::Expert => 0.745,
            AiDifficulty::Legend => 0.770,
        }
    }

    /// Largest per-lap pace variation (form spread) from the seeded draw,
    /// fraction of pace. Rookie is least consistent, Legend most.
    pub fn lap_form_spread(self) -> f64 {
        match self {
            AiDifficulty::Rookie => 0.025,
            AiDifficulty::Pro => 0.012,
            AiDifficulty::Expert => 0.006,
            AiDifficulty::Legend => 0.0015,
        }
    }

    /// Chance per car per lap of a small seeded mistake (running wide or
    /// locking up).
    pub fn mistake_chance(self) -> f64 {
        match self {
            AiDifficulty::Rookie => 0.32,
            AiDifficulty::Pro => 0.18,
            AiDifficulty::Expert => 0.08,
            AiDifficulty::Legend => 0.01,
        }
    }

    /// Base reaction delay after lights out before the clutch releases, s.
    pub fn reaction_delay_s(self) -> f64 {
        match self {
            AiDifficulty::Rookie => 0.36,
            AiDifficulty::Pro => 0.24,
            AiDifficulty::Expert => 0.17,
            AiDifficulty::Legend => 0.11,
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            AiDifficulty::Rookie => 0,
            AiDifficulty::Pro => 1,
            AiDifficulty::Expert => 2,
            AiDifficulty::Legend => 3,
        }
    }

    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(AiDifficulty::Rookie),
            1 => Some(AiDifficulty::Pro),
            2 => Some(AiDifficulty::Expert),
            3 => Some(AiDifficulty::Legend),
            _ => None,
        }
    }
}

/// Share of the track pack's racing-line lateral offset the AI follows
/// (tuned slightly inside the full line so a clean lap never clips the edge).
pub const AI_LINE_USAGE: f64 = 0.85;
/// Lateral clearance kept from the tarmac edge when avoiding or passing, m.
pub const AI_EDGE_MARGIN_M: f64 = 0.6;
/// Minimum centre-to-barrier clearance an AI target line keeps: the 1.0 m car
/// half-width plus 1.0 m of room, so a tight circuit such as Monaco never
/// puts the target line right against a wall.
pub const AI_BARRIER_CLEARANCE_M: f64 = 2.0;
/// Centre-to-centre lateral gap an AI keeps when alongside another car, m.
/// Tuned to 3.0 m for the 20-car pack (a Spec car is 2.0 m wide and its three
/// contact circles reach 5.6 m along a yawed heading, so 2.2 m rubbed).
pub const CAR_KEEP_WIDTH_M: f64 = 3.0;
/// Longitudinal station difference within which two cars count as alongside, m.
pub const ALONGSIDE_LENGTH_M: f64 = 5.6;
/// Centre-to-centre nose-to-tail gap an AI keeps behind a slower car in its
/// path, m (a Spec car spans 5.6 m over its contact circles); tuned from 8.0 m
/// to 8.6 m for the 20-car pack so nose-to-tail cornering stays clear.
pub const FOLLOW_GAP_M: f64 = 8.6;
/// Deceleration an AI plans when following a slower car ahead, m/s^2.
pub const AI_FOLLOW_DECEL_MS2: f64 = 16.0;
/// How far ahead an AI follows a slower car in its lane, m.
pub const AI_FOLLOW_RANGE_M: f64 = 40.0;
/// How far ahead an AI looks for a slower car to overtake on a straight, m.
pub const OVERTAKE_SIGHT_M: f64 = 45.0;
/// Extra straight distance added to the pass estimate before starting an
/// overtake, m (covers pulling out and settling back on the line).
const OVERTAKE_SETTLE_M: f64 = 25.0;
/// A started pass that is not yet alongside is abandoned this far before the
/// next corner entry, so the car tucks back in behind instead of arriving
/// side by side at a chicane.
const OVERTAKE_ABORT_M: f64 = 150.0;
/// Extra gap over `CAR_KEEP_WIDTH_M` used when pulling out to overtake, m.
pub const OVERTAKE_MARGIN_M: f64 = 0.2;
/// Max rate the avoidance lateral offset moves, m/s (tuned so an overtaking
/// AI can cross the width of a lane within its overtake sight distance).
pub const AI_LATERAL_RATE_MS: f64 = 8.0;
/// Pure-pursuit lookahead time, s, clamped to min/max metres.
pub const AI_LOOKAHEAD_S: f64 = 0.45;
pub const AI_LOOKAHEAD_MIN_M: f64 = 7.0;
pub const AI_LOOKAHEAD_MAX_M: f64 = 24.0;
/// Extra lookahead on the speed profile for braking reaction, s.
pub const AI_BRAKE_LOOKAHEAD_S: f64 = 0.05;
/// Speed band around the target speed where the AI coasts, m/s.
pub const AI_SPEED_MARGIN_MS: f64 = 0.25;
/// AI automatic gearbox thresholds, rpm (same thresholds as the Beginner
/// automatic gearbox in `input.rs`).
pub const AI_SHIFT_UP_RPM: f64 = 12_500.0;
pub const AI_SHIFT_DOWN_RPM: f64 = 7_000.0;
/// Highest engine speed allowed after an AI downshift, rpm.
pub const AI_DOWNSHIFT_MAX_RPM: f64 = 11_500.0;
/// AI throttle below which Straight Mode closes, fraction.
const AI_STRAIGHT_THROTTLE: f64 = 0.85;

/// Running-wide mistake: pace scale and extra outside lateral offset, m.
pub const MISTAKE_RUN_WIDE_DURATION_S: f64 = 3.0;
pub const MISTAKE_RUN_WIDE_PACE: f64 = 0.93;
pub const MISTAKE_RUN_WIDE_OFFSET_M: f64 = 0.45;
/// Lock-up mistake: full-brake pulse with the front wheels locking, s, and
/// the pace scale for the rest of the mistake, s.
pub const MISTAKE_LOCKUP_BRAKE_S: f64 = 0.30;
pub const MISTAKE_LOCKUP_DURATION_S: f64 = 2.5;
pub const MISTAKE_LOCKUP_PACE: f64 = 0.96;
/// How far before a corner's entry station a planned mistake triggers, m.
const MISTAKE_TRIGGER_LEAD_M: f64 = 15.0;
/// Half-width of the station window that fires a planned mistake, m.
const MISTAKE_TRIGGER_WINDOW_M: f64 = 5.0;

/// What the AI controller sees about one car on the track.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CarLoc {
    /// Lap station along the centreline, m.
    pub s_m: f64,
    /// Signed lateral offset from the centreline (positive left), m.
    pub d_m: f64,
    /// Speed over ground, m/s.
    pub speed_ms: f64,
    /// True while the car is racing on the circuit (false in the pit lane or
    /// before it is on the grid).
    pub on_track: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MistakeKind {
    RunWide,
    LockUp,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct MistakePlan {
    kind: MistakeKind,
    trigger_s_m: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ActiveMistake {
    kind: MistakeKind,
    remaining_s: f64,
    /// Extra lateral offset (towards the outside of the corner), m.
    offset_m: f64,
}

/// The controls and state an AI driver produces for one tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AiOutput {
    pub controls: CarControls,
    pub assists: Assists,
    pub aero_mode: AeroMode,
    pub target_speed_ms: f64,
}

/// Per-car AI driver state: difficulty, seeded pace, lap form, mistakes and
/// avoidance memory. The race session owns one per AI car.
#[derive(Debug, Clone, PartialEq)]
pub struct AiDriver {
    pub difficulty: AiDifficulty,
    /// Per-driver pace offset drawn from the session seed, fraction.
    pub pace_offset: f64,
    lap_form: f64,
    mistake_plan: Option<MistakePlan>,
    mistake_active: Option<ActiveMistake>,
    lane_offset: f64,
    overtake_target: Option<usize>,
    overtake_side: f64,
    mistakes_started: u32,
}

impl AiDriver {
    /// Creates a driver with the given difficulty and seeded pace offset,
    /// then plans lap 1 (form and possible mistake) from `rng`.
    pub fn new(
        difficulty: AiDifficulty,
        rng: &mut RaceRng,
        corners: &[Corner],
        track_length_m: f64,
    ) -> Self {
        let pace_offset = rng.range(-AI_PACE_OFFSET_RANGE, AI_PACE_OFFSET_RANGE);
        let mut driver = Self {
            difficulty,
            pace_offset,
            lap_form: 0.0,
            mistake_plan: None,
            mistake_active: None,
            lane_offset: 0.0,
            overtake_target: None,
            overtake_side: 1.0,
            mistakes_started: 0,
        };
        driver.plan_lap(rng, corners, track_length_m);
        driver
    }

    /// Draws the lap form and plans at most one small mistake for the lap
    /// that is about to start.
    pub fn plan_lap(&mut self, rng: &mut RaceRng, corners: &[Corner], track_length_m: f64) {
        let spread = self.difficulty.lap_form_spread();
        self.lap_form = rng.range(-spread, spread);
        self.mistake_plan = None;
        if corners.is_empty() || track_length_m <= 0.0 {
            return;
        }
        if rng.unit() < self.difficulty.mistake_chance() {
            let corner = &corners[rng.below(corners.len() as u64) as usize];
            let kind = if rng.unit() < 0.5 {
                MistakeKind::RunWide
            } else {
                MistakeKind::LockUp
            };
            let trigger_s_m =
                (corner.entry_s_m - MISTAKE_TRIGGER_LEAD_M).rem_euclid(track_length_m);
            self.mistake_plan = Some(MistakePlan { kind, trigger_s_m });
        }
    }

    /// Combined pace multiplier for the current lap, excluding grip and
    /// mistake effects. Never depends on the player's position: no
    /// rubber-banding.
    pub fn lap_pace(&self) -> f64 {
        self.difficulty.base_pace() * (1.0 + self.pace_offset + self.lap_form)
    }

    /// True while a small mistake is active (for tests and the HUD).
    pub fn mistake_active(&self) -> bool {
        self.mistake_active.is_some()
    }

    /// Number of small mistakes (running wide or locking up) this driver has
    /// started this race.
    pub fn mistakes_started(&self) -> u32 {
        self.mistakes_started
    }

    /// Feeds every field of the driver controller into the shared FNV hasher.
    pub(crate) fn write_hash(&self, fnv: &mut Fnv) {
        fnv.write_u64(u64::from(self.difficulty.as_u8()));
        fnv.write_f64(self.pace_offset);
        fnv.write_f64(self.lap_form);
        match self.mistake_plan {
            Some(plan) => {
                fnv.write_u64(1);
                fnv.write_u64(u64::from(matches!(plan.kind, MistakeKind::LockUp)));
                fnv.write_f64(plan.trigger_s_m);
            }
            None => fnv.write_u64(0),
        }
        match self.mistake_active {
            Some(active) => {
                fnv.write_u64(1);
                fnv.write_u64(u64::from(matches!(active.kind, MistakeKind::LockUp)));
                fnv.write_f64(active.remaining_s);
                fnv.write_f64(active.offset_m);
            }
            None => fnv.write_u64(0),
        }
        fnv.write_f64(self.lane_offset);
        match self.overtake_target {
            Some(target) => {
                fnv.write_u64(1);
                fnv.write_u64(target as u64);
            }
            None => fnv.write_u64(0),
        }
        fnv.write_f64(self.overtake_side);
        fnv.write_u64(u64::from(self.mistakes_started));
    }

    /// True while the active mistake is a lock-up braking pulse.
    fn lockup_pulse(&self) -> bool {
        matches!(
            self.mistake_active,
            Some(ActiveMistake {
                kind: MistakeKind::LockUp,
                remaining_s,
                ..
            }) if remaining_s > MISTAKE_LOCKUP_DURATION_S - MISTAKE_LOCKUP_BRAKE_S
        )
    }

    fn mistake_pace(&self) -> f64 {
        match self.mistake_active {
            Some(ActiveMistake {
                kind: MistakeKind::RunWide,
                ..
            }) => MISTAKE_RUN_WIDE_PACE,
            Some(ActiveMistake {
                kind: MistakeKind::LockUp,
                remaining_s,
                ..
            }) => {
                if remaining_s > MISTAKE_LOCKUP_DURATION_S - MISTAKE_LOCKUP_BRAKE_S {
                    0.80
                } else {
                    MISTAKE_LOCKUP_PACE
                }
            }
            None => 1.0,
        }
    }

    /// Makes one tick of decisions for a car racing on the circuit. Returns
    /// physical controls plus the assists the AI runs with (traction control
    /// and ABS; ABS is cut during a lock-up mistake).
    #[allow(
        clippy::too_many_arguments,
        reason = "the controller needs the car, track, station, all car locations and the tick step"
    )]
    pub fn on_track(
        &mut self,
        car: &Car,
        track: &TrackGeometry,
        s_m: f64,
        d_m: f64,
        others: &[CarLoc],
        own_index: usize,
        dt: f64,
    ) -> AiOutput {
        let length_m = track.length_m();
        let speed = car.speed();

        // Advance an active mistake or trigger a planned one at its corner.
        if let Some(active) = &mut self.mistake_active {
            active.remaining_s -= dt;
            if active.remaining_s <= 0.0 {
                self.mistake_active = None;
            }
        } else if let Some(plan) = self.mistake_plan {
            let ahead = (plan.trigger_s_m - s_m).rem_euclid(length_m);
            if ahead <= MISTAKE_TRIGGER_WINDOW_M {
                let offset_m = match plan.kind {
                    MistakeKind::RunWide => {
                        // Outside of the corner: right when turning left, left when turning right.
                        let yaw_now = track.frame(s_m).tangent_z.atan2(track.frame(s_m).tangent_x);
                        let ahead_frame = track.frame(s_m + 40.0);
                        let yaw_ahead = ahead_frame.tangent_z.atan2(ahead_frame.tangent_x);
                        let mut turn = yaw_ahead - yaw_now;
                        while turn > std::f64::consts::PI {
                            turn -= 2.0 * std::f64::consts::PI;
                        }
                        while turn < -std::f64::consts::PI {
                            turn += 2.0 * std::f64::consts::PI;
                        }
                        if turn >= 0.0 {
                            -MISTAKE_RUN_WIDE_OFFSET_M
                        } else {
                            MISTAKE_RUN_WIDE_OFFSET_M
                        }
                    }
                    MistakeKind::LockUp => 0.0,
                };
                self.mistake_active = Some(ActiveMistake {
                    kind: plan.kind,
                    remaining_s: match plan.kind {
                        MistakeKind::RunWide => MISTAKE_RUN_WIDE_DURATION_S,
                        MistakeKind::LockUp => MISTAKE_LOCKUP_DURATION_S,
                    },
                    offset_m,
                });
                self.mistake_plan = None;
                self.mistakes_started = self.mistakes_started.saturating_add(1);
            }
        }

        let lookahead = (AI_LOOKAHEAD_S * speed).clamp(AI_LOOKAHEAD_MIN_M, AI_LOOKAHEAD_MAX_M);
        let target_s = s_m + lookahead;
        let base_target = racing_line_offset(track, target_s) * AI_LINE_USAGE;
        let (left_w, right_w) = track.width_at(target_s);
        let (left_barrier, right_barrier) = track.barrier_offsets(target_s);
        let mut d_max = (left_w - AI_EDGE_MARGIN_M).min(left_barrier - AI_BARRIER_CLEARANCE_M);
        let mut d_min =
            (-(right_w - AI_EDGE_MARGIN_M)).max(-(right_barrier - AI_BARRIER_CLEARANCE_M));
        if d_min > d_max {
            d_min = 0.0;
            d_max = 0.0;
        }
        // Avoidance works in "lane" space: a lane is the lateral offset from
        // the racing line, so two cars with lanes CAR_KEEP_WIDTH_M apart stay
        // a car's width apart along the whole racing line, even through a
        // chicane where the line itself sweeps across the track.
        let my_lane = d_m - racing_line_offset(track, s_m) * AI_LINE_USAGE;
        let lane_min = d_min - base_target;
        let lane_max = d_max - base_target;

        // Side-by-side: keep a car's width from any car alongside. A run-wide
        // mistake offset is the default want; avoidance overrides it so a
        // mistake never steers a car into a car alongside.
        let mistake_offset = self.mistake_active.map_or(0.0, |active| active.offset_m);
        let mut want_lane = mistake_offset;
        for (index, other) in others.iter().enumerate() {
            if index == own_index || !other.on_track {
                continue;
            }
            let ds = wrap_delta(other.s_m - s_m, length_m);
            let other_lane = other.d_m - racing_line_offset(track, other.s_m) * AI_LINE_USAGE;
            if ds.abs() < ALONGSIDE_LENGTH_M && (my_lane - other_lane).abs() < CAR_KEEP_WIDTH_M {
                let stay_left =
                    my_lane > other_lane || (my_lane == other_lane && other_lane <= 0.0);
                let left = other_lane + CAR_KEEP_WIDTH_M;
                let right = other_lane - CAR_KEEP_WIDTH_M;
                let left_ok = left <= lane_max + 1e-9;
                let right_ok = right >= lane_min - 1e-9;
                want_lane = if stay_left {
                    if left_ok {
                        left
                    } else if right_ok {
                        right
                    } else if lane_max - other_lane >= other_lane - lane_min {
                        lane_max
                    } else {
                        lane_min
                    }
                } else if right_ok {
                    right
                } else if left_ok {
                    left
                } else if lane_max - other_lane >= other_lane - lane_min {
                    lane_max
                } else {
                    lane_min
                };
            }
        }

        // Overtake on straights: when faster than a car ahead in our lane and
        // there is enough straight left to complete the pass before the next
        // corner, pick the side with more room and hold it until we are past.
        // A pass that cannot finish before the corner is abandoned while still
        // behind, so cars never arrive side by side at a chicane.
        let straight_left = distance_to_next_corner(track, s_m);
        if let Some(index) = self.overtake_target {
            let other = others[index];
            let ds = wrap_delta(other.s_m - s_m, length_m);
            let still_behind = ds > -ALONGSIDE_LENGTH_M - 1.0;
            let alongside = ds <= ALONGSIDE_LENGTH_M + 0.5;
            let too_late =
                !alongside && (ds > OVERTAKE_SIGHT_M + 1.0 || straight_left < OVERTAKE_ABORT_M);
            if index == own_index || !other.on_track || !still_behind || too_late {
                self.overtake_target = None;
            }
        }
        if self.overtake_target.is_none() {
            for (index, other) in others.iter().enumerate() {
                if index == own_index || !other.on_track {
                    continue;
                }
                let ds = wrap_delta(other.s_m - s_m, length_m);
                let other_lane = other.d_m - racing_line_offset(track, other.s_m) * AI_LINE_USAGE;
                let in_my_lane = (my_lane - other_lane).abs() < CAR_KEEP_WIDTH_M + 0.3;
                let delta = speed - other.speed_ms;
                let pass_fits =
                    delta > 0.5 && speed * (ds + OVERTAKE_SETTLE_M) / delta < straight_left;
                if ds > ALONGSIDE_LENGTH_M
                    && ds < OVERTAKE_SIGHT_M
                    && in_my_lane
                    && delta > 1.5
                    && pass_fits
                {
                    let left_lane = other_lane + CAR_KEEP_WIDTH_M + OVERTAKE_MARGIN_M;
                    let right_lane = other_lane - CAR_KEEP_WIDTH_M - OVERTAKE_MARGIN_M;
                    let left_room = lane_max - left_lane;
                    let right_room = right_lane - lane_min;
                    if left_room >= 0.0 || right_room >= 0.0 {
                        self.overtake_target = Some(index);
                        self.overtake_side = if left_room >= right_room { 1.0 } else { -1.0 };
                        break;
                    }
                }
            }
        }
        if let Some(index) = self.overtake_target {
            let other = others[index];
            let other_lane = other.d_m - racing_line_offset(track, other.s_m) * AI_LINE_USAGE;
            want_lane = (other_lane + self.overtake_side * (CAR_KEEP_WIDTH_M + OVERTAKE_MARGIN_M))
                .clamp(lane_min, lane_max);
        }

        // Smooth the avoidance and mistake offset so the car moves across
        // gradually.
        let max_step = AI_LATERAL_RATE_MS * dt;
        self.lane_offset += (want_lane - self.lane_offset).clamp(-max_step, max_step);

        let final_d = (base_target + self.lane_offset).clamp(d_min, d_max);

        // Target speed from the track profile scaled by the car's real grip
        // (Compound, Tyre wear, weather, surface) and the driver's pace.
        let grip_factor = (car.params.grip_scale * car.tyre_grip_scale()).max(0.05);
        let profile_kmh = track
            .racing_line_speed_kmh(s_m + speed * AI_BRAKE_LOOKAHEAD_S)
            .unwrap_or(300.0);
        let mut target_speed_ms =
            profile_kmh / 3.6 * grip_factor * self.lap_pace() * self.mistake_pace();

        // Follow a car ahead in our lane: allow closing only as fast as the
        // gap can be closed at the follow deceleration, so an AI never drives
        // into the back of a slower car in a braking zone.
        for (index, other) in others.iter().enumerate() {
            if index == own_index || !other.on_track {
                continue;
            }
            let ds = wrap_delta(other.s_m - s_m, length_m);
            if ds <= 0.0 || ds >= AI_FOLLOW_RANGE_M {
                continue;
            }
            let other_lane = other.d_m - racing_line_offset(track, other.s_m) * AI_LINE_USAGE;
            if (my_lane - other_lane).abs() < CAR_KEEP_WIDTH_M {
                let gap = ds - FOLLOW_GAP_M;
                let allowed = if gap > 0.0 {
                    (other.speed_ms * other.speed_ms + 2.0 * AI_FOLLOW_DECEL_MS2 * gap).sqrt()
                } else {
                    // Inside the follow gap: match the car ahead at the gap
                    // and ease off in proportion to the shortfall. Grid slots
                    // sit about FOLLOW_GAP_M apart, so a launch is not held back.
                    other.speed_ms * (1.0 + gap / FOLLOW_GAP_M).clamp(0.0, 1.0)
                };
                target_speed_ms = target_speed_ms.min(allowed);
            }
        }
        target_speed_ms = target_speed_ms.max(0.0);

        // Steering along the target line with pure pursuit.
        let steer_angle = steer_towards(car, track, target_s, final_d);

        let lockup = self.lockup_pulse();
        let (throttle, brake) = if lockup {
            (0.0, 1.0)
        } else {
            ai_pedals(speed, target_speed_ms)
        };

        // Active Aero: Straight Mode on full throttle inside a Straight Mode zone.
        let aero_mode = aero_mode_for(track, s_m, throttle, brake);

        let controls = CarControls {
            throttle,
            brake,
            steer_angle,
            boost: false,
            shift_up: false,
            shift_down: false,
        };
        let controls = with_gear_shift(car, controls);
        let assists = Assists {
            traction_control: true,
            abs: !lockup,
            ..Assists::default()
        };
        AiOutput {
            controls,
            assists,
            aero_mode,
            target_speed_ms,
        }
    }
}

/// Largest per-driver pace offset from the session seed, fraction of pace.
pub const AI_PACE_OFFSET_RANGE: f64 = 0.002;

/// Distance along the lap from station `s_m` to the next corner entry station
/// (a corner the car is already inside counts as zero left).
pub fn distance_to_next_corner(track: &TrackGeometry, s_m: f64) -> f64 {
    let length = track.length_m();
    let corners = &track.pack().corners;
    if length <= 0.0 || corners.is_empty() {
        return length.max(0.0);
    }
    let mut best = length;
    for corner in corners {
        let ahead = (corner.entry_s_m - s_m).rem_euclid(length);
        // Inside the corner span: no straight left.
        let inside = (s_m - corner.entry_s_m).rem_euclid(length)
            <= (corner.exit_s_m - corner.entry_s_m).rem_euclid(length);
        let distance = if inside { 0.0 } else { ahead };
        if distance < best {
            best = distance;
        }
    }
    best
}

/// Signed shortest station difference `to - from` on a lap of `length_m`.
pub fn wrap_delta(delta: f64, length_m: f64) -> f64 {
    if length_m <= 0.0 {
        return delta;
    }
    let mut wrapped = delta.rem_euclid(length_m);
    if wrapped > length_m * 0.5 {
        wrapped -= length_m;
    }
    wrapped
}

/// Racing-line lateral offset at `s_m`, metres, interpolated linearly between
/// pack centreline samples.
pub fn racing_line_offset(track: &TrackGeometry, s_m: f64) -> f64 {
    let pack = track.pack();
    let frames = track.samples().frames();
    let offsets = &pack.racing_line.offset_m;
    let length = track.length_m();
    if offsets.len() != frames.len() || frames.is_empty() || length <= 0.0 {
        return 0.0;
    }
    let s = s_m.rem_euclid(length);
    let next_index = frames.partition_point(|frame| frame.s_m <= s);
    if next_index == 0 {
        return offsets[0];
    }
    let index = next_index - 1;
    let next = (index + 1) % frames.len();
    let start_s = frames[index].s_m;
    let end_s = if next == 0 {
        frames[next].s_m + length
    } else {
        frames[next].s_m
    };
    let span = end_s - start_s;
    let t = if span > 0.0 {
        ((s - start_s) / span).clamp(0.0, 1.0)
    } else {
        0.0
    };
    offsets[index] + (offsets[next] - offsets[index]) * t
}

/// Active Aero mode for this tick: Straight Mode only inside a Straight Mode
/// zone on full throttle with no braking, otherwise Corner Mode.
pub fn aero_mode_for(track: &TrackGeometry, s_m: f64, throttle: f64, brake: f64) -> AeroMode {
    let straight = track.in_straight_zone(s_m) && throttle > AI_STRAIGHT_THROTTLE && brake <= 0.0;
    if straight {
        AeroMode::Straight
    } else {
        AeroMode::Corner
    }
}

/// Throttle and brake pedals that hold `target_ms`: proportional brake above
/// the target, proportional throttle below it, a light hold in the band.
pub fn ai_pedals(speed_ms: f64, target_ms: f64) -> (f64, f64) {
    if speed_ms > target_ms + AI_SPEED_MARGIN_MS {
        let brake = ((speed_ms - target_ms) / 1.5).clamp(0.12, 1.0);
        (0.0, brake)
    } else if speed_ms < target_ms - AI_SPEED_MARGIN_MS {
        let throttle = ((target_ms - speed_ms - AI_SPEED_MARGIN_MS) / 1.2 + 0.4).clamp(0.25, 1.0);
        (throttle, 0.0)
    } else {
        (0.22, 0.0)
    }
}

/// Pure-pursuit steering towards a point on the track at station `target_s`
/// and lateral offset `target_d`. Returns the front-wheel angle in radians,
/// clamped to the grip-limited steering lock.
pub fn steer_towards(car: &Car, track: &TrackGeometry, target_s: f64, target_d: f64) -> f64 {
    let frame = track.frame(target_s);
    let tx = frame.x + frame.left_x * target_d;
    let tz = frame.z + frame.left_z * target_d;
    steer_to_point(car, tx, tz)
}

/// Pure-pursuit steering towards a world point `(tx, tz)`, clamped to the
/// grip-limited steering lock.
pub fn steer_to_point(car: &Car, tx: f64, tz: f64) -> f64 {
    let dx = tx - car.state.x;
    let dz = tz - car.state.y;
    let (sin_yaw, cos_yaw) = car.state.yaw.sin_cos();
    let x_t = dx * cos_yaw + dz * sin_yaw;
    let y_t = -dx * sin_yaw + dz * cos_yaw;
    let eta = y_t.atan2(x_t);
    let distance = dx.hypot(dz).max(1.0);
    let curvature = 2.0 * eta.sin() / distance;
    let desired_angle = (SPEC_WHEELBASE_M * curvature).atan();
    let params = InputParams::for_preset(Preset::Beginner, SteeringCalibration::X);
    let lock = steering_lock_angle(car, &params).max(1e-6);
    desired_angle.clamp(-lock, lock)
}

/// Adds automatic upshifts and downshifts (the same thresholds as the
/// Beginner automatic gearbox) to controls that carry no shift request.
pub fn with_gear_shift(car: &Car, mut controls: CarControls) -> CarControls {
    let gear = car.state.gear;
    if car.state.shift_timer > 0.0 || !(1..=8).contains(&gear) {
        return controls;
    }
    let rpm = car.current_rpm();
    if gear < 8 && rpm > AI_SHIFT_UP_RPM {
        controls.shift_up = true;
    } else if gear >= 2 && rpm < AI_SHIFT_DOWN_RPM {
        let ratio = GEAR_RATIOS[(gear - 2) as usize] / GEAR_RATIOS[(gear - 1) as usize];
        if rpm * ratio < REV_LIMIT_RPM {
            controls.shift_down = true;
        }
    }
    controls
}

/// True when the car's Tyre wear has reached the high-wear threshold at which
/// AI drivers request a pit stop.
pub fn ai_requests_pit(car: &Car) -> bool {
    car.tyre_wear >= HIGH_WEAR_THRESHOLD
}

/// Compound an AI fits at a pit stop, chosen by a deterministic rule from the
/// laps remaining after the stop: the softest dry Compound when two laps or
/// fewer remain, otherwise the medium. Wet Weather presets force
/// intermediates or wets.
pub fn ai_fresh_compound(weather: WeatherPreset, remaining_laps: u32) -> Compound {
    let chosen = if remaining_laps <= AI_SHORT_STINT_LAPS {
        Compound::Soft
    } else {
        Compound::Medium
    };
    weather.starting_compound(chosen)
}

/// Laps remaining after a stop count as a short stint (fit Soft in Dry).
pub const AI_SHORT_STINT_LAPS: u32 = 2;

/// True when an AI car is spinning a rear wheel (for the snapshot).
pub fn ai_wheelspin(car: &Car, throttle: f64) -> bool {
    let rear_slip = car.state.slip_ratio[WHEEL_RL].max(car.state.slip_ratio[WHEEL_RR]);
    rear_slip > 0.2 && throttle > 0.1
}

/// True when an AI car has locked a front wheel (for the snapshot).
pub fn ai_front_lock(car: &Car) -> bool {
    car.state.slip_ratio[0] < -0.7 || car.state.slip_ratio[1] < -0.7
}
