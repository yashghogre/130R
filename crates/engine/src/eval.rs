//! Spike 2 measurement harness (prototype tooling).
//!
//! A scripted keyboard driver that laps the flat test track, plus headless
//! measurements used as evidence for the car-feel report: replay determinism
//! across runs and render frame rates, step-halving convergence, steering step
//! responses and straight-line anchors. No measurements live in the simulation
//! itself; they call the same public API the app uses.

use crate::TICK_MS;
use crate::car;
use crate::car::{AeroMode, Car, CarParams, Compound, WeatherPreset};
use crate::input;
use crate::input::{ActionState, DriverInput, InputParams, Preset, SteeringCalibration};
use crate::log::{InputLog, TrackId};
use crate::sim::{DEFAULT_SUBSTEPS, DriveSim, ReplayResult, SimConfig, TickAccumulator};
use crate::test_track::TestTrack;

// Scripted test driver tuning (Spike 2): a tidy, repeatable keyboard lap that
// stays well inside the car's limit so the measurements compare the layers,
// not the driver. Speeds are m/s.
const SCRIPTED_V_MAX_MS: f64 = 78.0;
const SCRIPTED_V_CORNER_MS: f64 = 42.0;
const SCRIPTED_BRAKE_PLAN_MS2: f64 = 12.0;
const SCRIPTED_SHIFT_UP_RPM: f64 = 12_500.0;
const SCRIPTED_SHIFT_DOWN_RPM: f64 = 7_000.0;
/// Advanced uses the half-pedal key below this speed (130 km/h): half power is
/// traction-safe there, full 750 kW deployment is not.
const SCRIPTED_HALF_THROTTLE_BELOW_MS: f64 = 36.1;
/// Pure-pursuit lookahead: 0.55 s of travel, clamped to 8-28 m.
const SCRIPTED_LOOKAHEAD_S: f64 = 0.55;
const SCRIPTED_LOOKAHEAD_MIN_M: f64 = 8.0;
const SCRIPTED_LOOKAHEAD_MAX_M: f64 = 28.0;
/// Steering hysteresis: only press a key when the desired input is 0.03 away.
const SCRIPTED_STEER_DEADBAND: f64 = 0.03;
/// Speed-hold hysteresis around the target speed, m/s.
const SCRIPTED_SPEED_BELOW_MARGIN_MS: f64 = 0.4;
const SCRIPTED_SPEED_ABOVE_MARGIN_MS: f64 = 0.5;
const SCRIPTED_FULL_BRAKE_BAND_MS: f64 = 1.5;
/// Rear slip ratio above which the scripted driver lifts off, and above which
/// it uses half throttle instead of full throttle.
const SCRIPTED_LIFT_SLIP: f64 = 0.30;
/// Straight-line test driver: upshift and downshift speeds, rpm.
const TEST_SHIFT_UP_RPM: f64 = 13_500.0;
const TEST_SHIFT_DOWN_RPM: f64 = 6_000.0;
/// Gear choice for straight-line tests: the gear closest to this engine speed, rpm.
const TEST_GEAR_TARGET_RPM: f64 = 10_000.0;
/// Pre-start rolling speed for the convergence flying lap, m/s.
const ROLLING_START_SPEED_MS: f64 = 42.0;
/// Session seed for every evidence run (stored in logs; the step uses no RNG).
const EVIDENCE_SEED: u64 = 130;

/// Rule-based keyboard driver that laps the stadium track using only
/// canonical action states: pure-pursuit steering through the key layer,
/// curvature-based braking and manual shifts in Advanced.
#[derive(Debug, Clone)]
pub struct ScriptedDriver {
    pub v_max: f64,
    pub v_corner: f64,
    pub brake_plan: f64,
    pub shift_up_rpm: f64,
    pub shift_down_rpm: f64,
}

impl Default for ScriptedDriver {
    fn default() -> Self {
        Self {
            v_max: SCRIPTED_V_MAX_MS,
            v_corner: SCRIPTED_V_CORNER_MS,
            brake_plan: SCRIPTED_BRAKE_PLAN_MS2,
            shift_up_rpm: SCRIPTED_SHIFT_UP_RPM,
            shift_down_rpm: SCRIPTED_SHIFT_DOWN_RPM,
        }
    }
}

impl ScriptedDriver {
    pub fn standard() -> Self {
        Self::default()
    }

    /// Target speed at arc length `s`: corner speed inside corners, otherwise
    /// the fastest speed that can still be braked down to corner speed.
    pub fn target_speed(&self, track: &TestTrack, s: f64) -> f64 {
        let corner_distance = if s < track.straight {
            Some(track.straight - s)
        } else if s < track.s_corner1_end {
            None
        } else if s < track.s_straight2_end {
            Some(track.s_straight2_end - s)
        } else {
            None
        };
        match corner_distance {
            None => self.v_corner,
            Some(d) => (self.v_corner * self.v_corner + 2.0 * self.brake_plan * d.max(0.0))
                .sqrt()
                .min(self.v_max),
        }
    }

