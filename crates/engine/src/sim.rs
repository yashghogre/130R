//! Drive session: car, flat test track, keyboard layer, lap timing, canonical
//! input log and deterministic state hashing.
//!
//! The simulation tick is fixed at 500 Hz (`TICK_MS` = 2 ms). Rendering and
//! terminal timing never reach this module; the app feeds ticks through
//! [`TickAccumulator`] and only reads [`DriveSnapshot`]s.

use crate::TICK_MS;
use crate::car::{
    AeroDamage, AeroMode, Car, CarParams, Compound, DiffPhase, EngineMap, HIGH_WEAR_THRESHOLD,
    WeatherPreset,
};
use crate::input::{ActionState, DriverInput, InputParams, Preset, SteeringCalibration};
use crate::log::InputLog;
use crate::test_track::TestTrack;
use crate::track::{TrackModel, TrackPoint};
use crate::wall::resolve_wall_contact;

/// Tyre-force substeps per tick (4 x 0.5 ms = 2 kHz), chosen from the
/// step-halving study in `docs/spikes/02-car-feel.md` (research §3.4 suggests
/// 2-4 substeps).
pub const DEFAULT_SUBSTEPS: u32 = 4;
/// Grip multiplier off the tarmac (grass), tuned in Spike 2.
pub const OFF_TRACK_GRIP: f64 = 0.45;
/// Time added to the current lap by a reset to the track, ms (spec: reset with a
/// penalty; the 5 s value is the spec's standard time penalty, prototype value).
pub const RESET_PENALTY_MS: u64 = 5_000;
/// Share of the track's racing-line speed profile that Beginner braking assist
/// treats as its target speed for a dry soft baseline (tuned: 0.76 of the pack
/// profile keeps the assisted line inside the car's low-speed grip with the
/// 0.92 lock margin, matching the scripted Monza driver's safety scale). The
/// target is multiplied by the current tyre grip relative to that baseline, so
/// harder Compounds, Tyre wear and wet Weather presets slow the target down.
pub const BRAKING_ASSIST_PROFILE_SCALE: f64 = 0.76;
/// Speed above the braking-assist target over which the automatic brake pedal
/// rises linearly from zero to full brake, km/h (tuned game balance: 4 km/h
/// keeps corner-entry overshoot inside the grip margin as tyres wear or rain
/// falls, while still braking hard from a straight-line overshoot).
pub const BRAKING_ASSIST_BAND_KMH: f64 = 4.0;
/// Seconds continuously off the track before Beginner off-track recovery puts
/// the car back on the centreline, s (tuned game balance: a short kerb clip
/// does not trigger it, a real excursion does).
pub const OFF_TRACK_RECOVERY_DELAY_S: f64 = 1.0;
/// Speed at which Beginner off-track recovery rejoins the track rolling
/// forward along the centreline, m/s (tuned game balance: 12 m/s = 43.2 km/h,
/// inside the 10–15 m/s band; research §7.1 auto-reset with time loss. Rolling
/// rather than at rest avoids stopping dead while the time off track plus the
/// speed still to recover remain a real time loss).
pub const OFF_TRACK_RECOVERY_SPEED_MS: f64 = 12.0;
/// Brake-bias change per key press (fraction of front bias), tuned in Spike 2.
pub const BRAKE_BIAS_STEP: f64 = 0.01;
/// Rearward limit of the brake-bias adjustment in the prototype (front share).
pub const BRAKE_BIAS_REARWARD_LIMIT: f64 = 0.45;
/// Forward limit of the brake-bias adjustment in the prototype (front share).
pub const BRAKE_BIAS_FORWARD_LIMIT: f64 = 0.72;
/// Throttle closes over the last this many m/s below the active speed limit,
/// so the pit limiter holds the car at the limit, m/s (tuned: 3.6 km/h band).
pub const LIMITER_THROTTLE_BAND_MS: f64 = 1.0;
/// Speed loss on a damaging wall hit: forward speed is divided by
/// `1 + impact_speed_ms / WALL_IMPACT_SPEED_LOSS_MS` (tuned: a 12 m/s hit
/// keeps 83% of forward speed, a 30 m/s hit 67%).
pub const WALL_IMPACT_SPEED_LOSS_MS: f64 = 60.0;
/// A lap completes when the car crosses from beyond this fraction of the lap
/// length to below `LAP_LINE_AHEAD_FRACTION` of it.
const LAP_LINE_BEHIND_FRACTION: f64 = 0.75;
/// Lower side of the start/finish crossing window (fraction of lap length).
const LAP_LINE_AHEAD_FRACTION: f64 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimConfig {
    pub preset: Preset,
    pub calibration: SteeringCalibration,
    pub substeps: u32,
    pub seed: u64,
    /// Weather preset, fixed for the whole session.
    pub weather: WeatherPreset,
    /// Chosen starting Compound. Wet Weather presets force intermediates or
    /// wets, so the Compound fitted at the start is
    /// `weather.starting_compound(compound)`.
    pub compound: Compound,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            preset: Preset::Advanced,
            calibration: SteeringCalibration::X,
            substeps: DEFAULT_SUBSTEPS,
            seed: 130,
            weather: WeatherPreset::Dry,
            compound: Compound::Medium,
        }
    }
}

