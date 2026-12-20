//! Quick Race and the Grand Prix race: a deterministic multi-car race on a
//! track pack with the player plus 19 AI cars on a 20-car grid (the Quick Race
//! grid or the Grand Prix grid earned in Qualifying), a five-red-light standing
//! start, positions, timing, pit stops and race-end classification.
//!
//! The player's car runs the production [`Session`] rules (tyres, weather,
//! Active Aero, energy, MFD, Pit Assist and the manual pit stop). Each AI car
//! is a Spec [`Car`] stepped through the same physics with an AI driver
//! controller from [`crate::ai`]. Every draw (start-light hold, AI pace
//! offsets, lap form, mistakes, reaction spread, grid order) comes from the
//! session seed; there is no wall clock, no hash-map order, no `f32` and no
//! thread spawning.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::TICK_MS;
pub use crate::ai::AiDifficulty;
use crate::ai::{
    AI_CAR_COUNT, AI_LOOKAHEAD_MAX_M, AI_LOOKAHEAD_MIN_M, AI_LOOKAHEAD_S, AI_PACE_OFFSET_RANGE,
    AiDriver, CarLoc, RACE_CAR_COUNT, RaceRng, aero_mode_for, ai_driver_rng, ai_fresh_compound,
    ai_front_lock, ai_pedals, ai_requests_pit, ai_wheelspin, steer_to_point, with_gear_shift,
    wrap_delta,
};
use crate::car::{
    AERO_DAMAGE_HEAVY_IMPACT_MS, AERO_DAMAGE_MIN_IMPACT_MS, AeroDamage, AeroMode, Assists, Car,
    CarControls, CarParams, Compound, HIGH_WEAR_THRESHOLD, WeatherPreset,
};
use crate::input::{ActionState, Preset, SteeringCalibration};
use crate::qualifying::QualifyingResult;
use crate::roster::{self, FieldDriver};
use crate::session::{
    LaunchOutcome, PIT_BOX_HALF_LENGTH_M, PIT_BOX_HALF_WIDTH_M, PIT_STOP_MAX_SPEED_KMH,
    PIT_STOP_TICKS, PitPhase, Session, SessionConfig, SessionSnapshot,
};
use crate::sim::{CAR_HALF_WIDTH_M, DEFAULT_SUBSTEPS, WALL_IMPACT_SPEED_LOSS_MS};
use crate::track::{TrackGeometry, TrackModel, TrackPoint};

/// Five-red-light start: seconds of the pre-start (engine rev) window before
/// the first red light, s (research §1.3: five-second blue Pre-Start window).
pub const PRE_START_S: f64 = 5.0;
/// Ticks of the pre-start window.
pub const PRE_START_TICKS: u64 = (PRE_START_S * 1000.0 / TICK_MS as f64) as u64;
/// Interval between red lights switching on, ms (one light per second).
pub const LIGHT_INTERVAL_MS: u64 = 1_000;
/// Ticks between red lights.
pub const LIGHT_INTERVAL_TICKS: u64 = LIGHT_INTERVAL_MS / TICK_MS;
/// Shortest seeded hold after the fifth red light before lights out, s.
pub const LIGHTS_HOLD_MIN_S: f64 = 0.5;
/// Longest seeded hold after the fifth red light before lights out, s.
pub const LIGHTS_HOLD_MAX_S: f64 = 2.5;
/// Red light count from which moving before lights out is a jump start.
pub const JUMP_START_MIN_LIGHT: u8 = 3;
/// Movement from the grid slot (m) or speed (km/h) that counts as moving.
pub const JUMP_START_MOVE_M: f64 = 0.05;
pub const JUMP_START_SPEED_KMH: f64 = 0.1;

/// Launch engine idle speed, rpm (the car's idle).
pub const LAUNCH_IDLE_RPM: f64 = 4_000.0;
/// Free-rev speed on full throttle during the pre-start window, rpm (tuned
/// below the 15,000 rpm rev limit so over-rev shows as launch wheelspin).
pub const LAUNCH_FULL_REV_RPM: f64 = 13_800.0;
/// Free-rev speed on half throttle during the pre-start window, rpm (tuned to
/// sit inside the optimal launch window, so half throttle holds a clean launch).
pub const LAUNCH_HALF_REV_RPM: f64 = 9_500.0;
/// Revs the Beginner launch assist holds, rpm.
pub const LAUNCH_ASSIST_RPM: f64 = 10_500.0;
/// Lowest launch revs for a clean getaway, rpm (below this the engine bogs).
pub const LAUNCH_OPTIMAL_LOW_RPM: f64 = 8_500.0;
/// Highest launch revs for a clean getaway, rpm (above this the rears spin).
pub const LAUNCH_OPTIMAL_HIGH_RPM: f64 = 11_800.0;
/// Time constant of the free-revving engine during the start, s.
pub const LAUNCH_REV_TAU_S: f64 = 0.35;
/// Maximum random spread added to an AI driver's reaction delay, s.
pub const AI_REACTION_SPREAD_S: f64 = 0.04;
/// Random spread added to AI grid order at setup, fraction of pace.
pub const AI_GRID_VARIATION: f64 = 0.003;
/// AI pit boxes used on a full grid: every box except the player's default
/// box 10, furthest down the pit lane first (see [`free_ai_pit_box`]).
pub const AI_PIT_BOX_SLOTS: [u8; AI_CAR_COUNT] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
];
/// How far before the pit entry an AI starts steering for the pit lane, m.
pub const AI_PIT_APPROACH_M: f64 = 140.0;
/// Deceleration an AI plans to reach the pit speed limit by the entry, m/s^2.
pub const AI_PIT_APPROACH_DECEL_MS2: f64 = 9.0;
/// Deceleration an AI plans to stop in its pit box, m/s^2.
pub const AI_PIT_BOX_DECEL_MS2: f64 = 8.0;
/// Brake pedal an AI holds while stationary in its box: below the 0.5 reverse
/// engagement threshold so a 2 s stop never selects reverse gear.
const AI_PIT_STOP_HOLD_BRAKE: f64 = 0.45;
/// Car-to-car contact model: three circles per car along its heading, radius
/// 1.0 m and offset 1.8 m, so a Spec car is about 5.2 m long and 2.0 m wide.
pub const CONTACT_RADIUS_M: f64 = 1.0;
pub const CONTACT_CIRCLE_OFFSET_M: f64 = 1.8;
/// Largest centre-to-centre distance at which two cars' contact circles can
/// still touch: both end circles' offsets plus both radii. A cheaper reject
/// than solving every pair, with the same result.
const CONTACT_REACH_M: f64 = 2.0 * CONTACT_CIRCLE_OFFSET_M + 2.0 * CONTACT_RADIUS_M;
/// Restitution of car-to-car contact (near-inelastic).
pub const CONTACT_RESTITUTION: f64 = 0.1;
/// Race track-limit rule (spec): the first out-of-track excursion is a
/// warning, the third strike and every strike after adds a time penalty.
pub const TRACK_LIMITS_PENALTY_STRIKE: u32 = 3;
/// Time added for each track-limit penalty from the third strike on, ms (spec +5 s).
pub const TRACK_LIMITS_PENALTY_MS: u64 = 5_000;
/// Time added for pit-lane speeding, ms (spec +5 s).
pub const PIT_SPEEDING_PENALTY_MS: u64 = 5_000;
/// Margin over the pit-lane limit before speeding counts, km/h (tuned: covers
/// limiter and Pit Assist speed settling and pedal noise; 1 km/h = 0.28 m/s).
pub const PIT_SPEEDING_TOLERANCE_KMH: f64 = 1.0;
/// Time added for a jump start, ms (spec +5 s).
pub const JUMP_START_PENALTY_MS: u64 = 5_000;
/// Time added for causing a collision, ms (spec +5 s).
pub const COLLISION_PENALTY_MS: u64 = 5_000;
/// Time added for causing a heavy collision (closing speed at or above
/// `AERO_DAMAGE_HEAVY_IMPACT_MS`), ms (spec +10 s).
pub const HEAVY_COLLISION_PENALTY_MS: u64 = 10_000;
/// Time added for the reset-to-track key in a race, ms (the same 5 s as the
/// Reset to track penalty in Time Trial, served as race time at the end).
pub const RESET_TO_TRACK_PENALTY_MS: u64 = 5_000;
/// Minimum ticks between two collision penalties for the same pair of cars
/// (tuned: 1 s stops one long rub from being penalised every tick).
pub const CONTACT_PENALTY_COOLDOWN_TICKS: u64 = 500;
/// How long a penalty notice stays on the race HUD, ms (4 s gives the driver
/// time to read each notice).
pub const PENALTY_NOTICE_MS: u64 = 4_000;

/// What race control issued a notice for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PenaltyKind {
    /// First track-limit offence: warning only, no time added.
    TrackLimitsWarning,
    /// Third and every later track-limit strike: +5 s.
    TrackLimits,
    /// Pit-lane speeding: +5 s.
    PitSpeeding,
    /// Jump start: +5 s.
    JumpStart,
    /// Causing a collision: +5 s.
    Collision,
    /// Causing a heavy collision: +10 s.
    HeavyCollision,
    /// Reset to track key: +5 s.
    ResetToTrack,
}

impl PenaltyKind {
    /// Time added to the car's final race time, ms (0 for a warning).
    pub fn time_ms(self) -> u64 {
        match self {
            PenaltyKind::TrackLimitsWarning => 0,
            PenaltyKind::TrackLimits => TRACK_LIMITS_PENALTY_MS,
            PenaltyKind::PitSpeeding => PIT_SPEEDING_PENALTY_MS,
            PenaltyKind::JumpStart => JUMP_START_PENALTY_MS,
            PenaltyKind::Collision => COLLISION_PENALTY_MS,
            PenaltyKind::HeavyCollision => HEAVY_COLLISION_PENALTY_MS,
            PenaltyKind::ResetToTrack => RESET_TO_TRACK_PENALTY_MS,
        }
    }

    /// Short upper-case label for the HUD and results.
    pub fn label(self) -> &'static str {
        match self {
            PenaltyKind::TrackLimitsWarning => "TRACK LIMITS WARNING",
            PenaltyKind::TrackLimits => "TRACK LIMITS",
            PenaltyKind::PitSpeeding => "PIT SPEEDING",
            PenaltyKind::JumpStart => "JUMP START",
            PenaltyKind::Collision => "COLLISION",
            PenaltyKind::HeavyCollision => "HEAVY COLLISION",
            PenaltyKind::ResetToTrack => "RESET TO TRACK",
        }
    }
}