    /// Canonical actions for the next tick.
    pub fn action(&mut self, sim: &DriveSim) -> ActionState {
        let mut actions = ActionState::default();
        let track = &sim.track;
        let car = &sim.car;
        let pt = sim.track_point;
        let speed = car.speed();

        // Steering: pure pursuit toward a point further along the centreline.
        let lookahead = (SCRIPTED_LOOKAHEAD_S * speed)
            .clamp(SCRIPTED_LOOKAHEAD_MIN_M, SCRIPTED_LOOKAHEAD_MAX_M);
        let (tx, ty, _) = track.centerline(pt.s + lookahead);
        let dx = tx - car.state.x;
        let dy = ty - car.state.y;
        let (sin_yaw, cos_yaw) = car.state.yaw.sin_cos();
        let x_t = dx * cos_yaw + dy * sin_yaw;
        let y_t = -dx * sin_yaw + dy * cos_yaw;
        let eta = y_t.atan2(x_t);
        let curvature = 2.0 * eta.sin() / lookahead;
        let desired_angle = (car.params.wheelbase * curvature).atan();
        let lock = input::steering_lock_angle(car, &sim.params());
        let desired_steer = (desired_angle / lock.max(1e-6)).clamp(-1.0, 1.0);
        if desired_steer > sim.driver.steer + SCRIPTED_STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_LEFT, true);
        } else if desired_steer < sim.driver.steer - SCRIPTED_STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_RIGHT, true);
        }

        // Speed: throttle below target, half or full brake above it. A
        // competent driver eases off when the rear tyres spin (Advanced has no
        // traction control; Beginner's TC keeps slip low so this never triggers).
        let target = self.target_speed(track, pt.s);
        let rear_slip =
            car.state.slip_ratio[car::WHEEL_RL].max(car.state.slip_ratio[car::WHEEL_RR]);
        if speed < target - SCRIPTED_SPEED_BELOW_MARGIN_MS {
            // Without traction control, full deployment (750 kW) exceeds rear
            // grip below ~270 km/h, so a keyboard driver uses the half-pedal
            // key below ~130 km/h (half power is traction-safe there).
            if rear_slip > SCRIPTED_LIFT_SLIP {
                // spin: hold no throttle and let the tyres bite again
            } else if sim.config.preset == Preset::Advanced
                && speed < SCRIPTED_HALF_THROTTLE_BELOW_MS
            {
                actions = actions.with(ActionState::HALF_THROTTLE, true);
            } else {
                actions = actions.with(ActionState::THROTTLE, true);
            }
        } else if speed > target + SCRIPTED_SPEED_ABOVE_MARGIN_MS {
            if speed > target + SCRIPTED_FULL_BRAKE_BAND_MS {
                actions = actions.with(ActionState::BRAKE, true);
            } else {
                actions = actions.with(ActionState::HALF_BRAKE, true);
            }
        }

        // Advanced opens Active Aero on the straights (one toggle per zone).
        if sim.config.preset == Preset::Advanced
            && track.in_straight_zone(pt.s)
            && !sim.aero_requested
            && actions.throttle()
            && !actions.brake()
            && !actions.half_brake()
        {
            actions = actions.with(ActionState::AERO_TOGGLE, true);
        }

        // Manual gearbox in Advanced (Beginner shifts inside the input layer).
        if sim.config.preset == Preset::Advanced
            && car.state.shift_timer <= 0.0
            && (1..=8).contains(&car.state.gear)
        {
            let rpm = car.current_rpm();
            if rpm > self.shift_up_rpm && car.state.gear < 8 {
                actions = actions.with(ActionState::SHIFT_UP, true);
            } else if rpm < self.shift_down_rpm
                && car.state.gear >= 2
                && car.rpm_for(car.state.gear - 1, &car.state) < car.params.rev_limit_rpm
            {
                actions = actions.with(ActionState::SHIFT_DOWN, true);
            }
        }
        actions
    }
}

/// Result of driving the scripted lap(s) with the keyboard layer.
#[derive(Debug, Clone)]
pub struct ScriptedRun {
    pub log: InputLog,
    pub result: ReplayResult,
    pub first_lap_ms: Option<u64>,
    pub max_lateral_g: f64,
    pub max_speed_kmh: f64,
    pub shift_count: u32,
}

/// Records `laps` laps (or `max_seconds` of driving) with the scripted driver.
pub fn record_scripted_run(
    preset: Preset,
    calibration: SteeringCalibration,
    substeps: u32,
    laps: u32,
    max_seconds: f64,
) -> ScriptedRun {
    let mut sim = DriveSim::new(SimConfig {
        preset,
        calibration,
        substeps,
        seed: EVIDENCE_SEED,
        weather: WeatherPreset::Dry,
        compound: Compound::Soft,
    });
    let mut driver = ScriptedDriver::standard();
    let max_ticks = (max_seconds * 1000.0 / TICK_MS as f64) as u64;
    let mut actions_log = Vec::new();
    let mut max_lateral_g = 0.0_f64;
    let mut max_speed_kmh = 0.0_f64;
    let mut shift_count = 0u32;
    let mut first_lap_ms = None;
    while sim.laps_completed < laps && sim.tick < max_ticks {
        let actions = driver.action(&sim);
        if actions.shift_up() || actions.shift_down() {
            shift_count += 1;
        }
        let laps_before = sim.laps_completed;
        sim.tick(actions);
        if laps_before == 0 && sim.laps_completed == 1 {
            first_lap_ms = sim.last_lap_ms;
        }
        actions_log.push(actions);
        max_lateral_g = max_lateral_g.max(sim.car.state.ay_filt.abs() / car::GRAVITY);
        max_speed_kmh = max_speed_kmh.max(sim.car.speed_kmh());
    }
    let log = InputLog {
        preset,
        calibration,
        substeps,
        seed: EVIDENCE_SEED,
        track: TrackId::TestTrack,
        weather: WeatherPreset::Dry,
        compound: Compound::Soft,
        actions: actions_log,
    };
    ScriptedRun {
        log,
        result: ReplayResult::from_sim(&sim),
        first_lap_ms,
        max_lateral_g,
        max_speed_kmh,
        shift_count,
    }
}

