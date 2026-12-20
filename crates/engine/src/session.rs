//! Production drive session on a track pack: fixed 500 Hz physics, lap and
//! sector timing, live delta against the best lap, pause, and replay.
//!
//! The session owns no terminal or renderer state and reads no wall clock or
//! randomness. The app feeds one canonical `ActionState` per tick and reads
//! `SessionSnapshot`s to draw.

use std::f64::consts::PI;

use crate::TICK_MS;
use crate::car::{
    AeroMode, BRAKE_MIGRATION_MAX, Compound, DIFF_MAX_LEVEL, DiffPhase, EngineMap,
    OVERTAKE_EXTRA_ENERGY_J, WeatherPreset,
};
use crate::input::steering_lock_angle;
use crate::input::{ActionState, Preset, SteeringCalibration};
use crate::log::InputLog;
use crate::mfd::{MfdPage, MfdState};
use crate::sim::{
    BRAKE_BIAS_FORWARD_LIMIT, BRAKE_BIAS_REARWARD_LIMIT, BRAKE_BIAS_STEP, DriveSim, ReplayResult,
    SimConfig,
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
    pub resets: u32,
    pub paused: bool,
    pub preset: Preset,
    pub calibration: SteeringCalibration,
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

#[derive(Debug, Clone, Copy)]
struct TraceSample {
    s_m: f64,
    time_ms: f64,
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
        }
    }

    /// Sets the scripted gap in seconds to the car ahead as measured when the
    /// car crosses the Overtake Mode detection point. `None` means the player
    /// leads (no car ahead). Race sessions and headless tests feed the gap here
    /// until full traffic feeds it from positions.
    pub fn set_car_ahead_gap_s(&mut self, gap_s: Option<f64>) {
        self.car_ahead_gap_s = gap_s;
    }

    pub fn config(&self) -> SimConfig {
        self.sim.config
    }

    pub fn track(&self) -> &TrackGeometry {
        &self.sim.track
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
        let prev_s = self.sim.track_point.s;
        let prev_laps = self.sim.laps_completed;
        let prev_sector = self.sim.track.sector_index(prev_s);
        let old_best = self.sim.best_lap_ms;

        // The MFD adjusts driver settings before the physics step, and never
        // pauses the session.
        self.handle_mfd(actions);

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
        }
        // MFD settings survive a reset (manual or automatic off-track
        // recovery); the car state is re-synced afterwards.
        let prev_resets = self.sim.resets;
        let saved_mfd = self.driver_settings();
        self.sync_energy_state();
        self.sim.tick(actions);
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
        for k in 0..SECTOR_COUNT {
            self.best_sector_times[k] = Some(match self.best_sector_times[k] {
                Some(best) => best.min(lap_sectors[k]),
                None => lap_sectors[k],
            });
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
            MfdPage::Info => {}
        }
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
            resets: base.resets,
            paused: self.paused,
            preset: base.preset,
            calibration: base.calibration,
        }
    }

    pub fn state_hash(&self) -> u64 {
        self.sim.state_hash()
    }

    pub fn history_hash(&self) -> u64 {
        self.sim.history_hash()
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
