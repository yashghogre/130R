//! 2026 spec-car physics: four-wheel force model at a fixed substep.
//!
//! Production-ready core promoted from Spike 2 (car feel). Units are metres,
//! seconds, kilograms, radians, newtons, watts and joules. Nothing here reads
//! the wall clock, the terminal or random numbers; one step is a pure function
//! of state and controls, so the same inputs replay identically.
//!
//! Model summary (Tier 2 from the research report):
//! - per-wheel slip angle and slip ratio,
//! - simplified Magic Formula with a load-sensitive peak,
//! - friction-ellipse combine,
//! - quasi-static longitudinal and lateral load transfer,
//! - drag and downforce proportional to v^2, separate Corner/Straight aero,
//! - 8-speed gearbox plus reverse, torque/power caps, shift cut, engine braking,
//!   over-rev rejection,
//! - brakes with bias, migration and lock-up,
//! - limited-slip differential with entry, mid and exit lock,
//! - engine map / fuel mode trimming ICE power and fuel burn,
//! - 2026 energy rules: battery state of charge, deployment taper above 290 km/h,
//!   Overtake Mode full power to 337 km/h, Boost (+150 kW), and harvesting from
//!   braking, lift-off, part throttle and superclip.
//!
//! The 500 Hz step allocates nothing: all state is fixed-size `Copy` data.

use std::f64::consts::PI;

use serde::{Deserialize, Serialize};

/// Wheel index order used by every per-wheel array: front left, front right,
/// rear left, rear right.
pub const WHEEL_FL: usize = 0;
pub const WHEEL_FR: usize = 1;
pub const WHEEL_RL: usize = 2;
pub const WHEEL_RR: usize = 3;

/// Standard gravity, m/s^2.
pub const GRAVITY: f64 = 9.81;

// ---------------------------------------------------------------------------
// Spec car constants. Sources: FIA 2026 figures compiled in
// `.devlocal/research/terminal-f1-game-design.md` (§3.2, §3.5, §4.1) and the
// Spike 2 measurements in `docs/spikes/02-car-feel.md`. Values marked "tuned"
// were fitted to the research anchors during Spike 2.
// ---------------------------------------------------------------------------

/// Minimum 2026 car mass including driver and tyres, kg (research §3.5: 768 kg).
pub const SPEC_MASS_KG: f64 = 768.0;
/// Yaw inertia about the vertical axis, kg m^2 (tuned; typical open-wheel range).
pub const SPEC_YAW_INERTIA_KGM2: f64 = 1050.0;
/// Centre-of-gravity height, m (tuned; low open-wheel CG).
pub const SPEC_CG_HEIGHT_M: f64 = 0.30;
/// Wheelbase, m (research §3.5: 3400 mm).
pub const SPEC_WHEELBASE_M: f64 = 3.4;
/// Static weight share on the front axle (tuned; typical 2026 balance).
pub const SPEC_FRONT_WEIGHT_SHARE: f64 = 0.46;
/// Front track width, m (tuned within the 1900 mm 2026 overall width, research §3.5).
pub const SPEC_TRACK_FRONT_M: f64 = 1.60;
/// Rear track width, m (tuned within the 1900 mm 2026 overall width, research §3.5).
pub const SPEC_TRACK_REAR_M: f64 = 1.55;
/// Effective rolling radius of the 18-inch tyre, m (tuned).
pub const SPEC_WHEEL_RADIUS_M: f64 = 0.36;
/// Rotational inertia of one wheel and tyre, kg m^2 (tuned).
pub const SPEC_WHEEL_INERTIA_KGM2: f64 = 0.9;
/// Share of lateral load transfer taken by the front axle (tuned balance).
pub const SPEC_ROLL_SPLIT_FRONT: f64 = 0.52;

/// Peak friction coefficient at the nominal wheel load (tuned to the LibreCorsa
/// 2026 band: 2.2-3.8 g at 120 km/h and 3.4-5.5 g at 240 km/h, research §3.2).
pub const SPEC_MU_NOMINAL: f64 = 2.0;
/// Fractional drop of peak friction per nominal wheel load of extra load
/// (research §3.2 load sensitivity; tuned to LibreCorsa's 1.83 at 4 kN).
pub const SPEC_LOAD_SENSITIVITY: f64 = 0.08;
/// Lateral Magic Formula stiffness (tuned so peak grip sits at 6 degrees slip,
/// research §3.2; C = 1.3 and E = 0.8 from the same section).
pub const TYRE_LAT_B: f64 = 71.0;
/// Lateral Magic Formula shape factor (research §3.2: C = 1.3).
pub const TYRE_LAT_C: f64 = 1.3;
/// Lateral Magic Formula curvature factor (research §3.2 example range;
/// tuned with B so the peak lands near 6 degrees).
pub const TYRE_LAT_E: f64 = 0.8;
/// Longitudinal Magic Formula stiffness (tuned so peak drive/brake grip sits
/// near 11% slip; C = 1.65 and E = 0.9 follow the research §3.2 example, which
/// also leaves a locked wheel with about 81% of peak grip).
pub const TYRE_LONG_B: f64 = 26.0;
/// Longitudinal Magic Formula shape factor (research §3.2: C = 1.65).
pub const TYRE_LONG_C: f64 = 1.65;
/// Longitudinal Magic Formula curvature factor (tuned; see `TYRE_LONG_B`).
pub const TYRE_LONG_E: f64 = 0.9;
/// Grip multiplier for a dry soft Compound baseline (the frozen car-feel baseline).
pub const SPEC_GRIP_SCALE: f64 = 1.0;

// ---------------------------------------------------------------------------
// Compounds, Tyre wear and Weather presets. The research report (§3.2, §5.3)
// gives the qualitative model (dry slick friction 1.6-2.0, wet/damp about 0.82
// of dry, three dry Compounds with distinct pace and wear) but no per-Compound
// table, so the values below are tuned game balance. Each Compound has its own
// grip and wear rate; a session's Weather preset scales grip on top.
// ---------------------------------------------------------------------------

/// Grip multiplier of the soft Compound (baseline 1.0, the most grip).
pub const SOFT_GRIP_SCALE: f64 = 1.0;
/// Grip multiplier of the medium Compound (tuned: 3% below soft).
pub const MEDIUM_GRIP_SCALE: f64 = 0.97;
/// Grip multiplier of the hard Compound (tuned: 3% below medium).
pub const HARD_GRIP_SCALE: f64 = 0.94;
/// Grip multiplier of the intermediate Compound (tuned, wet-weather tyre).
pub const INTERMEDIATE_GRIP_SCALE: f64 = 0.84;
/// Grip multiplier of the wet Compound (tuned, lowest grip).
pub const WET_GRIP_SCALE: f64 = 0.76;

/// Tyre wear gained per metre at nominal wheel load for the soft Compound,
/// fraction 0..1 per metre (tuned: about 23% per Monza lap, crossing the
/// high-wear threshold early in lap 3).
pub const SOFT_WEAR_PER_M: f64 = 0.000_020;
/// Tyre wear gained per metre at nominal wheel load for the medium Compound
/// (tuned: about 14% per Monza lap, crossing the threshold during lap 4).
pub const MEDIUM_WEAR_PER_M: f64 = 0.000_013;
/// Tyre wear gained per metre at nominal wheel load for the hard Compound
/// (tuned: about 8% per Monza lap, crossing the threshold during lap 7).
pub const HARD_WEAR_PER_M: f64 = 0.000_007;
/// Tyre wear gained per metre at nominal wheel load for the intermediate
/// Compound (tuned: faster than medium and wet, about 14% per Light rain lap).
pub const INTERMEDIATE_WEAR_PER_M: f64 = 0.000_016;
/// Tyre wear gained per metre at nominal wheel load for the wet Compound
/// (tuned: slower than intermediate, about 9% per Heavy rain lap).
pub const WET_WEAR_PER_M: f64 = 0.000_011;

/// Fraction of grip lost when Tyre wear reaches 1.0 (fully worn); tuned game
/// balance (12.5%) so a worn set is clearly slower but the car stays drivable.
pub const WEAR_GRIP_LOSS: f64 = 0.125;
/// Tyre wear fraction that raises the high-wear HUD warning and is the AI pit
/// threshold: half worn (tuned game balance).
pub const HIGH_WEAR_THRESHOLD: f64 = 0.50;

/// Grip multiplier of the Dry Weather preset.
pub const DRY_GRIP_SCALE: f64 = 1.0;
/// Grip multiplier of the Light rain Weather preset, on top of the Compound
/// (tuned: about 14% below dry; the research report's wet/damp example is 0.82).
pub const LIGHT_RAIN_GRIP_SCALE: f64 = 0.86;
/// Grip multiplier of the Heavy rain Weather preset, on top of the Compound
/// (tuned: about 22% below dry).
pub const HEAVY_RAIN_GRIP_SCALE: f64 = 0.78;

/// Air density, kg/m^3 (research §3.2 reference: 1.2).
pub const AIR_DENSITY_KGM3: f64 = 1.2;
/// Drag area (Cd * A) in Corner Mode, m^2 (tuned; high-downforce wing setting).
pub const CDA_CORNER_M2: f64 = 0.95;
/// Drag area (Cd * A) in Straight Mode, m^2 (tuned to the 2026 target of -55%
/// drag against a 2025 CdA of about 1.35 m^2, research §3.2).
pub const CDA_STRAIGHT_M2: f64 = 0.58;
/// Downforce area (Cl * A) in Corner Mode, m^2 (tuned to the LibreCorsa
/// lateral-g band at 120 and 240 km/h, research §3.2).
pub const CLA_CORNER_M2: f64 = 3.7;
/// Downforce area (Cl * A) in Straight Mode, m^2 (slightly lower than Corner
/// Mode, as the 2026 Active Aero rules describe; research §3.2).
pub const CLA_STRAIGHT_M2: f64 = 2.9;
/// Share of downforce on the front axle (research §3.2: about 40/60).
pub const DOWNFORCE_FRONT_SHARE: f64 = 0.40;
/// Rolling resistance coefficient on tarmac (tuned; typical dry asphalt).
pub const ROLLING_RESISTANCE_COEFF: f64 = 0.014;

/// Total brake torque at full pedal, N m (tuned: full pedal locks the wheels
/// at speed, half brake gives about 2.4 g from 200 km/h).
pub const BRAKE_TORQUE_TOTAL_NM: f64 = 12_000.0;
/// Default brake bias toward the front axle (tuned so half brake locks the
/// front before the rear; matches the 57-60% range real cars run).
pub const DEFAULT_BRAKE_BIAS_FRONT: f64 = 0.60;
/// Allowed range of brake bias while driving.
pub const BRAKE_BIAS_MIN: f64 = 0.30;
/// Allowed range of brake bias while driving.
pub const BRAKE_BIAS_MAX: f64 = 0.80;