/// Replays a log through an accumulator running at a fixed render frame rate.
/// Returns the replay result and the number of rendered frames. Rendering only
/// reads snapshots; `alpha` is the interpolation fraction between ticks.
pub fn replay_at_frame_rate(log: &InputLog, frame_ns: u64) -> (ReplayResult, u64) {
    let mut sim = DriveSim::new(SimConfig {
        preset: log.preset,
        calibration: log.calibration,
        substeps: log.substeps,
        seed: log.seed,
        weather: log.weather,
        compound: log.compound,
    });
    let mut accumulator = TickAccumulator::new();
    let total_ticks = log.actions.len() as u64;
    let mut frames = 0u64;
    while sim.tick < total_ticks {
        let due = accumulator.frame(frame_ns);
        for _ in 0..due {
            if sim.tick >= total_ticks {
                break;
            }
            let action = log.actions[sim.tick as usize];
            sim.tick(action);
        }
        let _interpolation_alpha = accumulator.alpha();
        let _snapshot = sim.snapshot();
        frames += 1;
    }
    (ReplayResult::from_sim(&sim), frames)
}

/// One row of the step-halving study.
#[derive(Debug, Clone, PartialEq)]
pub struct ConvergenceRow {
    pub substeps: u32,
    pub internal_step_ms: f64,
    pub lap_ms: Option<u64>,
    pub off_track_ticks: u64,
    pub final_state_hash: u64,
}

/// Runs one flying lap from a rolling start with the scripted keyboard driver.
/// The car begins on the start line at corner speed, already in gear, so the
/// lap exercises the whole model without the standing-start launch.
pub fn run_rolling_lap(
    preset: Preset,
    calibration: SteeringCalibration,
    substeps: u32,
) -> ReplayResult {
    let mut sim = DriveSim::new(SimConfig {
        preset,
        calibration,
        substeps,
        seed: EVIDENCE_SEED,
        weather: WeatherPreset::Dry,
        compound: Compound::Soft,
    });
    let speed = ROLLING_START_SPEED_MS;
    let (x, y, yaw) = sim.track.centerline(0.0);
    let mut scratch = Car::new(CarParams::spec_2026());
    scratch.place_at_speed(x, y, yaw, speed, 1);
    let mut gear = 1i8;
    let mut best = f64::INFINITY;
    for g in 1..=8i8 {
        let rpm = scratch.rpm_for(g, &scratch.state);
        let dist = (rpm - TEST_GEAR_TARGET_RPM).abs();
        if rpm < scratch.params.rev_limit_rpm && dist < best {
            best = dist;
            gear = g;
        }
    }
    sim.car.place_at_speed(x, y, yaw, speed, gear);
    let pt = sim.track.project(x, y);
    sim.track_point = pt;
    sim.prev_s = pt.s;
    sim.lap_start_tick = 0;
    let mut driver = ScriptedDriver::standard();
    let max_ticks = (80.0 * 1000.0 / TICK_MS as f64) as u64;
    while sim.laps_completed < 1 && sim.tick < max_ticks {
        let actions = driver.action(&sim);
        sim.tick(actions);
    }
    ReplayResult::from_sim(&sim)
}

/// Step-halving study on the closed-loop scripted flying lap: the same
/// keyboard driver policy runs at each substep count.
pub fn convergence_rows(
    preset: Preset,
    calibration: SteeringCalibration,
    substeps_list: &[u32],
) -> Vec<ConvergenceRow> {
    substeps_list
        .iter()
        .map(|&substeps| {
            let result = run_rolling_lap(preset, calibration, substeps);
            ConvergenceRow {
                substeps,
                internal_step_ms: TICK_MS as f64 / f64::from(substeps),
                lap_ms: result.last_lap_ms,
                off_track_ticks: result.off_track_ticks,
                final_state_hash: result.final_state_hash,
            }
        })
        .collect()
}

/// Final state of the fixed open-loop transient used for error convergence.
#[derive(Debug, Clone, PartialEq)]
pub struct TransientResult {
    pub substeps: u32,
    pub internal_step_ms: f64,
    pub x: f64,
    pub y: f64,
    pub yaw: f64,
    pub u: f64,
    pub v: f64,
    pub yaw_rate: f64,
    /// Largest absolute state error against the finest-step reference, normalised
    /// by a per-state scale (1 m, 1 m/s, 1 rad/s, 1 rad).
    pub error: f64,
}

const TRANSIENT_TICKS: u64 = 2000; // 4 seconds at 500 Hz