/// What the HUD and renderer read. Never written back into the simulation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DriveSnapshot {
    pub tick: u64,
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
    pub lateral_g: f64,
    pub longitudinal_g: f64,
    pub max_slip_angle_deg: f64,
    pub wheelspin: bool,
    pub front_lock: bool,
    pub rear_lock: bool,
    pub s: f64,
    pub d: f64,
    pub off_track: bool,
    pub aero_mode: AeroMode,
    /// Weather preset fixed for the session.
    pub weather: WeatherPreset,
    /// Fitted Compound (forced by the Weather preset when it is wet).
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
    pub overtake_active: bool,
    /// Combined ICE and electric power delivered at the crank, W.
    pub power_w: f64,
    /// Electrical power drawn from the battery (MGU-K deployment plus Boost), W.
    pub deploy_power_w: f64,
    /// Electrical power harvested into the battery, W.
    pub harvest_power_w: f64,
    /// Fuel burned this session, kg.
    pub fuel_used_kg: f64,
    pub lap: u32,
    pub current_lap_ms: u64,
    pub last_lap_ms: Option<u64>,
    pub best_lap_ms: Option<u64>,
    pub laps_completed: u32,
    pub x: f64,
    pub y: f64,
    pub yaw: f64,
    pub resets: u32,
    pub preset: Preset,
    pub calibration: SteeringCalibration,
}

/// Mutable [`DriveSim`] state exported in a prediction checkpoint. The fixed
/// track model and car parameters are rebuilt locally and never sent.
#[derive(Debug, Clone, PartialEq)]
pub struct DriveSimCheckpoint {
    pub config: SimConfig,
    pub car: crate::car::CarCheckpoint,
    pub driver: crate::input::DriverInputCheckpoint,
    pub tick: u64,
    pub track_point: TrackPoint,
    pub prev_s: f64,
    pub off_track: bool,
    pub off_track_ticks: u64,
    pub off_track_recovery_ticks: u64,
    pub assist_brake: f64,
    pub laps_completed: u32,
    pub lap_start_tick: u64,
    pub last_lap_ms: Option<u64>,
    pub best_lap_ms: Option<u64>,
    pub penalty_ms: u64,
    pub resets: u32,
    pub lap_invalid: bool,
    pub last_lap_invalid: bool,
    pub invalidate_laps: bool,
    pub reset_penalty_ms: u64,
    pub aero_requested: bool,
    pub boost_active: bool,
    pub limiter_kmh: Option<f64>,
    pub history_hash: u64,
}

/// A running drive session: the Spike 2 prototype on the flat test track, or
/// (with `T = TrackGeometry`) the production physics step on a track pack.
#[derive(Debug, Clone)]
pub struct DriveSim<T: TrackModel = TestTrack> {
    pub config: SimConfig,
    pub car: Car,
    pub track: T,
    pub driver: DriverInput,
    pub tick: u64,
    pub track_point: TrackPoint,
    pub prev_s: f64,
    pub off_track: bool,
    pub off_track_ticks: u64,
    /// Consecutive ticks spent off the track; reset to zero back on tarmac.
    pub off_track_recovery_ticks: u64,
    pub assist_brake: f64,
    pub laps_completed: u32,
    pub lap_start_tick: u64,
    pub last_lap_ms: Option<u64>,
    pub best_lap_ms: Option<u64>,
    /// Time added to the current lap by manual resets, ms.
    pub penalty_ms: u64,
    pub resets: u32,
    /// True when the current lap was invalidated by leaving the track.
    pub lap_invalid: bool,
    /// True when the last completed lap was invalid (never becomes a best lap).
    pub last_lap_invalid: bool,
    /// Timed sessions invalidate a lap on any out-of-track tick; races turn
    /// this off and use track-limit strikes instead.
    pub invalidate_laps: bool,
    /// Time added to the current lap by one manual reset, ms (`RESET_PENALTY_MS`
    /// in Time Trial; 0 in races, where reset is a race-time penalty).
    pub reset_penalty_ms: u64,
    pub aero_requested: bool,
    pub boost_active: bool,
    /// Active pit limiter speed limit, km/h; `None` when the limiter is off.
    pub limiter_kmh: Option<f64>,
    state_hash: u64,
    history_hash: u64,
}