/// A penalty or warning issued by race control, shown as a HUD notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PenaltyNotice {
    pub kind: PenaltyKind,
    /// Car index: 0 is the player, 1..=19 are the AI cars.
    pub car: u8,
    /// Time added to the car's final race time, ms (0 for a warning).
    pub time_ms: u64,
    /// Race session tick when it was issued.
    pub tick: u64,
}

/// Per-car race control state: penalty time, track-limit strikes and the
/// rising-edge detectors for out-of-track excursions and pit speeding.
#[derive(Debug, Clone, Copy, Default)]
struct CarPenaltyState {
    penalty_ms: u64,
    track_limit_strikes: u32,
    off_track: bool,
    pit_speeding: bool,
}

/// Race distance: Short (3 laps), Standard (5 laps) or Full (the circuit's
/// official race lap count).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RaceDistance {
    #[default]
    Short,
    Standard,
    Full,
}

impl RaceDistance {
    pub const ALL: [RaceDistance; 3] = [
        RaceDistance::Short,
        RaceDistance::Standard,
        RaceDistance::Full,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RaceDistance::Short => "Short",
            RaceDistance::Standard => "Standard",
            RaceDistance::Full => "Full",
        }
    }

    /// Lap count for this distance on a circuit with `official_laps` laps.
    pub fn laps(self, official_laps: u32) -> u32 {
        match self {
            RaceDistance::Short => 3,
            RaceDistance::Standard => 5,
            RaceDistance::Full => official_laps.max(1),
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            RaceDistance::Short => 0,
            RaceDistance::Standard => 1,
            RaceDistance::Full => 2,
        }
    }

    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(RaceDistance::Short),
            1 => Some(RaceDistance::Standard),
            2 => Some(RaceDistance::Full),
            _ => None,
        }
    }
}

/// Official race lap count (Full Race distance) for each shipped circuit.
pub fn official_lap_count(circuit: &str) -> u32 {
    match circuit.to_ascii_lowercase().as_str() {
        "monza" => 53,
        "suzuka" => 53,
        "monaco" => 78,
        "cota" => 56,
        "buddh" => 60,
        _ => 5,
    }
}

/// Starting Compound for the AI cars of a race or Qualifying: wet Weather
/// presets force intermediates or wets; in Dry, Short uses Soft and Standard
/// or Full uses Medium.
pub fn ai_starting_compound(weather: WeatherPreset, distance: RaceDistance) -> Compound {
    if weather.is_wet() {
        weather.starting_compound(Compound::Medium)
    } else {
        match distance {
            RaceDistance::Short => Compound::Soft,
            RaceDistance::Standard | RaceDistance::Full => Compound::Medium,
        }
    }
}

/// Configuration for a Quick Race or a Grand Prix session (Qualifying and the
/// race use the same options).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaceConfig {
    pub preset: Preset,
    pub calibration: SteeringCalibration,
    pub substeps: u32,
    pub seed: u64,
    pub weather: WeatherPreset,
    /// Player's chosen dry starting Compound; wet Weather presets force
    /// intermediates or wets for every car.
    pub compound: Compound,
    pub distance: RaceDistance,
    pub difficulty: AiDifficulty,
    /// Player's team index (0..=9), which also picks the player's livery and
    /// teammate; defaults to team 0.
    pub team: u8,
    /// Player's grid slot, 1 (pole) to 20 (last), for Quick Race. Defaults to
    /// last. Grand Prix ignores it: Qualifying sets the grid.
    pub grid_slot: u8,
}

impl Default for RaceConfig {
    fn default() -> Self {
        Self {
            preset: Preset::Advanced,
            calibration: SteeringCalibration::X,
            substeps: DEFAULT_SUBSTEPS,
            seed: 130,
            weather: WeatherPreset::Dry,
            compound: Compound::Medium,
            distance: RaceDistance::Short,
            difficulty: AiDifficulty::Pro,
            team: 0,
            grid_slot: RACE_CAR_COUNT as u8,
        }
    }
}

/// Phase of the race session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RacePhase {
    /// Five-second pre-start window before the first red light.
    PreStart,
    /// Red lights are on; `lit` of five are showing. Moving after the third
    /// light and before lights out is a jump start.
    Lights { lit: u8 },
    /// Lights out: the race is running.
    Racing,
    /// The player crossed the line on the final lap; results are final.
    Finished,
}

impl RacePhase {
    pub fn is_pre_start(self) -> bool {
        matches!(self, RacePhase::PreStart)
    }

    pub fn is_lights(self) -> bool {
        matches!(self, RacePhase::Lights { .. })
    }

    pub fn is_racing(self) -> bool {
        matches!(self, RacePhase::Racing)
    }

    pub fn is_finished(self) -> bool {
        matches!(self, RacePhase::Finished)
    }

    /// Bits of the race result: phase as a small number for hashing.
    pub fn as_u8(self) -> u8 {
        match self {
            RacePhase::PreStart => 0,
            RacePhase::Lights { lit } => lit,
            RacePhase::Racing => 6,
            RacePhase::Finished => 7,
        }
    }
}

/// One car as the race HUD, Textmode map and 3D view read it. Copy data only.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaceCarSnapshot {
    /// Car index: 0 is the player, 1..=19 are the AI cars.
    pub index: u8,
    pub is_player: bool,
    /// Driver name for AI cars; empty for the player (the app substitutes the
    /// Player profile name).
    pub name: &'static str,
    /// Team index for the 3D view and Textmode colours; 0..=9.
    pub team: u8,
    /// Team name for timing and results.
    pub team_name: &'static str,
    pub x: f64,
    pub z: f64,
    pub yaw: f64,
    pub s_m: f64,
    pub d_m: f64,
    pub speed_kmh: f64,
    pub steer_angle: f64,
    pub gear: i8,
    pub compound: Compound,
    pub tyre_wear: f64,
    pub aero_mode: AeroMode,
    pub laps_completed: u32,
    /// Running position, 1 (leader) to 20.
    pub position: u8,
    pub finished: bool,
    /// Race time at the flag / line crossing, ms (road time before penalties).
    pub finish_time_ms: Option<u64>,
    /// Total race-time penalty added by race control, ms.
    pub penalty_ms: u64,
    /// Finish time including penalties, ms (`finish_time_ms + penalty_ms`).
    pub final_time_ms: Option<u64>,
    /// Track-limit strikes recorded this race (out-of-track excursions).
    pub track_limit_strikes: u32,
    pub last_lap_ms: Option<u64>,
    pub best_lap_ms: Option<u64>,
    /// Time gap to the car ahead, milliseconds (None for the leader or when
    /// the car ahead has finished and this car has not).
    pub gap_ahead_ms: Option<u64>,
    pub pit_phase: PitPhase,
    pub pit_stops: u8,
    pub in_pit_lane: bool,
    pub off_track: bool,
    /// Ticks the car has spent off the track this race.
    pub off_track_ticks: u64,
    pub wheelspin: bool,
    pub front_lock: bool,
    pub aero_damage: AeroDamage,
    pub high_wear: bool,
    /// Small mistakes (running wide or locking up) this AI driver has made.
    pub mistakes: u32,
    /// Car-to-car contacts this car has been involved in.
    pub contacts: u32,
}

/// What the race HUD, Textmode map, 3D view, audio and tests read. Never
/// written back into the simulation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaceSnapshot {
    /// Ticks since the race session was created (including the start).
    pub tick: u64,
    pub phase: RacePhase,
    /// Race clock in milliseconds since lights out; zero before lights out.
    pub race_time_ms: u64,
    pub total_laps: u32,
    pub distance: RaceDistance,
    pub difficulty: AiDifficulty,
    pub weather: WeatherPreset,
    /// Player's car snapshot; while the clutch is held before lights out its
    /// `rpm` shows the free-revving launch revs and its speed is zero.
    pub player: SessionSnapshot,
    /// All 20 cars: index 0 is the player, 1..=19 the AI cars.
    pub cars: [RaceCarSnapshot; RACE_CAR_COUNT],
    /// Car indices in running order, leader first.
    pub order: [u8; RACE_CAR_COUNT],
    pub player_position: u8,
    pub player_gap_ahead_ms: Option<u64>,
    /// Red lights currently lit (0 before the first light, 5 during the hold).
    pub lights_lit: u8,
    /// Milliseconds left in the five-second pre-start window.
    pub pre_start_remaining_ms: u64,
    /// Free-revving launch engine speed, rpm.
    pub launch_rpm: f64,
    /// True when `launch_rpm` sits in the clean-launch window.
    pub launch_band: bool,
    /// True once the player was recorded moving after the third red light and
    /// before lights out (kept for the penalties in race control).
    pub jump_start: bool,
    /// Session tick at which the jump start was detected.
    pub jump_start_tick: Option<u64>,
    pub fastest_lap_ms: Option<u64>,
    pub fastest_lap_car: Option<u8>,
    /// Most recent penalty or warning issued by race control.
    pub last_notice: Option<PenaltyNotice>,
}

impl RaceSnapshot {
    /// The penalty notice to show on the HUD right now, if one was issued
    /// within the last `PENALTY_NOTICE_MS`.
    pub fn current_notice(&self) -> Option<PenaltyNotice> {
        self.last_notice.filter(|notice| {
            self.tick
                .saturating_sub(notice.tick)
                .saturating_mul(TICK_MS)
                < PENALTY_NOTICE_MS
        })
    }
}

/// How far along its pit visit an AI car is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AiPitStage {
    #[default]
    OnTrack,
    /// Steering for the pit entry; the pit box is reserved.
    Approaching,
    InLane,
    Stopped,
    Released,
}

impl AiPitStage {
    fn in_lane(self) -> bool {
        matches!(
            self,
            AiPitStage::InLane | AiPitStage::Stopped | AiPitStage::Released
        )
    }

    fn snapshot_phase(self) -> PitPhase {
        match self {
            AiPitStage::OnTrack | AiPitStage::Approaching => PitPhase::OnTrack,
            AiPitStage::InLane => PitPhase::InLane,
            AiPitStage::Stopped => PitPhase::Stopped,
            AiPitStage::Released => PitPhase::Released,
        }
    }
}