/// Runs a fixed 4 s open-loop sequence from a rolling start at 60 m/s:
/// accelerate 1 s, steer left 0.6 s, brake 1.2 s, steer left on half throttle
/// 0.6 s, coast 0.6 s. Returns the final state and, when `reference` is given,
/// the scaled error against that reference state.
pub fn transient_run(
    preset: Preset,
    calibration: SteeringCalibration,
    substeps: u32,
    reference: Option<&TransientResult>,
) -> TransientResult {
    let speed = 60.0;
    let mut sim = StraightSim::new(
        preset,
        calibration,
        speed,
        best_gear(
            &{
                let mut scratch = Car::new(CarParams::spec_2026());
                scratch.place_at_speed(0.0, 0.0, 0.0, speed, 1);
                scratch
            },
            speed,
        ),
        AeroMode::Corner,
        false,
    );
    // Replace the default substeps with the requested count for this transient.
    let run_tick = |sim: &mut StraightSim, actions: ActionState| {
        let dt = TICK_MS as f64 / 1000.0;
        let controls = sim
            .driver
            .update(&sim.car, actions, sim.preset, sim.calibration, dt);
        sim.car.step(&controls, &sim.params.assists, dt, substeps);
        sim.tick += 1;
    };
    for tick in 0..TRANSIENT_TICKS {
        let mut actions = ActionState::default();
        match tick {
            0..=499 => {
                actions = actions.with(ActionState::THROTTLE, true);
            }
            500..=799 => {
                actions = actions.with(ActionState::THROTTLE, true);
                actions = actions.with(ActionState::STEER_LEFT, true);
            }
            800..=1399 => {
                actions = actions.with(ActionState::BRAKE, true);
            }
            1400..=1699 => {
                actions = actions.with(ActionState::HALF_THROTTLE, true);
                actions = actions.with(ActionState::STEER_LEFT, true);
            }
            _ => {}
        }
        run_tick(&mut sim, actions);
    }
    let mut result = TransientResult {
        substeps,
        internal_step_ms: TICK_MS as f64 / f64::from(substeps),
        x: sim.car.state.x,
        y: sim.car.state.y,
        yaw: sim.car.state.yaw,
        u: sim.car.state.u,
        v: sim.car.state.v,
        yaw_rate: sim.car.state.yaw_rate,
        error: 0.0,
    };
    if let Some(reference) = reference {
        // Scale: 1 m of travel, 0.01 rad of heading, 0.1 m/s of velocity.
        let ex = (result.x - reference.x) / 10.0;
        let ey = (result.y - reference.y) / 10.0;
        let eyaw = (result.yaw - reference.yaw) / 0.01;
        let eu = (result.u - reference.u) / 0.1;
        let ev = (result.v - reference.v) / 0.1;
        let er = (result.yaw_rate - reference.yaw_rate) / 0.01;
        result.error = (ex * ex + ey * ey + eyaw * eyaw + eu * eu + ev * ev + er * er).sqrt();
    }
    result
}

/// Straight-line simulator with no track: the car, the keyboard layer and a
/// helper that adds manual paddle shifts in Advanced when a test asks for it.
struct StraightSim {
    car: Car,
    driver: DriverInput,
    params: InputParams,
    preset: Preset,
    calibration: SteeringCalibration,
    aero_mode: AeroMode,
    auto_paddles: bool,
    tick: u64,
}

impl StraightSim {
    fn new(
        preset: Preset,
        calibration: SteeringCalibration,
        speed_ms: f64,
        gear: i8,
        aero_mode: AeroMode,
        auto_paddles: bool,
    ) -> Self {
        let mut car = Car::new(CarParams::spec_2026());
        car.place_at_speed(0.0, 0.0, 0.0, speed_ms, gear);
        Self {
            car,
            driver: DriverInput::new(),
            params: InputParams::for_preset(preset, calibration),
            preset,
            calibration,
            aero_mode,
            auto_paddles,
            tick: 0,
        }
    }

    fn tick(&mut self, mut actions: ActionState) {
        if self.preset == Preset::Advanced
            && self.auto_paddles
            && self.car.state.shift_timer <= 0.0
            && (1..=8).contains(&self.car.state.gear)
        {
            let rpm = self.car.current_rpm();
            if rpm > TEST_SHIFT_UP_RPM && self.car.state.gear < 8 {
                actions = actions.with(ActionState::SHIFT_UP, true);
            } else if rpm < TEST_SHIFT_DOWN_RPM
                && self.car.state.gear >= 2
                && self.car.rpm_for(self.car.state.gear - 1, &self.car.state)
                    < self.car.params.rev_limit_rpm
            {
                actions = actions.with(ActionState::SHIFT_DOWN, true);
            }
        }
        self.car.state.aero_mode = self.aero_mode;
        let dt = TICK_MS as f64 / 1000.0;
        let controls = self
            .driver
            .update(&self.car, actions, self.preset, self.calibration, dt);
        self.car
            .step(&controls, &self.params.assists, dt, DEFAULT_SUBSTEPS);
        self.tick += 1;
    }

    fn time_ms(&self) -> u64 {
        self.tick * TICK_MS
    }
}

/// Gear whose rpm at `speed_ms` sits closest to 10,000.
fn best_gear(car: &Car, speed_ms: f64) -> i8 {
    let omega = speed_ms.abs() / car.params.wheel_radius;
    let mut best = 1i8;
    let mut best_distance = f64::INFINITY;
    for gear in 1..=8i8 {
        let rpm = omega * car.params.gear_ratio(gear) * 60.0 / (2.0 * std::f64::consts::PI);
        let distance = (rpm - TEST_GEAR_TARGET_RPM).abs();
        if rpm <= car.params.rev_limit_rpm && distance < best_distance {
            best_distance = distance;
            best = gear;
        }
    }
    best
}

/// Straight-line acceleration anchors.
#[derive(Debug, Clone, PartialEq)]
pub struct AccelResult {
    pub time_to_100_ms: Option<u64>,
    pub time_to_200_ms: Option<u64>,
    pub time_to_300_ms: Option<u64>,
    pub speed_at_5s_kmh: f64,
    pub speed_at_10s_kmh: f64,
    pub final_speed_kmh: f64,
    pub max_rear_slip: f64,
    pub distance_at_10s_m: f64,
}