impl DriveSim<TestTrack> {
    /// Starts a prototype drive on the flat test track.
    pub fn new(config: SimConfig) -> Self {
        Self::new_on(config, TestTrack::new())
    }
}

impl<T: TrackModel> DriveSim<T> {
    /// Starts a drive session on any track model, car at rest on `s = 0`.
    /// The Weather preset is fixed for the session and forces the starting
    /// Compound in Light rain (intermediates) and Heavy rain (wets).
    pub fn new_on(mut config: SimConfig, track: T) -> Self {
        config.compound = config.weather.starting_compound(config.compound);
        let mut car = Car::new(CarParams::spec_2026());
        car.set_weather(config.weather);
        car.fit_compound(config.compound);
        let (x, y, yaw) = track.centerline(0.0);
        car.place_at_speed(x, y, yaw, 0.0, 1);
        let track_point = track.project(x, y);
        let mut sim = Self {
            config,
            car,
            track,
            driver: DriverInput::new(),
            tick: 0,
            track_point,
            prev_s: track_point.s,
            off_track: false,
            off_track_ticks: 0,
            off_track_recovery_ticks: 0,
            assist_brake: 0.0,
            laps_completed: 0,
            lap_start_tick: 0,
            last_lap_ms: None,
            best_lap_ms: None,
            penalty_ms: 0,
            resets: 0,
            lap_invalid: false,
            last_lap_invalid: false,
            invalidate_laps: true,
            reset_penalty_ms: RESET_PENALTY_MS,
            aero_requested: false,
            boost_active: false,
            limiter_kmh: None,
            state_hash: 0,
            history_hash: 0xcbf2_9ce4_8422_2325,
        };
        let state_hash = sim.compute_state_hash();
        sim.state_hash = state_hash;
        sim
    }

    pub fn params(&self) -> InputParams {
        InputParams::for_preset(self.config.preset, self.config.calibration)
    }

    /// Exports every mutable simulation field; exhaustive so a new field
    /// fails to compile. The track model and fixed car parameters are not
    /// included.
    pub(crate) fn export_checkpoint(&self) -> DriveSimCheckpoint {
        let DriveSim {
            config,
            car,
            track: _,
            driver,
            tick,
            track_point,
            prev_s,
            off_track,
            off_track_ticks,
            off_track_recovery_ticks,
            assist_brake,
            laps_completed,
            lap_start_tick,
            last_lap_ms,
            best_lap_ms,
            penalty_ms,
            resets,
            lap_invalid,
            last_lap_invalid,
            invalidate_laps,
            reset_penalty_ms,
            aero_requested,
            boost_active,
            limiter_kmh,
            state_hash: _,
            history_hash,
        } = self;
        DriveSimCheckpoint {
            config: *config,
            car: car.export_checkpoint(),
            driver: driver.export_checkpoint(),
            tick: *tick,
            track_point: *track_point,
            prev_s: *prev_s,
            off_track: *off_track,
            off_track_ticks: *off_track_ticks,
            off_track_recovery_ticks: *off_track_recovery_ticks,
            assist_brake: *assist_brake,
            laps_completed: *laps_completed,
            lap_start_tick: *lap_start_tick,
            last_lap_ms: *last_lap_ms,
            best_lap_ms: *best_lap_ms,
            penalty_ms: *penalty_ms,
            resets: *resets,
            lap_invalid: *lap_invalid,
            last_lap_invalid: *last_lap_invalid,
            invalidate_laps: *invalidate_laps,
            reset_penalty_ms: *reset_penalty_ms,
            aero_requested: *aero_requested,
            boost_active: *boost_active,
            limiter_kmh: *limiter_kmh,
            history_hash: *history_hash,
        }
    }