/// Overall gear ratios for the 8 forward gears (tuned so 8th hits the 15,000
/// rpm rev limit near 350 km/h; research §3.5: 8 forward gears).
pub const GEAR_RATIOS: [f64; 8] = [17.0, 14.58, 12.5, 10.72, 9.2, 7.89, 6.77, 5.8];
/// Reverse gear ratio (tuned).
pub const REVERSE_RATIO: f64 = 14.0;
/// Drivetrain efficiency (research §3.2: eta about 0.9).
pub const DRIVE_EFFICIENCY: f64 = 0.92;
/// Internal combustion engine power cap, W (research §3.2: 400 kW ICE).
pub const ICE_POWER_W: f64 = 400_000.0;
/// Electric motor power cap, W (research §3.2: 350 kW MGU-K).
pub const MGUK_POWER_W: f64 = 350_000.0;
/// Extra power while Boost is held, W (spec: capped at +150 kW).
pub const BOOST_POWER_W: f64 = 150_000.0;
/// Combined crank torque cap, N m (tuned so a half-throttle launch is
/// traction-safe while full throttle can spin the rears without traction control).
pub const TORQUE_CAP_NM: f64 = 800.0;
/// Rev limit, rpm (research §3.5: 15,000 rpm).
pub const REV_LIMIT_RPM: f64 = 15_000.0;
/// Engine idle speed used for the HUD in neutral, rpm (tuned display value).
pub const IDLE_RPM: f64 = 4_000.0;
/// Torque interruption on each shift, s (research §4.1: 60-100 ms; FIA maxima
/// are 200 ms up and 300 ms down).
pub const SHIFT_CUT_TIME_S: f64 = 0.08;
/// Scaling factor on the engine braking curve (tuned).
pub const ENGINE_BRAKING_FACTOR: f64 = 1.0;
/// Constant part of the off-throttle engine braking torque at the crank, N m (tuned).
pub const ENGINE_BRAKE_BASE_NM: f64 = 25.0;
/// Speed-proportional part of engine braking torque, N m per rad/s (tuned).
pub const ENGINE_BRAKE_RPM_SLOPE_NM_S: f64 = 0.03;
/// Lowest value of the low-rpm torque multiplier, modelling low-rpm
/// clutch/boost lag (tuned). The multiplier ramps linearly from this 20% floor
/// (reached at 1,800 rpm) up to full torque at `LOW_RPM_TORQUE_FULL_RPM`.
pub const LOW_RPM_TORQUE_FLOOR: f64 = 0.2;
/// Engine speed at which the low-rpm torque multiplier reaches 1, rpm (tuned):
/// the multiplier is `rpm / LOW_RPM_TORQUE_FULL_RPM` clamped to
/// `LOW_RPM_TORQUE_FLOOR ..= 1.0`, a linear ramp from the 20% floor at
/// 1,800 rpm to full torque at 9,000 rpm.
pub const LOW_RPM_TORQUE_FULL_RPM: f64 = 9_000.0;

/// Battery capacity, J (Spike 2 assumption; the research report gives no
/// 2026 battery capacity, so the prototype 4.0 MJ store is kept).
pub const BATTERY_CAPACITY_J: f64 = 4_000_000.0;
/// Speed above which electric deployment tapers, km/h (spec: tapers above 290 km/h).
pub const DEPLOY_TAPER_START_KMH: f64 = 290.0;
/// Speed at which tapered deployment reaches zero, km/h (tuned so normal
/// deployment fades before the Straight Mode top speed).
pub const DEPLOY_TAPER_END_KMH: f64 = 350.0;
/// Speed up to which Overtake Mode holds full MGU-K power, km/h (spec and
/// research §5.7: full 350 kW up to 337 km/h).
pub const OVERTAKE_FULL_POWER_KMH: f64 = 337.0;
/// Extra harvestable energy granted on a lap unlocked by Overtake Mode, J
/// (spec and research §5.7: +0.5 MJ).
pub const OVERTAKE_EXTRA_ENERGY_J: f64 = 500_000.0;
/// Fraction of braking power recovered into the battery (prototype assumption).
pub const HARVEST_EFFICIENCY: f64 = 0.6;
/// Share of MGU-K power harvested while coasting off throttle and brake
/// (lift-off), tuned game balance; research §5.7 lists lift-off as the
/// driver-controlled recharge mode behind lift-and-coast.
pub const LIFT_HARVEST_FRACTION: f64 = 0.40;
/// Share of MGU-K power harvested at part throttle, scaled by the missing
/// throttle, tuned game balance; research §5.7 lists part-throttle recharge.
pub const PART_THROTTLE_HARVEST_FRACTION: f64 = 0.60;
/// Throttle below which the pedal counts as part throttle (tuned; full key is 1.0).
const PART_THROTTLE_MAX: f64 = 0.95;
/// Speed at which full-throttle superclip harvesting starts, km/h (tuned so
/// low-speed acceleration is unchanged; research §5.7: superclip slows cars at
/// the end of long straights).
pub const SUPERCLIP_START_KMH: f64 = 310.0;
/// Speed at which superclip reaches its full fraction, km/h (tuned).
pub const SUPERCLIP_FULL_KMH: f64 = 345.0;
/// Maximum share of MGU-K power harvested by superclip (tuned; research §5.7
/// quotes a post-Miami superclip peak of 350 kW).
pub const SUPERCLIP_HARVEST_FRACTION: f64 = 0.60;
/// Battery state of charge needed for superclip, as a fraction of capacity
/// (tuned game balance: a depleted battery is not recharged while flat out).
pub const SUPERCLIP_MIN_SOC_FRACTION: f64 = 0.50;

/// Highest brake migration level (0 = off).
pub const BRAKE_MIGRATION_MAX: u8 = 5;
/// Front-bias shift at full brake pedal per level of brake migration (tuned;
/// research §3.2: brake migration moves bias with pedal pressure).
const BRAKE_MIGRATION_SHIFT_PER_LEVEL: f64 = 0.05;
/// Pedal pressure at which brake migration leaves the base bias unchanged
/// (half pedal), so high pressure gives more front bias and low pressure more rear.
const BRAKE_MIGRATION_PIVOT: f64 = 0.5;

/// Highest differential lock level (0 = open).
pub const DIFF_MAX_LEVEL: u8 = 4;
/// Default differential lock level for entry, mid and exit. Zero keeps the
/// prototype's equal-torque rear axle until the driver selects a lock level.
pub const DEFAULT_DIFF_LEVEL: u8 = 0;
/// Coupling torque per rad/s of rear wheel speed difference at full lock,
/// N m s/rad (tuned so a full-lock differential clearly resists wheel speed
/// difference without destabilising the 2 kHz wheel step).
const DIFF_COUPLING_NM_PER_RAD_S: f64 = 600.0;

/// Fuel burned at full ICE power in Race map, kg/s (tuned game balance so a
/// lap shows a measurable consumption difference between maps).
pub const FUEL_FULL_FLOW_KG_S: f64 = 0.35;
/// ICE power multiplier in Save map (tuned game balance; research §7.1:
/// Push / Race / Save engine map trades pace for fuel).
const ENGINE_MAP_SAVE_POWER_SCALE: f64 = 0.90;
/// ICE power multiplier in Race map (baseline 400 kW).
const ENGINE_MAP_RACE_POWER_SCALE: f64 = 1.0;
/// ICE power multiplier in Push map (tuned game balance).
const ENGINE_MAP_PUSH_POWER_SCALE: f64 = 1.06;
/// Fuel-flow multiplier in Save map (tuned game balance).
const ENGINE_MAP_SAVE_FUEL_SCALE: f64 = 0.85;
/// Fuel-flow multiplier in Race map (baseline).
const ENGINE_MAP_RACE_FUEL_SCALE: f64 = 1.0;
/// Fuel-flow multiplier in Push map (tuned game balance).
const ENGINE_MAP_PUSH_FUEL_SCALE: f64 = 1.15;

// Numerical and low-speed guards (tuned for stability at 1-2 kHz substeps).
/// Below this speed the slip-ratio denominator is held at this floor, m/s.
const SLIP_SPEED_FLOOR_MS: f64 = 1.0;
/// Denominator floor for slip angle, m/s.
const SLIP_ANGLE_SPEED_FLOOR_MS: f64 = 0.5;
/// Hard clamps on slip inputs to keep the Magic Formula well behaved.
const SLIP_RATIO_CLAMP: f64 = 4.0;
/// Hard clamp on slip angle, radians.
const SLIP_ANGLE_CLAMP_RAD: f64 = 0.5;
/// Time constant of the acceleration filter used for load transfer, s (tuned:
/// approximates quasi-static transfer without an algebraic loop).
const LOAD_TRANSFER_FILTER_TAU_S: f64 = 0.02;

// Driver-assist thresholds (research §4.1; tuned in Spike 2).
/// Traction control starts cutting drive torque at this rear slip ratio.
const TC_SLIP_START: f64 = 0.10;
/// Traction control cuts linearly to zero over this much extra slip.
const TC_SLIP_BAND: f64 = 0.06;
/// ABS starts reducing brake torque at this lock-up slip ratio (negative).
const ABS_SLIP_START: f64 = 0.10;
/// ABS reduces brake torque linearly to its floor over this much extra slip.
const ABS_SLIP_BAND: f64 = 0.15;
/// Smallest brake torque share ABS leaves applied.
const ABS_MIN_SCALE: f64 = 0.05;
/// Slip-limited pedal help starts cutting throttle at this rear slip ratio (research §4.1 thresholds; tuned).
const HELP_THROTTLE_SLIP_START: f64 = 0.12;
/// Slip-limited pedal help starts cutting brake at this lock-up slip ratio (research §4.1).
const HELP_BRAKE_SLIP_START: f64 = 0.10;
/// Pedal-help cut rate per second (research §4.1: 28/s).
const HELP_CUT_RATE_PER_S: f64 = 28.0;
/// Pedal-help recovery rate per second (research §4.1: 3/s).
const HELP_RECOVER_RATE_PER_S: f64 = 3.0;
/// Throttle floor of pedal help below 130 km/h (research §4.1: 0.48 slow).
const HELP_THROTTLE_FLOOR_SLOW: f64 = 0.48;
/// Throttle floor of pedal help above 160 km/h (research §4.1: 0.72 fast).
const HELP_THROTTLE_FLOOR_FAST: f64 = 0.72;
/// Speed at which the throttle floor starts rising, km/h (research §4.1: 160 km/h fast floor).
const HELP_THROTTLE_FAST_KMH: f64 = 160.0;
/// Span over which the throttle floor rises between 130 and 160 km/h, km/h (tuned).
const HELP_THROTTLE_RAMP_KMH: f64 = 30.0;
/// Brake floor of pedal help (research §4.1 gives 0.5-to-0.1 range; tuned to 0.15).
const HELP_BRAKE_FLOOR: f64 = 0.15;