/// One AI car: physics state, driver controller, timing and pit visit.
#[derive(Debug, Clone)]
struct AiCar {
    name: &'static str,
    team: u8,
    driver: AiDriver,
    rng: RaceRng,
    car: Car,
    substeps: u32,
    track_point: TrackPoint,
    launch_at_tick: u64,
    grid_roll_off_done: bool,
    laps_completed: u32,
    lap_start_race_tick: u64,
    last_lap_ms: Option<u64>,
    best_lap_ms: Option<u64>,
    finish_time_ms: Option<u64>,
    pit_stage: AiPitStage,
    pit_requested: bool,
    pit_box_slot: u8,
    pit_stop_ticks: u32,
    pit_stops: u8,
    off_track: bool,
    off_track_ticks: u64,
    last_controls: CarControls,
}

/// Player's launch state during the pre-start window and lights sequence.
#[derive(Debug, Clone, PartialEq)]
struct PlayerLaunch {
    rev_rpm: f64,
    /// False while the clutch is held (car stationary on the grid).
    clutch_out: bool,
    /// Advanced: the brake key has been pressed during this start, so
    /// releasing it releases the clutch.
    brake_was_held: bool,
    /// True once the player's car has been ticked before lights out.
    moved_before_start: bool,
}

/// Weight of one car for the car-to-car contact solver.
#[derive(Debug, Clone, Copy)]
struct ContactBody {
    x: f64,
    z: f64,
    yaw: f64,
    vx: f64,
    vz: f64,
    in_pit: bool,
}

/// A running Quick Race: the player's car plus 19 AI cars.
#[derive(Debug, Clone)]
pub struct RaceSession {
    track: TrackGeometry,
    config: RaceConfig,
    total_laps: u32,
    player: Session,
    player_grid: (f64, f64),
    player_launch: PlayerLaunch,
    player_finish_time_ms: Option<u64>,
    player_pit_stops: u8,
    player_was_stopped: bool,
    player_off_track_ticks: u64,
    contacts: [u32; RACE_CAR_COUNT],
    /// Race control state for every car (index 0 is the player).
    penalties: [CarPenaltyState; RACE_CAR_COUNT],
    /// Per-pair contact latch and cooldown for collision penalties.
    contact_active: [[bool; RACE_CAR_COUNT]; RACE_CAR_COUNT],
    contact_ready_tick: [[u64; RACE_CAR_COUNT]; RACE_CAR_COUNT],
    last_notice: Option<PenaltyNotice>,
    /// True once the player has crossed the start line from the grid once
    /// (the roll-off; lap 1 is still in progress).
    player_roll_off_done: bool,
    ai: [AiCar; AI_CAR_COUNT],
    lights_on_at: [u64; 5],
    lights_out_at: u64,
    phase: RacePhase,
    tick: u64,
    race_start_tick: u64,
    jump_start_tick: Option<u64>,
    locs: [CarLoc; RACE_CAR_COUNT],
}