    /// Replaces every mutable field from a checkpoint, keeping the local track
    /// model and car parameters, and recomputes the cached state hash.
    /// Exhaustive so a new field fails to compile.
    pub(crate) fn apply_checkpoint(&mut self, checkpoint: &DriveSimCheckpoint) {
        let DriveSim {
            config,
            car,
            track: _,
            driver,
            tick,
            track_point,
            prev_s,
            off_track,
            off_track_ticks,
            off_track_recovery_ticks,
            assist_brake,
            laps_completed,
            lap_start_tick,
            last_lap_ms,
            best_lap_ms,
            penalty_ms,
            resets,
            lap_invalid,
            last_lap_invalid,
            invalidate_laps,
            reset_penalty_ms,
            aero_requested,
            boost_active,
            limiter_kmh,
            state_hash: _,
            history_hash,
        } = self;
        *config = checkpoint.config;
        car.apply_checkpoint(&checkpoint.car);
        driver.apply_checkpoint(&checkpoint.driver);
        *tick = checkpoint.tick;
        *track_point = checkpoint.track_point;
        *prev_s = checkpoint.prev_s;
        *off_track = checkpoint.off_track;
        *off_track_ticks = checkpoint.off_track_ticks;
        *off_track_recovery_ticks = checkpoint.off_track_recovery_ticks;
        *assist_brake = checkpoint.assist_brake;
        *laps_completed = checkpoint.laps_completed;
        *lap_start_tick = checkpoint.lap_start_tick;
        *last_lap_ms = checkpoint.last_lap_ms;
        *best_lap_ms = checkpoint.best_lap_ms;
        *penalty_ms = checkpoint.penalty_ms;
        *resets = checkpoint.resets;
        *lap_invalid = checkpoint.lap_invalid;
        *last_lap_invalid = checkpoint.last_lap_invalid;
        *invalidate_laps = checkpoint.invalidate_laps;
        *reset_penalty_ms = checkpoint.reset_penalty_ms;
        *aero_requested = checkpoint.aero_requested;
        *boost_active = checkpoint.boost_active;
        *limiter_kmh = checkpoint.limiter_kmh;
        *history_hash = checkpoint.history_hash;
        let recomputed = self.compute_state_hash();
        self.state_hash = recomputed;
    }

    /// Current lap time in milliseconds, including any reset penalty.
    pub fn current_lap_ms(&self) -> u64 {
        (self.tick - self.lap_start_tick) * TICK_MS + self.penalty_ms
    }

