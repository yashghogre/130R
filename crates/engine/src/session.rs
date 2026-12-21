//! Production drive session on a track pack: fixed 500 Hz physics, lap and
//! sector timing, live delta against the best lap, pause, and replay.
//!
//! The session owns no terminal or renderer state and reads no wall clock or
//! randomness. The app feeds one canonical `ActionState` per tick and reads
//! `SessionSnapshot`s to draw.

use std::f64::consts::PI;

use crate::TICK_MS;
use crate::car::{
    AeroDamage, AeroMode, BRAKE_MIGRATION_MAX, Compound, DIFF_MAX_LEVEL, DiffPhase, EngineMap,
    ImpactSeverity, OVERTAKE_EXTRA_ENERGY_J, SPEC_WHEELBASE_M, WeatherPreset,
};
use crate::input::steering_lock_angle;
use crate::input::{ActionState, Preset, SteeringCalibration};
use crate::log::{InputLog, LogError, TrackId};
use crate::mfd::{MfdPage, MfdState};
use crate::sim::{
    BRAKE_BIAS_FORWARD_LIMIT, BRAKE_BIAS_REARWARD_LIMIT, BRAKE_BIAS_STEP, DriveSim, Fnv,
    ReplayResult, SimConfig,
};
use crate::track::TrackGeometry;

/// Configuration for a production session. One seed drives every future draw.
pub type SessionConfig = SimConfig;

/// Three timing sectors per lap (the track pack validator enforces the same).
pub const SECTOR_COUNT: usize = 3;
/// Gap to the car ahead at the Overtake Mode detection point that unlocks the
/// mode for the next lap, seconds (spec and research §5.7: within 1 second).
pub const OVERTAKE_GAP_S: f64 = 1.0;
/// Preallocated trace capacity for one Monza lap at 500 Hz (about 2.7 laps of
/// 80 s); keeps the per-tick trace push allocation-free in normal driving.
const TRACE_CAPACITY: usize = 120_000;
/// Duration of a stationary pit stop (fresh tyres and Aero damage repair), s
/// (research report §5.3: the stop itself is about 2 s; tuned against the
/// measured 20-25 s total pit loss in `docs/pit-damage.md`).
pub const PIT_STOP_TIME_S: f64 = 2.0;
/// Ticks a stationary pit stop lasts at the fixed 2 ms tick.
pub const PIT_STOP_TICKS: u32 = (PIT_STOP_TIME_S * 1000.0 / TICK_MS as f64) as u32;
/// Default player pit box slot (1-based), mid pit lane: leaves Pit Assist
/// enough runway to stop from racing speed at every shipped circuit (box 1
/// can sit right at the entry, for example at COTA).
pub const DEFAULT_PIT_BOX_SLOT: u8 = 10;
/// Distance either side of the box station within which a car counts as in
/// its pit box, metres (tuned: packs space boxes 7.5-11.5 m apart and draw
/// them about 3 m long).
pub const PIT_BOX_HALF_LENGTH_M: f64 = 3.0;
/// Lateral distance from the pit lane centre within which a car counts as in
/// its box, metres (tuned: the box rectangle is about 2.4 m wide).
pub const PIT_BOX_HALF_WIDTH_M: f64 = 1.5;
/// Speed at or below which the car counts as stationary in its box, km/h.
pub const PIT_STOP_MAX_SPEED_KMH: f64 = 1.0;
/// Planning deceleration Pit Assist uses to slow for the pit speed limit and
/// the box, m/s^2 (tuned below the car's full-brake grip so the Beginner
/// pedal ramps keep margin; measured in `docs/pit-damage.md`).
pub const PIT_ASSIST_DECEL_MS2: f64 = 9.0;
/// Speed margin over the Pit Assist target before it brakes, m/s.
const PIT_ASSIST_SPEED_MARGIN_MS: f64 = 0.4;
/// Speed below which Pit Assist holds the brake at rest, m/s.
const PIT_ASSIST_STOP_SPEED_MS: f64 = 0.05;
/// Pure-pursuit lookahead of Pit Assist, s of travel, clamped to the limits.
const PIT_ASSIST_LOOKAHEAD_S: f64 = 0.45;
const PIT_ASSIST_LOOKAHEAD_MIN_M: f64 = 7.0;
const PIT_ASSIST_LOOKAHEAD_MAX_M: f64 = 24.0;
const PIT_ASSIST_STEER_DEADBAND: f64 = 0.03;

/// How a standing start went, decided by the engine revs when the clutch is
/// released at (or before) lights out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LaunchOutcome {
    /// Revs inside the optimal launch window: a clean getaway.
    #[default]
    Clean,
    /// Revs too low: the engine bogs down briefly with reduced torque.
    Bog,
    /// Revs too high: the rear tyres spin briefly on clutch release.
    OverRev,
}

/// Where the car is in a pit visit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PitPhase {
    /// On the circuit, not in the pit lane.
    #[default]
    OnTrack,
    /// In the pit lane, driving to (or past) the pit box.
    InLane,
    /// Stationary in the player's box while the stop runs.
    Stopped,
    /// Stop complete (fresh tyres fitted, Aero damage repaired); leaving the
    /// box and driving along the pit lane to rejoin the circuit.
    Released,
}

/// Snapshot of the Ghost car replayed alongside a Time Trial session. The
/// Ghost is a separate deterministic session; it never collides with or
/// changes the player's car.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GhostSnapshot {
    /// Ticks of recorded actions replayed so far.
    pub tick: u64,
    pub x: f64,
    pub z: f64,
    /// Heading in radians, counter-clockwise positive from `+x` towards `+z`.
    pub yaw: f64,
    pub s_m: f64,
    pub d_m: f64,
    pub speed_kmh: f64,
    pub steer_angle: f64,
    pub aero_mode: AeroMode,
    /// Ghost's current lap, 1-based.
    pub lap: u32,
    pub current_lap_ms: u64,
    pub last_lap_ms: Option<u64>,
    pub best_lap_ms: Option<u64>,
    /// True once every recorded action has been replayed.
    pub finished: bool,
}