// Reverse and rest handling.
/// Brake pedal needed to hold at a standstill before reverse engages.
const REVERSE_ENGAGE_BRAKE: f64 = 0.5;
/// Maximum speed magnitude for reverse engagement, m/s.
const REVERSE_ENGAGE_MAX_SPEED_MS: f64 = 0.5;
/// Hold time at a standstill before reverse engages, s (tuned so a tap does not trigger it).
const REVERSE_HOLD_TIME_S: f64 = 0.35;
/// Speed below which the car settles to rest, m/s.
const REST_SPEED_MS: f64 = 0.02;
/// Throttle below which the rest settle applies.
const REST_THROTTLE: f64 = 0.01;
/// Brake above which a resting car's wheels are zeroed, fraction of pedal.
const REST_BRAKE: f64 = 0.05;
/// Speed above which a stopped wheel counts as locked for telemetry, m/s.
const LOCK_MIN_SPEED_MS: f64 = 1.0;
/// Wheel speed magnitude below which a wheel counts as stopped, rad/s.
const LOCK_WHEEL_OMEGA_RAD_S: f64 = 0.2;
/// Slip-ratio magnitude above which a stopped wheel counts as locked.
const LOCK_SLIP_RATIO: f64 = 0.5;
/// Minimum engine speed used as a divisor when converting power to torque, rad/s.
const MIN_ENGINE_OMEGA_RAD_S: f64 = 1.0;
/// Pedal input above which the motor deploys and harvest/help logic considers the pedal pressed.
const PEDAL_ACTIVE_THRESHOLD: f64 = 0.05;
/// Throttle above which the engine delivers drive torque.
const PEDAL_DRIVE_THRESHOLD: f64 = 0.02;
/// Minimum speed for brake energy harvesting, m/s.
const HARVEST_MIN_SPEED_MS: f64 = 3.0;
/// Speed at which rolling resistance reaches its full value, m/s (smoothed to zero at rest).
const ROLLING_FULL_SPEED_MS: f64 = 1.0;
/// Speed below which drag and rolling resistance are skipped, m/s.
const MIN_RESISTANCE_SPEED_MS: f64 = 1e-6;
/// Throttle below which holding brake at rest engages reverse.
const REVERSE_ENGAGE_MAX_THROTTLE: f64 = 0.1;
/// Maximum speed for shifting from neutral into reverse, m/s.
const REVERSE_FROM_NEUTRAL_MAX_SPEED_MS: f64 = 1.0;
/// Speed below which body slip angle is reported as zero, m/s.
const BODY_SLIP_MIN_SPEED_MS: f64 = 0.5;

// Launch effects. The pre-start engine revs are simulated by the race start
// logic; the revs at clutch release decide whether the launch is clean, bogs
// down (too few revs) or spins the rear tyres (too many revs).
/// Duration of a bogged-down launch, s (tuned so a bad start costs about a second).
pub const LAUNCH_BOG_TIME_S: f64 = 0.7;
/// Engine torque multiplier while a launch is bogged down (tuned).
pub const LAUNCH_BOG_TORQUE_SCALE: f64 = 0.55;
/// Duration of over-rev launch wheelspin, s (tuned against the launch spread).
pub const LAUNCH_WHEELSPIN_TIME_S: f64 = 0.8;
/// Rear-tyre grip multiplier while an over-rev launch spins the wheels (tuned).
pub const LAUNCH_WHEELSPIN_REAR_GRIP_SCALE: f64 = 0.70;

/// Active Aero wing state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AeroMode {
    /// High downforce, high drag.
    Corner,
    /// Low drag, slightly lower downforce; only allowed in Straight Mode zones.
    Straight,
}

/// Engine map / fuel mode chosen on the Energy MFD page. Push trades fuel
/// for pace, Race is the baseline and Save trims power to cut fuel burn
/// (research §7.1 and §7.3: Push / Race / Save engine map).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EngineMap {
    Save,
    #[default]
    Race,
    Push,
}

impl EngineMap {
    /// Every map from most economical to most aggressive.
    pub const ALL: [EngineMap; 3] = [EngineMap::Save, EngineMap::Race, EngineMap::Push];

    pub fn label(self) -> &'static str {
        match self {
            EngineMap::Save => "Save",
            EngineMap::Race => "Race",
            EngineMap::Push => "Push",
        }
    }

    /// ICE power multiplier for this map.
    pub fn ice_power_scale(self) -> f64 {
        match self {
            EngineMap::Save => ENGINE_MAP_SAVE_POWER_SCALE,
            EngineMap::Race => ENGINE_MAP_RACE_POWER_SCALE,
            EngineMap::Push => ENGINE_MAP_PUSH_POWER_SCALE,
        }
    }

    /// Fuel-flow multiplier for this map.
    pub fn fuel_scale(self) -> f64 {
        match self {
            EngineMap::Save => ENGINE_MAP_SAVE_FUEL_SCALE,
            EngineMap::Race => ENGINE_MAP_RACE_FUEL_SCALE,
            EngineMap::Push => ENGINE_MAP_PUSH_FUEL_SCALE,
        }
    }

    /// Moves `steps` levels towards Push (`steps > 0`) or Save (`steps < 0`),
    /// clamped to the ends of the map range.
    pub fn adjusted(self, steps: i8) -> Self {
        let current = match self {
            EngineMap::Save => 0i8,
            EngineMap::Race => 1,
            EngineMap::Push => 2,
        };
        match (current + steps).clamp(0, 2) {
            0 => EngineMap::Save,
            1 => EngineMap::Race,
            _ => EngineMap::Push,
        }
    }
}

/// The five tyre Compounds (glossary: soft, medium, hard, intermediate, wet).
/// Each has its own grip level and wear rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Compound {
    Soft,
    #[default]
    Medium,
    Hard,
    Intermediate,
    Wet,
}

impl Compound {
    /// Every Compound, in glossary order.
    pub const ALL: [Compound; 5] = [
        Compound::Soft,
        Compound::Medium,
        Compound::Hard,
        Compound::Intermediate,
        Compound::Wet,
    ];
    /// The dry Compounds the player can choose from in Dry sessions.
    pub const DRY: [Compound; 3] = [Compound::Soft, Compound::Medium, Compound::Hard];

    pub fn label(self) -> &'static str {
        match self {
            Compound::Soft => "Soft",
            Compound::Medium => "Medium",
            Compound::Hard => "Hard",
            Compound::Intermediate => "Intermediate",
            Compound::Wet => "Wet",
        }
    }

    /// True for the soft, medium and hard Compounds allowed in Dry.
    pub fn is_dry(self) -> bool {
        matches!(self, Compound::Soft | Compound::Medium | Compound::Hard)
    }

    /// Grip multiplier of this Compound against a dry soft baseline.
    pub fn grip_scale(self) -> f64 {
        match self {
            Compound::Soft => SOFT_GRIP_SCALE,
            Compound::Medium => MEDIUM_GRIP_SCALE,
            Compound::Hard => HARD_GRIP_SCALE,
            Compound::Intermediate => INTERMEDIATE_GRIP_SCALE,
            Compound::Wet => WET_GRIP_SCALE,
        }
    }

    /// Tyre wear gained per metre travelled at nominal wheel load, fraction
    /// 0..1 per metre (scaled in the physics step by total tyre load).
    pub fn wear_rate_per_m(self) -> f64 {
        match self {
            Compound::Soft => SOFT_WEAR_PER_M,
            Compound::Medium => MEDIUM_WEAR_PER_M,
            Compound::Hard => HARD_WEAR_PER_M,
            Compound::Intermediate => INTERMEDIATE_WEAR_PER_M,
            Compound::Wet => WET_WEAR_PER_M,
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            Compound::Soft => 0,
            Compound::Medium => 1,
            Compound::Hard => 2,
            Compound::Intermediate => 3,
            Compound::Wet => 4,
        }
    }

    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Compound::Soft),
            1 => Some(Compound::Medium),
            2 => Some(Compound::Hard),
            3 => Some(Compound::Intermediate),
            4 => Some(Compound::Wet),
            _ => None,
        }
    }
}

/// Weather preset fixed for a whole session (glossary: Dry, Light rain, Heavy rain).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeatherPreset {
    #[default]
    Dry,
    LightRain,
    HeavyRain,
}

impl WeatherPreset {
    /// Every Weather preset, in picker order.
    pub const ALL: [WeatherPreset; 3] = [
        WeatherPreset::Dry,
        WeatherPreset::LightRain,
        WeatherPreset::HeavyRain,
    ];

    pub fn label(self) -> &'static str {
        match self {
            WeatherPreset::Dry => "Dry",
            WeatherPreset::LightRain => "Light rain",
            WeatherPreset::HeavyRain => "Heavy rain",
        }
    }

    /// True for Light rain and Heavy rain.
    pub fn is_wet(self) -> bool {
        !matches!(self, WeatherPreset::Dry)
    }

    /// Grip multiplier of this Weather preset, applied on top of the Compound.
    pub fn grip_scale(self) -> f64 {
        match self {
            WeatherPreset::Dry => DRY_GRIP_SCALE,
            WeatherPreset::LightRain => LIGHT_RAIN_GRIP_SCALE,
            WeatherPreset::HeavyRain => HEAVY_RAIN_GRIP_SCALE,
        }
    }

    /// Starting Compound for this Weather preset: Light rain forces
    /// intermediates and Heavy rain forces wets for every car; Dry keeps the
    /// chosen dry Compound (medium when the choice is not a dry Compound).
    pub fn starting_compound(self, chosen: Compound) -> Compound {
        match self {
            WeatherPreset::Dry => {
                if chosen.is_dry() {
                    chosen
                } else {
                    Compound::Medium
                }
            }
            WeatherPreset::LightRain => Compound::Intermediate,
            WeatherPreset::HeavyRain => Compound::Wet,
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            WeatherPreset::Dry => 0,
            WeatherPreset::LightRain => 1,
            WeatherPreset::HeavyRain => 2,
        }
    }

    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(WeatherPreset::Dry),
            1 => Some(WeatherPreset::LightRain),
            2 => Some(WeatherPreset::HeavyRain),
            _ => None,
        }
    }
}

impl std::str::FromStr for WeatherPreset {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.trim().to_ascii_lowercase().as_str() {
            "dry" => Ok(WeatherPreset::Dry),
            "light" | "light rain" | "light-rain" | "light_rain" => Ok(WeatherPreset::LightRain),
            "heavy" | "heavy rain" | "heavy-rain" | "heavy_rain" => Ok(WeatherPreset::HeavyRain),
            other => Err(format!("unknown weather preset '{other}'")),
        }
    }
}