    /// Advances the session by one fixed 2 ms tick with canonical actions.
    pub fn tick(&mut self, actions: ActionState) {
        let dt = TICK_MS as f64 / 1000.0;
        if actions.cycle_calibration() {
            self.config.calibration = match self.config.calibration {
                SteeringCalibration::X => SteeringCalibration::Y,
                SteeringCalibration::Y => SteeringCalibration::X,
            };
        }
        let params = self.params();
        let assists = params.assists;
        let mut reset_this_tick = false;

        if actions.reset() {
            let pt = self.track.project(self.car.state.x, self.car.state.y);
            let (x, y, yaw) = self.track.centerline(pt.s);
            self.car.place_at_speed(x, y, yaw, 0.0, 1);
            self.car.state.aero_mode = AeroMode::Corner;
            self.car.state.brake_bias = self.car.params.default_brake_bias;
            self.car.grip_scale = 1.0;
            self.driver = DriverInput::new();
            self.penalty_ms += self.reset_penalty_ms;
            self.resets += 1;
            self.aero_requested = false;
            self.prev_s = pt.s;
            self.track_point = pt;
            reset_this_tick = true;
        }

        // Surface under the car before the step decides grip for this tick.
        // The previous station keeps the car on its layer at a bridge crossing.
        let before = self
            .track
            .project_near(self.car.state.x, self.car.state.y, self.prev_s);
        let before_on_track = self.track.is_on_track(before.s, before.d);
        let before_in_pit = self
            .track
            .in_pit_corridor(self.car.state.x, self.car.state.y);
        self.car.grip_scale = if before_on_track || before_in_pit {
            1.0
        } else {
            OFF_TRACK_GRIP
        };

        // Braking assist: slow to the scaled racing-line speed profile at the
        // current station. Zero in Advanced, in the pit lane (Pit Assist
        // drives there) and on tracks without a profile.
        self.assist_brake = if assists.braking_assist && !before_in_pit {
            braking_assist_pedal(&self.car, self.track.racing_line_speed_kmh(before.s))
        } else {
            0.0
        };

        // Active Aero: open only inside a Straight Mode zone; close on braking,
        // lifting or leaving the zone. Beginner switches automatically, and an
        // automatic brake counts as braking.
        let zone = self.track.in_straight_zone(before.s);
        let full_throttle = actions.throttle()
            && !actions.brake()
            && !actions.half_brake()
            && self.assist_brake <= 0.0;
        let allowed = zone && full_throttle;
        if assists.auto_active_aero {
            self.aero_requested = allowed;
            self.car.state.aero_mode = if allowed {
                AeroMode::Straight
            } else {
                AeroMode::Corner
            };
        } else {
            if actions.aero_toggle() && zone {
                self.aero_requested = !self.aero_requested;
            }
            if !allowed {
                self.aero_requested = false;
            }
            self.car.state.aero_mode = if self.aero_requested {
                AeroMode::Straight
            } else {
                AeroMode::Corner
            };
        }

        // Brake bias changes (Advanced only).
        if self.config.preset == Preset::Advanced {
            let bias = &mut self.car.state.brake_bias;
            if actions.bias_rearward() {
                *bias = (*bias - BRAKE_BIAS_STEP).max(BRAKE_BIAS_REARWARD_LIMIT);
            }
            if actions.bias_forward() {
                *bias = (*bias + BRAKE_BIAS_STEP).min(BRAKE_BIAS_FORWARD_LIMIT);
            }
        }

        let mut controls = self.driver.update(
            &self.car,
            actions,
            self.config.preset,
            self.config.calibration,
            dt,
        );
        // Braking assist adds brake and cuts throttle without touching the
        // driver's pedal state.
        if self.assist_brake > 0.0 {
            controls.throttle = 0.0;
            controls.brake = controls.brake.max(self.assist_brake);
        }
        // Pit limiter: closes the throttle as the car reaches the lane limit
        // and cuts it above. It never brakes, so the driver (or Pit Assist)
        // still has to slow down to the limit on entry.
        if let Some(limit_kmh) = self.limiter_kmh {
            let room = (limit_kmh / 3.6 - self.car.speed()) / LIMITER_THROTTLE_BAND_MS;
            controls.throttle = controls.throttle.min(room.clamp(0.0, 1.0));
        }
        self.boost_active = controls.boost && controls.throttle > 0.05;
        self.car.step(&controls, &assists, dt, self.config.substeps);

        let mut after = self
            .track
            .project_near(self.car.state.x, self.car.state.y, self.prev_s);
        let in_pit = self
            .track
            .in_pit_corridor(self.car.state.x, self.car.state.y);
        // Wall contact applies everywhere, including the pit corridor: the
        // shared resolver skips only pit-wall openings and keeps pit-side cars
        // on the pit side of the wall.
        after = resolve_wall_contact(&self.track, &mut self.car, after);
        self.tick += 1;

        let (car_x, car_z, car_yaw) = {
            let state = &self.car.state;
            (state.x, state.y, state.yaw)
        };
        let touches_track = self
            .track
            .car_touches_track(car_x, car_z, car_yaw, Some(self.prev_s));
        self.off_track = !touches_track && !in_pit;
        let invalidates = self.off_track && self.invalidate_laps;

        let crossed_line = !reset_this_tick
            && self.prev_s > LAP_LINE_BEHIND_FRACTION * self.track.length_m()
            && after.s < LAP_LINE_AHEAD_FRACTION * self.track.length_m();
        if crossed_line {
            let lap_ms = (self.tick - self.lap_start_tick) * TICK_MS + self.penalty_ms;
            let lap_invalid = self.lap_invalid || invalidates;
            self.last_lap_invalid = lap_invalid;
            self.laps_completed += 1;
            self.last_lap_ms = Some(lap_ms);
            if !lap_invalid {
                self.best_lap_ms = Some(self.best_lap_ms.map_or(lap_ms, |best| best.min(lap_ms)));
            }
            self.lap_start_tick = self.tick;
            self.penalty_ms = 0;
            // A car still outside the track at the line starts the new lap
            // invalid too; a valid new lap starts clean.
            self.lap_invalid = invalidates;
        } else if invalidates {
            self.lap_invalid = true;
        }

        if self.off_track {
            self.off_track_ticks += 1;
            self.off_track_recovery_ticks += 1;
        } else {
            self.off_track_recovery_ticks = 0;
        }
        self.prev_s = after.s;
        self.track_point = after;

        // Off-track recovery: after the delay, place the car back on the
        // centreline at its current station, facing forward and rolling at the
        // capped recovery speed. The time off track plus the speed still to
        // recover is the penalty; no lap-time penalty is added. Advanced never
        // runs this automatically.
        let delay_ticks = (OFF_TRACK_RECOVERY_DELAY_S * 1000.0 / TICK_MS as f64).round() as u64;
        if assists.off_track_recovery
            && self.off_track
            && self.off_track_recovery_ticks >= delay_ticks
        {
            let station = after.s.rem_euclid(self.track.length_m().max(1e-9));
            let (x, y, yaw) = self.track.centerline(station);
            self.car
                .place_at_speed(x, y, yaw, OFF_TRACK_RECOVERY_SPEED_MS, 1);
            self.car.state.aero_mode = AeroMode::Corner;
            self.car.state.brake_bias = self.car.params.default_brake_bias;
            self.car.grip_scale = 1.0;
            self.driver = DriverInput::new();
            self.resets += 1;
            self.aero_requested = false;
            self.assist_brake = 0.0;
            self.prev_s = station;
            self.track_point = TrackPoint { s: station, d: 0.0 };
            self.off_track = false;
            self.off_track_recovery_ticks = 0;
        }

        self.state_hash = self.compute_state_hash();
        let mut fnv = Fnv::new_from(self.history_hash);
        fnv.write_u64(self.state_hash);
        self.history_hash = fnv.finish();
    }