impl RaceSession {
    /// Builds a Quick Race on `track`: places the player in the chosen grid
    /// slot and fills the other 19 slots with the chosen team's AI field by
    /// pace order with seeded variation, then starts the five-second
    /// pre-start window.
    pub fn new(track: TrackGeometry, config: RaceConfig) -> Self {
        let mut config = config;
        config.team = roster::clamp_team(config.team);
        config.substeps = config.substeps.max(1);
        config.compound = config.weather.starting_compound(config.compound);
        config.grid_slot = config.grid_slot.clamp(1, RACE_CAR_COUNT as u8);

        // AI cars fill the remaining grid slots by pace score: the driver's
        // seeded pace offset plus a seeded grid variation.
        let mut grid_rng = RaceRng::new(config.seed ^ 0x4752_4944_0000_0002);
        let mut order: [usize; AI_CAR_COUNT] = std::array::from_fn(|index| index);
        let mut scores = [0.0_f64; AI_CAR_COUNT];
        for (index, score) in scores.iter_mut().enumerate() {
            let mut rng = ai_driver_rng(config.seed, index);
            let pace_offset = rng.range(-AI_PACE_OFFSET_RANGE, AI_PACE_OFFSET_RANGE);
            let grid_variation = grid_rng.range(-AI_GRID_VARIATION, AI_GRID_VARIATION);
            *score = pace_offset + grid_variation;
        }
        order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]).then_with(|| a.cmp(&b)));

        let remaining_slots: Vec<u8> = (1..=RACE_CAR_COUNT as u8)
            .filter(|slot| *slot != config.grid_slot)
            .collect();
        // slots[car index] = grid slot: index 0 is the player, 1..=19 the AI
        // cars in roster order.
        let mut slots = [config.grid_slot; RACE_CAR_COUNT];
        for (rank, &driver_index) in order.iter().enumerate() {
            slots[1 + driver_index] = remaining_slots[rank];
        }
        Self::build(track, config, slots)
    }

    /// Builds a Grand Prix race from a Qualifying classification: every car
    /// lines up in its Qualifying grid slot (the player at the earned slot),
    /// with the same Weather preset, starting Compounds, Race distance, AI
    /// difficulty and team as `config`.
    pub fn new_from_qualifying(
        track: TrackGeometry,
        config: RaceConfig,
        qualifying: &QualifyingResult,
    ) -> Self {
        let mut config = config;
        config.team = roster::clamp_team(config.team);
        config.substeps = config.substeps.max(1);
        config.compound = config.weather.starting_compound(config.compound);
        // slots[car index] = grid slot 1..=20 from the Qualifying grid.
        let mut slots = [0u8; RACE_CAR_COUNT];
        for (position, &car) in qualifying.grid.iter().enumerate() {
            if let Some(slot) = slots.get_mut(usize::from(car)) {
                *slot = (position + 1) as u8;
            }
        }
        // A QualifyingResult always holds each car once; guard against a
        // hand-built one so no car starts on slot 0.
        let mut seen = [false; RACE_CAR_COUNT];
        let valid = slots.iter().all(|&slot| {
            let index = usize::from(slot);
            if slot == 0 || index > RACE_CAR_COUNT || seen[index - 1] {
                false
            } else {
                seen[index - 1] = true;
                true
            }
        });
        if !valid {
            for (index, slot) in slots.iter_mut().enumerate() {
                *slot = (index + 1) as u8;
            }
        }
        config.grid_slot = slots[0];
        Self::build(track, config, slots)
    }

    /// Shared race builder: `slots[car index]` is the car's grid slot (1 pole
    /// to 20 last); index 0 is the player and 1..=19 the AI cars in roster order.
    fn build(track: TrackGeometry, config: RaceConfig, slots: [u8; RACE_CAR_COUNT]) -> Self {
        let total_laps = config
            .distance
            .laps(official_lap_count(&track.pack().circuit));
        let length_m = track.length_m();

        // Seeded start-light schedule: five lights one second apart, then a
        // random hold between LIGHTS_HOLD_MIN_S and LIGHTS_HOLD_MAX_S.
        let mut lights_rng = RaceRng::new(config.seed ^ 0x4c49_4748_5453_0001);
        let hold_min_ticks = (LIGHTS_HOLD_MIN_S * 1000.0 / TICK_MS as f64).round() as u64;
        let hold_max_ticks = (LIGHTS_HOLD_MAX_S * 1000.0 / TICK_MS as f64).round() as u64;
        let hold_ticks = hold_min_ticks + lights_rng.below(hold_max_ticks - hold_min_ticks + 1);
        let lights_on_at = [
            PRE_START_TICKS,
            PRE_START_TICKS + LIGHT_INTERVAL_TICKS,
            PRE_START_TICKS + 2 * LIGHT_INTERVAL_TICKS,
            PRE_START_TICKS + 3 * LIGHT_INTERVAL_TICKS,
            PRE_START_TICKS + 4 * LIGHT_INTERVAL_TICKS,
        ];
        let lights_out_at = lights_on_at[4] + hold_ticks;

        let field: [FieldDriver; AI_CAR_COUNT] = roster::ai_field(config.team);

        // Player on their grid slot.
        let player_grid_slot = grid_slot_pose(&track, slots[0]);
        let player_grid = (player_grid_slot.x, player_grid_slot.z);
        let mut player = Session::new(
            track.clone(),
            SessionConfig {
                preset: config.preset,
                calibration: config.calibration,
                substeps: config.substeps,
                seed: config.seed,
                weather: config.weather,
                compound: config.compound,
            },
        );
        player.place_car(
            player_grid_slot.x,
            player_grid_slot.z,
            player_grid_slot.yaw,
            0.0,
            1,
        );
        player.set_grid_start(true);
        // Races use track-limit strikes and a race-time reset penalty instead
        // of timed-session lap invalidation and a lap-time reset penalty.
        player.set_lap_invalidation(false);
        player.set_reset_penalty_ms(0);

        // AI cars on their grid slots, on the Compound rule (Dry: Short ->
        // soft, Standard/Full -> medium; wet presets force intermediates or
        // wets).
        let ai_compound = ai_starting_compound(config.weather, config.distance);
        let mut ai = Vec::with_capacity(AI_CAR_COUNT);
        let mut locs = [CarLoc::default(); RACE_CAR_COUNT];
        locs[0] = CarLoc {
            s_m: player_grid_slot.s_m,
            d_m: player_grid_slot.lateral_m,
            speed_ms: 0.0,
            on_track: true,
        };
        for (driver_index, driver_slot) in slots[1..].iter().enumerate() {
            let slot = grid_slot_pose(&track, *driver_slot);
            let mut car = Car::new(CarParams::spec_2026());
            car.set_weather(config.weather);
            car.fit_compound(ai_compound);
            car.place_at_speed(slot.x, slot.z, slot.yaw, 0.0, 1);
            let mut rng = ai_driver_rng(config.seed, driver_index);
            let driver =
                AiDriver::new(config.difficulty, &mut rng, &track.pack().corners, length_m);
            let reaction_s =
                config.difficulty.reaction_delay_s() + rng.range(0.0, AI_REACTION_SPREAD_S);
            let reaction_ticks = (reaction_s * 1000.0 / TICK_MS as f64).round() as u64;
            let track_point = track.project_near(slot.x, slot.z, slot.s_m);
            locs[1 + driver_index] = CarLoc {
                s_m: track_point.s,
                d_m: track_point.d,
                speed_ms: 0.0,
                on_track: true,
            };
            ai.push(AiCar {
                name: field[driver_index].name,
                team: field[driver_index].team,
                driver,
                rng,
                car,
                substeps: config.substeps,
                track_point,
                launch_at_tick: lights_out_at + reaction_ticks,
                grid_roll_off_done: false,
                laps_completed: 0,
                lap_start_race_tick: 0,
                last_lap_ms: None,
                best_lap_ms: None,
                finish_time_ms: None,
                pit_stage: AiPitStage::OnTrack,
                pit_requested: false,
                pit_box_slot: 0,
                pit_stop_ticks: 0,
                pit_stops: 0,
                off_track: false,
                off_track_ticks: 0,
                last_controls: CarControls::default(),
            });
        }
        let mut ai_iter = ai.into_iter();
        let ai =
            [(); AI_CAR_COUNT].map(|_| ai_iter.next().expect("19 AI cars were built for the grid"));

        Self {
            track,
            config,
            total_laps,
            player,
            player_grid,
            player_launch: PlayerLaunch {
                rev_rpm: LAUNCH_IDLE_RPM,
                clutch_out: false,
                brake_was_held: false,
                moved_before_start: false,
            },
            player_finish_time_ms: None,
            player_pit_stops: 0,
            player_was_stopped: false,
            player_off_track_ticks: 0,
            contacts: [0; RACE_CAR_COUNT],
            penalties: [CarPenaltyState::default(); RACE_CAR_COUNT],
            contact_active: [[false; RACE_CAR_COUNT]; RACE_CAR_COUNT],
            contact_ready_tick: [[0; RACE_CAR_COUNT]; RACE_CAR_COUNT],
            last_notice: None,
            player_roll_off_done: false,
            ai,
            lights_on_at,
            lights_out_at,
            phase: RacePhase::PreStart,
            tick: 0,
            race_start_tick: 0,
            jump_start_tick: None,
            locs,
        }
    }

    pub fn config(&self) -> RaceConfig {
        self.config
    }

    pub fn track(&self) -> &TrackGeometry {
        &self.track
    }

    pub fn total_laps(&self) -> u32 {
        self.total_laps
    }

    /// Red lights lit at session tick `t` (0 before the first light, 1..=5).
    fn lights_lit_at(&self, t: u64) -> u8 {
        let mut lit = 0u8;
        for on in self.lights_on_at {
            if t >= on {
                lit += 1;
            }
        }
        lit
    }

    /// Diagnostic/test helper: puts every car at the start of the final lap on
    /// the grid, so the next line crossing ends the race. Used by the
    /// debug-build terminal test hook and headless classification tests.
    pub fn start_on_final_lap(&mut self) {
        if self.total_laps == 0 {
            return;
        }
        for car in &mut self.ai {
            car.laps_completed = self.total_laps - 1;
            car.lap_start_race_tick = 0;
            car.grid_roll_off_done = true;
            car.last_lap_ms = None;
            car.best_lap_ms = None;
            car.finish_time_ms = None;
        }
        self.player.set_laps_completed(self.total_laps - 1);
        self.player_roll_off_done = true;
        self.penalties = [CarPenaltyState::default(); RACE_CAR_COUNT];
        self.contact_active = [[false; RACE_CAR_COUNT]; RACE_CAR_COUNT];
        self.contact_ready_tick = [[0; RACE_CAR_COUNT]; RACE_CAR_COUNT];
        self.last_notice = None;
    }

    /// Diagnostic/test helper: shortens the five-second pre-start window, the
    /// red-light sequence and the hold to nothing, so the next tick is lights
    /// out. AI reaction delays still apply from that tick. Used by debug-build
    /// terminal test hooks; production play never calls it.
    pub fn skip_start_sequence(&mut self) {
        let old_lights_out = self.lights_out_at;
        self.lights_on_at = [0; 5];
        self.lights_out_at = 0;
        for car in &mut self.ai {
            car.launch_at_tick = car.launch_at_tick.saturating_sub(old_lights_out);
        }
        self.tick = 0;
    }

    /// Scenario setup helper for tests and diagnostic hooks: places the
    /// player's car on the circuit at station `s_m` (metres), signed lateral
    /// offset `d_m` (positive left), heading offset `yaw_offset_rad` from the
    /// track tangent, at `speed_ms` in `gear`. Keeps the race clock, AI cars
    /// and penalties; the player's lap clock restarts as in `Session::place_car`.
    pub fn place_player(
        &mut self,
        s_m: f64,
        d_m: f64,
        yaw_offset_rad: f64,
        speed_ms: f64,
        gear: i8,
    ) {
        let frame = self.track.frame(s_m);
        let x = frame.x + frame.left_x * d_m;
        let z = frame.z + frame.left_z * d_m;
        let yaw = frame.tangent_z.atan2(frame.tangent_x) + yaw_offset_rad;
        self.player.place_car(x, z, yaw, speed_ms, gear);
        if self.phase == RacePhase::Racing {
            self.player_launch.clutch_out = true;
        }
        let snap = self.player.snapshot();
        self.locs[0] = CarLoc {
            s_m: snap.s_m,
            d_m: snap.d_m,
            speed_ms: snap.speed_kmh / 3.6,
            on_track: snap.pit_phase == PitPhase::OnTrack,
        };
    }

    /// Scenario setup helper for tests and diagnostic hooks: places AI car
    /// `car_index` (1..=19) on the circuit at station `s_m`, signed lateral
    /// offset `d_m`, heading offset `yaw_offset_rad` from the track tangent,
    /// at `speed_ms` in `gear`. Placing it inside the pit corridor off the
    /// track ribbon puts it in the pit lane (`InLane`); otherwise it is on
    /// track. Keeps the race clock, penalties and the car's timing.
    pub fn place_ai_car(
        &mut self,
        car_index: usize,
        s_m: f64,
        d_m: f64,
        yaw_offset_rad: f64,
        speed_ms: f64,
        gear: i8,
    ) {
        if !(1..RACE_CAR_COUNT).contains(&car_index) {
            return;
        }
        let index = car_index - 1;
        let frame = self.track.frame(s_m);
        let x = frame.x + frame.left_x * d_m;
        let z = frame.z + frame.left_z * d_m;
        let yaw = frame.tangent_z.atan2(frame.tangent_x) + yaw_offset_rad;
        let track_point = self.track.project_near(x, z, s_m);
        let in_corridor = self.track.in_pit_corridor(x, z);
        let off_ribbon = !self.track.is_on_track(track_point.s, track_point.d);
        let car = &mut self.ai[index];
        car.car.place_at_speed(x, z, yaw, speed_ms, gear);
        car.track_point = track_point;
        if in_corridor && off_ribbon {
            car.pit_stage = AiPitStage::InLane;
            car.pit_box_slot = AI_PIT_BOX_SLOTS[index.min(AI_PIT_BOX_SLOTS.len() - 1)];
            car.pit_stop_ticks = 0;
        } else {
            car.pit_stage = AiPitStage::OnTrack;
            car.pit_box_slot = 0;
        }
        self.locs[car_index] = CarLoc {
            s_m: track_point.s,
            d_m: track_point.d,
            speed_ms: car.car.speed(),
            on_track: !car.pit_stage.in_lane(),
        };
    }

    /// Advances the race by one fixed 2 ms tick with the player's canonical
    /// actions. Does nothing once the race has finished.
    pub fn tick(&mut self, actions: ActionState) {
        if self.phase == RacePhase::Finished {
            return;
        }
        let dt = TICK_MS as f64 / 1000.0;
        self.tick += 1;
        let t = self.tick;

        if t < self.lights_out_at {
            self.tick_before_lights(actions, t);
            self.refresh_locs();
            return;
        }

        let lights_out_now = !matches!(self.phase, RacePhase::Racing | RacePhase::Finished);
        if lights_out_now {
            self.phase = RacePhase::Racing;
            self.race_start_tick = t;
            if !self.player_launch.clutch_out {
                let outcome = if self.config.preset.assists().launch_assist {
                    LaunchOutcome::Clean
                } else {
                    launch_outcome(self.player_launch.rev_rpm)
                };
                self.player.begin_launch(outcome);
                self.player_launch.clutch_out = true;
            }
            // Jump-start penalty is served at lights out, when the race starts.
            if self.jump_start_tick.is_some() {
                self.award_penalty(0, PenaltyKind::JumpStart);
            }
        }
        let race_tick = t - self.race_start_tick;

        // Overtake Mode: feed the gap to the car ahead from live positions.
        self.feed_overtake_gap();

        // Player under the production session rules.
        let player_prev_s = self.locs[0].s_m;
        if actions.reset() {
            self.award_penalty(0, PenaltyKind::ResetToTrack);
        }
        self.player.tick(actions);
        let player_snap = self.player.snapshot();
        if !self.player_roll_off_done
            && !(lights_out_now && self.player_launch.moved_before_start)
            && player_prev_s > 0.75 * self.track.length_m()
            && player_snap.s_m < 0.25 * self.track.length_m()
        {
            self.player_roll_off_done = true;
        }
        if player_snap.off_track {
            self.player_off_track_ticks += 1;
        }
        if player_snap.pit_phase == PitPhase::Stopped {
            self.player_was_stopped = true;
        } else if player_snap.pit_phase == PitPhase::Released && self.player_was_stopped {
            self.player_pit_stops = self.player_pit_stops.saturating_add(1);
            self.player_was_stopped = false;
        }
        if lights_out_now && self.player_launch.moved_before_start {
            self.player.reset_lap_timing();
            self.player_roll_off_done = false;
        }
        self.update_player_penalties();

        // AI cars: every controller sees the same start-of-tick locations.
        let locs = self.locs;
        for index in 0..AI_CAR_COUNT {
            let mut occupied = [false; 21];
            for (other_index, other) in self.ai.iter().enumerate() {
                if other_index != index && other.pit_stage != AiPitStage::OnTrack {
                    let slot = usize::from(other.pit_box_slot);
                    if slot < occupied.len() {
                        occupied[slot] = true;
                    }
                }
            }
            let total_laps = self.total_laps;
            let weather = self.config.weather;
            let corners = &self.track.pack().corners;
            let track = &self.track;
            let car = &mut self.ai[index];
            car.tick(
                track,
                corners,
                &locs,
                index + 1,
                t,
                race_tick,
                total_laps,
                weather,
                &occupied,
                dt,
            );
        }
        self.update_ai_penalties();

        // Car-to-car contact impulses and Aero damage.
        self.resolve_contacts();

        // Race end: the player crosses the line on the final lap.
        let after = self.player.snapshot();
        let player_laps = after.lap.saturating_sub(1);
        if player_laps >= self.total_laps {
            self.phase = RacePhase::Finished;
            self.player_finish_time_ms = Some(race_tick * TICK_MS);
        }
        self.refresh_locs();
    }

    /// Pre-start window and red lights sequence: free-revving engines, clutch
    /// and jump-start detection. The player's car only moves if the Advanced
    /// driver releases the clutch (brake key) early; the Beginner launch
    /// assist holds the car and releases it automatically at lights out.
    fn tick_before_lights(&mut self, actions: ActionState, t: u64) {
        let dt = TICK_MS as f64 / 1000.0;
        let assisted = self.config.preset.assists().launch_assist;
        let lit = self.lights_lit_at(t);
        if assisted {
            // Launch assist: holds optimal revs and the clutch until lights out.
            self.player_launch.rev_rpm =
                approach_rev(self.player_launch.rev_rpm, LAUNCH_ASSIST_RPM, dt);
        } else if !self.player_launch.clutch_out {
            let brake = actions.brake();
            if brake {
                self.player_launch.brake_was_held = true;
            }
            let target = if actions.throttle() {
                LAUNCH_FULL_REV_RPM
            } else if actions.half_throttle() {
                LAUNCH_HALF_REV_RPM
            } else {
                LAUNCH_IDLE_RPM
            };
            self.player_launch.rev_rpm = approach_rev(self.player_launch.rev_rpm, target, dt);
            if self.player_launch.brake_was_held && !brake {
                let outcome = launch_outcome(self.player_launch.rev_rpm);
                self.player.begin_launch(outcome);
                self.player_launch.clutch_out = true;
            }
        }
        if self.player_launch.clutch_out {
            self.player_launch.moved_before_start = true;
            self.player.tick(actions);
            if lit >= JUMP_START_MIN_LIGHT && self.jump_start_tick.is_none() {
                let snap = self.player.snapshot();
                let moved = (snap.x - self.player_grid.0).hypot(snap.z - self.player_grid.1)
                    > JUMP_START_MOVE_M
                    || snap.speed_kmh > JUMP_START_SPEED_KMH;
                if moved {
                    self.jump_start_tick = Some(t);
                }
            }
        }
        self.phase = if lit == 0 {
            RacePhase::PreStart
        } else {
            RacePhase::Lights { lit }
        };
        // AI cars wait on the grid during the start sequence; nothing steps.
        for car in &mut self.ai {
            car.last_controls = CarControls::default();
        }
    }

    /// Adds a penalty's time to `car`'s final race time and posts a HUD notice.
    fn award_penalty(&mut self, car: usize, kind: PenaltyKind) {
        let time_ms = kind.time_ms();
        let state = &mut self.penalties[car];
        state.penalty_ms = state.penalty_ms.saturating_add(time_ms);
        self.last_notice = Some(PenaltyNotice {
            kind,
            car: car as u8,
            time_ms,
            tick: self.tick,
        });
    }

    /// Rising-edge track-limit rule for one car: each excursion from on track
    /// to out of track is one strike; the first strike warns, the third and
    /// every later strike adds `TRACK_LIMITS_PENALTY_MS`.
    fn record_track_limit_state(&mut self, car: usize, off_track: bool) {
        let was_off = self.penalties[car].off_track;
        self.penalties[car].off_track = off_track;
        if !off_track || was_off {
            return;
        }
        let strikes = self.penalties[car].track_limit_strikes.saturating_add(1);
        self.penalties[car].track_limit_strikes = strikes;
        if strikes == 1 {
            self.award_penalty(car, PenaltyKind::TrackLimitsWarning);
        } else if strikes >= TRACK_LIMITS_PENALTY_STRIKE {
            self.award_penalty(car, PenaltyKind::TrackLimits);
        }
    }

    /// Rising-edge pit-lane speeding rule for one car: one penalty per
    /// speeding episode while the car is over the limit on dedicated lane
    /// tarmac (off the track ribbon, inside the pit corridor).
    fn record_pit_speeding_state(&mut self, car: usize, speeding: bool) {
        if !speeding {
            self.penalties[car].pit_speeding = false;
            return;
        }
        if self.penalties[car].pit_speeding {
            return;
        }
        self.penalties[car].pit_speeding = true;
        self.award_penalty(car, PenaltyKind::PitSpeeding);
    }

    /// Race control checks for the player after its tick: track-limit strike
    /// and pit-lane speeding. Beginner's Pit Assist owns the throttle in the
    /// pit lane (and brakes automatically), so a Beginner is not penalised for
    /// Pit Assist's speed settling.
    fn update_player_penalties(&mut self) {
        let snap = self.player.snapshot();
        self.record_track_limit_state(0, snap.off_track);
        let limit_kmh = self.track.pit_lane_speed_limit_kmh();
        let in_lane = snap.pit_phase != PitPhase::OnTrack;
        let dedicated_lane = in_lane
            && !self.track.is_on_track(snap.s_m, snap.d_m)
            && self.track.in_pit_corridor(snap.x, snap.z);
        let exempt = self.config.preset.assists().pit_assist;
        let speeding =
            dedicated_lane && !exempt && snap.speed_kmh > limit_kmh + PIT_SPEEDING_TOLERANCE_KMH;
        self.record_pit_speeding_state(0, speeding);
    }

    /// Race control checks for the 19 AI cars after their ticks. AI cars
    /// follow the same track-limit and pit-speeding rules as the player.
    fn update_ai_penalties(&mut self) {
        let limit_kmh = self.track.pit_lane_speed_limit_kmh();
        for index in 0..AI_CAR_COUNT {
            let car = &self.ai[index];
            let off_track = car.off_track;
            let dedicated_lane = car.pit_stage.in_lane()
                && !self.track.is_on_track(car.track_point.s, car.track_point.d)
                && self.track.in_pit_corridor(car.car.state.x, car.car.state.y);
            let speeding =
                dedicated_lane && car.car.speed_kmh() > limit_kmh + PIT_SPEEDING_TOLERANCE_KMH;
            self.record_track_limit_state(1 + index, off_track);
            self.record_pit_speeding_state(1 + index, speeding);
        }
    }

    /// Feeds the player's Overtake Mode the live gap in seconds to the nearest
    /// car ahead (None when the player leads).
    fn feed_overtake_gap(&mut self) {
        let snap = self.player.snapshot();
        let length = self.track.length_m();
        let player_laps = snap.lap.saturating_sub(1);
        let player_progress =
            race_progress(player_laps, snap.s_m, self.player_roll_off_done, length);
        let mut best: Option<f64> = None;
        for car in &self.ai {
            let progress = race_progress(
                car.laps_completed,
                car.track_point.s,
                car.grid_roll_off_done,
                length,
            );
            let ahead = progress - player_progress;
            if ahead > 0.0 && best.is_none_or(|current| ahead < current) {
                best = Some(ahead);
            }
        }
        let gap_s = best.map(|ahead| ahead / (snap.speed_kmh / 3.6).max(15.0));
        self.player.set_car_ahead_gap_s(gap_s);
    }

    /// Rebuilds the start-of-next-tick location cache for all 20 cars.
    fn refresh_locs(&mut self) {
        let snap = self.player.snapshot();
        self.locs[0] = CarLoc {
            s_m: snap.s_m,
            d_m: snap.d_m,
            speed_ms: snap.speed_kmh / 3.6,
            on_track: snap.pit_phase == PitPhase::OnTrack,
        };
        for (index, car) in self.ai.iter().enumerate() {
            self.locs[1 + index] = CarLoc {
                s_m: car.track_point.s,
                d_m: car.track_point.d,
                speed_ms: car.car.speed(),
                on_track: !car.pit_stage.in_lane(),
            };
        }
    }

    /// Resolves car-to-car contact for every pair of cars on the circuit:
    /// separates overlapping bodies, applies a restitution impulse along the
    /// contact normal and Aero damage above the impact threshold.
    fn resolve_contacts(&mut self) {
        let player_snap = self.player.snapshot();
        let mut bodies = [ContactBody {
            x: 0.0,
            z: 0.0,
            yaw: 0.0,
            vx: 0.0,
            vz: 0.0,
            in_pit: false,
        }; RACE_CAR_COUNT];
        {
            let speed = player_snap.speed_kmh / 3.6;
            let (sin_yaw, cos_yaw) = player_snap.yaw.sin_cos();
            bodies[0] = ContactBody {
                x: player_snap.x,
                z: player_snap.z,
                yaw: player_snap.yaw,
                vx: speed * cos_yaw,
                vz: speed * sin_yaw,
                in_pit: player_snap.pit_phase != PitPhase::OnTrack,
            };
        }
        for (index, car) in self.ai.iter().enumerate() {
            let s = &car.car.state;
            let (sin_yaw, cos_yaw) = s.yaw.sin_cos();
            bodies[1 + index] = ContactBody {
                x: s.x,
                z: s.y,
                yaw: s.yaw,
                vx: s.u * cos_yaw - s.v * sin_yaw,
                vz: s.u * sin_yaw + s.v * cos_yaw,
                in_pit: car.pit_stage.in_lane(),
            };
        }
        let initial = bodies;
        let mut closing = [0.0_f64; RACE_CAR_COUNT];
        for a in 0..RACE_CAR_COUNT {
            for b in (a + 1)..RACE_CAR_COUNT {
                if bodies[a].in_pit || bodies[b].in_pit {
                    self.contact_active[a][b] = false;
                    continue;
                }
                let dx = bodies[a].x - bodies[b].x;
                let dz = bodies[a].z - bodies[b].z;
                let overlap = if dx * dx + dz * dz > CONTACT_REACH_M * CONTACT_REACH_M {
                    None
                } else {
                    deepest_overlap(&bodies[a], &bodies[b])
                };
                let was_active = self.contact_active[a][b];
                self.contact_active[a][b] = overlap.is_some();
                let Some((nx, nz, penetration)) = overlap else {
                    continue;
                };
                self.contacts[a] = self.contacts[a].saturating_add(1);
                self.contacts[b] = self.contacts[b].saturating_add(1);
                let half = 0.5 * penetration;
                bodies[a].x += nx * half;
                bodies[a].z += nz * half;
                bodies[b].x -= nx * half;
                bodies[b].z -= nz * half;
                let closing_velocity =
                    (bodies[a].vx - bodies[b].vx) * nx + (bodies[a].vz - bodies[b].vz) * nz;
                if closing_velocity < 0.0 {
                    let closing_speed = -closing_velocity;
                    // A new contact episode is a collision: the car with the
                    // larger speed towards the other is at fault (+5 s, or
                    // +10 s when the closing speed is a heavy hit).
                    if !was_active && self.tick >= self.contact_ready_tick[a][b] {
                        let approach_a = -(bodies[a].vx * nx + bodies[a].vz * nz);
                        let approach_b = bodies[b].vx * nx + bodies[b].vz * nz;
                        let fault = if approach_a > approach_b { a } else { b };
                        let kind = if closing_speed >= AERO_DAMAGE_HEAVY_IMPACT_MS {
                            PenaltyKind::HeavyCollision
                        } else {
                            PenaltyKind::Collision
                        };
                        self.award_penalty(fault, kind);
                        self.contact_ready_tick[a][b] = self.tick + CONTACT_PENALTY_COOLDOWN_TICKS;
                    }
                    // Equal masses: each car changes velocity by (1 + e) / 2 * closing.
                    let dv = 0.5 * (1.0 + CONTACT_RESTITUTION) * closing_speed;
                    bodies[a].vx += nx * dv;
                    bodies[a].vz += nz * dv;
                    bodies[b].vx -= nx * dv;
                    bodies[b].vz -= nz * dv;
                    closing[a] = closing[a].max(closing_speed);
                    closing[b] = closing[b].max(closing_speed);
                }
            }
        }
        for index in 0..RACE_CAR_COUNT {
            let body = bodies[index];
            let start = initial[index];
            let closing_speed = closing[index];
            let changed = body.x != start.x
                || body.z != start.z
                || body.vx != start.vx
                || body.vz != start.vz;
            if !changed && closing_speed < AERO_DAMAGE_MIN_IMPACT_MS {
                continue;
            }
            let dvx = body.vx - start.vx;
            let dvz = body.vz - start.vz;
            let dx = body.x - start.x;
            let dz = body.z - start.z;
            if index == 0 {
                if changed {
                    self.player.apply_contact(closing_speed, dvx, dvz, dx, dz);
                }
            } else {
                let car = &mut self.ai[index - 1];
                if changed {
                    car.car.apply_world_impulse(dvx, dvz, dx, dz);
                }
                if closing_speed >= AERO_DAMAGE_MIN_IMPACT_MS {
                    car.car.apply_impact(closing_speed);
                }
                if changed {
                    let near_s = car.track_point.s;
                    car.track_point =
                        self.track
                            .project_near(car.car.state.x, car.car.state.y, near_s);
                }
            }
        }
    }

    /// Snapshot of the race for the HUD, presenters and tests.
    pub fn snapshot(&self) -> RaceSnapshot {
        let length = self.track.length_m();
        let mut player_snap = self.player.snapshot();
        let before_lights = matches!(self.phase, RacePhase::PreStart | RacePhase::Lights { .. });
        let lights_lit = match self.phase {
            RacePhase::Lights { lit } => lit,
            _ => 0,
        };
        if before_lights {
            player_snap.rpm = self.player_launch.rev_rpm;
            player_snap.gear = 1;
            player_snap.current_lap_ms = 0;
            player_snap.last_lap_ms = None;
            player_snap.best_lap_ms = None;
            player_snap.sector_times = [None; 3];
            player_snap.delta_ms = None;
            if !self.player_launch.clutch_out {
                player_snap.speed_kmh = 0.0;
                player_snap.throttle = 0.0;
                player_snap.brake = 0.0;
            }
        }
        let player_laps = player_snap.lap.saturating_sub(1);
        let mut cars = [RaceCarSnapshot {
            index: 0,
            is_player: true,
            name: "",
            team: 0,
            team_name: "",
            x: 0.0,
            z: 0.0,
            yaw: 0.0,
            s_m: 0.0,
            d_m: 0.0,
            speed_kmh: 0.0,
            steer_angle: 0.0,
            gear: 1,
            compound: self.config.compound,
            tyre_wear: 0.0,
            aero_mode: AeroMode::Corner,
            laps_completed: 0,
            position: 1,
            finished: false,
            finish_time_ms: None,
            penalty_ms: 0,
            final_time_ms: None,
            track_limit_strikes: 0,
            last_lap_ms: None,
            best_lap_ms: None,
            gap_ahead_ms: None,
            pit_phase: PitPhase::OnTrack,
            pit_stops: 0,
            in_pit_lane: false,
            off_track: false,
            off_track_ticks: 0,
            wheelspin: false,
            front_lock: false,
            aero_damage: AeroDamage::default(),
            high_wear: false,
            mistakes: 0,
            contacts: 0,
        }; RACE_CAR_COUNT];
        let player_team = roster::selected_team(self.config.team);
        cars[0] = RaceCarSnapshot {
            index: 0,
            is_player: true,
            name: "",
            team: self.config.team,
            team_name: player_team.name,
            x: player_snap.x,
            z: player_snap.z,
            yaw: player_snap.yaw,
            s_m: player_snap.s_m,
            d_m: player_snap.d_m,
            speed_kmh: player_snap.speed_kmh,
            steer_angle: player_snap.steer_angle,
            gear: player_snap.gear,
            compound: player_snap.compound,
            tyre_wear: player_snap.tyre_wear,
            aero_mode: player_snap.aero_mode,
            laps_completed: player_laps,
            position: 1,
            finished: self.player_finish_time_ms.is_some(),
            finish_time_ms: self.player_finish_time_ms,
            penalty_ms: self.penalties[0].penalty_ms,
            final_time_ms: self
                .player_finish_time_ms
                .map(|ms| ms.saturating_add(self.penalties[0].penalty_ms)),
            track_limit_strikes: self.penalties[0].track_limit_strikes,
            last_lap_ms: player_snap.last_lap_ms,
            best_lap_ms: player_snap.best_lap_ms,
            gap_ahead_ms: None,
            pit_phase: player_snap.pit_phase,
            pit_stops: self.player_pit_stops,
            in_pit_lane: player_snap.pit_phase != PitPhase::OnTrack,
            off_track: player_snap.off_track,
            off_track_ticks: self.player_off_track_ticks,
            wheelspin: player_snap.wheelspin,
            front_lock: player_snap.front_lock,
            aero_damage: player_snap.aero_damage,
            high_wear: player_snap.tyre_wear >= HIGH_WEAR_THRESHOLD,
            mistakes: 0,
            contacts: self.contacts[0],
        };
        for (index, car) in self.ai.iter().enumerate() {
            cars[1 + index] = RaceCarSnapshot {
                index: (1 + index) as u8,
                is_player: false,
                name: car.name,
                team: car.team,
                team_name: roster::selected_team(car.team).name,
                x: car.car.state.x,
                z: car.car.state.y,
                yaw: car.car.state.yaw,
                s_m: car.track_point.s,
                d_m: car.track_point.d,
                speed_kmh: car.car.speed_kmh(),
                steer_angle: car.last_controls.steer_angle,
                gear: car.car.state.gear,
                compound: car.car.compound,
                tyre_wear: car.car.tyre_wear,
                aero_mode: car.car.state.aero_mode,
                laps_completed: car.laps_completed,
                position: 1,
                finished: car.finish_time_ms.is_some(),
                finish_time_ms: car.finish_time_ms,
                penalty_ms: self.penalties[1 + index].penalty_ms,
                final_time_ms: car
                    .finish_time_ms
                    .map(|ms| ms.saturating_add(self.penalties[1 + index].penalty_ms)),
                track_limit_strikes: self.penalties[1 + index].track_limit_strikes,
                last_lap_ms: car.last_lap_ms,
                best_lap_ms: car.best_lap_ms,
                gap_ahead_ms: None,
                pit_phase: car.pit_stage.snapshot_phase(),
                pit_stops: car.pit_stops,
                in_pit_lane: car.pit_stage.in_lane(),
                off_track: car.off_track,
                off_track_ticks: car.off_track_ticks,
                wheelspin: ai_wheelspin(&car.car, car.last_controls.throttle),
                front_lock: ai_front_lock(&car.car),
                aero_damage: car.car.aero_damage,
                high_wear: car.car.tyre_wear >= HIGH_WEAR_THRESHOLD,
                mistakes: car.driver.mistakes_started(),
                contacts: self.contacts[1 + index],
            };
        }

        // Running order: finished cars by final time including penalties, then
        // unfinished cars by progress from the grid (laps completed, then
        // distance along the lap; the roll-off crossing keeps progress continuous).
        let mut progress = [0.0_f64; RACE_CAR_COUNT];
        progress[0] = race_progress(
            player_laps,
            player_snap.s_m,
            self.player_roll_off_done,
            length,
        );
        for (index, car) in self.ai.iter().enumerate() {
            progress[1 + index] = race_progress(
                car.laps_completed,
                car.track_point.s,
                car.grid_roll_off_done,
                length,
            );
        }
        let mut order: [u8; RACE_CAR_COUNT] = std::array::from_fn(|index| index as u8);
        order.sort_by(|&a, &b| {
            let ia = usize::from(a);
            let ib = usize::from(b);
            compare_running(&cars[ia], &cars[ib])
                .then_with(|| progress[ib].total_cmp(&progress[ia]))
                .then_with(|| a.cmp(&b))
        });
        for (rank, &car_index) in order.iter().enumerate() {
            cars[usize::from(car_index)].position = (rank + 1) as u8;
        }
        for rank in 1..RACE_CAR_COUNT {
            let ahead_index = usize::from(order[rank - 1]);
            let me_index = usize::from(order[rank]);
            let ahead = cars[ahead_index];
            let me = cars[me_index];
            let gap = match (ahead.final_time_ms, me.final_time_ms) {
                (Some(ahead_ms), Some(me_ms)) => Some(me_ms.saturating_sub(ahead_ms)),
                (Some(_), None) => None,
                _ => {
                    let distance = (progress[ahead_index] - progress[me_index]).max(0.0);
                    let speed = (me.speed_kmh / 3.6).max(25.0);
                    Some((distance / speed * 1000.0).round() as u64)
                }
            };
            cars[me_index].gap_ahead_ms = gap;
        }

        let mut fastest_lap_ms: Option<u64> = None;
        let mut fastest_lap_car: Option<u8> = None;
        for car in &cars {
            if let Some(lap) = car.best_lap_ms
                && fastest_lap_ms.is_none_or(|best| lap < best)
            {
                fastest_lap_ms = Some(lap);
                fastest_lap_car = Some(car.index);
            }
        }

        let race_time_ms = if before_lights {
            0
        } else {
            (self.tick - self.race_start_tick) * TICK_MS
        };
        let pre_start_remaining_ms = if self.phase == RacePhase::PreStart {
            self.lights_on_at[0]
                .saturating_sub(self.tick)
                .saturating_mul(TICK_MS)
        } else {
            0
        };
        let launch_rpm = self.player_launch.rev_rpm;
        RaceSnapshot {
            tick: self.tick,
            phase: self.phase,
            race_time_ms,
            total_laps: self.total_laps,
            distance: self.config.distance,
            difficulty: self.config.difficulty,
            weather: self.config.weather,
            player: player_snap,
            cars,
            order,
            player_position: cars[0].position,
            player_gap_ahead_ms: cars[0].gap_ahead_ms,
            lights_lit,
            pre_start_remaining_ms,
            launch_rpm,
            launch_band: before_lights
                && (LAUNCH_OPTIMAL_LOW_RPM..=LAUNCH_OPTIMAL_HIGH_RPM).contains(&launch_rpm),
            jump_start: self.jump_start_tick.is_some(),
            jump_start_tick: self.jump_start_tick,
            fastest_lap_ms,
            fastest_lap_car,
            last_notice: self.last_notice,
        }
    }
}