/// Grip multiplier left at a Tyre wear fraction (0.0 fresh, 1.0 fully worn).
pub fn wear_grip_factor(tyre_wear: f64) -> f64 {
    1.0 - WEAR_GRIP_LOSS * tyre_wear.clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------------
// Aero damage. Wall and car impacts above a threshold damage the front wing;
// heavy impacts also damage the floor. Damage cuts downforce and adds drag
// until a pit stop repairs it. The research report (§5.3, §7.1) describes the
// rule but gives no coefficients, so every number below is tuned game balance
// and measured by the headless tests in `crates/engine/tests/pit_damage.rs`.
// ---------------------------------------------------------------------------

/// Closing speed into a wall or another car below which there is no Aero
/// damage, m/s (tuned: about 11 km/h of closing speed).
pub const AERO_DAMAGE_MIN_IMPACT_MS: f64 = 3.0;
/// Closing speed at or above which an impact is heavy and also damages the
/// floor, m/s (tuned: about 43 km/h of closing speed).
pub const AERO_DAMAGE_HEAVY_IMPACT_MS: f64 = 12.0;
/// Share of downforce lost with a damaged front wing (tuned).
pub const FRONT_WING_DOWNFORCE_LOSS: f64 = 0.15;
/// Share of downforce lost with a damaged floor (tuned: the floor makes most
/// of a 2026 car's downforce, so its loss is larger than the front wing's).
pub const FLOOR_DOWNFORCE_LOSS: f64 = 0.20;
/// Share of drag added by a damaged front wing (tuned).
pub const FRONT_WING_DRAG_ADD: f64 = 0.10;
/// Share of drag added by a damaged floor (tuned).
pub const FLOOR_DRAG_ADD: f64 = 0.06;

/// Severity of a wall or car impact (for Aero damage and collision rules).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ImpactSeverity {
    Light,
    Heavy,
}

/// Aero damage on the car: a damaged front wing and/or floor, repaired at any
/// pit stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AeroDamage {
    pub front_wing: bool,
    pub floor: bool,
}

impl AeroDamage {
    /// True when the front wing or the floor is damaged.
    pub fn is_damaged(self) -> bool {
        self.front_wing || self.floor
    }

    /// Share of downforce left after the damage (1.0 when undamaged).
    pub fn downforce_scale(self) -> f64 {
        let mut scale = 1.0;
        if self.front_wing {
            scale -= FRONT_WING_DOWNFORCE_LOSS;
        }
        if self.floor {
            scale -= FLOOR_DOWNFORCE_LOSS;
        }
        scale
    }

    /// Drag multiplier after the damage (1.0 when undamaged).
    pub fn drag_scale(self) -> f64 {
        let mut scale = 1.0;
        if self.front_wing {
            scale += FRONT_WING_DRAG_ADD;
        }
        if self.floor {
            scale += FLOOR_DRAG_ADD;
        }
        scale
    }
}

/// Corner phase that selects which differential lock setting is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffPhase {
    /// Braking into the corner.
    Entry,
    /// Coasting or holding a steady corner off both pedals.
    #[default]
    Mid,
    /// Applying throttle out of the corner.
    Exit,
}

impl DiffPhase {
    pub fn label(self) -> &'static str {
        match self {
            DiffPhase::Entry => "Entry",
            DiffPhase::Mid => "Mid",
            DiffPhase::Exit => "Exit",
        }
    }
}

/// Fixed parameters of the Spec car. One car for every team.
#[derive(Debug, Clone, PartialEq)]
pub struct CarParams {
    // Mass and geometry.
    pub mass: f64,
    pub yaw_inertia: f64,
    pub cg_height: f64,
    pub wheelbase: f64,
    /// CG to front axle, m.
    pub cg_to_front: f64,
    /// CG to rear axle, m.
    pub cg_to_rear: f64,
    pub track_front: f64,
    pub track_rear: f64,
    pub wheel_radius: f64,
    pub wheel_inertia: f64,
    /// Share of static weight on the front axle.
    pub front_weight_share: f64,
    /// Share of lateral load transfer taken by the front axle.
    pub roll_split_front: f64,

    // Tyres (simplified Magic Formula, slip in radians and ratio).
    pub mu_nominal: f64,
    pub nominal_wheel_load: f64,
    pub load_sensitivity: f64,
    pub b_lat: f64,
    pub c_lat: f64,
    pub e_lat: f64,
    pub b_long: f64,
    pub c_long: f64,
    pub e_long: f64,
    /// Grip multiplier from Compound and Weather preset; 1.0 is a dry soft.
    pub grip_scale: f64,

    // Aerodynamics. The coefficients already include reference area (Cd*A, Cl*A).
    pub air_density: f64,
    pub cda_corner: f64,
    pub cda_straight: f64,
    pub cla_corner: f64,
    pub cla_straight: f64,
    pub downforce_front_share: f64,
    pub rolling_resistance: f64,

    // Brakes.
    /// Total brake torque at full pedal, split by bias.
    pub brake_torque_total: f64,
    pub default_brake_bias: f64,

    // Drivetrain.
    pub gear_ratios: [f64; 8],
    pub reverse_ratio: f64,
    pub drive_efficiency: f64,
    pub ice_power: f64,
    pub mguk_power: f64,
    pub boost_power: f64,
    pub torque_cap: f64,
    pub rev_limit_rpm: f64,
    pub idle_rpm: f64,
    pub shift_cut_time: f64,
    pub engine_braking: f64,

    // 2026 energy rules.
    pub battery_capacity_j: f64,
    /// Speed where electric deployment starts to taper, km/h.
    pub deploy_taper_start_kmh: f64,
    /// Speed where tapered deployment reaches zero, km/h.
    pub deploy_taper_end_kmh: f64,
    /// Speed up to which Overtake Mode holds full MGU-K power, km/h.
    pub overtake_full_power_kmh: f64,
    /// Extra harvestable energy granted by Overtake Mode, J.
    pub overtake_extra_energy_j: f64,
    pub harvest_efficiency: f64,
}

impl CarParams {
    /// Starting values for the 2026 Spec car, tuned in Spike 2.
    pub fn spec_2026() -> Self {
        let cg_to_rear = SPEC_WHEELBASE_M * SPEC_FRONT_WEIGHT_SHARE;
        let cg_to_front = SPEC_WHEELBASE_M - cg_to_rear;
        Self {
            mass: SPEC_MASS_KG,
            yaw_inertia: SPEC_YAW_INERTIA_KGM2,
            cg_height: SPEC_CG_HEIGHT_M,
            wheelbase: SPEC_WHEELBASE_M,
            cg_to_front,
            cg_to_rear,
            track_front: SPEC_TRACK_FRONT_M,
            track_rear: SPEC_TRACK_REAR_M,
            wheel_radius: SPEC_WHEEL_RADIUS_M,
            wheel_inertia: SPEC_WHEEL_INERTIA_KGM2,
            front_weight_share: SPEC_FRONT_WEIGHT_SHARE,
            roll_split_front: SPEC_ROLL_SPLIT_FRONT,

            mu_nominal: SPEC_MU_NOMINAL,
            nominal_wheel_load: SPEC_MASS_KG * GRAVITY / 4.0,
            load_sensitivity: SPEC_LOAD_SENSITIVITY,
            b_lat: TYRE_LAT_B,
            c_lat: TYRE_LAT_C,
            e_lat: TYRE_LAT_E,
            b_long: TYRE_LONG_B,
            c_long: TYRE_LONG_C,
            e_long: TYRE_LONG_E,
            grip_scale: SPEC_GRIP_SCALE,

            air_density: AIR_DENSITY_KGM3,
            cda_corner: CDA_CORNER_M2,
            cda_straight: CDA_STRAIGHT_M2,
            cla_corner: CLA_CORNER_M2,
            cla_straight: CLA_STRAIGHT_M2,
            downforce_front_share: DOWNFORCE_FRONT_SHARE,
            rolling_resistance: ROLLING_RESISTANCE_COEFF,

            brake_torque_total: BRAKE_TORQUE_TOTAL_NM,
            default_brake_bias: DEFAULT_BRAKE_BIAS_FRONT,

            gear_ratios: GEAR_RATIOS,
            reverse_ratio: REVERSE_RATIO,
            drive_efficiency: DRIVE_EFFICIENCY,
            ice_power: ICE_POWER_W,
            mguk_power: MGUK_POWER_W,
            boost_power: BOOST_POWER_W,
            torque_cap: TORQUE_CAP_NM,
            rev_limit_rpm: REV_LIMIT_RPM,
            idle_rpm: IDLE_RPM,
            shift_cut_time: SHIFT_CUT_TIME_S,
            engine_braking: ENGINE_BRAKING_FACTOR,

            battery_capacity_j: BATTERY_CAPACITY_J,
            deploy_taper_start_kmh: DEPLOY_TAPER_START_KMH,
            deploy_taper_end_kmh: DEPLOY_TAPER_END_KMH,
            overtake_full_power_kmh: OVERTAKE_FULL_POWER_KMH,
            overtake_extra_energy_j: OVERTAKE_EXTRA_ENERGY_J,
            harvest_efficiency: HARVEST_EFFICIENCY,
        }
    }

    /// Overall drag area (Cd * A) for an aero mode, m^2.
    pub fn cda(&self, mode: AeroMode) -> f64 {
        match mode {
            AeroMode::Corner => self.cda_corner,
            AeroMode::Straight => self.cda_straight,
        }
    }

    /// Overall downforce area (Cl * A) for an aero mode, m^2.
    pub fn cla(&self, mode: AeroMode) -> f64 {
        match mode {
            AeroMode::Corner => self.cla_corner,
            AeroMode::Straight => self.cla_straight,
        }
    }

    /// Peak friction coefficient at a given wheel load, N.
    pub fn peak_mu(&self, wheel_load: f64) -> f64 {
        let mu = self.mu_nominal
            * (1.0 - self.load_sensitivity * (wheel_load / self.nominal_wheel_load - 1.0));
        mu.clamp(0.5 * self.mu_nominal, 2.0 * self.mu_nominal)
    }

    /// Gearbox ratio for a gear, signed (negative for reverse, zero for neutral).
    pub fn gear_ratio(&self, gear: i8) -> f64 {
        match gear {
            g if (1..=8).contains(&g) => self.gear_ratios[(g - 1) as usize],
            -1 => -self.reverse_ratio,
            _ => 0.0,
        }
    }
}

impl Default for CarParams {
    fn default() -> Self {
        Self::spec_2026()
    }
}

/// Simplified Magic Formula shape (D is folded in by the caller).
pub fn magic_formula(x: f64, b: f64, c: f64, e: f64) -> f64 {
    let bx = b * x;
    (c * (bx - e * (bx - bx.atan())).atan()).sin()
}

/// Derivative of the normalised Magic Formula with respect to x.
pub fn magic_formula_slope(x: f64, b: f64, c: f64, e: f64) -> f64 {
    let bx = b * x;
    let g = bx - e * (bx - bx.atan());
    let g_prime = b * (1.0 - e + e / (1.0 + bx * bx));
    c * (c * g.atan()).cos() * g_prime / (1.0 + g * g)
}