/// What the Textmode HUD and any future presenter read. Copy data only.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionSnapshot {
    pub tick: u64,
    /// Session clock in milliseconds; frozen while paused.
    pub elapsed_ms: u64,
    pub speed_kmh: f64,
    pub rpm: f64,
    pub gear: i8,
    pub throttle: f64,
    pub brake: f64,
    /// Automatic brake pedal applied by braking assist this tick, 0..=1.
    pub assist_brake: f64,
    /// Pedal-help throttle scale this tick, 0..=1 (1.0 when pedal help is off).
    pub help_throttle: f64,
    /// Pedal-help brake scale this tick, 0..=1 (1.0 when pedal help is off).
    pub help_brake: f64,
    pub steer_input: f64,
    pub steer_angle: f64,
    /// Largest front-wheel angle the steering lock curve allows right now, rad.
    pub steer_lock_rad: f64,
    pub lateral_g: f64,
    pub longitudinal_g: f64,
    pub wheelspin: bool,
    pub front_lock: bool,
    pub rear_lock: bool,
    pub off_track: bool,
    pub x: f64,
    pub z: f64,
    /// Heading in radians, counter-clockwise positive from `+x` towards `+z`.
    pub yaw: f64,
    pub s_m: f64,
    pub d_m: f64,
    /// How far the car is across a kerb at its lateral offset, 0..=1.
    pub kerb_contact: f64,
    /// True while a gear shift torque cut is active.
    pub shift_cut: bool,
    pub aero_mode: AeroMode,
    /// Weather preset fixed for the session (Dry, Light rain or Heavy rain).
    pub weather: WeatherPreset,
    /// Fitted Compound: the chosen dry Compound in Dry, intermediates in
    /// Light rain and wets in Heavy rain.
    pub compound: Compound,
    /// Tyre wear fraction, 0.0 fresh to 1.0 fully worn.
    pub tyre_wear: f64,
    /// True once Tyre wear reaches the high-wear threshold.
    pub high_wear_warning: bool,
    /// Aero damage from wall or car impacts, repaired at a pit stop.
    pub aero_damage: AeroDamage,
    /// Downforce at the current speed and Active Aero mode, N.
    pub downforce_n: f64,
    /// Aerodynamic drag at the current speed and Active Aero mode, N.
    pub drag_n: f64,
    /// Pit visit state (OnTrack, InLane, Stopped or Released).
    pub pit_phase: PitPhase,
    /// True while the pit speed limiter caps the throttle (manual in Advanced,
    /// automatic in the pit lane for Beginner's Pit Assist).
    pub pit_limiter_on: bool,
    /// Speed limit of this circuit's pit lane, km/h.
    pub pit_limit_kmh: f64,
    /// Player's pit box slot (1-based).
    pub pit_box_slot: u8,
    /// Compound selected for the next pit stop (forced by wet Weather presets).
    pub pit_compound: Compound,
    /// Time left in the stationary stop while `pit_phase` is `Stopped`, ms.
    pub pit_stop_remaining_ms: u64,
    pub battery_pct: f64,
    pub battery_j: f64,
    pub battery_capacity_j: f64,
    pub boost_active: bool,
    pub brake_bias: f64,
    pub brake_migration: u8,
    pub diff_entry: u8,
    pub diff_mid: u8,
    pub diff_exit: u8,
    pub diff_phase: DiffPhase,
    pub engine_map: EngineMap,
    /// Electrical deployment including Boost, W.
    pub deploy_power_w: f64,
    /// Electrical harvesting into the battery, W.
    pub harvest_power_w: f64,
    /// Combined ICE and electric power delivered at the crank, W.
    pub power_w: f64,
    /// Fuel burned this session, kg.
    pub fuel_used_kg: f64,
    /// Overtake Mode is unlocked for the current lap.
    pub overtake_available: bool,
    /// Overtake Mode is currently switched on by the driver.
    pub overtake_active: bool,
    /// Overtake Mode was unlocked at the detection point and applies next lap.
    pub overtake_pending: bool,
    /// True once the leader has crossed the detection point (Overtake Mode is
    /// unavailable before that).
    pub leader_crossed_detection: bool,
    pub mfd: MfdState,
    /// Current lap number, 1-based.
    pub lap: u32,
    pub current_lap_ms: u64,
    pub last_lap_ms: Option<u64>,
    pub best_lap_ms: Option<u64>,
    /// Current timing sector, 1-based.
    pub current_sector: u8,
    /// Completed sector times of the current lap, milliseconds.
    pub sector_times: [Option<u64>; SECTOR_COUNT],
    /// Sector times of the last completed lap, milliseconds.
    pub last_sector_times: Option<[u64; SECTOR_COUNT]>,
    /// Best sector times of the session, milliseconds.
    pub best_sector_times: [Option<u64>; SECTOR_COUNT],
    /// Live delta against the best lap at the current station, milliseconds.
    pub delta_ms: Option<f64>,
    /// True when the current lap has been invalidated by leaving the track
    /// (timed sessions only; races use track-limit strikes instead).
    pub lap_invalid: bool,
    /// True when the last completed lap was invalid and did not set a best lap
    /// or a sector record.
    pub last_lap_invalid: bool,
    pub resets: u32,
    pub paused: bool,
    pub preset: Preset,
    pub calibration: SteeringCalibration,
    /// A low-revs launch bogged the engine down this tick.
    pub launch_bog: bool,
    /// An over-rev launch is spinning the rear tyres this tick.
    pub launch_wheelspin: bool,
    /// Attached Ghost car, when this session has a recorded Ghost to drive
    /// alongside the player (Time Trial records).
    pub ghost: Option<GhostSnapshot>,
}

/// Interpolated render pose between two snapshots.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub x: f64,
    pub z: f64,
    pub yaw: f64,
}

/// Interpolates position and heading between two ticks for rendering. `alpha`
/// is the accumulator fraction in `[0, 1]`; heading takes the shortest arc.
pub fn interpolate_pose(prev: &SessionSnapshot, next: &SessionSnapshot, alpha: f64) -> Pose {
    let a = alpha.clamp(0.0, 1.0);
    let mut delta_yaw = next.yaw - prev.yaw;
    while delta_yaw > PI {
        delta_yaw -= 2.0 * PI;
    }
    while delta_yaw < -PI {
        delta_yaw += 2.0 * PI;
    }
    Pose {
        x: prev.x + (next.x - prev.x) * a,
        z: prev.z + (next.z - prev.z) * a,
        yaw: prev.yaw + delta_yaw * a,
    }
}

/// Interpolates the Ghost car's pose between two snapshots for rendering.
pub fn interpolate_ghost_pose(prev: &GhostSnapshot, next: &GhostSnapshot, alpha: f64) -> Pose {
    let a = alpha.clamp(0.0, 1.0);
    let mut delta_yaw = next.yaw - prev.yaw;
    while delta_yaw > PI {
        delta_yaw -= 2.0 * PI;
    }
    while delta_yaw < -PI {
        delta_yaw += 2.0 * PI;
    }
    Pose {
        x: prev.x + (next.x - prev.x) * a,
        z: prev.z + (next.z - prev.z) * a,
        yaw: prev.yaw + delta_yaw * a,
    }
}

#[derive(Debug, Clone, Copy)]
struct TraceSample {
    s_m: f64,
    time_ms: f64,
}

/// The Ghost replay state inside a Time Trial session: its own deterministic
/// session stepped with the recorded canonical actions, one per tick.
#[derive(Debug, Clone)]
struct GhostReplay {
    session: Box<Session>,
    actions: Vec<ActionState>,
    next: usize,
}

impl GhostReplay {
    fn tick(&mut self) {
        if let Some(&actions) = self.actions.get(self.next) {
            self.session.tick(actions);
            self.next += 1;
        }
    }

    fn snapshot(&self) -> GhostSnapshot {
        let snapshot = self.session.snapshot();
        GhostSnapshot {
            tick: snapshot.tick,
            x: snapshot.x,
            z: snapshot.z,
            yaw: snapshot.yaw,
            s_m: snapshot.s_m,
            d_m: snapshot.d_m,
            speed_kmh: snapshot.speed_kmh,
            steer_angle: snapshot.steer_angle,
            aero_mode: snapshot.aero_mode,
            lap: snapshot.lap,
            current_lap_ms: snapshot.current_lap_ms,
            last_lap_ms: snapshot.last_lap_ms,
            best_lap_ms: snapshot.best_lap_ms,
            finished: self.next >= self.actions.len(),
        }
    }
}