impl AiCar {
    /// One tick of AI driving: wait for the reaction delay, steer for the pit
    /// lane when a stop is due, or race on the circuit.
    #[allow(
        clippy::too_many_arguments,
        reason = "the AI tick needs the track, all car locations, timing, race length, weather and reserved pits"
    )]
    fn tick(
        &mut self,
        track: &TrackGeometry,
        corners: &[crate::track::Corner],
        locs: &[CarLoc; RACE_CAR_COUNT],
        car_index: usize,
        t: u64,
        race_tick: u64,
        total_laps: u32,
        weather: WeatherPreset,
        occupied_boxes: &[bool; 21],
        dt: f64,
    ) {
        if t < self.launch_at_tick {
            self.last_controls = CarControls::default();
            return;
        }
        let length = track.length_m();
        // Pit request once Tyre wear reaches the high-wear threshold.
        if self.pit_stage == AiPitStage::OnTrack
            && !self.pit_requested
            && self.laps_completed < total_laps
            && ai_requests_pit(&self.car)
        {
            self.pit_requested = true;
        }
        // Begin the pit approach when due, with a pit box still free and at
        // least one more lap left after this one (no pointless last-lap stop).
        if self.pit_stage == AiPitStage::OnTrack
            && self.pit_requested
            && self.laps_completed + 1 < total_laps
        {
            let entry_s = track.pack().pit_lane.entry_s_m;
            let delta = wrap_delta(entry_s - self.track_point.s, length);
            if (0.0..=AI_PIT_APPROACH_M).contains(&delta)
                && let Some(slot) = free_ai_pit_box(occupied_boxes)
            {
                self.pit_stage = AiPitStage::Approaching;
                self.pit_box_slot = slot;
            }
        }
        // Abort an approach that missed the entry: try again next lap.
        if self.pit_stage == AiPitStage::Approaching {
            let entry_s = track.pack().pit_lane.entry_s_m;
            let delta = wrap_delta(entry_s - self.track_point.s, length);
            if delta < -5.0 {
                self.pit_stage = AiPitStage::OnTrack;
                self.pit_box_slot = 0;
                self.pit_requested = false;
            }
        }

        let (controls, assists) = if self.pit_stage == AiPitStage::OnTrack {
            let output = self.driver.on_track(
                &self.car,
                track,
                self.track_point.s,
                self.track_point.d,
                locs,
                car_index,
                dt,
            );
            self.car.state.aero_mode = output.aero_mode;
            (output.controls, output.assists)
        } else {
            self.pit_controls(track, total_laps, weather, dt)
        };
        self.last_controls = controls;

        // Physics step, wall contact, lap timing and pit-box stop timing.
        self.car.step(&controls, &assists, dt, self.substeps);
        let prev_s = self.track_point.s;
        let mut after = project_ai(track, self.car.state.x, self.car.state.y, prev_s);
        let x = self.car.state.x;
        let z = self.car.state.y;
        let in_corridor =
            self.pit_stage.in_lane() || in_pit_zone(track, after.s) && track.in_pit_corridor(x, z);
        if !in_corridor {
            after = resolve_ai_wall(&mut self.car, track, after);
        }
        let touches_track = track.car_touches_track(
            self.car.state.x,
            self.car.state.y,
            self.car.state.yaw,
            Some(prev_s),
        );
        self.off_track = !touches_track && !in_corridor;
        if self.off_track {
            self.off_track_ticks += 1;
        }
        if prev_s > 0.75 * length && after.s < 0.25 * length && !self.grid_roll_off_done {
            // Roll-off from the grid to the start line: not a completed lap.
            self.grid_roll_off_done = true;
        } else if prev_s > 0.75 * length && after.s < 0.25 * length {
            let lap_ms = race_tick * TICK_MS - self.lap_start_race_tick * TICK_MS;
            self.laps_completed += 1;
            self.last_lap_ms = Some(lap_ms);
            self.best_lap_ms = Some(self.best_lap_ms.map_or(lap_ms, |best| best.min(lap_ms)));
            self.lap_start_race_tick = race_tick;
            if self.laps_completed == total_laps && self.finish_time_ms.is_none() {
                self.finish_time_ms = Some(race_tick * TICK_MS);
            }
            self.driver.plan_lap(&mut self.rng, corners, length);
        }
        self.track_point = after;
    }

    /// Controls for an AI car in its pit approach or pit visit.
    fn pit_controls(
        &mut self,
        track: &TrackGeometry,
        total_laps: u32,
        weather: WeatherPreset,
        dt: f64,
    ) -> (CarControls, Assists) {
        let _ = dt;
        let assists = Assists {
            traction_control: true,
            abs: true,
            ..Assists::default()
        };
        let speed = self.car.speed();
        let limit_ms = track.pit_lane_speed_limit_kmh() / 3.6;
        let lane = track.project_pit_lane(self.car.state.x, self.car.state.y);
        let lane_len = track.pit_lane_samples().length_m();
        let length = track.length_m();
        let on_ribbon = track.is_on_track(self.track_point.s, self.track_point.d);
        let in_corridor = track.in_pit_corridor(self.car.state.x, self.car.state.y);
        let x = self.car.state.x;
        let z = self.car.state.y;
        let entry_s = track.pack().pit_lane.entry_s_m;
        let delta = wrap_delta(entry_s - self.track_point.s, length);

        match self.pit_stage {
            AiPitStage::OnTrack => (CarControls::default(), assists),
            AiPitStage::Approaching => {
                if in_corridor && (!on_ribbon || track.in_pit_entry(x, z)) {
                    self.pit_stage = AiPitStage::InLane;
                    self.pit_stop_ticks = 0;
                }
                let lane_s = (delta + 16.0).clamp(0.0, lane_len);
                let frame = track.pit_lane_frame(lane_s);
                let steer = steer_to_point(&self.car, frame.x, frame.z);
                let target_ms = if delta < 0.0 {
                    (limit_ms * limit_ms + 2.0 * AI_PIT_APPROACH_DECEL_MS2 * (-delta)).sqrt()
                } else {
                    limit_ms
                };
                let (throttle, brake) = ai_pedals(speed, target_ms);
                self.car.state.aero_mode =
                    aero_mode_for(track, self.track_point.s, throttle, brake);
                let controls = with_gear_shift(
                    &self.car,
                    CarControls {
                        throttle,
                        brake,
                        steer_angle: steer,
                        ..CarControls::default()
                    },
                );
                (controls, assists)
            }
            AiPitStage::InLane => {
                let box_s = track
                    .pit_box_lane_s_m(self.pit_box_slot)
                    .unwrap_or(lane.lane_s_m);
                let in_box = (lane.lane_s_m - box_s).abs() <= PIT_BOX_HALF_LENGTH_M
                    && lane.lateral_m.abs() <= PIT_BOX_HALF_WIDTH_M;
                if in_box && self.car.speed_kmh() <= PIT_STOP_MAX_SPEED_KMH {
                    self.pit_stage = AiPitStage::Stopped;
                    self.pit_stop_ticks = 0;
                    let controls = CarControls {
                        brake: AI_PIT_STOP_HOLD_BRAKE,
                        ..CarControls::default()
                    };
                    return (controls, assists);
                }
                let lookahead =
                    (AI_LOOKAHEAD_S * speed).clamp(AI_LOOKAHEAD_MIN_M, AI_LOOKAHEAD_MAX_M);
                let frame = track.pit_lane_frame((lane.lane_s_m + lookahead).min(lane_len));
                let steer = steer_to_point(&self.car, frame.x, frame.z);
                let distance = (box_s - lane.lane_s_m).max(0.0);
                let target_ms = (2.0 * AI_PIT_BOX_DECEL_MS2 * distance).sqrt().min(limit_ms);
                let (throttle, brake) = ai_pedals(speed, target_ms);
                self.car.state.aero_mode = AeroMode::Corner;
                let controls = with_gear_shift(
                    &self.car,
                    CarControls {
                        throttle,
                        brake,
                        steer_angle: steer,
                        ..CarControls::default()
                    },
                );
                (controls, assists)
            }
            AiPitStage::Stopped => {
                self.pit_stop_ticks += 1;
                if self.pit_stop_ticks >= PIT_STOP_TICKS {
                    let remaining_laps = total_laps.saturating_sub(self.laps_completed + 1);
                    let compound = ai_fresh_compound(weather, remaining_laps);
                    self.car.pit_stop(compound);
                    self.pit_stops = self.pit_stops.saturating_add(1);
                    self.pit_stage = AiPitStage::Released;
                    self.pit_requested = false;
                }
                let controls = CarControls {
                    brake: AI_PIT_STOP_HOLD_BRAKE,
                    ..CarControls::default()
                };
                (controls, assists)
            }
            AiPitStage::Released => {
                if lane.lane_s_m >= lane_len - 1.5 {
                    self.pit_stage = AiPitStage::OnTrack;
                    self.pit_box_slot = 0;
                }
                let lookahead =
                    (AI_LOOKAHEAD_S * speed).clamp(AI_LOOKAHEAD_MIN_M, AI_LOOKAHEAD_MAX_M);
                let frame = track.pit_lane_frame((lane.lane_s_m + lookahead).min(lane_len));
                let steer = steer_to_point(&self.car, frame.x, frame.z);
                let (throttle, brake) = ai_pedals(speed, limit_ms);
                self.car.state.aero_mode = AeroMode::Corner;
                let controls = with_gear_shift(
                    &self.car,
                    CarControls {
                        throttle,
                        brake,
                        steer_angle: steer,
                        ..CarControls::default()
                    },
                );
                (controls, assists)
            }
        }
    }
}