pub fn acceleration_run(
    preset: Preset,
    calibration: SteeringCalibration,
    duration_s: f64,
    aero_mode: AeroMode,
) -> AccelResult {
    let mut sim = StraightSim::new(preset, calibration, 0.0, 1, aero_mode, true);
    let ticks = (duration_s * 1000.0 / TICK_MS as f64) as u64;
    let mut time_to_100_ms = None;
    let mut time_to_200_ms = None;
    let mut time_to_300_ms = None;
    let mut speed_at_5s_kmh = 0.0;
    let mut speed_at_10s_kmh = 0.0;
    let mut max_rear_slip = 0.0_f64;
    let mut distance_at_10s_m = 0.0;
    let mut seconds_5 = false;
    let mut seconds_10 = false;
    for _ in 0..ticks {
        let mut actions = ActionState::default();
        let rear_slip =
            sim.car.state.slip_ratio[car::WHEEL_RL].max(sim.car.state.slip_ratio[car::WHEEL_RR]);
        let speed = sim.car.speed();
        if speed < 200.0 {
            // Beginner's traction control holds slip on full throttle. In
            // Advanced the test driver uses the half-pedal key below 130 km/h
            // (half power is traction-safe there) and full throttle above.
            if rear_slip > 0.35 {
                // coast while the rear tyres bite again
            } else if preset == Preset::Advanced && speed < 36.1 {
                actions = actions.with(ActionState::HALF_THROTTLE, true);
            } else {
                actions = actions.with(ActionState::THROTTLE, true);
            }
        }
        sim.tick(actions);
        let speed_kmh = sim.car.speed_kmh();
        if time_to_100_ms.is_none() && speed_kmh >= 100.0 {
            time_to_100_ms = Some(sim.time_ms());
        }
        if time_to_200_ms.is_none() && speed_kmh >= 200.0 {
            time_to_200_ms = Some(sim.time_ms());
        }
        if time_to_300_ms.is_none() && speed_kmh >= 300.0 {
            time_to_300_ms = Some(sim.time_ms());
        }
        let elapsed_ms = sim.time_ms();
        if !seconds_5 && elapsed_ms >= 5_000 {
            seconds_5 = true;
            speed_at_5s_kmh = speed_kmh;
        }
        if !seconds_10 && elapsed_ms >= 10_000 {
            seconds_10 = true;
            speed_at_10s_kmh = speed_kmh;
            distance_at_10s_m = sim.car.state.x;
        }
        max_rear_slip = max_rear_slip
            .max(sim.car.state.slip_ratio[car::WHEEL_RL])
            .max(sim.car.state.slip_ratio[car::WHEEL_RR]);
    }
    AccelResult {
        time_to_100_ms,
        time_to_200_ms,
        time_to_300_ms,
        speed_at_5s_kmh,
        speed_at_10s_kmh,
        final_speed_kmh: sim.car.speed_kmh(),
        max_rear_slip,
        distance_at_10s_m,
    }
}

/// Straight-line braking anchors.
#[derive(Debug, Clone, PartialEq)]
pub struct BrakeResult {
    pub start_kmh: f64,
    pub stop_time_ms: Option<u64>,
    pub stop_distance_m: f64,
    pub average_decel_g: f64,
    pub peak_decel_g: f64,
    pub lock_fraction: f64,
    pub max_front_slip: f64,
    pub max_rear_slip: f64,
}

pub fn braking_run(
    preset: Preset,
    calibration: SteeringCalibration,
    start_kmh: f64,
    half_pedal: bool,
) -> BrakeResult {
    let speed_ms = start_kmh / 3.6;
    let mut scratch = Car::new(CarParams::spec_2026());
    scratch.place_at_speed(0.0, 0.0, 0.0, speed_ms, 1);
    let gear = best_gear(&scratch, speed_ms);
    let mut sim = StraightSim::new(preset, calibration, speed_ms, gear, AeroMode::Corner, true);
    let mut stop_time_ms = None;
    let mut peak_decel_g = 0.0_f64;
    let mut lock_ticks = 0u64;
    let mut ticks = 0u64;
    let mut max_front_slip = 0.0_f64;
    let mut max_rear_slip = 0.0_f64;
    let max_ticks = 20_000u64;
    for _ in 0..max_ticks {
        let mut actions = ActionState::default();
        actions = actions.with(
            if half_pedal {
                ActionState::HALF_BRAKE
            } else {
                ActionState::BRAKE
            },
            true,
        );
        sim.tick(actions);
        ticks += 1;
        peak_decel_g = peak_decel_g.max(-sim.car.state.ax_filt / car::GRAVITY);
        if sim.car.state.locked.iter().any(|locked| *locked) {
            lock_ticks += 1;
        }
        max_front_slip = max_front_slip
            .max(-sim.car.state.slip_ratio[0])
            .max(-sim.car.state.slip_ratio[1]);
        max_rear_slip = max_rear_slip
            .max(-sim.car.state.slip_ratio[car::WHEEL_RL])
            .max(-sim.car.state.slip_ratio[car::WHEEL_RR]);
        if sim.car.speed() < 0.3 {
            stop_time_ms = Some(sim.time_ms());
            break;
        }
    }
    let distance = sim.car.state.x;
    let average_decel_g = if distance > 0.1 {
        (speed_ms * speed_ms / (2.0 * distance)) / car::GRAVITY
    } else {
        0.0
    };
    BrakeResult {
        start_kmh,
        stop_time_ms,
        stop_distance_m: distance,
        average_decel_g,
        peak_decel_g,
        lock_fraction: if ticks > 0 {
            lock_ticks as f64 / ticks as f64
        } else {
            0.0
        },
        max_front_slip,
        max_rear_slip,
    }
}