/// One session's complete mutable authoritative state in a plain exported form
/// for prediction checkpoints. The immutable track geometry and car parameters
/// are rebuilt locally from the circuit pack instead of being carried.
///
/// `lap_trace` and `best_trace` are derived timing history for the live delta
/// readout; they never steer physics or rules, so they are not part of the
/// checkpoint. Timing and delta on the HUD come from host snapshots, and
/// `restore_checkpoint` clears the local traces.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionCheckpoint {
    pub sim: crate::sim::DriveSimCheckpoint,
    pub paused: bool,
    pub sector_times: [Option<u64>; SECTOR_COUNT],
    pub sector_start_ms: u64,
    pub last_sector_times: Option<[u64; SECTOR_COUNT]>,
    pub best_sector_times: [Option<u64>; SECTOR_COUNT],
    pub mfd: MfdState,
    pub car_ahead_gap_s: Option<f64>,
    pub leader_crossed_detection: bool,
    pub overtake_pending: bool,
    pub overtake_available: bool,
    pub overtake_active: bool,
    pub pit_phase: PitPhase,
    pub pit_limiter_on: bool,
    pub pit_compound: Compound,
    pub pit_box_slot: u8,
    pub pit_stop_ticks: u32,
    pub grid_start: bool,
    pub grid_roll_off_done: bool,
    pub grid_start_tick: u64,
}

/// A running production session: one car on a track pack.
#[derive(Debug, Clone)]
pub struct Session {
    sim: DriveSim<TrackGeometry>,
    paused: bool,
    sector_times: [Option<u64>; SECTOR_COUNT],
    /// Current lap time at the start of the sector in progress, ms.
    sector_start_ms: u64,
    last_sector_times: Option<[u64; SECTOR_COUNT]>,
    best_sector_times: [Option<u64>; SECTOR_COUNT],
    lap_trace: Vec<TraceSample>,
    best_trace: Vec<TraceSample>,
    mfd: MfdState,
    /// Scripted gap to the car ahead at the detection point, seconds.
    car_ahead_gap_s: Option<f64>,
    leader_crossed_detection: bool,
    overtake_pending: bool,
    overtake_available: bool,
    overtake_active: bool,
    pit_phase: PitPhase,
    pit_limiter_on: bool,
    pit_compound: Compound,
    pit_box_slot: u8,
    pit_stop_ticks: u32,
    /// True when the car starts on a race grid behind the line: the first
    /// crossing is the roll-off and does not complete a lap.
    grid_start: bool,
    grid_roll_off_done: bool,
    grid_start_tick: u64,
    /// Ghost car replaying a recorded Time Trial log alongside the player.
    ghost: Option<GhostReplay>,
}

impl Session {
    /// Starts a session with the car at rest on the start/finish line.
    pub fn new(track: TrackGeometry, config: SimConfig) -> Self {
        let mut config = config;
        config.substeps = config.substeps.max(1);
        let sim = DriveSim::new_on(config, track);
        let mut lap_trace = Vec::with_capacity(TRACE_CAPACITY);
        lap_trace.push(TraceSample {
            s_m: 0.0,
            time_ms: 0.0,
        });
        Self {
            sim,
            paused: false,
            sector_times: [None; SECTOR_COUNT],
            sector_start_ms: 0,
            last_sector_times: None,
            best_sector_times: [None; SECTOR_COUNT],
            lap_trace,
            best_trace: Vec::with_capacity(TRACE_CAPACITY),
            mfd: MfdState::default(),
            car_ahead_gap_s: None,
            leader_crossed_detection: false,
            overtake_pending: false,
            overtake_available: false,
            overtake_active: false,
            pit_phase: PitPhase::OnTrack,
            pit_limiter_on: false,
            pit_compound: config.weather.starting_compound(config.compound),
            pit_box_slot: DEFAULT_PIT_BOX_SLOT,
            pit_stop_ticks: 0,
            grid_start: false,
            grid_roll_off_done: true,
            grid_start_tick: 0,
            ghost: None,
        }
    }

    /// Attaches a recorded Ghost log to this session. The Ghost runs its own
    /// deterministic session from the start line with the recorded actions and
    /// never collides with or modifies the player's car. The log must have
    /// been recorded on this circuit and in this session's Weather preset.
    pub fn attach_ghost(&mut self, log: &InputLog) -> Result<(), LogError> {
        let expected_track =
            TrackId::for_circuit(&self.sim.track.pack().circuit).unwrap_or(TrackId::TestTrack);
        if log.track != expected_track {
            return Err(LogError::GhostTrackMismatch {
                expected: expected_track,
                found: log.track,
            });
        }
        if log.weather != self.sim.config.weather {
            return Err(LogError::GhostWeatherMismatch {
                expected: self.sim.config.weather,
                found: log.weather,
            });
        }
        let ghost_config = SimConfig {
            preset: log.preset,
            calibration: log.calibration,
            substeps: log.substeps,
            seed: log.seed,
            weather: log.weather,
            compound: log.compound,
        };
        let ghost_session = Session::new(self.sim.track.clone(), ghost_config);
        self.ghost = Some(GhostReplay {
            session: Box::new(ghost_session),
            actions: log.actions.clone(),
            next: 0,
        });
        Ok(())
    }

    /// Snapshot of the attached Ghost car, if any.
    pub fn ghost_snapshot(&self) -> Option<GhostSnapshot> {
        self.ghost.as_ref().map(GhostReplay::snapshot)
    }

    /// Marks the session as starting from a race grid behind the start line:
    /// the first crossing after the start is the roll-off and does not
    /// complete a lap, so lap 1 is timed from the start tick to the first full
    /// lap and the grid-to-line roll does not count as a lap time.
    pub fn set_grid_start(&mut self, grid_start: bool) {
        self.grid_start = grid_start;
        self.grid_roll_off_done = !grid_start;
        self.grid_start_tick = self.sim.lap_start_tick;
    }

    /// Enables or disables lap invalidation when the car leaves the track.
    /// Timed sessions (Time Trial, Qualifying) keep it on; a race turns it off
    /// and applies track-limit strikes and time penalties instead.
    pub fn set_lap_invalidation(&mut self, enabled: bool) {
        self.sim.invalidate_laps = enabled;
        if !enabled {
            self.sim.lap_invalid = false;
            self.sim.last_lap_invalid = false;
        }
    }

    /// Sets the time a manual reset adds to the current lap, ms. Time Trial
    /// uses `RESET_PENALTY_MS`; a race sets 0 because race control serves the
    /// reset as a race-time penalty instead.
    pub fn set_reset_penalty_ms(&mut self, penalty_ms: u64) {
        self.sim.reset_penalty_ms = penalty_ms;
    }

    /// Sets the scripted gap in seconds to the car ahead as measured when the
    /// car crosses the Overtake Mode detection point. `None` means the player
    /// leads (no car ahead). Race sessions and headless tests feed the gap here
    /// until full traffic feeds it from positions.
    pub fn set_car_ahead_gap_s(&mut self, gap_s: Option<f64>) {
        self.car_ahead_gap_s = gap_s;
    }

    /// Chooses the Compound fitted at the next pit stop. Wet Weather presets
    /// force intermediates or wets, so the stored choice follows the preset.
    pub fn set_pit_compound(&mut self, compound: Compound) {
        self.pit_compound = self.sim.config.weather.starting_compound(compound);
    }

    /// Sets the player's pit box slot (1-based), clamped to the circuit's boxes.
    pub fn set_pit_box(&mut self, slot: u8) {
        let count = self.sim.track.pack().pit_lane.boxes.len().max(1);
        let max = u8::try_from(count).unwrap_or(u8::MAX);
        self.pit_box_slot = slot.clamp(1, max);
    }

    /// Applies an impact from another car at `closing_speed_ms` (m/s): light
    /// impacts damage the front wing, heavy impacts also damage the floor.
    /// Returns the severity when Aero damage was applied; race collisions in
    /// later tickets call this from the session.
    pub fn apply_car_impact(&mut self, closing_speed_ms: f64) -> Option<ImpactSeverity> {
        self.sim.car.apply_impact(closing_speed_ms)
    }