/// Electric deployment power limit at `speed_kmh`, W. Normally full MGU-K
/// power holds to 290 km/h and tapers linearly to zero at 350 km/h; while
/// Overtake Mode is active it holds full power to 337 km/h first.
pub fn deploy_limit_w(params: &CarParams, speed_kmh: f64, overtake_active: bool) -> f64 {
    if speed_kmh >= params.deploy_taper_end_kmh {
        return 0.0;
    }
    let full_power_until = if overtake_active {
        params.overtake_full_power_kmh
    } else {
        params.deploy_taper_start_kmh
    };
    if speed_kmh <= full_power_until {
        return params.mguk_power;
    }
    let span = params.deploy_taper_end_kmh - full_power_until;
    if span <= 0.0 {
        return params.mguk_power;
    }
    params.mguk_power * (params.deploy_taper_end_kmh - speed_kmh) / span
}

/// Physical commands produced by the input layer for one tick.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CarControls {
    pub throttle: f64,
    pub brake: f64,
    /// Front wheel steering angle, radians, positive left.
    pub steer_angle: f64,
    pub boost: bool,
    pub shift_up: bool,
    pub shift_down: bool,
}

/// Independent flags for every driver aid. `Default` turns every aid off (the
/// Advanced preset) and [`Assists::beginner`] turns every v1 aid on (the
/// Beginner preset). The flags stay independent even though v1 exposes only
/// the two fixed presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Assists {
    /// Grip-limited steering assist: 0.30 s ramp and a lock below the grip limit.
    pub steering_assist: bool,
    /// Full traction control: cuts rear drive torque when the rears spin.
    pub traction_control: bool,
    /// Anti-lock brakes: releases brake torque when a wheel would lock.
    pub abs: bool,
    /// Automatic braking for corners from the track's racing-line speed profile.
    pub braking_assist: bool,
    /// Slip-limited pedal help on throttle and brake.
    pub pedal_help: bool,
    /// Full racing line drawn in the 3D view and Textmode.
    pub racing_line: bool,
    /// Automatic gearbox; manual shift actions are ignored.
    pub auto_gearbox: bool,
    /// Automatic Active Aero: Straight Mode on full throttle inside a zone.
    pub auto_active_aero: bool,
    /// Automatic Overtake Mode and energy management on unlocked laps; Boost
    /// still deploys only while its hold key is pressed.
    pub auto_overtake_energy: bool,
    /// Automatic return to the track after leaving it.
    pub off_track_recovery: bool,
    /// Reserved hook for the assisted race start (launch assist arrives with
    /// the race start sequence); no behaviour yet.
    pub launch_assist: bool,
    /// Reserved hook for Pit Assist (pit entry, limiter and release arrive
    /// with pit stops); no behaviour yet.
    pub pit_assist: bool,
}

impl Assists {
    /// The Beginner preset: every aid on, including the launch and pit hooks.
    pub fn beginner() -> Self {
        Self {
            steering_assist: true,
            traction_control: true,
            abs: true,
            braking_assist: true,
            pedal_help: true,
            racing_line: true,
            auto_gearbox: true,
            auto_active_aero: true,
            auto_overtake_energy: true,
            off_track_recovery: true,
            launch_assist: true,
            pit_assist: true,
        }
    }
}

/// Complete car state, including the telemetry the HUD and assists read.
#[derive(Debug, Clone, PartialEq)]
pub struct CarState {
    pub x: f64,
    pub y: f64,
    /// Heading, radians, counter-clockwise positive.
    pub yaw: f64,
    /// Body-frame velocity: forward, m/s.
    pub u: f64,
    /// Body-frame velocity: left, m/s.
    pub v: f64,
    /// Yaw rate, rad/s, counter-clockwise positive.
    pub yaw_rate: f64,
    /// Wheel angular speeds (rad/s), order FL, FR, RL, RR.
    pub wheels: [f64; 4],
    pub gear: i8,
    /// Seconds left in the current shift torque cut.
    pub shift_timer: f64,
    reverse_hold: f64,
    pub battery_j: f64,
    /// Extra battery capacity granted by an Overtake Mode unlock, J.
    pub battery_extra_j: f64,
    pub aero_mode: AeroMode,
    pub brake_bias: f64,
    /// Brake migration level, 0 (off) to `BRAKE_MIGRATION_MAX`.
    pub brake_migration: u8,
    /// Differential lock levels for corner entry, mid and exit, 0 to `DIFF_MAX_LEVEL`.
    pub diff_entry: u8,
    pub diff_mid: u8,
    pub diff_exit: u8,
    /// Corner phase that selected the differential setting on the last substep.
    pub diff_phase: DiffPhase,
    /// Engine map / fuel mode.
    pub engine_map: EngineMap,
    /// True while the driver has Overtake Mode active (full MGU-K power to 337 km/h).
    pub overtake_active: bool,
    /// Fuel burned this session, kg.
    pub fuel_used_kg: f64,
    /// Electrical power drawn by the MGU-K including Boost on the last substep, W.
    pub deploy_power_w: f64,
    /// Electrical power harvested into the battery on the last substep, W.
    pub harvest_power_w: f64,
    /// Filtered body accelerations used for quasi-static load transfer, m/s^2.
    pub ax_filt: f64,
    pub ay_filt: f64,
    /// Slip ratio per wheel (dimensionless), order FL, FR, RL, RR.
    pub slip_ratio: [f64; 4],
    /// Slip angle per wheel, radians.
    pub slip_angle: [f64; 4],
    /// Wheel load per wheel, N.
    pub wheel_load: [f64; 4],
    /// Tyre force along the wheel, N.
    pub tyre_fx: [f64; 4],
    /// Tyre force across the wheel, N.
    pub tyre_fy: [f64; 4],
    pub locked: [bool; 4],
    pub engine_rpm: f64,
    pub drive_power_w: f64,
    pub help_throttle: f64,
    pub help_brake: f64,
}

impl CarState {
    fn at_rest(params: &CarParams, x: f64, y: f64, yaw: f64) -> Self {
        Self {
            x,
            y,
            yaw,
            u: 0.0,
            v: 0.0,
            yaw_rate: 0.0,
            wheels: [0.0; 4],
            gear: 1,
            shift_timer: 0.0,
            reverse_hold: 0.0,
            battery_j: params.battery_capacity_j,
            battery_extra_j: 0.0,
            aero_mode: AeroMode::Corner,
            brake_bias: params.default_brake_bias,
            brake_migration: 0,
            diff_entry: DEFAULT_DIFF_LEVEL,
            diff_mid: DEFAULT_DIFF_LEVEL,
            diff_exit: DEFAULT_DIFF_LEVEL,
            diff_phase: DiffPhase::Mid,
            engine_map: EngineMap::Race,
            overtake_active: false,
            fuel_used_kg: 0.0,
            deploy_power_w: 0.0,
            harvest_power_w: 0.0,
            ax_filt: 0.0,
            ay_filt: 0.0,
            slip_ratio: [0.0; 4],
            slip_angle: [0.0; 4],
            wheel_load: [0.0; 4],
            tyre_fx: [0.0; 4],
            tyre_fy: [0.0; 4],
            locked: [false; 4],
            engine_rpm: 0.0,
            drive_power_w: 0.0,
            help_throttle: 1.0,
            help_brake: 1.0,
        }
    }
}

/// Every mutable [`CarState`] field, including the private reverse-hold timer,
/// in a plain exported form for prediction checkpoints.
#[derive(Debug, Clone, PartialEq)]
pub struct CarStateCheckpoint {
    pub x: f64,
    pub y: f64,
    pub yaw: f64,
    pub u: f64,
    pub v: f64,
    pub yaw_rate: f64,
    pub wheels: [f64; 4],
    pub gear: i8,
    pub shift_timer: f64,
    pub reverse_hold: f64,
    pub battery_j: f64,
    pub battery_extra_j: f64,
    pub aero_mode: AeroMode,
    pub brake_bias: f64,
    pub brake_migration: u8,
    pub diff_entry: u8,
    pub diff_mid: u8,
    pub diff_exit: u8,
    pub diff_phase: DiffPhase,
    pub engine_map: EngineMap,
    pub overtake_active: bool,
    pub fuel_used_kg: f64,
    pub deploy_power_w: f64,
    pub harvest_power_w: f64,
    pub ax_filt: f64,
    pub ay_filt: f64,
    pub slip_ratio: [f64; 4],
    pub slip_angle: [f64; 4],
    pub wheel_load: [f64; 4],
    pub tyre_fx: [f64; 4],
    pub tyre_fy: [f64; 4],
    pub locked: [bool; 4],
    pub engine_rpm: f64,
    pub drive_power_w: f64,
    pub help_throttle: f64,
    pub help_brake: f64,
}

impl CarState {
    /// Exports every mutable field; exhaustive so a new field fails to compile.
    pub(crate) fn export_checkpoint(&self) -> CarStateCheckpoint {
        let CarState {
            x,
            y,
            yaw,
            u,
            v,
            yaw_rate,
            wheels,
            gear,
            shift_timer,
            reverse_hold,
            battery_j,
            battery_extra_j,
            aero_mode,
            brake_bias,
            brake_migration,
            diff_entry,
            diff_mid,
            diff_exit,
            diff_phase,
            engine_map,
            overtake_active,
            fuel_used_kg,
            deploy_power_w,
            harvest_power_w,
            ax_filt,
            ay_filt,
            slip_ratio,
            slip_angle,
            wheel_load,
            tyre_fx,
            tyre_fy,
            locked,
            engine_rpm,
            drive_power_w,
            help_throttle,
            help_brake,
        } = self;
        CarStateCheckpoint {
            x: *x,
            y: *y,
            yaw: *yaw,
            u: *u,
            v: *v,
            yaw_rate: *yaw_rate,
            wheels: *wheels,
            gear: *gear,
            shift_timer: *shift_timer,
            reverse_hold: *reverse_hold,
            battery_j: *battery_j,
            battery_extra_j: *battery_extra_j,
            aero_mode: *aero_mode,
            brake_bias: *brake_bias,
            brake_migration: *brake_migration,
            diff_entry: *diff_entry,
            diff_mid: *diff_mid,
            diff_exit: *diff_exit,
            diff_phase: *diff_phase,
            engine_map: *engine_map,
            overtake_active: *overtake_active,
            fuel_used_kg: *fuel_used_kg,
            deploy_power_w: *deploy_power_w,
            harvest_power_w: *harvest_power_w,
            ax_filt: *ax_filt,
            ay_filt: *ay_filt,
            slip_ratio: *slip_ratio,
            slip_angle: *slip_angle,
            wheel_load: *wheel_load,
            tyre_fx: *tyre_fx,
            tyre_fy: *tyre_fy,
            locked: *locked,
            engine_rpm: *engine_rpm,
            drive_power_w: *drive_power_w,
            help_throttle: *help_throttle,
            help_brake: *help_brake,
        }
    }