/// Steering step response at a constant speed.
#[derive(Debug, Clone, PartialEq)]
pub struct StepResponse {
    pub preset: Preset,
    pub calibration: SteeringCalibration,
    pub speed_kmh: f64,
    pub hold_ms: u64,
    pub peak_lateral_g: f64,
    pub lateral_g_at_release: f64,
    pub time_to_half_g_ms: Option<u64>,
    pub max_sideslip_deg: f64,
    pub heading_change_deg: f64,
    pub lateral_offset_m: f64,
    pub final_speed_kmh: f64,
    pub spun: bool,
}

pub fn steering_step_response(
    preset: Preset,
    calibration: SteeringCalibration,
    speed_kmh: f64,
    hold_ms: u64,
    total_ms: u64,
) -> StepResponse {
    let speed_ms = speed_kmh / 3.6;
    let mut scratch = Car::new(CarParams::spec_2026());
    scratch.place_at_speed(0.0, 0.0, 0.0, speed_ms, 1);
    let gear = best_gear(&scratch, speed_ms);
    let mut sim = StraightSim::new(preset, calibration, speed_ms, gear, AeroMode::Corner, true);
    let start_y = sim.car.state.y;
    let ticks = total_ms / TICK_MS;
    let hold_ticks = hold_ms / TICK_MS;
    let mut peak_lateral_g = 0.0_f64;
    let mut lateral_g_at_release = 0.0_f64;
    let mut time_to_half_g_ms = None;
    let mut max_sideslip_deg = 0.0_f64;
    for tick in 0..ticks {
        let mut actions = ActionState::default();
        if tick < hold_ticks {
            actions = actions.with(ActionState::STEER_LEFT, true);
        }
        if sim.car.speed() < speed_ms - 0.2 {
            actions = actions.with(ActionState::THROTTLE, true);
        }
        sim.tick(actions);
        let lateral_g = sim.car.state.ay_filt / car::GRAVITY;
        peak_lateral_g = peak_lateral_g.max(lateral_g);
        if tick + 1 == hold_ticks {
            lateral_g_at_release = lateral_g;
        }
        if time_to_half_g_ms.is_none() && lateral_g >= 0.5 {
            time_to_half_g_ms = Some(sim.time_ms());
        }
        max_sideslip_deg = max_sideslip_deg.max(sim.car.body_slip_angle().to_degrees().abs());
    }
    StepResponse {
        preset,
        calibration,
        speed_kmh,
        hold_ms,
        peak_lateral_g,
        lateral_g_at_release,
        time_to_half_g_ms,
        max_sideslip_deg,
        heading_change_deg: sim.car.state.yaw.to_degrees(),
        lateral_offset_m: sim.car.state.y - start_y,
        final_speed_kmh: sim.car.speed_kmh(),
        spun: max_sideslip_deg > 25.0,
    }
}

/// One row of the steering calibration / preset comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct CalibrationSummary {
    pub preset: Preset,
    pub calibration: SteeringCalibration,
    pub launch_lap_ms: Option<u64>,
    pub flying_lap_ms: Option<u64>,
    pub off_track_ticks: u64,
    pub max_lateral_g: f64,
    pub max_speed_kmh: f64,
    pub max_sideslip_in_lap_deg: f64,
}

/// Records two scripted laps and returns the summary used for A/B comparison.
pub fn calibration_summary(preset: Preset, calibration: SteeringCalibration) -> CalibrationSummary {
    let mut sim = DriveSim::new(SimConfig {
        preset,
        calibration,
        substeps: DEFAULT_SUBSTEPS,
        seed: 130,
        weather: WeatherPreset::Dry,
        compound: Compound::Soft,
    });
    let mut driver = ScriptedDriver::standard();
    let max_ticks = (140.0 * 1000.0 / TICK_MS as f64) as u64;
    let mut first_lap = None;
    let mut max_lateral_g = 0.0_f64;
    let mut max_speed_kmh = 0.0_f64;
    let mut max_sideslip_deg = 0.0_f64;
    let mut previous_laps = 0;
    while sim.laps_completed < 2 && sim.tick < max_ticks {
        let actions = driver.action(&sim);
        sim.tick(actions);
        if sim.laps_completed == 1 && previous_laps == 0 {
            first_lap = sim.last_lap_ms;
        }
        previous_laps = sim.laps_completed;
        max_lateral_g = max_lateral_g.max(sim.car.state.ay_filt.abs() / car::GRAVITY);
        max_speed_kmh = max_speed_kmh.max(sim.car.speed_kmh());
        max_sideslip_deg = max_sideslip_deg.max(sim.car.body_slip_angle().to_degrees().abs());
    }
    CalibrationSummary {
        preset,
        calibration,
        launch_lap_ms: first_lap,
        flying_lap_ms: sim.last_lap_ms,
        off_track_ticks: sim.off_track_ticks,
        max_lateral_g,
        max_speed_kmh,
        max_sideslip_in_lap_deg: max_sideslip_deg,
    }
}

fn fmt_ms(value: Option<u64>) -> String {
    match value {
        Some(ms) => format!("{ms} ms"),
        None => "-".to_string(),
    }
}