    /// Hash of the complete mutable simulation state at the last tick.
    pub fn state_hash(&self) -> u64 {
        self.state_hash
    }

    /// Rolling hash over every tick's state hash since the session started.
    pub fn history_hash(&self) -> u64 {
        self.history_hash
    }

    pub fn snapshot(&self) -> DriveSnapshot {
        let s = &self.car.state;
        let params = &self.car.params;
        let max_slip = s
            .slip_angle
            .iter()
            .fold(0.0_f64, |acc, value| acc.max(value.abs()))
            .to_degrees();
        let rear_slip = s.slip_ratio[crate::car::WHEEL_RL].max(s.slip_ratio[crate::car::WHEEL_RR]);
        let wheelspin = rear_slip > 0.2 && self.driver.throttle > 0.1;
        let front_lock =
            s.slip_ratio[crate::car::WHEEL_FL] < -0.7 || s.slip_ratio[crate::car::WHEEL_FR] < -0.7;
        let rear_lock =
            s.slip_ratio[crate::car::WHEEL_RL] < -0.7 || s.slip_ratio[crate::car::WHEEL_RR] < -0.7;
        let battery_capacity_j = params.battery_capacity_j + s.battery_extra_j;
        DriveSnapshot {
            tick: self.tick,
            elapsed_ms: self.tick * TICK_MS,
            speed_kmh: self.car.speed_kmh(),
            rpm: s.engine_rpm,
            gear: s.gear,
            throttle: self.driver.throttle,
            brake: self.driver.brake,
            assist_brake: self.assist_brake,
            help_throttle: s.help_throttle,
            help_brake: s.help_brake,
            steer_input: self.driver.steer,
            steer_angle: self.driver.steer_angle,
            lateral_g: s.ay_filt / crate::car::GRAVITY,
            longitudinal_g: s.ax_filt / crate::car::GRAVITY,
            max_slip_angle_deg: max_slip,
            wheelspin,
            front_lock,
            rear_lock,
            s: self.track_point.s,
            d: self.track_point.d,
            off_track: self.off_track,
            aero_mode: s.aero_mode,
            weather: self.car.weather,
            compound: self.car.compound,
            tyre_wear: self.car.tyre_wear,
            high_wear_warning: self.car.tyre_wear >= HIGH_WEAR_THRESHOLD,
            aero_damage: self.car.aero_damage,
            downforce_n: self.car.downforce_n(),
            drag_n: self.car.drag_n(),
            battery_pct: 100.0 * s.battery_j / battery_capacity_j,
            battery_j: s.battery_j,
            battery_capacity_j,
            boost_active: self.boost_active,
            brake_bias: s.brake_bias,
            brake_migration: s.brake_migration,
            diff_entry: s.diff_entry,
            diff_mid: s.diff_mid,
            diff_exit: s.diff_exit,
            diff_phase: s.diff_phase,
            engine_map: s.engine_map,
            overtake_active: s.overtake_active,
            power_w: s.drive_power_w,
            deploy_power_w: s.deploy_power_w,
            harvest_power_w: s.harvest_power_w,
            fuel_used_kg: s.fuel_used_kg,
            lap: self.laps_completed + 1,
            current_lap_ms: self.current_lap_ms(),
            last_lap_ms: self.last_lap_ms,
            best_lap_ms: self.best_lap_ms,
            laps_completed: self.laps_completed,
            x: s.x,
            y: s.y,
            yaw: s.yaw,
            resets: self.resets,
            preset: self.config.preset,
            calibration: self.config.calibration,
        }
    }