    /// Replaces every mutable field from a checkpoint; exhaustive so a new
    /// field fails to compile.
    pub(crate) fn apply_checkpoint(&mut self, checkpoint: &CarStateCheckpoint) {
        *self = Self {
            x: checkpoint.x,
            y: checkpoint.y,
            yaw: checkpoint.yaw,
            u: checkpoint.u,
            v: checkpoint.v,
            yaw_rate: checkpoint.yaw_rate,
            wheels: checkpoint.wheels,
            gear: checkpoint.gear,
            shift_timer: checkpoint.shift_timer,
            reverse_hold: checkpoint.reverse_hold,
            battery_j: checkpoint.battery_j,
            battery_extra_j: checkpoint.battery_extra_j,
            aero_mode: checkpoint.aero_mode,
            brake_bias: checkpoint.brake_bias,
            brake_migration: checkpoint.brake_migration,
            diff_entry: checkpoint.diff_entry,
            diff_mid: checkpoint.diff_mid,
            diff_exit: checkpoint.diff_exit,
            diff_phase: checkpoint.diff_phase,
            engine_map: checkpoint.engine_map,
            overtake_active: checkpoint.overtake_active,
            fuel_used_kg: checkpoint.fuel_used_kg,
            deploy_power_w: checkpoint.deploy_power_w,
            harvest_power_w: checkpoint.harvest_power_w,
            ax_filt: checkpoint.ax_filt,
            ay_filt: checkpoint.ay_filt,
            slip_ratio: checkpoint.slip_ratio,
            slip_angle: checkpoint.slip_angle,
            wheel_load: checkpoint.wheel_load,
            tyre_fx: checkpoint.tyre_fx,
            tyre_fy: checkpoint.tyre_fy,
            locked: checkpoint.locked,
            engine_rpm: checkpoint.engine_rpm,
            drive_power_w: checkpoint.drive_power_w,
            help_throttle: checkpoint.help_throttle,
            help_brake: checkpoint.help_brake,
        };
    }
}

/// Mutable [`Car`] fields exported for a prediction checkpoint (the fixed car
/// parameters and track geometry are rebuilt locally, never sent).
#[derive(Debug, Clone, PartialEq)]
pub struct CarCheckpoint {
    pub state: CarStateCheckpoint,
    pub grip_scale: f64,
    pub compound: Compound,
    pub weather: WeatherPreset,
    pub tyre_wear: f64,
    pub aero_damage: AeroDamage,
    pub launch_bog_s: f64,
    pub launch_wheelspin_s: f64,
}

/// A car: fixed parameters plus mutable state.
#[derive(Debug, Clone)]
pub struct Car {
    pub params: CarParams,
    pub state: CarState,
    /// Surface grip multiplier; 1.0 on track, lower on grass.
    pub grip_scale: f64,
    /// Compound of the fitted tyres; scales grip and wear rate.
    pub compound: Compound,
    /// Session Weather preset; scales grip and stays fixed for the session.
    pub weather: WeatherPreset,
    /// Tyre wear, 0.0 fresh to 1.0 fully worn; lowers grip as it builds.
    pub tyre_wear: f64,
    /// Aero damage from wall or car impacts; repaired at any pit stop.
    pub aero_damage: AeroDamage,
    /// Seconds left of a bogged-down launch (low launch revs), s.
    pub launch_bog_s: f64,
    /// Seconds left of over-rev launch wheelspin (high launch revs), s.
    pub launch_wheelspin_s: f64,
}

impl Car {
    pub fn new(params: CarParams) -> Self {
        let state = CarState::at_rest(&params, 0.0, 0.0, 0.0);
        Self {
            params,
            state,
            grip_scale: 1.0,
            compound: Compound::Soft,
            weather: WeatherPreset::Dry,
            tyre_wear: 0.0,
            aero_damage: AeroDamage::default(),
            launch_bog_s: 0.0,
            launch_wheelspin_s: 0.0,
        }
    }

    /// Exports every mutable field of the car; exhaustive so a new field fails
    /// to compile. `params` and `state.reverse_hold` are covered by the
    /// exhaustive `Car` and `CarState` destructures.
    pub(crate) fn export_checkpoint(&self) -> CarCheckpoint {
        let Car {
            params: _,
            state,
            grip_scale,
            compound,
            weather,
            tyre_wear,
            aero_damage,
            launch_bog_s,
            launch_wheelspin_s,
        } = self;
        CarCheckpoint {
            state: state.export_checkpoint(),
            grip_scale: *grip_scale,
            compound: *compound,
            weather: *weather,
            tyre_wear: *tyre_wear,
            aero_damage: *aero_damage,
            launch_bog_s: *launch_bog_s,
            launch_wheelspin_s: *launch_wheelspin_s,
        }
    }

    /// Replaces every mutable field from a checkpoint, keeping the fixed car
    /// parameters. Exhaustive so a new field fails to compile.
    pub(crate) fn apply_checkpoint(&mut self, checkpoint: &CarCheckpoint) {
        let Car {
            params: _,
            state,
            grip_scale,
            compound,
            weather,
            tyre_wear,
            aero_damage,
            launch_bog_s,
            launch_wheelspin_s,
        } = self;
        state.apply_checkpoint(&checkpoint.state);
        *grip_scale = checkpoint.grip_scale;
        *compound = checkpoint.compound;
        *weather = checkpoint.weather;
        *tyre_wear = checkpoint.tyre_wear;
        *aero_damage = checkpoint.aero_damage;
        *launch_bog_s = checkpoint.launch_bog_s;
        *launch_wheelspin_s = checkpoint.launch_wheelspin_s;
    }

