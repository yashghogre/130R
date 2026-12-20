//! Production drive session on a track pack: fixed 500 Hz physics, lap and
//! sector timing, live delta against the best lap, pause, and replay.
//!
//! The session owns no terminal or renderer state and reads no wall clock or
//! randomness. The app feeds one canonical `ActionState` per tick and reads
//! `SessionSnapshot`s to draw.

use std::f64::consts::PI;

use crate::TICK_MS;
use crate::car::AeroMode;
use crate::input::steering_lock_angle;
use crate::input::{ActionState, Preset, SteeringCalibration};
use crate::log::InputLog;
use crate::sim::{DriveSim, ReplayResult, SimConfig};
use crate::track::TrackGeometry;

/// Configuration for a production session. One seed drives every future draw.
pub type SessionConfig = SimConfig;

/// Three timing sectors per lap (the track pack validator enforces the same).
pub const SECTOR_COUNT: usize = 3;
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
    pub aero_mode: AeroMode,
    pub battery_pct: f64,
    pub boost_active: bool,
    pub brake_bias: f64,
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
        }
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
        self.sim.tick(actions);
        let after_s = self.sim.track_point.s;
        let after_sector = self.sim.track.sector_index(after_s);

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
            aero_mode: base.aero_mode,
            battery_pct: base.battery_pct,
            boost_active: base.boost_active,
            brake_bias: base.brake_bias,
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
        },
    );
    for action in &log.actions {
        session.tick(*action);
    }
    session.replay_result()
}