    fn compute_state_hash(&self) -> u64 {
        let mut fnv = Fnv::new();
        let s = &self.car.state;
        fnv.write_u64(self.tick);
        for value in [
            s.x,
            s.y,
            s.yaw,
            s.u,
            s.v,
            s.yaw_rate,
            s.shift_timer,
            s.battery_j,
            s.battery_extra_j,
            s.brake_bias,
            f64::from(s.brake_migration),
            f64::from(s.diff_entry),
            f64::from(s.diff_mid),
            f64::from(s.diff_exit),
            f64::from(s.engine_map as u8),
            s.fuel_used_kg,
            self.assist_brake,
            s.deploy_power_w,
            s.harvest_power_w,
            s.ax_filt,
            s.ay_filt,
            s.engine_rpm,
            s.drive_power_w,
            s.help_throttle,
            s.help_brake,
            self.driver.steer,
            self.driver.throttle,
            self.driver.brake,
            self.driver.steer_angle,
            self.track_point.s,
            self.track_point.d,
            self.prev_s,
        ] {
            fnv.write_f64(value);
        }
        for wheel in s.wheels {
            fnv.write_f64(wheel);
        }
        for i in 0..4 {
            fnv.write_f64(s.slip_ratio[i]);
            fnv.write_f64(s.slip_angle[i]);
            fnv.write_f64(s.wheel_load[i]);
            fnv.write_f64(s.tyre_fx[i]);
            fnv.write_f64(s.tyre_fy[i]);
            fnv.write_u64(u64::from(s.locked[i]));
        }
        fnv.write_u64(s.gear as i64 as u64);
        fnv.write_u64(u64::from(matches!(s.aero_mode, AeroMode::Straight)));
        fnv.write_u64(u64::from(s.overtake_active));
        fnv.write_u64(match s.diff_phase {
            DiffPhase::Entry => 0,
            DiffPhase::Mid => 1,
            DiffPhase::Exit => 2,
        });
        fnv.write_u64(u64::from(self.off_track));
        fnv.write_u64(u64::from(self.aero_requested));
        fnv.write_u64(u64::from(self.boost_active));
        fnv.write_u64(self.off_track_ticks);
        fnv.write_u64(self.off_track_recovery_ticks);
        fnv.write_u64(u64::from(self.laps_completed));
        fnv.write_u64(self.lap_start_tick);
        fnv.write_u64(self.last_lap_ms.unwrap_or(u64::MAX));
        fnv.write_u64(self.best_lap_ms.unwrap_or(u64::MAX));
        fnv.write_u64(self.penalty_ms);
        fnv.write_u64(u64::from(self.resets));
        fnv.write_u64(u64::from(self.lap_invalid));
        fnv.write_u64(u64::from(self.last_lap_invalid));
        fnv.write_u64(u64::from(self.invalidate_laps));
        fnv.write_u64(self.reset_penalty_ms);
        fnv.write_f64(self.car.tyre_wear);
        fnv.write_u64(u64::from(self.car.compound.as_u8()));
        fnv.write_u64(u64::from(self.car.weather.as_u8()));
        fnv.write_u64(u64::from(self.car.aero_damage.front_wing));
        fnv.write_u64(u64::from(self.car.aero_damage.floor));
        fnv.write_f64(self.limiter_kmh.unwrap_or(-1.0));
        fnv.write_f64(self.car.launch_bog_s);
        fnv.write_f64(self.car.launch_wheelspin_s);
        fnv.finish()
    }
}