/// Free-revving engine speed step towards `target` over `dt`, s.
fn approach_rev(current: f64, target: f64, dt: f64) -> f64 {
    let blend = (dt / LAUNCH_REV_TAU_S).min(1.0);
    let next = current + (target - current) * blend;
    next.clamp(LAUNCH_IDLE_RPM.min(target), LAUNCH_FULL_REV_RPM.max(target))
}

/// Launch result from the engine revs at clutch release.
fn launch_outcome(rev_rpm: f64) -> LaunchOutcome {
    if rev_rpm < LAUNCH_OPTIMAL_LOW_RPM {
        LaunchOutcome::Bog
    } else if rev_rpm > LAUNCH_OPTIMAL_HIGH_RPM {
        LaunchOutcome::OverRev
    } else {
        LaunchOutcome::Clean
    }
}

/// Grid pose for a 1-based slot on `track`.
struct GridPose {
    x: f64,
    z: f64,
    yaw: f64,
    s_m: f64,
    lateral_m: f64,
}

fn grid_slot_pose(track: &TrackGeometry, slot: u8) -> GridPose {
    if let Some(grid) = track
        .pack()
        .grid_slots
        .iter()
        .find(|grid| grid.slot == slot)
    {
        let (_, _, yaw) = track.centerline(grid.s_m);
        return GridPose {
            x: grid.x,
            z: grid.z,
            yaw,
            s_m: grid.s_m,
            lateral_m: grid.lateral_m,
        };
    }
    // Fallback for a pack without the requested slot: use the centreline.
    let (x, z, yaw) = track.centerline(0.0);
    GridPose {
        x,
        z,
        yaw,
        s_m: 0.0,
        lateral_m: 0.0,
    }
}