    /// Feeds every mutable field of this car into the shared FNV hasher for
    /// deterministic state checks in races.
    pub(crate) fn write_state_hash(&self, fnv: &mut crate::sim::Fnv) {
        let s = &self.state;
        for value in [
            s.x,
            s.y,
            s.yaw,
            s.u,
            s.v,
            s.yaw_rate,
            s.shift_timer,
            s.reverse_hold,
            s.battery_j,
            s.battery_extra_j,
            s.brake_bias,
            s.fuel_used_kg,
            s.deploy_power_w,
            s.harvest_power_w,
            s.ax_filt,
            s.ay_filt,
            s.engine_rpm,
            s.drive_power_w,
            s.help_throttle,
            s.help_brake,
            self.grip_scale,
            self.tyre_wear,
            self.launch_bog_s,
            self.launch_wheelspin_s,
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
        fnv.write_u64(u64::from(s.aero_mode as u8));
        fnv.write_u64(u64::from(s.brake_migration));
        fnv.write_u64(u64::from(s.diff_entry));
        fnv.write_u64(u64::from(s.diff_mid));
        fnv.write_u64(u64::from(s.diff_exit));
        fnv.write_u64(u64::from(s.diff_phase as u8));
        fnv.write_u64(u64::from(s.engine_map as u8));
        fnv.write_u64(u64::from(s.overtake_active));
        fnv.write_u64(u64::from(self.compound.as_u8()));
        fnv.write_u64(u64::from(self.weather.as_u8()));
        fnv.write_u64(u64::from(self.aero_damage.front_wing));
        fnv.write_u64(u64::from(self.aero_damage.floor));
    }

    /// Fits a fresh set of tyres: sets the Compound and resets Tyre wear to zero.
    pub fn fit_compound(&mut self, compound: Compound) {
        self.compound = compound;
        self.tyre_wear = 0.0;
    }

    /// Pit stop: fits a fresh set of `compound` (resetting Tyre wear) and
    /// repairs all Aero damage.
    pub fn pit_stop(&mut self, compound: Compound) {
        self.fit_compound(compound);
        self.aero_damage = AeroDamage::default();
    }

    /// Applies a wall or car impact at `closing_speed_ms` (m/s). Returns the
    /// severity when it causes Aero damage: light impacts damage the front
    /// wing, heavy impacts also damage the floor. Below the damage threshold
    /// nothing changes and `None` is returned.
    pub fn apply_impact(&mut self, closing_speed_ms: f64) -> Option<ImpactSeverity> {
        if !closing_speed_ms.is_finite() || closing_speed_ms < AERO_DAMAGE_MIN_IMPACT_MS {
            return None;
        }
        self.aero_damage.front_wing = true;
        if closing_speed_ms >= AERO_DAMAGE_HEAVY_IMPACT_MS {
            self.aero_damage.floor = true;
            Some(ImpactSeverity::Heavy)
        } else {
            Some(ImpactSeverity::Light)
        }
    }

    /// Share of downforce left after Aero damage (1.0 when undamaged).
    pub fn downforce_scale(&self) -> f64 {
        self.aero_damage.downforce_scale()
    }

    /// Drag multiplier after Aero damage (1.0 when undamaged).
    pub fn drag_scale(&self) -> f64 {
        self.aero_damage.drag_scale()
    }

    /// Downforce at the current speed and Active Aero mode, N.
    pub fn downforce_n(&self) -> f64 {
        let speed = self.speed();
        0.5 * self.params.air_density
            * self.params.cla(self.state.aero_mode)
            * speed
            * speed
            * self.downforce_scale()
    }

    /// Aerodynamic drag at the current speed and Active Aero mode, N.
    pub fn drag_n(&self) -> f64 {
        let speed = self.speed();
        0.5 * self.params.air_density
            * self.params.cda(self.state.aero_mode)
            * speed
            * speed
            * self.drag_scale()
    }

    /// Sets the session Weather preset.
    pub fn set_weather(&mut self, weather: WeatherPreset) {
        self.weather = weather;
    }

    /// Combined tyre grip multiplier from Compound, Weather preset and Tyre
    /// wear (the surface multiplier `grip_scale` is applied separately).
    pub fn tyre_grip_scale(&self) -> f64 {
        self.compound.grip_scale() * self.weather.grip_scale() * wear_grip_factor(self.tyre_wear)
    }

    /// Puts the car on a straight line at a given speed (m/s) and gear (tests and step responses).
    pub fn place_at_speed(&mut self, x: f64, y: f64, yaw: f64, speed_ms: f64, gear: i8) {
        let mut state = CarState::at_rest(&self.params, x, y, yaw);
        state.u = speed_ms;
        state.gear = gear.clamp(-1, 8);
        if state.gear == 0 {
            state.gear = 1;
        }
        let omega = speed_ms / self.params.wheel_radius;
        state.wheels = [omega; 4];
        state.engine_rpm = self.rpm_for(state.gear, &state);
        self.state = state;
        self.grip_scale = 1.0;
        self.launch_bog_s = 0.0;
        self.launch_wheelspin_s = 0.0;
    }

    /// Applies a world-frame velocity change `(dvx, dvz)` m/s and a position
    /// shift `(dx, dz)` m to the body, used by car-to-car contact impulses.
    pub fn apply_world_impulse(&mut self, dvx: f64, dvz: f64, dx: f64, dz: f64) {
        let (sin_yaw, cos_yaw) = self.state.yaw.sin_cos();
        self.state.u += dvx * cos_yaw + dvz * sin_yaw;
        self.state.v += -dvx * sin_yaw + dvz * cos_yaw;
        self.state.x += dx;
        self.state.y += dz;
    }

    /// Speed magnitude, m/s.
    pub fn speed(&self) -> f64 {
        self.state.u.hypot(self.state.v)
    }

    /// Speed over ground, km/h.
    pub fn speed_kmh(&self) -> f64 {
        self.speed() * 3.6
    }

    /// Body slip angle, radians: positive when the car slides to its left.
    pub fn body_slip_angle(&self) -> f64 {
        if self.speed() < BODY_SLIP_MIN_SPEED_MS {
            0.0
        } else {
            (-self.state.v).atan2(self.state.u.abs())
        }
    }

    /// Wheel-speed-derived engine speed for a gear, rpm.
    pub fn rpm_for(&self, gear: i8, state: &CarState) -> f64 {
        let ratio = self.params.gear_ratio(gear).abs();
        if ratio == 0.0 {
            return self.params.idle_rpm;
        }
        let omega = 0.5 * (state.wheels[WHEEL_RL] + state.wheels[WHEEL_RR]);
        omega.abs() * ratio * 60.0 / (2.0 * PI)
    }

    /// Engine speed in the current gear, rpm.
    pub fn current_rpm(&self) -> f64 {
        self.rpm_for(self.state.gear, &self.state)
    }

    /// Advances the car by one tick of `dt` seconds, split into `substeps`
    /// integration steps (tyre forces are evaluated every substep).
    pub fn step(&mut self, controls: &CarControls, assists: &Assists, dt: f64, substeps: u32) {
        let substeps = substeps.max(1);
        self.handle_requests(controls, dt);
        let h = dt / f64::from(substeps);
        for _ in 0..substeps {
            self.substep(controls, assists, h);
        }
        self.launch_bog_s = (self.launch_bog_s - dt).max(0.0);
        self.launch_wheelspin_s = (self.launch_wheelspin_s - dt).max(0.0);
        self.state.engine_rpm = self.current_rpm();
    }

    fn handle_requests(&mut self, controls: &CarControls, dt_tick: f64) {
        let speed = self.speed();

        // Reverse is engaged by holding brake at a standstill; throttle then
        // drives backwards. Upshifts from reverse go to neutral, then first.
        if self.state.gear > 0
            && speed < REVERSE_ENGAGE_MAX_SPEED_MS
            && controls.brake > REVERSE_ENGAGE_BRAKE
            && controls.throttle < REVERSE_ENGAGE_MAX_THROTTLE
        {
            self.state.reverse_hold += dt_tick;
            if self.state.reverse_hold > REVERSE_HOLD_TIME_S {
                self.state.gear = -1;
                self.state.reverse_hold = 0.0;
                self.state.shift_timer = 0.0;
            }
        } else {
            self.state.reverse_hold = 0.0;
        }

        if self.state.shift_timer > 0.0 {
            return;
        }
        if controls.shift_up {
            self.request_upshift();
        } else if controls.shift_down {
            self.request_downshift();
        }
    }

    fn request_upshift(&mut self) {
        let next = match self.state.gear {
            -1 | 0 => 0,
            g if (1..8).contains(&g) => g + 1,
            _ => return,
        };
        if self.state.gear == 0 && next == 0 {
            self.state.gear = 1;
            return;
        }
        if next == 0 {
            self.state.gear = 0;
            return;
        }
        self.state.gear = next;
        self.state.shift_timer = self.params.shift_cut_time;
    }

    fn request_downshift(&mut self) {
        let current = self.state.gear;
        match current {
            g if (2..=8).contains(&g) => {
                let lower = g - 1;
                let rpm_after = self.rpm_for(lower, &self.state);
                if rpm_after <= self.params.rev_limit_rpm {
                    self.state.gear = lower;
                    self.state.shift_timer = self.params.shift_cut_time;
                }
            }
            // Neutral is allowed from first; reverse only at a standstill.
            1 => self.state.gear = 0,
            0 if self.speed() < REVERSE_FROM_NEUTRAL_MAX_SPEED_MS => self.state.gear = -1,
            _ => {}
        }
    }

    fn substep(&mut self, controls: &CarControls, assists: &Assists, dt: f64) {
        let p = &self.params;
        let surface = self.grip_scale;
        let tyre_grip = self.tyre_grip_scale();
        let compound = self.compound;
        let downforce_scale = self.aero_damage.downforce_scale();
        let drag_scale = self.aero_damage.drag_scale();
        let mut wear = self.tyre_wear;
        let s = &mut self.state;

        let speed = s.u.hypot(s.v);
        let cla = p.cla(s.aero_mode) * downforce_scale;
        let downforce = 0.5 * p.air_density * cla * speed * speed;
        let m = p.mass;
        let l = p.wheelbase;

        // Quasi-static load transfer from the filtered body accelerations.
        let long_transfer = m * s.ax_filt * p.cg_height / l;
        let front_axle = m * GRAVITY * p.front_weight_share + downforce * p.downforce_front_share
            - long_transfer;
        let rear_axle = m * GRAVITY * (1.0 - p.front_weight_share)
            + downforce * (1.0 - p.downforce_front_share)
            + long_transfer;
        let lat_front = p.roll_split_front * m * s.ay_filt * p.cg_height / p.track_front;
        let lat_rear = (1.0 - p.roll_split_front) * m * s.ay_filt * p.cg_height / p.track_rear;
        let loads = [
            (0.5 * front_axle - lat_front).max(0.0),
            (0.5 * front_axle + lat_front).max(0.0),
            (0.5 * rear_axle - lat_rear).max(0.0),
            (0.5 * rear_axle + lat_rear).max(0.0),
        ];
        s.wheel_load = loads;

        // Tyre wear grows with distance travelled and the load on the tyres
        // (static weight plus downforce), scaled by the Compound's wear rate.
        let total_load = loads.iter().sum::<f64>();
        let load_factor = total_load / (m * GRAVITY);
        wear = (wear + compound.wear_rate_per_m() * speed * dt * load_factor).min(1.0);

        // Pedal help: cut the pedal when slip passes a threshold, recover slowly.
        if assists.pedal_help {
            let rear_slip = s.slip_ratio[WHEEL_RL].max(s.slip_ratio[WHEEL_RR]);
            let speed_kmh = speed * 3.6;
            let throttle_floor = if speed_kmh <= HELP_THROTTLE_FAST_KMH - HELP_THROTTLE_RAMP_KMH {
                HELP_THROTTLE_FLOOR_SLOW
            } else if speed_kmh >= HELP_THROTTLE_FAST_KMH {
                HELP_THROTTLE_FLOOR_FAST
            } else {
                let t = (speed_kmh - (HELP_THROTTLE_FAST_KMH - HELP_THROTTLE_RAMP_KMH))
                    / HELP_THROTTLE_RAMP_KMH;
                HELP_THROTTLE_FLOOR_SLOW + (HELP_THROTTLE_FLOOR_FAST - HELP_THROTTLE_FLOOR_SLOW) * t
            };
            if controls.throttle > PEDAL_ACTIVE_THRESHOLD && rear_slip > HELP_THROTTLE_SLIP_START {
                s.help_throttle = (s.help_throttle - HELP_CUT_RATE_PER_S * dt).max(throttle_floor);
            } else {
                s.help_throttle = (s.help_throttle + HELP_RECOVER_RATE_PER_S * dt).min(1.0);
            }
            let worst_brake_slip = s.slip_ratio.iter().copied().fold(0.0, f64::min);
            if controls.brake > PEDAL_ACTIVE_THRESHOLD && worst_brake_slip < -HELP_BRAKE_SLIP_START
            {
                s.help_brake = (s.help_brake - HELP_CUT_RATE_PER_S * dt).max(HELP_BRAKE_FLOOR);
            } else {
                s.help_brake = (s.help_brake + HELP_RECOVER_RATE_PER_S * dt).min(1.0);
            }
        } else {
            s.help_throttle = 1.0;
            s.help_brake = 1.0;
        }
        let eff_throttle = controls.throttle.clamp(0.0, 1.0) * s.help_throttle;
        let eff_brake = controls.brake.clamp(0.0, 1.0) * s.help_brake;

        // Motor, harvesting and battery. Deployment tapers above 290 km/h
        // unless Overtake Mode is active; Boost adds +150 kW while held.
        let speed_kmh = speed * 3.6;
        let deploy_limit_w = deploy_limit_w(p, speed_kmh, s.overtake_active);
        let battery_ok = s.battery_j > 0.0;
        let deploy_w = if battery_ok && eff_throttle > PEDAL_ACTIVE_THRESHOLD {
            deploy_limit_w * eff_throttle
        } else {
            0.0
        };
        let boost_w = if battery_ok && controls.boost && eff_throttle > PEDAL_ACTIVE_THRESHOLD {
            p.boost_power
        } else {
            0.0
        };
        let ice_w = p.ice_power * s.engine_map.ice_power_scale() * eff_throttle;

        // Harvesting: braking recovers through the brakes; lift-off, part
        // throttle and superclip load the drivetrain.
        let capacity = p.battery_capacity_j + s.battery_extra_j;
        let mut brake_harvest_w = 0.0;
        let mut drive_harvest_w = 0.0;
        if speed > HARVEST_MIN_SPEED_MS {
            if eff_brake > PEDAL_ACTIVE_THRESHOLD {
                brake_harvest_w = p.mguk_power * eff_brake.min(1.0) * p.harvest_efficiency;
            } else if eff_throttle < PEDAL_ACTIVE_THRESHOLD {
                drive_harvest_w += p.mguk_power * LIFT_HARVEST_FRACTION;
            } else if eff_throttle < PART_THROTTLE_MAX {
                drive_harvest_w +=
                    p.mguk_power * (1.0 - eff_throttle) * PART_THROTTLE_HARVEST_FRACTION;
            }
            if eff_throttle >= PART_THROTTLE_MAX
                && speed_kmh >= SUPERCLIP_START_KMH
                && s.battery_j >= capacity * SUPERCLIP_MIN_SOC_FRACTION
            {
                let ramp = ((speed_kmh - SUPERCLIP_START_KMH)
                    / (SUPERCLIP_FULL_KMH - SUPERCLIP_START_KMH))
                    .clamp(0.0, 1.0);
                drive_harvest_w += p.mguk_power * SUPERCLIP_HARVEST_FRACTION * ramp;
            }
        }
        let harvest_w = brake_harvest_w + drive_harvest_w;
        let drive_power_w = (ice_w + deploy_w + boost_w - drive_harvest_w).max(0.0);
        s.drive_power_w = drive_power_w;
        s.deploy_power_w = deploy_w + boost_w;

        if eff_throttle > PEDAL_DRIVE_THRESHOLD {
            s.fuel_used_kg +=
                FUEL_FULL_FLOW_KG_S * eff_throttle.clamp(0.0, 1.0) * s.engine_map.fuel_scale() * dt;
        }
        let old_battery = s.battery_j;
        let new_battery =
            (old_battery + (harvest_w - deploy_w - boost_w) * dt).clamp(0.0, capacity);
        s.battery_j = new_battery;
        let credited_j =
            (new_battery - old_battery + (deploy_w + boost_w) * dt).clamp(0.0, harvest_w * dt);
        s.harvest_power_w = credited_j / dt;

        // Engine torque and rear axle drive torque.
        let ratio = p.gear_ratio(s.gear);
        let omega_avg = 0.5 * (s.wheels[WHEEL_RL] + s.wheels[WHEEL_RR]);
        let omega_e = omega_avg.abs() * ratio.abs();
        let rpm = omega_e * 60.0 / (2.0 * PI);
        let mut rear_torque = 0.0;
        if s.shift_timer <= 0.0 && s.gear != 0 {
            let over_rev = rpm >= p.rev_limit_rpm;
            if eff_throttle > PEDAL_DRIVE_THRESHOLD && !over_rev {
                // Ramps linearly from the 20% floor at 1,800 rpm to full at 9,000 rpm.
                let low_rpm_scale =
                    (rpm / LOW_RPM_TORQUE_FULL_RPM).clamp(LOW_RPM_TORQUE_FLOOR, 1.0);
                let bog_scale = if self.launch_bog_s > 0.0 {
                    LAUNCH_BOG_TORQUE_SCALE
                } else {
                    1.0
                };
                let torque = (drive_power_w / omega_e.max(MIN_ENGINE_OMEGA_RAD_S))
                    .min(p.torque_cap * low_rpm_scale * eff_throttle)
                    * bog_scale;
                let mut drive = torque * ratio * p.drive_efficiency * 0.5;
                if assists.traction_control && eff_throttle > PEDAL_ACTIVE_THRESHOLD {
                    let rear_slip = s.slip_ratio[WHEEL_RL].max(s.slip_ratio[WHEEL_RR]);
                    if rear_slip > TC_SLIP_START {
                        let scale =
                            (1.0 - (rear_slip - TC_SLIP_START) / TC_SLIP_BAND).clamp(0.0, 1.0);
                        drive *= scale;
                    }
                }
                rear_torque += drive;
            }
            if eff_throttle < PEDAL_ACTIVE_THRESHOLD || over_rev {
                let engine_brake = p.engine_braking
                    * (ENGINE_BRAKE_BASE_NM + ENGINE_BRAKE_RPM_SLOPE_NM_S * omega_e);
                let direction = if omega_avg >= 0.0 { -1.0 } else { 1.0 };
                rear_torque += direction * engine_brake * ratio.abs() * p.drive_efficiency * 0.5;
            }
        }

        // Brake torque per wheel, with bias, migration and ABS. Brake migration
        // shifts bias frontward at high pedal pressure and rearward as the
        // driver releases the pedal (research §3.2).
        let migration = f64::from(s.brake_migration.min(BRAKE_MIGRATION_MAX))
            * BRAKE_MIGRATION_SHIFT_PER_LEVEL
            * (eff_brake - BRAKE_MIGRATION_PIVOT);
        let bias = (s.brake_bias + migration).clamp(BRAKE_BIAS_MIN, BRAKE_BIAS_MAX);
        let brake_front = 0.5 * eff_brake * bias * p.brake_torque_total;
        let brake_rear = 0.5 * eff_brake * (1.0 - bias) * p.brake_torque_total;
        let mut brake_torque = [brake_front, brake_front, brake_rear, brake_rear];
        if assists.abs {
            for (i, torque) in brake_torque.iter_mut().enumerate() {
                let k = s.slip_ratio[i];
                if *torque > 0.0 && k < -ABS_SLIP_START {
                    let scale =
                        (1.0 - (-k - ABS_SLIP_START) / ABS_SLIP_BAND).clamp(ABS_MIN_SCALE, 1.0);
                    *torque *= scale;
                }
            }
        }

        // Differential: the active phase picks its lock level, and the coupling
        // shifts torque from the faster rear wheel to the slower one up to the
        // lock-limited share of the axle torque (drive or brake).
        let diff_phase = if eff_brake > PEDAL_ACTIVE_THRESHOLD {
            DiffPhase::Entry
        } else if eff_throttle > PEDAL_ACTIVE_THRESHOLD {
            DiffPhase::Exit
        } else {
            DiffPhase::Mid
        };
        s.diff_phase = diff_phase;
        let diff_level = match diff_phase {
            DiffPhase::Entry => s.diff_entry,
            DiffPhase::Mid => s.diff_mid,
            DiffPhase::Exit => s.diff_exit,
        }
        .min(DIFF_MAX_LEVEL);
        let diff_lock = f64::from(diff_level) / f64::from(DIFF_MAX_LEVEL);
        let mut rear_drive = [rear_torque, rear_torque];
        let axle_torque = rear_torque.abs().max(brake_rear);
        if diff_lock > 0.0 && axle_torque > 0.0 {
            let delta_omega = s.wheels[WHEEL_RL] - s.wheels[WHEEL_RR];
            let max_couple = diff_lock * axle_torque;
            let couple = (diff_lock * DIFF_COUPLING_NM_PER_RAD_S * delta_omega)
                .clamp(-max_couple, max_couple);
            // Index 0 is rear left, index 1 is rear right.
            rear_drive[0] -= couple;
            rear_drive[1] += couple;
        }

        // Wheel positions: (x forward from CG, y left from CG), m.
        let positions = [
            (p.cg_to_front, 0.5 * p.track_front),
            (p.cg_to_front, -0.5 * p.track_front),
            (-p.cg_to_rear, 0.5 * p.track_rear),
            (-p.cg_to_rear, -0.5 * p.track_rear),
        ];
        let steer = [controls.steer_angle, controls.steer_angle, 0.0, 0.0];

        let mut fx_body_total = 0.0;
        let mut fy_body_total = 0.0;
        let mut yaw_moment = 0.0;
        let mut d_fx_d_omega = [0.0f64; 4];

        for i in 0..4 {
            let (wx, wy) = positions[i];
            let vx_body = s.u - s.yaw_rate * wy;
            let vy_body = s.v + s.yaw_rate * wx;
            let (sin_d, cos_d) = steer[i].sin_cos();
            let vx = vx_body * cos_d + vy_body * sin_d;
            let vy = -vx_body * sin_d + vy_body * cos_d;

            let abs_vx = vx.abs();
            let alpha = (-vy.atan2(abs_vx.max(SLIP_ANGLE_SPEED_FLOOR_MS)))
                .clamp(-SLIP_ANGLE_CLAMP_RAD, SLIP_ANGLE_CLAMP_RAD);
            let denom = abs_vx.max(SLIP_SPEED_FLOOR_MS);
            let kappa = ((s.wheels[i] * p.wheel_radius - vx) / denom)
                .clamp(-SLIP_RATIO_CLAMP, SLIP_RATIO_CLAMP);
            s.slip_angle[i] = alpha;
            s.slip_ratio[i] = kappa;

            let fz = loads[i];
            let mut fx = 0.0;
            let mut fy = 0.0;
            if fz > 0.0 {
                let launch_grip = if i >= WHEEL_RL && self.launch_wheelspin_s > 0.0 {
                    LAUNCH_WHEELSPIN_REAR_GRIP_SCALE
                } else {
                    1.0
                };
                let d = fz * p.peak_mu(fz) * p.grip_scale * tyre_grip * surface * launch_grip;
                let mut fx0 = d * magic_formula(kappa, p.b_long, p.c_long, p.e_long);
                let mut fy0 = d * magic_formula(alpha, p.b_lat, p.c_lat, p.e_lat);
                let combined = ((fx0 / d).powi(2) + (fy0 / d).powi(2)).sqrt();
                if combined > 1.0 {
                    fx0 /= combined;
                    fy0 /= combined;
                }
                fx = fx0;
                fy = fy0;

                // Implicit wheel-spin damping uses the local longitudinal slope.
                let dfx_dkappa = d * magic_formula_slope(kappa, p.b_long, p.c_long, p.e_long);
                d_fx_d_omega[i] = (dfx_dkappa * p.wheel_radius / denom).max(0.0);
            }
            s.tyre_fx[i] = fx;
            s.tyre_fy[i] = fy;

            let fx_body = fx * cos_d - fy * sin_d;
            let fy_body = fx * sin_d + fy * cos_d;
            fx_body_total += fx_body;
            fy_body_total += fy_body;
            yaw_moment += wx * fy_body - wy * fx_body;
        }

        // Aerodynamic drag and rolling resistance.
        if speed > MIN_RESISTANCE_SPEED_MS {
            let drag = 0.5 * p.air_density * p.cda(s.aero_mode) * drag_scale * speed * speed;
            let total_load = (front_axle + rear_axle).max(0.0);
            let roll = p.rolling_resistance * total_load * (speed / ROLLING_FULL_SPEED_MS).min(1.0);
            let resistance = drag + roll;
            fx_body_total -= resistance * s.u / speed;
            fy_body_total -= resistance * s.v / speed;
        }

        // Semi-implicit Euler for the body and an implicit update for wheel spin.
        let ax = fx_body_total / m;
        let ay = fy_body_total / m;
        s.u += (ax + s.yaw_rate * s.v) * dt;
        s.v += (ay - s.yaw_rate * s.u) * dt;
        s.yaw_rate += (yaw_moment / p.yaw_inertia) * dt;

        for i in 0..4 {
            let drive = match i {
                WHEEL_RL => rear_drive[0],
                WHEEL_RR => rear_drive[1],
                _ => 0.0,
            };
            let fx = s.tyre_fx[i];
            let omega = s.wheels[i];
            let inertia_over_dt = p.wheel_inertia / dt;
            let damping = d_fx_d_omega[i] * p.wheel_radius;
            let omega_free = (inertia_over_dt * omega + drive - fx * p.wheel_radius
                + d_fx_d_omega[i] * p.wheel_radius * omega)
                / (inertia_over_dt + damping);
            let brake_dv = brake_torque[i] * dt / p.wheel_inertia;
            let omega_next = if omega_free.abs() <= brake_dv {
                0.0
            } else {
                omega_free - omega_free.signum() * brake_dv
            };
            s.wheels[i] = omega_next;
            s.locked[i] = omega_next.abs() < LOCK_WHEEL_OMEGA_RAD_S
                && speed > LOCK_MIN_SPEED_MS
                && s.slip_ratio[i].abs() > LOCK_SLIP_RATIO;
        }

        let (sin_yaw, cos_yaw) = s.yaw.sin_cos();
        s.x += (s.u * cos_yaw - s.v * sin_yaw) * dt;
        s.y += (s.u * sin_yaw + s.v * cos_yaw) * dt;
        s.yaw += s.yaw_rate * dt;

        let blend = (dt / LOAD_TRANSFER_FILTER_TAU_S).min(1.0);
        s.ax_filt += (ax - s.ax_filt) * blend;
        s.ay_filt += (ay - s.ay_filt) * blend;

        s.shift_timer = (s.shift_timer - dt).max(0.0);

        // Settle cleanly at rest so a stopped car does not creep.
        if s.u.hypot(s.v) < REST_SPEED_MS && eff_throttle < REST_THROTTLE {
            s.u = 0.0;
            s.v = 0.0;
            s.yaw_rate = 0.0;
            if eff_brake > REST_BRAKE || s.gear == 0 {
                s.wheels = [0.0; 4];
            }
        }
        self.tyre_wear = wear;
    }
}