/// Automatic brake pedal for braking assist: zero at or below the scaled
/// racing-line profile speed, rising linearly to full brake over
/// `BRAKING_ASSIST_BAND_KMH`. The profile target is multiplied by the current
/// tyre grip (Compound, Weather preset and Tyre wear), so the assisted line
/// stays inside the grip as tyres wear or rain falls.
fn braking_assist_pedal(car: &Car, profile_kmh: Option<f64>) -> f64 {
    let Some(profile_kmh) = profile_kmh else {
        return 0.0;
    };
    let grip_factor = (car.params.grip_scale * car.tyre_grip_scale()).max(0.0);
    let target_kmh = profile_kmh * BRAKING_ASSIST_PROFILE_SCALE * grip_factor;
    ((car.speed_kmh() - target_kmh) / BRAKING_ASSIST_BAND_KMH).clamp(0.0, 1.0)
}

/// Plays a canonical input log headlessly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayResult {
    pub ticks: u64,
    pub history_hash: u64,
    pub final_state_hash: u64,
    pub laps_completed: u32,
    pub last_lap_ms: Option<u64>,
    pub best_lap_ms: Option<u64>,
    pub off_track_ticks: u64,
    pub resets: u32,
}

impl ReplayResult {
    pub fn from_sim<T: TrackModel>(sim: &DriveSim<T>) -> Self {
        Self {
            ticks: sim.tick,
            history_hash: sim.history_hash(),
            final_state_hash: sim.state_hash(),
            laps_completed: sim.laps_completed,
            last_lap_ms: sim.last_lap_ms,
            best_lap_ms: sim.best_lap_ms,
            off_track_ticks: sim.off_track_ticks,
            resets: sim.resets,
        }
    }
}

pub fn replay_log(log: &InputLog) -> ReplayResult {
    let mut sim = DriveSim::new(SimConfig {
        preset: log.preset,
        calibration: log.calibration,
        substeps: log.substeps,
        seed: log.seed,
        weather: log.weather,
        compound: log.compound,
    });
    for action in &log.actions {
        sim.tick(*action);
    }
    ReplayResult::from_sim(&sim)
}

/// Fixed-tick accumulator. Add one frame's duration in nanoseconds and it
/// returns how many 2 ms simulation ticks are due; `alpha` is the fraction
/// between ticks for interpolated rendering. Integer arithmetic keeps the same
/// tick stream at every frame rate.
#[derive(Debug, Clone)]
pub struct TickAccumulator {
    tick_ns: u64,
    accum_ns: u64,
}

impl Default for TickAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl TickAccumulator {
    pub fn new() -> Self {
        Self {
            tick_ns: TICK_MS * 1_000_000,
            accum_ns: 0,
        }
    }

    /// Adds a frame budget and returns the number of ticks now due.
    pub fn frame(&mut self, frame_ns: u64) -> u32 {
        self.accum_ns += frame_ns;
        let due = (self.accum_ns / self.tick_ns) as u32;
        self.accum_ns %= self.tick_ns;
        due
    }

    /// Interpolation fraction in [0, 1) between the last and next tick.
    pub fn alpha(&self) -> f64 {
        self.accum_ns as f64 / self.tick_ns as f64
    }
}

/// Small FNV-1a hasher shared by session, car, AI and race state hashes.
pub(crate) struct Fnv(u64);

impl Fnv {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    pub(crate) fn new() -> Self {
        Self(Self::OFFSET)
    }

    pub(crate) fn new_from(value: u64) -> Self {
        Self(value)
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    pub(crate) fn write_u64(&mut self, value: u64) {
        self.write(&value.to_le_bytes());
    }

    pub(crate) fn write_f64(&mut self, value: f64) {
        // Normalise negative zero so hashes depend on number value, not sign bit.
        let bits = if value == 0.0 { 0 } else { value.to_bits() };
        self.write(&bits.to_le_bytes());
    }

    pub(crate) fn finish(&self) -> u64 {
        self.0
    }
}