/// Highest free AI pit box (every box except the player's box 10, furthest
/// from the pit exit first) so earlier arrivals stop further down the lane
/// and later arrivals never have to pass a stopped car.
fn free_ai_pit_box(occupied: &[bool; 21]) -> Option<u8> {
    AI_PIT_BOX_SLOTS
        .iter()
        .rev()
        .copied()
        .find(|slot| !occupied[usize::from(*slot)])
}

/// True when station `s_m` lies near the pit lane entry or exit, where the
/// pit corridor can overlap the circuit ribbon.
fn in_pit_zone(track: &TrackGeometry, s_m: f64) -> bool {
    let length = track.length_m();
    if length <= 0.0 {
        return false;
    }
    let entry = track.pack().pit_lane.entry_s_m;
    let exit = track.pack().pit_lane.exit_s_m;
    let s = s_m.rem_euclid(length);
    let before_entry = (entry - s).rem_euclid(length) <= 90.0;
    let after_exit = (s - exit).rem_euclid(length) <= 160.0;
    before_entry || after_exit
}

/// Local centreline projection for an AI car that moved from `prev_s`:
/// searches only the centreline segments around the previous station (about
/// ±32 m) and falls back to the full projection when the car is far from that
/// stretch.
fn project_ai(track: &TrackGeometry, x: f64, z: f64, prev_s: f64) -> TrackPoint {
    let frames = track.samples().frames();
    let count = frames.len();
    let length = track.length_m();
    if count < 2 || length <= 0.0 {
        return track.project_near(x, z, prev_s);
    }
    let s_prev = prev_s.rem_euclid(length);
    let start_index = frames.partition_point(|frame| frame.s_m <= s_prev);
    let base = if start_index == 0 { 0 } else { start_index - 1 };
    let window = 8usize;
    let mut best: Option<(f64, TrackPoint)> = None;
    for offset in 0..=(2 * window) {
        let index = (base + count + offset - window) % count;
        let a = frames[index];
        let b = frames[(index + 1) % count];
        let seg_x = b.x - a.x;
        let seg_z = b.z - a.z;
        let len2 = seg_x * seg_x + seg_z * seg_z;
        if len2 <= 0.0 {
            continue;
        }
        let len = len2.sqrt();
        let t = (((x - a.x) * seg_x + (z - a.z) * seg_z) / len2).clamp(0.0, 1.0);
        let px = a.x + seg_x * t;
        let pz = a.z + seg_z * t;
        let dx = x - px;
        let dz = z - pz;
        let dist2 = dx * dx + dz * dz;
        let left_x = -seg_z / len;
        let left_z = seg_x / len;
        let mut s = (a.s_m + len * t).rem_euclid(length);
        if s > length - 1e-3 {
            s = 0.0;
        }
        if best.is_none_or(|(best_dist2, _)| dist2 < best_dist2) {
            best = Some((
                dist2,
                TrackPoint {
                    s,
                    d: dx * left_x + dz * left_z,
                },
            ));
        }
    }
    match best {
        // Within 10 m of the centreline stretch: trust the local projection.
        Some((dist2, point)) if dist2 <= 100.0 => point,
        _ => track.project_near(x, z, prev_s),
    }
}