    /// Applies a car-to-car contact impulse: a world-frame velocity change
    /// `(dvx, dvz)` m/s, a position shift `(dx, dz)` m and Aero damage from
    /// `closing_speed_ms`. Called by the race session; a solo Time Trial never
    /// calls it.
    pub fn apply_contact(
        &mut self,
        closing_speed_ms: f64,
        dvx: f64,
        dvz: f64,
        dx: f64,
        dz: f64,
    ) -> Option<ImpactSeverity> {
        self.sim.car.apply_world_impulse(dvx, dvz, dx, dz);
        self.sim.car.apply_impact(closing_speed_ms)
    }

    /// Applies the launch effect decided at clutch release: a clean launch
    /// does nothing, a bog cuts engine torque briefly and an over-rev spins
    /// the rear tyres briefly.
    pub fn begin_launch(&mut self, outcome: LaunchOutcome) {
        use crate::car::{LAUNCH_BOG_TIME_S, LAUNCH_WHEELSPIN_TIME_S};
        let car = &mut self.sim.car;
        match outcome {
            LaunchOutcome::Clean => {
                car.launch_bog_s = 0.0;
                car.launch_wheelspin_s = 0.0;
            }
            LaunchOutcome::Bog => {
                car.launch_bog_s = LAUNCH_BOG_TIME_S;
                car.launch_wheelspin_s = 0.0;
            }
            LaunchOutcome::OverRev => {
                car.launch_bog_s = 0.0;
                car.launch_wheelspin_s = LAUNCH_WHEELSPIN_TIME_S;
            }
        }
    }

    /// Sets the number of completed laps for scenario setup (for example the
    /// final-lap diagnostic start) and restarts the lap clock at the current
    /// tick.
    pub fn set_laps_completed(&mut self, laps: u32) {
        self.sim.laps_completed = laps;
        self.sim.lap_start_tick = self.sim.tick;
        self.grid_roll_off_done = true;
        self.grid_start_tick = self.sim.tick;
        self.sim.last_lap_ms = None;
        self.sim.best_lap_ms = None;
        self.sim.lap_invalid = false;
        self.sim.last_lap_invalid = false;
        self.sector_times = [None; SECTOR_COUNT];
        self.sector_start_ms = 0;
    }

    /// Restarts the lap and sector clock at the current tick and clears lap
    /// counts, last/best laps and the live-delta trace. Race sessions call
    /// this at lights out so that any movement before the start does not count
    /// as a lap and lap 1 is timed from lights out.
    pub fn reset_lap_timing(&mut self) {
        self.sim.laps_completed = 0;
        self.sim.lap_start_tick = self.sim.tick;
        self.grid_start_tick = self.sim.tick;
        self.grid_roll_off_done = !self.grid_start;
        self.sim.last_lap_ms = None;
        self.sim.best_lap_ms = None;
        self.sim.lap_invalid = false;
        self.sim.last_lap_invalid = false;
        self.sim.penalty_ms = 0;
        self.sector_times = [None; SECTOR_COUNT];
        self.sector_start_ms = 0;
        self.last_sector_times = None;
        self.best_sector_times = [None; SECTOR_COUNT];
        self.lap_trace.clear();
        self.lap_trace.push(TraceSample {
            s_m: self.sim.track_point.s,
            time_ms: 0.0,
        });
        self.best_trace.clear();
    }

    /// Places the car at world `(x, z)` heading `yaw`, at `speed_ms` in
    /// `gear`, restarting the lap clock and sector splits. Used for scenario
    /// setup (such as starting in the pit lane for the diagnostic hook); the
    /// session config, tyres and Aero damage are kept.
    pub fn place_car(&mut self, x: f64, z: f64, yaw: f64, speed_ms: f64, gear: i8) {
        self.sim.car.place_at_speed(x, z, yaw, speed_ms, gear);
        let point = self.sim.track.project(x, z);
        self.sim.track_point = point;
        self.sim.prev_s = point.s;
        self.sim.off_track = false;
        self.sim.off_track_ticks = 0;
        self.sim.off_track_recovery_ticks = 0;
        self.sim.lap_start_tick = self.sim.tick;
        self.sim.penalty_ms = 0;
        self.sim.lap_invalid = false;
        self.sim.last_lap_invalid = false;
        self.sector_times = [None; SECTOR_COUNT];
        self.sector_start_ms = 0;
        self.lap_trace.clear();
        self.lap_trace.push(TraceSample {
            s_m: point.s,
            time_ms: 0.0,
        });
        self.pit_phase = PitPhase::OnTrack;
        self.pit_stop_ticks = 0;
        self.pit_limiter_on = false;
        self.sim.limiter_kmh = None;
        self.sim.assist_brake = 0.0;
    }

    pub fn config(&self) -> SimConfig {
        self.sim.config
    }

    pub fn track(&self) -> &TrackGeometry {
        &self.sim.track
    }

    /// Exports every mutable session field needed to continue this car's
    /// simulation exactly on another process with the same track pack and car
    /// parameters. Returns `None` when a Ghost replay is attached (live races
    /// never attach one; a Ghost is a separate session that is not exported).
    pub fn export_checkpoint(&self) -> Option<SessionCheckpoint> {
        let Session {
            sim,
            paused,
            sector_times,
            sector_start_ms,
            last_sector_times,
            best_sector_times,
            lap_trace: _,
            best_trace: _,
            mfd,
            car_ahead_gap_s,
            leader_crossed_detection,
            overtake_pending,
            overtake_available,
            overtake_active,
            pit_phase,
            pit_limiter_on,
            pit_compound,
            pit_box_slot,
            pit_stop_ticks,
            grid_start,
            grid_roll_off_done,
            grid_start_tick,
            ghost,
        } = self;
        if ghost.is_some() {
            return None;
        }
        Some(SessionCheckpoint {
            sim: sim.export_checkpoint(),
            paused: *paused,
            sector_times: *sector_times,
            sector_start_ms: *sector_start_ms,
            last_sector_times: *last_sector_times,
            best_sector_times: *best_sector_times,
            mfd: *mfd,
            car_ahead_gap_s: *car_ahead_gap_s,
            leader_crossed_detection: *leader_crossed_detection,
            overtake_pending: *overtake_pending,
            overtake_available: *overtake_available,
            overtake_active: *overtake_active,
            pit_phase: *pit_phase,
            pit_limiter_on: *pit_limiter_on,
            pit_compound: *pit_compound,
            pit_box_slot: *pit_box_slot,
            pit_stop_ticks: *pit_stop_ticks,
            grid_start: *grid_start,
            grid_roll_off_done: *grid_roll_off_done,
            grid_start_tick: *grid_start_tick,
        })
    }