/// Runs the full Spike 2 evidence suite and returns a text report. Used by
/// `130r spike2`; the numbers in `docs/spikes/02-car-feel.md` come from this.
pub fn spike2_evidence() -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let preset = Preset::Advanced;
    let cal = SteeringCalibration::X;

    let _ = writeln!(out, "=== 130R Spike 2 evidence ===");

    // 1. Replay determinism.
    let _ = writeln!(
        out,
        "\n[1] Replay determinism (Advanced / cal X / 4 substeps / seed 130, 2 scripted laps)"
    );
    let run = record_scripted_run(preset, cal, DEFAULT_SUBSTEPS, 2, 140.0);
    let log = &run.log;
    let direct = crate::sim::replay_log(log);
    let second = crate::sim::replay_log(log);
    let fresh = record_scripted_run(preset, cal, DEFAULT_SUBSTEPS, 2, 140.0);
    let _ = writeln!(
        out,
        "  log: {} ticks ({} ms), preset {}, calibration {}",
        log.tick_count(),
        log.tick_count() as u64 * TICK_MS,
        log.preset.name(),
        log.calibration.label()
    );
    let _ = writeln!(
        out,
        "  live recording : history 0x{:016x} final 0x{:016x} launch_lap {} flying_lap {} off_track_ticks {}",
        run.result.history_hash,
        run.result.final_state_hash,
        fmt_ms(run.first_lap_ms),
        fmt_ms(run.result.last_lap_ms),
        run.result.off_track_ticks
    );
    let _ = writeln!(
        out,
        "  replay #1      : history 0x{:016x} final 0x{:016x} launch_lap {} flying_lap {}",
        direct.history_hash,
        direct.final_state_hash,
        fmt_ms(run.first_lap_ms),
        fmt_ms(direct.last_lap_ms)
    );
    let _ = writeln!(
        out,
        "  replay #2      : history 0x{:016x} final 0x{:016x}",
        second.history_hash, second.final_state_hash
    );
    let _ = writeln!(
        out,
        "  second recording: history 0x{:016x} final 0x{:016x}",
        fresh.result.history_hash, fresh.result.final_state_hash
    );
    let identical = direct == run.result && second == direct && fresh.result == run.result;
    let _ = writeln!(
        out,
        "  identical across runs: {}",
        if identical { "YES" } else { "NO" }
    );

    let mut frame_identical = true;
    for (rate, label) in [(30u64, "30"), (60, "60"), (144, "144"), (240, "240")] {
        let frame_ns = 1_000_000_000 / rate;
        let (result, frames) = replay_at_frame_rate(log, frame_ns);
        let same = result == direct;
        frame_identical &= same;
        let _ = writeln!(
            out,
            "  render {:>3} fps: frames {} history 0x{:016x} final 0x{:016x} flying_lap {} identical {}",
            label,
            frames,
            result.history_hash,
            result.final_state_hash,
            fmt_ms(result.last_lap_ms),
            if same { "YES" } else { "NO" }
        );
    }
    let _ = writeln!(
        out,
        "  identical at every frame rate: {}",
        if frame_identical { "YES" } else { "NO" }
    );

    // 2. Step-halving convergence.
    let _ = writeln!(out, "\n[2] Step-halving convergence");
    for (p, name) in [
        (Preset::Advanced, "Advanced"),
        (Preset::Beginner, "Beginner"),
    ] {
        let _ = writeln!(
            out,
            "  closed-loop scripted flying lap, {}, calibration X:",
            name
        );
        let _ = writeln!(
            out,
            "    substeps | internal step | lap time | change | off-track ticks"
        );
        let rows = convergence_rows(p, cal, &[1, 2, 4, 8, 16, 32]);
        let mut previous: Option<u64> = None;
        for row in &rows {
            let change = match (previous, row.lap_ms) {
                (Some(prev), Some(now)) => format!("{:+.1} ms", now as f64 - prev as f64),
                _ => "-".to_string(),
            };
            let _ = writeln!(
                out,
                "    {:>8} | {:>10.4} ms | {:>8} | {:>10} | {}",
                row.substeps,
                row.internal_step_ms,
                fmt_ms(row.lap_ms),
                change,
                row.off_track_ticks
            );
            previous = row.lap_ms;
        }
    }
    let reference = transient_run(preset, cal, 64, None);
    let _ = writeln!(
        out,
        "  open-loop 4 s transient from 60 m/s, Advanced X, error vs 64-substep reference:"
    );
    let _ = writeln!(
        out,
        "    substeps | internal step | scaled state error | ratio to previous"
    );
    let mut previous_error: Option<f64> = None;
    for n in [1u32, 2, 4, 8, 16, 32] {
        let result = transient_run(preset, cal, n, Some(&reference));
        let ratio = previous_error.map(|e| e / result.error.max(1e-12));
        let _ = writeln!(
            out,
            "    {:>8} | {:>10.4} ms | {:>19.4} | {}",
            n,
            result.internal_step_ms,
            result.error,
            ratio
                .map(|r| format!("{r:.2}x"))
                .unwrap_or_else(|| "-".to_string())
        );
        previous_error = Some(result.error);
    }

    // 3. Steering calibration A/B.
    let _ = writeln!(
        out,
        "\n[3] Steering calibration A/B (X = reference, Y = calmer)"
    );
    for (c, name) in [(SteeringCalibration::X, "X"), (SteeringCalibration::Y, "Y")] {
        let sc = crate::input::steering_cal(c);
        let _ = writeln!(
            out,
            "  {}: rise {:.2} s / return {:.2} s, speed factor {:.2}x @ {:.0} km/h -> {:.2}x @ {:.0} km/h, Advanced lock {:.2}x grip, Beginner rise {:.2} s / lock {:.2}x grip",
            name,
            sc.rise_time,
            sc.return_time,
            sc.slow_speed_factor,
            sc.slow_speed_kmh,
            sc.fast_speed_factor,
            sc.fast_speed_kmh,
            sc.advanced_lock_multiple,
            sc.beginner_rise_time,
            sc.beginner_lock_fraction
        );
    }
    let _ = writeln!(out, "  scripted two-lap runs:");
    let _ = writeln!(
        out,
        "    preset   | cal | launch lap | flying lap | off-track | max lat g | max km/h"
    );
    for (p, pname) in [
        (Preset::Advanced, "Advanced"),
        (Preset::Beginner, "Beginner"),
    ] {
        for (c, cname) in [(SteeringCalibration::X, "X"), (SteeringCalibration::Y, "Y")] {
            let s = calibration_summary(p, c);
            let _ = writeln!(
                out,
                "    {:8} | {}   | {:>10} | {:>10} | {:>9} | {:>9.2} | {:>8.1}",
                pname,
                cname,
                fmt_ms(s.launch_lap_ms),
                fmt_ms(s.flying_lap_ms),
                s.off_track_ticks,
                s.max_lateral_g,
                s.max_speed_kmh
            );
        }
    }
    let _ = writeln!(
        out,
        "  steering step response (hold left key, then release):"
    );
    let _ = writeln!(
        out,
        "    preset   | cal | km/h | hold ms | peak lat g | t to 0.5 g | max sideslip | spun"
    );
    for (p, pname) in [
        (Preset::Advanced, "Advanced"),
        (Preset::Beginner, "Beginner"),
    ] {
        for (c, cname) in [(SteeringCalibration::X, "X"), (SteeringCalibration::Y, "Y")] {
            for speed in [100.0, 220.0] {
                for hold in [60u64, 90, 250] {
                    let s = steering_step_response(p, c, speed, hold, hold + 600);
                    let _ = writeln!(
                        out,
                        "    {:8} | {}   | {:>4.0} | {:>7} | {:>10.2} | {:>10} | {:>8.2} deg | {}",
                        pname,
                        cname,
                        speed,
                        hold,
                        s.peak_lateral_g,
                        s.time_to_half_g_ms
                            .map(|ms| format!("{ms} ms"))
                            .unwrap_or_else(|| ">hold".to_string()),
                        s.max_sideslip_deg,
                        if s.spun { "YES" } else { "no" }
                    );
                }
            }
        }
    }
    let _ = writeln!(out, "  stability: hold full left at 240 km/h for 1.5 s:");
    let _ = writeln!(
        out,
        "    preset   | cal | peak lat g | max sideslip | heading change | spun"
    );
    for (p, pname) in [
        (Preset::Advanced, "Advanced"),
        (Preset::Beginner, "Beginner"),
    ] {
        for (c, cname) in [(SteeringCalibration::X, "X"), (SteeringCalibration::Y, "Y")] {
            let s = steering_step_response(p, c, 240.0, 1500, 2100);
            let _ = writeln!(
                out,
                "    {:8} | {}   | {:>10.2} | {:>10.2} deg | {:>12.1} deg | {}",
                pname,
                cname,
                s.peak_lateral_g,
                s.max_sideslip_deg,
                s.heading_change_deg,
                if s.spun { "YES" } else { "no" }
            );
        }
    }

    // 4. Anchors.
    let _ = writeln!(out, "\n[4] Physics anchors");
    let _ = writeln!(
        out,
        "  straight-line acceleration (Beginner TC or Advanced half-pedal below 130 km/h):"
    );
    let _ = writeln!(
        out,
        "    preset   | aero     | 0-100 | 0-200 | 0-300 | v@10s | v@30s | max rear slip"
    );
    for (p, pname) in [
        (Preset::Advanced, "Advanced"),
        (Preset::Beginner, "Beginner"),
    ] {
        for aero in [AeroMode::Corner, AeroMode::Straight] {
            let a = acceleration_run(p, cal, 30.0, aero);
            let _ = writeln!(
                out,
                "    {:8} | {:8} | {:>5} | {:>5} | {:>5} | {:>5.0} | {:>5.0} | {:>13.2}",
                pname,
                match aero {
                    AeroMode::Corner => "Corner",
                    AeroMode::Straight => "Straight",
                },
                fmt_ms(a.time_to_100_ms),
                fmt_ms(a.time_to_200_ms),
                fmt_ms(a.time_to_300_ms),
                a.speed_at_10s_kmh,
                a.final_speed_kmh,
                a.max_rear_slip
            );
        }
    }
    let _ = writeln!(out, "  straight-line braking from 200 km/h:");
    let _ = writeln!(
        out,
        "    preset   | pedal | stop dist | avg g | peak g | lock frac | max front slip | max rear slip"
    );
    for (p, pname) in [
        (Preset::Advanced, "Advanced"),
        (Preset::Beginner, "Beginner"),
    ] {
        for half in [false, true] {
            let b = braking_run(p, cal, 200.0, half);
            let _ = writeln!(
                out,
                "    {:8} | {:5} | {:>7.1} m | {:>5.2} | {:>6.2} | {:>9.2} | {:>14.2} | {:>13.2}",
                pname,
                if half { "half" } else { "full" },
                b.stop_distance_m,
                b.average_decel_g,
                b.peak_decel_g,
                b.lock_fraction,
                b.max_front_slip,
                b.max_rear_slip
            );
        }
    }
    let _ = writeln!(
        out,
        "  peak lateral g, full left held 1.5 s, Advanced calibration X:"
    );
    for speed in [60.0, 120.0, 180.0, 240.0] {
        let s = steering_step_response(Preset::Advanced, cal, speed, 1500, 2200);
        let _ = writeln!(
            out,
            "    {:>3.0} km/h: {:.2} g (max sideslip {:.1} deg, spun: {})",
            speed,
            s.peak_lateral_g,
            s.max_sideslip_deg,
            if s.spun { "YES" } else { "no" }
        );
    }
    out
}