/// Wall contact for an AI car: clamps the car to the barrier, removes the
/// velocity into the wall and applies Aero damage above the impact threshold.
fn resolve_ai_wall(car: &mut Car, track: &TrackGeometry, after: TrackPoint) -> TrackPoint {
    let (left_barrier, right_barrier) = track.barrier_offsets(after.s);
    let left_limit = left_barrier - CAR_HALF_WIDTH_M;
    let right_limit = -(right_barrier - CAR_HALF_WIDTH_M);
    let hit_left = after.d > left_limit;
    let hit_right = after.d < right_limit;
    if !hit_left && !hit_right {
        return after;
    }
    let clamped_d = if hit_left { left_limit } else { right_limit };
    let (cx, cz, track_yaw) = track.centerline(after.s);
    let (sin_track, cos_track) = track_yaw.sin_cos();
    let (tangent_x, tangent_z) = (cos_track, sin_track);
    let (left_x, left_z) = (-sin_track, cos_track);
    let x = cx + left_x * clamped_d;
    let z = cz + left_z * clamped_d;
    let impact_speed = {
        let s = &mut car.state;
        let (sin_yaw, cos_yaw) = s.yaw.sin_cos();
        let vx = s.u * cos_yaw - s.v * sin_yaw;
        let vz = s.u * sin_yaw + s.v * cos_yaw;
        let lateral = vx * left_x + vz * left_z;
        let impact_speed = if hit_left { lateral } else { -lateral };
        let forward = vx * tangent_x + vz * tangent_z;
        let kept_forward = if impact_speed >= AERO_DAMAGE_MIN_IMPACT_MS {
            forward / (1.0 + impact_speed / WALL_IMPACT_SPEED_LOSS_MS)
        } else {
            forward
        };
        let new_vx = tangent_x * kept_forward;
        let new_vz = tangent_z * kept_forward;
        s.x = x;
        s.y = z;
        s.u = new_vx * cos_yaw + new_vz * sin_yaw;
        s.v = -new_vx * sin_yaw + new_vz * cos_yaw;
        impact_speed
    };
    car.apply_impact(impact_speed);
    TrackPoint {
        s: after.s,
        d: clamped_d,
    }
}

/// Deepest overlap between the three contact circles of two cars: returns the
/// unit normal from `b` to `a` and the penetration depth in metres.
fn deepest_overlap(a: &ContactBody, b: &ContactBody) -> Option<(f64, f64, f64)> {
    let (sin_a, cos_a) = a.yaw.sin_cos();
    let (sin_b, cos_b) = b.yaw.sin_cos();
    let mut best: Option<(f64, f64, f64)> = None;
    for offset_a in [-CONTACT_CIRCLE_OFFSET_M, 0.0, CONTACT_CIRCLE_OFFSET_M] {
        let ax = a.x + cos_a * offset_a;
        let az = a.z + sin_a * offset_a;
        for offset_b in [-CONTACT_CIRCLE_OFFSET_M, 0.0, CONTACT_CIRCLE_OFFSET_M] {
            let bx = b.x + cos_b * offset_b;
            let bz = b.z + sin_b * offset_b;
            let dx = ax - bx;
            let dz = az - bz;
            let distance = dx.hypot(dz);
            let penetration = 2.0 * CONTACT_RADIUS_M - distance;
            if penetration <= 0.0 {
                continue;
            }
            let (nx, nz) = if distance > 1e-9 {
                (dx / distance, dz / distance)
            } else {
                let dx = a.x - b.x;
                let dz = a.z - b.z;
                let len = dx.hypot(dz).max(1e-9);
                (dx / len, dz / len)
            };
            if best.is_none_or(|(_, _, deepest)| penetration > deepest) {
                best = Some((nx, nz, penetration));
            }
        }
    }
    best
}

/// Progress from the grid in metres: laps completed plus distance along the
/// lap, with one extra lap for a car that has crossed the start line from the
/// grid (roll-off) but not yet completed lap 1, so progress never jumps back
/// at the line.
fn race_progress(laps_completed: u32, s_m: f64, roll_off_done: bool, length_m: f64) -> f64 {
    let extra = if roll_off_done && laps_completed == 0 {
        1.0
    } else {
        0.0
    };
    (f64::from(laps_completed) + extra) * length_m + s_m
}

/// Running-order comparison: finished cars by finish time, then unfinished
/// cars by laps completed; the caller breaks remaining ties by progress from
/// the grid and then by car index.
fn compare_running(a: &RaceCarSnapshot, b: &RaceCarSnapshot) -> Ordering {
    match (a.final_time_ms, b.final_time_ms) {
        (Some(ta), Some(tb)) => ta.cmp(&tb).then_with(|| a.index.cmp(&b.index)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.laps_completed.cmp(&b.laps_completed),
    }
}