    /// Restores a checkpoint exported from an identical session (same track
    /// pack and car parameters), keeping the local track geometry. Clears the
    /// derived lap traces. Returns `false` without changing anything when a
    /// Ghost replay is attached or the checkpoint was taken with a Ghost.
    pub fn restore_checkpoint(&mut self, checkpoint: &SessionCheckpoint) -> bool {
        if self.ghost.is_some() {
            return false;
        }
        let Session {
            sim,
            paused,
            sector_times,
            sector_start_ms,
            last_sector_times,
            best_sector_times,
            lap_trace,
            best_trace,
            mfd,
            car_ahead_gap_s,
            leader_crossed_detection,
            overtake_pending,
            overtake_available,
            overtake_active,
            pit_phase,
            pit_limiter_on,
            pit_compound,
            pit_box_slot,
            pit_stop_ticks,
            grid_start,
            grid_roll_off_done,
            grid_start_tick,
            ghost,
        } = self;
        sim.apply_checkpoint(&checkpoint.sim);
        *paused = checkpoint.paused;
        *sector_times = checkpoint.sector_times;
        *sector_start_ms = checkpoint.sector_start_ms;
        *last_sector_times = checkpoint.last_sector_times;
        *best_sector_times = checkpoint.best_sector_times;
        lap_trace.clear();
        best_trace.clear();
        *mfd = checkpoint.mfd;
        *car_ahead_gap_s = checkpoint.car_ahead_gap_s;
        *leader_crossed_detection = checkpoint.leader_crossed_detection;
        *overtake_pending = checkpoint.overtake_pending;
        *overtake_available = checkpoint.overtake_available;
        *overtake_active = checkpoint.overtake_active;
        *pit_phase = checkpoint.pit_phase;
        *pit_limiter_on = checkpoint.pit_limiter_on;
        *pit_compound = checkpoint.pit_compound;
        *pit_box_slot = checkpoint.pit_box_slot;
        *pit_stop_ticks = checkpoint.pit_stop_ticks;
        *grid_start = checkpoint.grid_start;
        *grid_roll_off_done = checkpoint.grid_roll_off_done;
        *grid_start_tick = checkpoint.grid_start_tick;
        *ghost = None;
        true
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    /// Pauses or resumes the session. While paused the tick does nothing, so
    /// the session clock, car and timing stay frozen.
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn toggle_pause(&mut self) -> bool {
        self.paused = !self.paused;
        self.paused
    }

    /// Advances one fixed 2 ms tick with canonical actions. Does nothing while
    /// paused.
    pub fn tick(&mut self, actions: ActionState) {
        if self.paused {
            return;
        }
        // The Ghost advances one recorded tick alongside the player and lives
        // in its own session, so it cannot collide with or change the player.
        if let Some(ghost) = self.ghost.as_mut() {
            ghost.tick();
        }
        let prev_s = self.sim.track_point.s;
        let prev_laps = self.sim.laps_completed;
        let prev_sector = self.sim.track.sector_index(prev_s);
        let old_best = self.sim.best_lap_ms;

        // The MFD adjusts driver settings before the physics step, and never
        // pauses the session.
        self.handle_mfd(actions);

        let assists = self.sim.params().assists;
        // Pit visits use the car's position from the last tick: update the
        // phase and finish any stop before the physics step, so fitted tyres,
        // repairs and the limiter are part of this tick's state hash.
        self.update_pit_state();
        if assists.pit_assist {
            self.pit_limiter_on = self.pit_phase != PitPhase::OnTrack;
        } else if actions.pit_limiter() {
            self.pit_limiter_on = !self.pit_limiter_on;
        }
        self.sim.limiter_kmh = self
            .pit_limiter_on
            .then(|| self.sim.track.pit_lane_speed_limit_kmh());
        // In the pit lane Beginner's Pit Assist drives the car: entry speed,
        // limiter, steering along the lane, the box stop and the release.
        let actions = if assists.pit_assist && self.pit_phase != PitPhase::OnTrack {
            self.pit_assist_actions()
        } else {
            actions
        };

        // Overtake Mode: Beginner's energy assist switches it on whenever it is
        // unlocked for the lap and ignores the manual toggle; Advanced toggles
        // it by hand only while it is available.
        let auto_overtake = self.sim.params().assists.auto_overtake_energy;
        if auto_overtake {
            self.overtake_active = self.overtake_available;
        } else if actions.overtake_toggle() && self.overtake_available {
            self.overtake_active = !self.overtake_active;
        }
        if actions.reset() {
            self.overtake_active = false;
            self.pit_limiter_on = false;
            self.sim.limiter_kmh = None;
        }
        // MFD settings survive a reset (manual or automatic off-track
        // recovery); the car state is re-synced afterwards.
        let prev_resets = self.sim.resets;
        let saved_mfd = self.driver_settings();
        self.sync_energy_state();
        // While stationary in the box the pit crew holds the car: pedals are
        // ignored for the physics step so holding the brake for 2 s cannot
        // select reverse gear before the release.
        let sim_actions = if self.pit_phase == PitPhase::Stopped {
            ActionState::default()
        } else {
            actions
        };
        self.sim.tick(sim_actions);
        if self.sim.resets != prev_resets {
            self.restore_driver_settings(saved_mfd);
        }
        self.sync_energy_state();
        let after_s = self.sim.track_point.s;
        let after_sector = self.sim.track.sector_index(after_s);

        // Overtake Mode detection points: the first crossing enables the
        // system; a car ahead within 1 s arms the mode for the next lap.
        let length_m = self.sim.track.length_m();
        let pack = self.sim.track.pack();
        for overtake in &pack.overtake {
            if crossed_station(prev_s, after_s, overtake.detection_s_m, length_m) {
                self.leader_crossed_detection = true;
                if let Some(gap_s) = self.car_ahead_gap_s
                    && gap_s > 0.0
                    && gap_s <= OVERTAKE_GAP_S
                {
                    self.overtake_pending = true;
                }
            }
        }

        if self.sim.laps_completed > prev_laps {
            // Grid start: the first line crossing is the roll-off from the grid
            // to the start line, not a completed lap. Undo the lap counter and
            // keep the lap clock running from the start so lap 1 is timed from
            // lights out and completes at the next crossing.
            if self.grid_start && !self.grid_roll_off_done {
                self.grid_roll_off_done = true;
                self.sim.laps_completed = 0;
                self.sim.last_lap_ms = None;
                self.sim.best_lap_ms = None;
                self.sim.lap_start_tick = self.grid_start_tick;
                self.sector_times = [None; SECTOR_COUNT];
                self.sector_start_ms = 0;
                self.lap_trace.clear();
                self.lap_trace.push(TraceSample {
                    s_m: after_s,
                    time_ms: self.sim.current_lap_ms() as f64,
                });
                return;
            }
            self.finish_lap(old_best, after_s);
            return;
        }

        if after_sector > prev_sector {
            let now_ms = self.sim.current_lap_ms();
            for k in prev_sector..after_sector.min(SECTOR_COUNT - 1) {
                let split = now_ms.saturating_sub(self.sector_start_ms);
                self.sector_times[k] = Some(split);
                self.sector_start_ms = now_ms;
            }
        } else if after_sector < prev_sector {
            for slot in &mut self.sector_times[after_sector..] {
                *slot = None;
            }
            self.sector_start_ms = self.sector_times.iter().flatten().sum();
        }
        let elapsed = self.sim.current_lap_ms();
        self.lap_trace.push(TraceSample {
            s_m: after_s,
            time_ms: elapsed as f64,
        });
    }

    /// Advances the pit visit state machine from the car's last position:
    /// OnTrack → InLane when the car leaves the track ribbon into the pit lane
    /// corridor, InLane → Stopped when it is stationary in its own box, and
    /// Stopped → Released after `PIT_STOP_TIME_S` (fitting the chosen Compound
    /// and repairing Aero damage). Released → OnTrack when it rejoins the track.
    fn update_pit_state(&mut self) {
        let x = self.sim.car.state.x;
        let z = self.sim.car.state.y;
        let on_track = self
            .sim
            .track
            .is_on_track(self.sim.track_point.s, self.sim.track_point.d);
        let in_lane = self.sim.track.in_pit_corridor(x, z)
            && (!on_track || self.sim.track.in_pit_entry(x, z));
        let in_box = in_lane && self.in_pit_box();
        let stopped = self.sim.car.speed_kmh() <= PIT_STOP_MAX_SPEED_KMH;
        match self.pit_phase {
            PitPhase::OnTrack => {
                if in_lane {
                    self.pit_phase = PitPhase::InLane;
                    self.pit_stop_ticks = 0;
                }
            }
            PitPhase::InLane => {
                if !in_lane {
                    self.pit_phase = PitPhase::OnTrack;
                    self.pit_stop_ticks = 0;
                } else if in_box && stopped {
                    self.pit_phase = PitPhase::Stopped;
                    self.pit_stop_ticks = 0;
                }
            }
            PitPhase::Stopped => {
                if !in_box || !stopped {
                    self.pit_phase = if in_lane {
                        PitPhase::InLane
                    } else {
                        PitPhase::OnTrack
                    };
                    self.pit_stop_ticks = 0;
                } else if self.pit_stop_ticks + 1 >= PIT_STOP_TICKS {
                    let weather = self.sim.config.weather;
                    let compound = weather.starting_compound(self.pit_compound);
                    self.pit_compound = compound;
                    self.sim.car.pit_stop(compound);
                    self.pit_phase = PitPhase::Released;
                    self.pit_stop_ticks = 0;
                } else {
                    self.pit_stop_ticks += 1;
                }
            }
            PitPhase::Released => {
                if !in_lane {
                    self.pit_phase = PitPhase::OnTrack;
                    self.pit_stop_ticks = 0;
                }
            }
        }
    }

    /// True when the car sits in its own pit box: within the box window along
    /// the lap station and near the lane centre.
    fn in_pit_box(&self) -> bool {
        let Some(pit_box) = self.sim.track.pit_box(self.pit_box_slot) else {
            return false;
        };
        let length = self.sim.track.length_m().max(1e-9);
        let diff = (self.sim.track_point.s - pit_box.s_m).abs();
        let along = diff.min((length - diff).max(0.0));
        if along > PIT_BOX_HALF_LENGTH_M {
            return false;
        }
        let lane = self
            .sim
            .track
            .project_pit_lane(self.sim.car.state.x, self.sim.car.state.y);
        lane.lateral_m.abs() <= PIT_BOX_HALF_WIDTH_M
    }

    /// Canonical actions produced by Beginner's Pit Assist while it drives in
    /// the pit lane: pure-pursuit steering along the lane path, braking to the
    /// lane limit and then to the box, holding the stop, and releasing out.
    fn pit_assist_actions(&self) -> ActionState {
        let car = &self.sim.car;
        let track = &self.sim.track;
        let speed = car.speed();
        let lane = track.project_pit_lane(car.state.x, car.state.y);
        let limit_ms = track.pit_lane_speed_limit_kmh() / 3.6;
        let target_ms = match self.pit_phase {
            PitPhase::OnTrack => limit_ms,
            PitPhase::InLane => {
                let box_s = track
                    .pit_box_lane_s_m(self.pit_box_slot)
                    .unwrap_or(lane.lane_s_m);
                let distance = (box_s - lane.lane_s_m).max(0.0);
                (2.0 * PIT_ASSIST_DECEL_MS2 * distance).sqrt().min(limit_ms)
            }
            PitPhase::Stopped => 0.0,
            PitPhase::Released => limit_ms,
        };

        let lookahead = (PIT_ASSIST_LOOKAHEAD_S * speed)
            .clamp(PIT_ASSIST_LOOKAHEAD_MIN_M, PIT_ASSIST_LOOKAHEAD_MAX_M);
        let frame = track.pit_lane_frame(lane.lane_s_m + lookahead);
        let dx = frame.x - car.state.x;
        let dz = frame.z - car.state.y;
        let (sin_yaw, cos_yaw) = car.state.yaw.sin_cos();
        let x_t = dx * cos_yaw + dz * sin_yaw;
        let y_t = -dx * sin_yaw + dz * cos_yaw;
        let eta = y_t.atan2(x_t);
        let curvature = 2.0 * eta.sin() / lookahead;
        let desired_angle = (SPEC_WHEELBASE_M * curvature).atan();
        let lock = steering_lock_angle(car, &self.sim.params()).max(1e-6);
        let desired_steer = (desired_angle / lock).clamp(-1.0, 1.0);

        let mut actions = ActionState::default();
        let steer = self.sim.driver.steer;
        if desired_steer > steer + PIT_ASSIST_STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_LEFT, true);
        } else if desired_steer < steer - PIT_ASSIST_STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_RIGHT, true);
        }

        if self.pit_phase == PitPhase::Stopped {
            actions = actions.with(ActionState::BRAKE, true);
        } else if target_ms <= PIT_ASSIST_STOP_SPEED_MS {
            if speed > PIT_ASSIST_STOP_SPEED_MS {
                actions = actions.with(ActionState::BRAKE, true);
            }
        } else if speed > target_ms + PIT_ASSIST_SPEED_MARGIN_MS {
            actions = actions.with(ActionState::BRAKE, true);
        } else if speed < target_ms - PIT_ASSIST_SPEED_MARGIN_MS {
            actions = actions.with(ActionState::THROTTLE, true);
        }
        actions
    }

    fn finish_lap(&mut self, old_best: Option<u64>, after_s: f64) {
        let lap_ms = self
            .sim
            .last_lap_ms
            .unwrap_or_else(|| self.sim.current_lap_ms());
        let final_sector = lap_ms.saturating_sub(self.sector_start_ms);
        self.sector_times[SECTOR_COUNT - 1] = Some(final_sector);
        let lap_sectors = [
            self.sector_times[0].unwrap_or(0),
            self.sector_times[1].unwrap_or(0),
            final_sector,
        ];
        let lap_valid = !self.sim.last_lap_invalid;
        if lap_valid {
            for k in 0..SECTOR_COUNT {
                self.best_sector_times[k] = Some(match self.best_sector_times[k] {
                    Some(best) => best.min(lap_sectors[k]),
                    None => lap_sectors[k],
                });
            }
        }
        self.last_sector_times = Some(lap_sectors);

        self.lap_trace.push(TraceSample {
            s_m: self.sim.track.length_m(),
            time_ms: lap_ms as f64,
        });
        if self.sim.best_lap_ms != old_best {
            self.best_trace.clear();
            self.best_trace.extend_from_slice(&self.lap_trace);
        }
        self.lap_trace.clear();
        self.lap_trace.push(TraceSample {
            s_m: 0.0,
            time_ms: 0.0,
        });
        self.lap_trace.push(TraceSample {
            s_m: after_s,
            time_ms: 0.0,
        });
        self.sector_times = [None; SECTOR_COUNT];
        self.sector_start_ms = 0;

        // A new lap starts: Overtake Mode unlocked at the previous lap's
        // detection point becomes available for this lap only, and Beginner's
        // energy assist switches it on for the whole lap automatically.
        self.overtake_available = self.overtake_pending;
        self.overtake_pending = false;
        self.overtake_active =
            self.sim.params().assists.auto_overtake_energy && self.overtake_available;
        self.sync_energy_state();
    }

    /// Applies one tick of MFD actions. The overlay opens and pages/rows move
    /// only while open; adjustments change the selected driver setting.
    fn handle_mfd(&mut self, actions: ActionState) {
        if actions.mfd_open() {
            self.mfd.toggle();
        }
        if !self.mfd.open {
            return;
        }
        if actions.mfd_next_page() {
            self.mfd.next_page();
        }
        if actions.mfd_select_up() {
            self.mfd.select_up();
        }
        if actions.mfd_select_down() {
            self.mfd.select_down();
        }
        let delta = if actions.mfd_adjust_up() {
            1
        } else if actions.mfd_adjust_down() {
            -1
        } else {
            0
        };
        if delta != 0 {
            self.adjust_mfd(delta);
        }
    }

    fn adjust_mfd(&mut self, delta: i8) {
        if self.mfd.page == MfdPage::Pit {
            if self.mfd.row == 0 {
                self.cycle_pit_compound(delta);
            }
            return;
        }
        let state = &mut self.sim.car.state;
        match self.mfd.page {
            MfdPage::Brakes => match self.mfd.row {
                0 => {
                    if delta > 0 {
                        state.brake_bias =
                            (state.brake_bias + BRAKE_BIAS_STEP).min(BRAKE_BIAS_FORWARD_LIMIT);
                    } else {
                        state.brake_bias =
                            (state.brake_bias - BRAKE_BIAS_STEP).max(BRAKE_BIAS_REARWARD_LIMIT);
                    }
                }
                1 => {
                    state.brake_migration =
                        step_u8(state.brake_migration, delta, BRAKE_MIGRATION_MAX);
                }
                _ => {}
            },
            MfdPage::Differential => match self.mfd.row {
                0 => state.diff_entry = step_u8(state.diff_entry, delta, DIFF_MAX_LEVEL),
                1 => state.diff_mid = step_u8(state.diff_mid, delta, DIFF_MAX_LEVEL),
                2 => state.diff_exit = step_u8(state.diff_exit, delta, DIFF_MAX_LEVEL),
                _ => {}
            },
            MfdPage::Energy => {
                if self.mfd.row == 0 {
                    state.engine_map = state.engine_map.adjusted(delta);
                }
            }
            MfdPage::Info | MfdPage::Pit => {}
        }
    }

    /// Moves the pit-stop Compound choice by `delta` through the Compounds the
    /// session Weather preset allows (the three dry Compounds in Dry; the
    /// forced wet Compound otherwise, which cannot change).
    fn cycle_pit_compound(&mut self, delta: i8) {
        let weather = self.sim.config.weather;
        let choices: &[Compound] = match weather {
            WeatherPreset::Dry => &Compound::DRY,
            WeatherPreset::LightRain => &[Compound::Intermediate],
            WeatherPreset::HeavyRain => &[Compound::Wet],
        };
        if choices.len() < 2 {
            return;
        }
        let chosen = weather.starting_compound(self.pit_compound);
        let current = choices.iter().position(|&c| c == chosen).unwrap_or(0);
        let next = (current as i8 + delta).rem_euclid(choices.len() as i8) as usize;
        self.set_pit_compound(choices[next]);
    }

    fn driver_settings(&self) -> (u8, u8, u8, u8, EngineMap) {
        let s = &self.sim.car.state;
        (
            s.brake_migration,
            s.diff_entry,
            s.diff_mid,
            s.diff_exit,
            s.engine_map,
        )
    }

    fn restore_driver_settings(&mut self, saved: (u8, u8, u8, u8, EngineMap)) {
        let s = &mut self.sim.car.state;
        s.brake_migration = saved.0;
        s.diff_entry = saved.1;
        s.diff_mid = saved.2;
        s.diff_exit = saved.3;
        s.engine_map = saved.4;
    }

    /// Pushes the session's Overtake Mode state and extra energy allowance into
    /// the car and clamps the battery to the current capacity.
    fn sync_energy_state(&mut self) {
        let extra = if self.overtake_available {
            OVERTAKE_EXTRA_ENERGY_J
        } else {
            0.0
        };
        let capacity = self.sim.car.params.battery_capacity_j + extra;
        let state = &mut self.sim.car.state;
        state.overtake_active = self.overtake_active;
        state.battery_extra_j = extra;
        if state.battery_j > capacity {
            state.battery_j = capacity;
        }
    }

    /// Live delta against the best lap at the current station, milliseconds
    /// (positive means slower than the best lap). `None` until a lap is done.
    pub fn live_delta_ms(&self) -> Option<f64> {
        if self.best_trace.len() < 2 {
            return None;
        }
        let time_at_s = self.best_time_at(self.sim.track_point.s);
        Some(self.sim.current_lap_ms() as f64 - time_at_s)
    }

    fn best_time_at(&self, s_m: f64) -> f64 {
        let trace = &self.best_trace;
        let index = trace.partition_point(|sample| sample.s_m < s_m);
        if index == 0 {
            return trace[0].time_ms;
        }
        if index >= trace.len() {
            return trace[trace.len() - 1].time_ms;
        }
        let a = trace[index - 1];
        let b = trace[index];
        if b.s_m <= a.s_m {
            return b.time_ms;
        }
        let t = (s_m - a.s_m) / (b.s_m - a.s_m);
        a.time_ms + (b.time_ms - a.time_ms) * t
    }

    /// Snapshot of the last completed tick; never writes back into the sim.
    pub fn snapshot(&self) -> SessionSnapshot {
        let base = self.sim.snapshot();
        SessionSnapshot {
            tick: base.tick,
            elapsed_ms: base.tick * TICK_MS,
            speed_kmh: base.speed_kmh,
            rpm: base.rpm,
            gear: base.gear,
            throttle: base.throttle,
            brake: base.brake,
            assist_brake: base.assist_brake,
            help_throttle: base.help_throttle,
            help_brake: base.help_brake,
            steer_input: base.steer_input,
            steer_angle: base.steer_angle,
            steer_lock_rad: steering_lock_angle(&self.sim.car, &self.sim.params()),
            lateral_g: base.lateral_g,
            longitudinal_g: base.longitudinal_g,
            wheelspin: base.wheelspin,
            front_lock: base.front_lock,
            rear_lock: base.rear_lock,
            off_track: base.off_track,
            x: base.x,
            z: base.y,
            yaw: base.yaw,
            s_m: base.s,
            d_m: base.d,
            kerb_contact: self.sim.track.kerb_contact(base.s, base.d),
            shift_cut: self.sim.car.state.shift_timer > 0.0,
            aero_mode: base.aero_mode,
            weather: base.weather,
            compound: base.compound,
            tyre_wear: base.tyre_wear,
            high_wear_warning: base.high_wear_warning,
            aero_damage: base.aero_damage,
            downforce_n: base.downforce_n,
            drag_n: base.drag_n,
            pit_phase: self.pit_phase,
            pit_limiter_on: self.pit_limiter_on,
            pit_limit_kmh: self.sim.track.pit_lane_speed_limit_kmh(),
            pit_box_slot: self.pit_box_slot,
            pit_compound: self.pit_compound,
            pit_stop_remaining_ms: if self.pit_phase == PitPhase::Stopped {
                u64::from(PIT_STOP_TICKS.saturating_sub(self.pit_stop_ticks)) * TICK_MS
            } else {
                0
            },
            battery_pct: base.battery_pct,
            battery_j: base.battery_j,
            battery_capacity_j: base.battery_capacity_j,
            boost_active: base.boost_active,
            brake_bias: base.brake_bias,
            brake_migration: base.brake_migration,
            diff_entry: base.diff_entry,
            diff_mid: base.diff_mid,
            diff_exit: base.diff_exit,
            diff_phase: base.diff_phase,
            engine_map: base.engine_map,
            deploy_power_w: base.deploy_power_w,
            harvest_power_w: base.harvest_power_w,
            power_w: base.power_w,
            fuel_used_kg: base.fuel_used_kg,
            overtake_available: self.overtake_available,
            overtake_active: self.overtake_active,
            overtake_pending: self.overtake_pending,
            leader_crossed_detection: self.leader_crossed_detection,
            mfd: self.mfd,
            lap: base.lap,
            current_lap_ms: base.current_lap_ms,
            last_lap_ms: base.last_lap_ms,
            best_lap_ms: base.best_lap_ms,
            current_sector: (self.sim.track.sector_index(base.s) + 1) as u8,
            sector_times: self.sector_times,
            last_sector_times: self.last_sector_times,
            best_sector_times: self.best_sector_times,
            delta_ms: self.live_delta_ms(),
            lap_invalid: self.sim.lap_invalid,
            last_lap_invalid: self.sim.last_lap_invalid,
            resets: base.resets,
            paused: self.paused,
            preset: base.preset,
            calibration: base.calibration,
            launch_bog: self.sim.car.launch_bog_s > 0.0,
            launch_wheelspin: self.sim.car.launch_wheelspin_s > 0.0,
            ghost: self.ghost_snapshot(),
        }
    }

    pub fn state_hash(&self) -> u64 {
        self.sim.state_hash()
    }

    pub fn history_hash(&self) -> u64 {
        self.sim.history_hash()
    }

    /// Completed laps in this session.
    pub fn laps_completed(&self) -> u32 {
        self.sim.laps_completed
    }

    /// Pit visit phase of this car.
    pub fn pit_phase(&self) -> PitPhase {
        self.pit_phase
    }

    /// True while the car is off the track ribbon.
    pub fn off_track(&self) -> bool {
        self.sim.off_track
    }

    /// Full mutable state hash for race control: the drive simulation plus the
    /// session-level pit, timing, energy, MFD and Ghost fields that
    /// `DriveSim::state_hash` does not cover.
    pub(crate) fn full_state_hash(&self) -> u64 {
        let mut fnv = Fnv::new();
        fnv.write_u64(self.sim.state_hash());
        fnv.write_u64(self.sim.history_hash());
        let config = &self.sim.config;
        fnv.write_u64(u64::from(config.preset.as_u8()));
        fnv.write_u64(u64::from(config.calibration.as_u8()));
        fnv.write_u64(u64::from(config.substeps));
        fnv.write_u64(config.seed);
        fnv.write_u64(u64::from(config.weather.as_u8()));
        fnv.write_u64(u64::from(config.compound.as_u8()));
        self.sim.car.write_state_hash(&mut fnv);
        let driver = &self.sim.driver;
        for value in [
            driver.steer,
            driver.throttle,
            driver.brake,
            driver.steer_angle,
        ] {
            fnv.write_f64(value);
        }
        fnv.write_f64(self.sim.track_point.s);
        fnv.write_f64(self.sim.track_point.d);
        fnv.write_f64(self.sim.prev_s);
        fnv.write_u64(self.sim.tick);
        fnv.write_u64(self.sim.off_track_ticks);
        fnv.write_u64(self.sim.off_track_recovery_ticks);
        fnv.write_f64(self.sim.assist_brake);
        fnv.write_u64(u64::from(self.sim.off_track));
        fnv.write_u64(u64::from(self.sim.aero_requested));
        fnv.write_u64(u64::from(self.sim.boost_active));
        fnv.write_u64(u64::from(self.sim.laps_completed));
        fnv.write_u64(self.sim.lap_start_tick);
        fnv.write_u64(self.sim.last_lap_ms.unwrap_or(u64::MAX));
        fnv.write_u64(self.sim.best_lap_ms.unwrap_or(u64::MAX));
        fnv.write_u64(self.sim.penalty_ms);
        fnv.write_u64(u64::from(self.sim.resets));
        fnv.write_u64(u64::from(self.sim.lap_invalid));
        fnv.write_u64(u64::from(self.sim.last_lap_invalid));
        fnv.write_u64(u64::from(self.sim.invalidate_laps));
        fnv.write_u64(self.sim.reset_penalty_ms);
        fnv.write_f64(self.sim.limiter_kmh.unwrap_or(-1.0));
        fnv.write_u64(u64::from(self.paused));
        for slot in self.sector_times {
            fnv.write_u64(slot.unwrap_or(u64::MAX));
        }
        fnv.write_u64(self.sector_start_ms);
        match self.last_sector_times {
            Some(times) => {
                fnv.write_u64(1);
                for time in times {
                    fnv.write_u64(time);
                }
            }
            None => fnv.write_u64(0),
        }
        for slot in self.best_sector_times {
            fnv.write_u64(slot.unwrap_or(u64::MAX));
        }
        for trace in [&self.lap_trace, &self.best_trace] {
            fnv.write_u64(trace.len() as u64);
            for sample in trace {
                fnv.write_f64(sample.s_m);
                fnv.write_f64(sample.time_ms);
            }
        }
        fnv.write_u64(u64::from(self.mfd.open));
        fnv.write_u64(u64::from(self.mfd.page as u8));
        fnv.write_u64(self.mfd.row as u64);
        match self.car_ahead_gap_s {
            Some(gap) => {
                fnv.write_u64(1);
                fnv.write_f64(gap);
            }
            None => fnv.write_u64(0),
        }
        fnv.write_u64(u64::from(self.leader_crossed_detection));
        fnv.write_u64(u64::from(self.overtake_pending));
        fnv.write_u64(u64::from(self.overtake_available));
        fnv.write_u64(u64::from(self.overtake_active));
        fnv.write_u64(u64::from(self.pit_phase as u8));
        fnv.write_u64(u64::from(self.pit_limiter_on));
        fnv.write_u64(u64::from(self.pit_compound.as_u8()));
        fnv.write_u64(u64::from(self.pit_box_slot));
        fnv.write_u64(u64::from(self.pit_stop_ticks));
        fnv.write_u64(u64::from(self.grid_start));
        fnv.write_u64(u64::from(self.grid_roll_off_done));
        fnv.write_u64(self.grid_start_tick);
        match &self.ghost {
            Some(ghost) => {
                fnv.write_u64(1);
                fnv.write_u64(ghost.next as u64);
                fnv.write_u64(ghost.actions.len() as u64);
                for action in &ghost.actions {
                    fnv.write_u64(u64::from(action.bits()));
                }
                fnv.write_u64(ghost.session.full_state_hash());
            }
            None => fnv.write_u64(0),
        }
        fnv.finish()
    }

    pub fn replay_result(&self) -> ReplayResult {
        ReplayResult::from_sim(&self.sim)
    }
}

/// True when the car moved past `station_s` between `prev_s` and `next_s`,
/// wrapping across the start/finish line.
fn crossed_station(prev_s: f64, next_s: f64, station_s: f64, length_m: f64) -> bool {
    if length_m <= 0.0 {
        return false;
    }
    let station = station_s.rem_euclid(length_m);
    if prev_s <= next_s {
        prev_s < station && station <= next_s
    } else {
        station > prev_s || station <= next_s
    }
}

/// Steps a bounded u8 setting by `delta`, clamped to `0..=max`.
fn step_u8(value: u8, delta: i8, max: u8) -> u8 {
    (i16::from(value) + i16::from(delta)).clamp(0, i16::from(max)) as u8
}

/// Replays a canonical input log headlessly on a track pack. The same actions
/// give the same state hash chain, lap times and sector times as live driving.
pub fn replay_log(track: &TrackGeometry, log: &InputLog) -> ReplayResult {
    let mut session = Session::new(
        track.clone(),
        SimConfig {
            preset: log.preset,
            calibration: log.calibration,
            substeps: log.substeps,
            seed: log.seed,
            weather: log.weather,
            compound: log.compound,
        },
    );
    for action in &log.actions {
        session.tick(*action);
    }
    session.replay_result()
}
