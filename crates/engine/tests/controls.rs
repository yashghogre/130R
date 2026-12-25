//! Seam 1: headless tests for the Advanced 2026 controls and MFD through the
//! public library API. Each system is driven through canonical actions and
//! proven to change measured car or session behaviour.

use std::path::Path;

use engine::car::{
    AeroMode, Assists, Car, CarControls, CarParams, Compound, DiffPhase, EngineMap, GEAR_RATIOS,
    OVERTAKE_EXTRA_ENERGY_J, OVERTAKE_FULL_POWER_KMH, REV_LIMIT_RPM, SPEC_WHEELBASE_M,
    WeatherPreset, deploy_limit_w,
};
use engine::input::{Action, ActionState, Bindings, Key, Layout};
use engine::mfd::MfdPage;
use engine::session::{OVERTAKE_GAP_S, Session, SessionConfig, SessionSnapshot};
use engine::sim::{DriveSim, SimConfig};
use engine::track::{TrackGeometry, TrackPack};
use engine::{Preset, SteeringCalibration};

const SEED: u64 = 130;

fn monza() -> TrackGeometry {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/tracks/monza.json");
    let pack = TrackPack::load(&path).expect("the shipped Monza pack loads and validates");
    TrackGeometry::new(pack)
}

fn config() -> SessionConfig {
    SessionConfig {
        preset: Preset::Advanced,
        calibration: SteeringCalibration::X,
        substeps: 4,
        seed: SEED,
        weather: WeatherPreset::Dry,
        compound: Compound::Soft,
    }
}

/// Scripted keyboard driver for a clean Monza lap (pure-pursuit steering on
/// the racing line plus a braking-aware speed profile, manual shifts and
/// Active Aero toggles in Straight Mode zones).
struct MonzaDriver {
    target_ms: Vec<f64>,
    offsets: Vec<f64>,
    frame_s: Vec<f64>,
    length_m: f64,
}

const DRIVER_SPEED_SCALE: f64 = 0.76;
const DRIVER_BRAKE_DECEL_MS2: f64 = 12.0;
const DRIVER_LINE_USAGE: f64 = 0.55;
const DRIVER_LOOKAHEAD_S: f64 = 0.45;
const DRIVER_LOOKAHEAD_MIN_M: f64 = 7.0;
const DRIVER_LOOKAHEAD_MAX_M: f64 = 24.0;
const DRIVER_STEER_DEADBAND: f64 = 0.03;
const DRIVER_BELOW_MARGIN_MS: f64 = 0.4;
const DRIVER_ABOVE_MARGIN_MS: f64 = 0.5;
const DRIVER_FULL_BRAKE_BAND_MS: f64 = 2.0;
const DRIVER_HALF_THROTTLE_BELOW_MS: f64 = 36.1;
const DRIVER_SHIFT_UP_RPM: f64 = 12_500.0;
const DRIVER_SHIFT_DOWN_RPM: f64 = 7_000.0;

impl MonzaDriver {
    fn new(track: &TrackGeometry) -> Self {
        let pack = track.pack();
        let frames = track.samples().frames();
        let count = frames.len();
        let mut target_ms: Vec<f64> = pack
            .racing_line
            .speed_kmh
            .iter()
            .map(|kmh| kmh * DRIVER_SPEED_SCALE / 3.6)
            .collect();
        for _ in 0..2 {
            for index in (0..count).rev() {
                let next = (index + 1) % count;
                let ds = (frames[next].x - frames[index].x)
                    .hypot(frames[next].z - frames[index].z)
                    .max(0.0);
                let reachable =
                    (target_ms[next] * target_ms[next] + 2.0 * DRIVER_BRAKE_DECEL_MS2 * ds).sqrt();
                if reachable < target_ms[index] {
                    target_ms[index] = reachable;
                }
            }
        }
        Self {
            target_ms,
            offsets: pack
                .racing_line
                .offset_m
                .iter()
                .map(|offset| offset * DRIVER_LINE_USAGE)
                .collect(),
            frame_s: frames.iter().map(|frame| frame.s_m).collect(),
            length_m: track.length_m(),
        }
    }

    fn index_at(&self, s_m: f64) -> usize {
        let s = s_m.rem_euclid(self.length_m);
        let index = self.frame_s.partition_point(|&station| station <= s);
        if index == 0 { 0 } else { index - 1 }
    }

    fn target_speed(&self, s_m: f64) -> f64 {
        let index = self.index_at(s_m);
        let next = (index + 1) % self.target_ms.len();
        self.target_ms[index].min(self.target_ms[next])
    }

    fn racing_offset(&self, s_m: f64) -> f64 {
        let index = self.index_at(s_m);
        let next = (index + 1) % self.offsets.len();
        let s0 = self.frame_s[index];
        let s1 = self.frame_s[next];
        let span = if next == 0 {
            self.length_m - s0
        } else {
            s1 - s0
        };
        let t = if span > 0.0 {
            ((s_m.rem_euclid(self.length_m) - s0) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.offsets[index] + (self.offsets[next] - self.offsets[index]) * t
    }

    fn actions(&self, snapshot: &SessionSnapshot, track: &TrackGeometry) -> ActionState {
        let mut actions = ActionState::default();
        let speed = snapshot.speed_kmh / 3.6;

        let lookahead =
            (DRIVER_LOOKAHEAD_S * speed).clamp(DRIVER_LOOKAHEAD_MIN_M, DRIVER_LOOKAHEAD_MAX_M);
        let target_s = snapshot.s_m + lookahead;
        let frame = track.frame(target_s);
        let offset = self.racing_offset(target_s);
        let tx = frame.x + frame.left_x * offset;
        let tz = frame.z + frame.left_z * offset;
        let dx = tx - snapshot.x;
        let dz = tz - snapshot.z;
        let (sin_yaw, cos_yaw) = snapshot.yaw.sin_cos();
        let x_t = dx * cos_yaw + dz * sin_yaw;
        let y_t = -dx * sin_yaw + dz * cos_yaw;
        let eta = y_t.atan2(x_t);
        let curvature = 2.0 * eta.sin() / lookahead;
        let desired_angle = (SPEC_WHEELBASE_M * curvature).atan();
        let desired_steer = (desired_angle / snapshot.steer_lock_rad.max(1e-6)).clamp(-1.0, 1.0);
        if desired_steer > snapshot.steer_input + DRIVER_STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_LEFT, true);
        } else if desired_steer < snapshot.steer_input - DRIVER_STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_RIGHT, true);
        }

        let target = self.target_speed(snapshot.s_m);
        if speed < target - DRIVER_BELOW_MARGIN_MS {
            if snapshot.wheelspin {
                // Let the rear tyres bite again.
            } else if snapshot.preset == Preset::Advanced && speed < DRIVER_HALF_THROTTLE_BELOW_MS {
                actions = actions.with(ActionState::HALF_THROTTLE, true);
            } else {
                actions = actions.with(ActionState::THROTTLE, true);
            }
        } else if speed > target + DRIVER_ABOVE_MARGIN_MS {
            if speed > target + DRIVER_FULL_BRAKE_BAND_MS {
                actions = actions.with(ActionState::BRAKE, true);
            } else {
                actions = actions.with(ActionState::HALF_BRAKE, true);
            }
        }

        if snapshot.preset == Preset::Advanced
            && track.in_straight_zone(snapshot.s_m)
            && snapshot.aero_mode == AeroMode::Corner
            && actions.throttle()
        {
            actions = actions.with(ActionState::AERO_TOGGLE, true);
        }

        if snapshot.preset == Preset::Advanced
            && (1..=8).contains(&snapshot.gear)
            && snapshot.rpm > 100.0
        {
            if snapshot.rpm > DRIVER_SHIFT_UP_RPM && snapshot.gear < 8 {
                actions = actions.with(ActionState::SHIFT_UP, true);
            } else if snapshot.rpm < DRIVER_SHIFT_DOWN_RPM && snapshot.gear >= 2 {
                let ratio = GEAR_RATIOS[(snapshot.gear - 2) as usize]
                    / GEAR_RATIOS[(snapshot.gear - 1) as usize];
                if snapshot.rpm * ratio < REV_LIMIT_RPM {
                    actions = actions.with(ActionState::SHIFT_DOWN, true);
                }
            }
        }
        actions
    }
}

/// Straight-line driver actions: half throttle under 130 km/h, full throttle
/// above, automatic paddle shifts. `throttle` lifts when false.
fn straight_actions(snapshot: &SessionSnapshot, throttle: bool) -> ActionState {
    let mut actions = ActionState::default();
    if throttle {
        let speed = snapshot.speed_kmh / 3.6;
        if snapshot.wheelspin {
            // Let the rear tyres bite again.
        } else if speed < 36.1 {
            actions = actions.with(ActionState::HALF_THROTTLE, true);
        } else {
            actions = actions.with(ActionState::THROTTLE, true);
        }
    }
    if (1..=8).contains(&snapshot.gear) && snapshot.rpm > 100.0 {
        if snapshot.rpm > DRIVER_SHIFT_UP_RPM && snapshot.gear < 8 {
            actions = actions.with(ActionState::SHIFT_UP, true);
        } else if snapshot.rpm < DRIVER_SHIFT_DOWN_RPM && snapshot.gear >= 2 {
            let ratio = GEAR_RATIOS[(snapshot.gear - 2) as usize]
                / GEAR_RATIOS[(snapshot.gear - 1) as usize];
            if snapshot.rpm * ratio < REV_LIMIT_RPM {
                actions = actions.with(ActionState::SHIFT_DOWN, true);
            }
        }
    }
    actions
}

/// Drives a clean scripted Monza straight from rest until `end_s`.
fn run_straight_station(aero: bool, end_s: f64) -> (u64, Session) {
    let track = monza();
    let mut session = Session::new(track, config());
    while session.snapshot().tick < 12_000 {
        let snapshot = session.snapshot();
        let mut actions = straight_actions(&snapshot, snapshot.s_m < end_s);
        if aero && snapshot.aero_mode == AeroMode::Corner && actions.throttle() {
            actions = actions.with(ActionState::AERO_TOGGLE, true);
        }
        session.tick(actions);
        let after = session.snapshot();
        if after.s_m >= end_s {
            return (after.tick, session);
        }
    }
    let snapshot = session.snapshot();
    (snapshot.tick, session)
}

// ---------------------------------------------------------------------------
// Active Aero
// ---------------------------------------------------------------------------

#[test]
fn active_aero_closes_on_lifting_and_zone_end_and_toggle_only_works_in_a_zone() {
    let track = monza();
    let mut session = Session::new(track, config());
    let mut opened = false;

    // Advanced does not open the wings without the toggle; the start zone
    // (s = 5250..590, wrapping over the line) allows opening at speed.
    while session.snapshot().tick < 8_000 {
        let snapshot = session.snapshot();
        let mut actions = straight_actions(&snapshot, true);
        if snapshot.speed_kmh > 140.0 && snapshot.s_m > 100.0 && actions.throttle() {
            actions = actions.with(ActionState::AERO_TOGGLE, true);
            session.tick(actions);
            assert_eq!(
                session.snapshot().aero_mode,
                AeroMode::Straight,
                "the toggle should open inside the start zone"
            );
            opened = true;
            break;
        }
        session.tick(actions);
        assert_ne!(
            snapshot.aero_mode,
            AeroMode::Straight,
            "Advanced should not open Active Aero without the toggle"
        );
    }
    assert!(opened, "the scripted driver never reached the toggle point");

    // Lifting closes the wings immediately.
    session.tick(ActionState::default());
    assert_eq!(
        session.snapshot().aero_mode,
        AeroMode::Corner,
        "lifting off closes Active Aero"
    );

    // Re-open while still inside the zone on full throttle.
    let mut reopened = false;
    while session.snapshot().tick < 12_000 && session.snapshot().s_m < 560.0 {
        let snapshot = session.snapshot();
        let mut actions = straight_actions(&snapshot, true);
        if !reopened && snapshot.speed_kmh > 140.0 && actions.throttle() {
            actions = actions.with(ActionState::AERO_TOGGLE, true);
        }
        session.tick(actions);
        let after = session.snapshot();
        if !reopened && after.aero_mode == AeroMode::Straight {
            reopened = true;
        } else if !reopened {
            assert_eq!(after.aero_mode, AeroMode::Corner);
        }
    }
    assert!(reopened, "the second toggle should re-open inside the zone");

    // Hold full throttle past the zone end at s = 590: it closes automatically.
    let mut closed_at_zone_end = false;
    while session.snapshot().tick < 14_000 && session.snapshot().s_m <= 600.0 {
        let snapshot = session.snapshot();
        let actions = straight_actions(&snapshot, true);
        session.tick(actions);
        let after = session.snapshot();
        if after.s_m > 591.0 {
            assert_eq!(
                after.aero_mode,
                AeroMode::Corner,
                "leaving the Straight Mode zone at s = 590 closes the wings"
            );
            closed_at_zone_end = true;
            break;
        }
    }
    assert!(closed_at_zone_end, "the car did not leave the start zone");

    // Outside the zone the toggle is ignored even on full throttle.
    let outside = session.snapshot().s_m;
    assert!(outside > 590.0 && outside < 1480.0);
    let mut actions = straight_actions(&session.snapshot(), true);
    actions = actions.with(ActionState::AERO_TOGGLE, true);
    session.tick(actions);
    assert_eq!(session.snapshot().aero_mode, AeroMode::Corner);
}

#[test]
fn straight_mode_use_is_measurably_faster_on_a_straight_than_corner_mode() {
    let (corner_ticks, corner_session) = run_straight_station(false, 400.0);
    let (straight_ticks, straight_session) = run_straight_station(true, 400.0);
    let corner = corner_session.snapshot();
    let straight = straight_session.snapshot();

    assert_eq!(corner.aero_mode, AeroMode::Corner);
    assert_eq!(straight.aero_mode, AeroMode::Straight);
    assert!(
        corner_ticks - straight_ticks >= 20,
        "Straight Mode should reach 400 m clearly sooner: corner {corner_ticks} ticks, straight {straight_ticks} ticks"
    );
    assert!(
        straight.speed_kmh > corner.speed_kmh + 5.0,
        "Straight Mode should be faster at 400 m: corner {:.1} km/h, straight {:.1} km/h",
        corner.speed_kmh,
        straight.speed_kmh
    );
}

// ---------------------------------------------------------------------------
// Overtake Mode
// ---------------------------------------------------------------------------

fn snapshot_at_detection(gap_s: Option<f64>) -> (SessionSnapshot, bool) {
    let track = monza();
    let driver = MonzaDriver::new(&track);
    let mut session = Session::new(track.clone(), config());
    session.set_car_ahead_gap_s(gap_s);
    let detection_s = track.pack().overtake[0].detection_s_m;
    let mut previous_s = 0.0;
    let mut saw_pending = false;
    while session.snapshot().tick < 70_000 {
        let snapshot = session.snapshot();
        let actions = driver.actions(&snapshot, &track);
        session.tick(actions);
        let after = session.snapshot();
        saw_pending |= after.overtake_pending;
        if previous_s < detection_s && after.s_m >= detection_s && after.lap == 1 {
            return (after, saw_pending);
        }
        previous_s = after.s_m;
    }
    panic!("the scripted driver never reached the Overtake detection point");
}

#[test]
fn overtake_mode_does_not_unlock_beyond_one_second_at_the_detection_point() {
    assert_eq!(OVERTAKE_GAP_S, 1.0);
    let (at_detection, saw_pending) = snapshot_at_detection(Some(1.1));
    assert!(at_detection.leader_crossed_detection);
    assert!(!saw_pending, "a 1.1 s gap must not arm Overtake Mode");
    assert!(!at_detection.overtake_pending);
    assert!(!at_detection.overtake_available);
    assert_eq!(at_detection.battery_capacity_j, 4_000_000.0);

    // Exactly one second counts as within one second.
    let (at_one_second, _) = snapshot_at_detection(Some(1.0));
    assert!(at_one_second.overtake_pending);
    assert!(!at_one_second.overtake_available);
}

#[test]
fn overtake_mode_unlocks_within_one_second_for_the_next_lap_only() {
    let track = monza();
    let driver = MonzaDriver::new(&track);
    let mut session = Session::new(track.clone(), config());
    let detection_s = track.pack().overtake[0].detection_s_m;
    session.set_car_ahead_gap_s(Some(0.9));

    // Unavailable before the leader first crosses the detection point.
    let start = session.snapshot();
    assert!(!start.leader_crossed_detection);
    assert!(!start.overtake_available);
    assert!(!start.overtake_pending);
    assert_eq!(start.battery_capacity_j, 4_000_000.0);
    for tick in 0..400 {
        let snapshot = session.snapshot();
        let mut actions = driver.actions(&snapshot, &track);
        if tick == 200 {
            actions = actions.with(ActionState::OVERTAKE_TOGGLE, true);
        }
        session.tick(actions);
    }
    let early = session.snapshot();
    assert!(
        !early.overtake_active,
        "the Overtake toggle must do nothing before the detection point unlocks it"
    );
    assert!(!early.overtake_available);

    let mut crossed_detection = false;
    let mut lap_two_start = None;
    let mut previous_s = session.snapshot().s_m;
    let mut lap_two_toggled = false;
    while session.snapshot().tick < 180_000 {
        let snapshot = session.snapshot();
        let mut actions = driver.actions(&snapshot, &track);
        if snapshot.lap == 2 && !lap_two_toggled {
            // Activate Overtake Mode with one toggle, then confirm it toggles
            // off and on again.
            actions = actions.with(ActionState::OVERTAKE_TOGGLE, true);
            session.tick(actions);
            assert!(
                session.snapshot().overtake_active,
                "Z should switch Overtake Mode on"
            );
            let off = ActionState::default().with(ActionState::OVERTAKE_TOGGLE, true);
            session.tick(off);
            assert!(
                !session.snapshot().overtake_active,
                "Z again switches it off"
            );
            session.tick(off);
            assert!(session.snapshot().overtake_active, "Z switches it back on");
            lap_two_toggled = true;
            continue;
        }
        if snapshot.lap == 2 && snapshot.s_m > 1000.0 && !snapshot.overtake_pending {
            // Do not arm the mode again on lap 2, so lap 3 must lose it.
            session.set_car_ahead_gap_s(None);
        }
        session.tick(actions);
        let after = session.snapshot();
        if !crossed_detection
            && previous_s < detection_s
            && after.s_m >= detection_s
            && after.lap == 1
        {
            crossed_detection = true;
            assert!(after.leader_crossed_detection);
            assert!(after.overtake_pending, "a 0.9 s gap arms Overtake Mode");
            assert!(
                !after.overtake_available,
                "the unlock applies to the next lap, not the current one"
            );
            assert_eq!(after.battery_capacity_j, 4_000_000.0);
        }
        if after.lap == 2 && lap_two_start.is_none() {
            lap_two_start = Some(after);
        }
        if after.lap == 3 {
            break;
        }
        previous_s = after.s_m;
    }
    let lap_two = lap_two_start.expect("the scripted driver started lap 2");
    assert!(crossed_detection);
    assert!(
        lap_two.overtake_available,
        "lap 2 has Overtake Mode unlocked"
    );
    assert!(!lap_two.overtake_pending);
    assert_eq!(
        lap_two.battery_capacity_j,
        4_000_000.0 + OVERTAKE_EXTRA_ENERGY_J,
        "an unlocked lap adds 0.5 MJ of harvestable energy"
    );
    assert_eq!(lap_two.battery_capacity_j, 4_500_000.0);
    assert!(lap_two_toggled, "the scripted lap 2 toggled Overtake Mode");

    let lap_three = session.snapshot();
    assert_eq!(lap_three.lap, 3);
    assert!(
        !lap_three.overtake_available,
        "the unlock lasts one lap only"
    );
    assert!(!lap_three.overtake_active);
    assert_eq!(lap_three.battery_capacity_j, 4_000_000.0);
}

#[test]
fn overtake_mode_holds_full_power_to_337_kmh_and_adds_half_a_megajoule() {
    let dt = 0.002;
    let assists = Assists::default();
    let controls = CarControls {
        throttle: 1.0,
        ..CarControls::default()
    };

    // Deployment limit by speed: normal taper starts at 290 km/h; Overtake
    // Mode keeps full 350 kW to 337 km/h and then tapers to zero at 350 km/h.
    let params = CarParams::spec_2026();
    assert_eq!(params.overtake_full_power_kmh, OVERTAKE_FULL_POWER_KMH);
    assert_eq!(deploy_limit_w(&params, 290.0, false), 350_000.0);
    assert!(deploy_limit_w(&params, 300.0, false) < 300_000.0);
    assert!(deploy_limit_w(&params, 320.0, false) < 180_000.0);
    assert_eq!(deploy_limit_w(&params, 350.0, false), 0.0);
    assert_eq!(deploy_limit_w(&params, 337.0, true), 350_000.0);
    assert_eq!(deploy_limit_w(&params, 320.0, true), 350_000.0);
    assert!(deploy_limit_w(&params, 340.0, true) < 350_000.0);
    assert!(deploy_limit_w(&params, 340.0, true) > deploy_limit_w(&params, 340.0, false));

    // Measured through the car step at 320 km/h in 8th gear: Overtake Mode
    // doubles deployment (175 kW to 350 kW) and total power rises by 175 kW.
    let power_at = |speed_kmh: f64, overtake: bool| -> (f64, f64) {
        let mut car = Car::new(CarParams::spec_2026());
        car.place_at_speed(0.0, 0.0, 0.0, speed_kmh / 3.6, 8);
        car.state.overtake_active = overtake;
        car.state.battery_j = 1_000_000.0; // below the superclip threshold, so deployment is clean
        car.step(&controls, &assists, dt, 4);
        (car.state.deploy_power_w, car.state.drive_power_w)
    };
    let (normal_deploy, normal_power) = power_at(320.0, false);
    let (overtake_deploy, overtake_power) = power_at(320.0, true);
    assert!(
        (overtake_deploy - 350_000.0).abs() < 1_000.0,
        "Overtake Mode should deploy full MGU-K power at 320 km/h, got {overtake_deploy:.0} W"
    );
    assert!(
        normal_deploy < 180_000.0,
        "normal deployment should be tapered at 320 km/h, got {normal_deploy:.0} W"
    );
    assert!(
        overtake_power - normal_power > 150_000.0,
        "Overtake Mode should add about 175 kW at 320 km/h: {normal_power:.0} -> {overtake_power:.0} W"
    );
    let (deploy_336, _) = power_at(336.0, true);
    assert!((deploy_336 - 350_000.0).abs() < 1_000.0);
    let (deploy_340, _) = power_at(340.0, true);
    assert!(deploy_340 < 350_000.0 && deploy_340 > 200_000.0);

    // +0.5 MJ is harvestable into the battery: with the Overtake allowance the
    // store charges above the normal 4.0 MJ cap and stops at 4.5 MJ.
    let brake = CarControls {
        brake: 1.0,
        ..CarControls::default()
    };
    for (extra, start_j, expected_cap) in [
        (0.0, 3_990_000.0, 4_000_000.0),
        (OVERTAKE_EXTRA_ENERGY_J, 4_400_000.0, 4_500_000.0),
    ] {
        let mut car = Car::new(CarParams::spec_2026());
        car.place_at_speed(0.0, 0.0, 0.0, 100.0 / 3.6, 4);
        car.state.battery_j = start_j;
        car.state.battery_extra_j = extra;
        for _ in 0..500 {
            car.step(&brake, &assists, dt, 4);
        }
        assert!(
            (car.state.battery_j - expected_cap).abs() < 1_000.0,
            "extra {extra:.0}: battery charged to {:.0} J, expected cap {expected_cap:.0} J",
            car.state.battery_j
        );
    }
    assert_eq!(OVERTAKE_EXTRA_ENERGY_J, 500_000.0);
}

// ---------------------------------------------------------------------------
// Boost, deployment taper, harvesting and lift-and-coast
// ---------------------------------------------------------------------------

fn drive_sim_at_speed(speed_kmh: f64, gear: i8, battery_j: f64) -> DriveSim {
    let mut sim = DriveSim::new(SimConfig::default());
    let (x, y, yaw) = sim.track.centerline(0.0);
    sim.car.place_at_speed(x, y, yaw, speed_kmh / 3.6, gear);
    sim.car.state.battery_j = battery_j;
    sim
}

#[test]
fn boost_hold_adds_150_kw_and_depletes_the_battery() {
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);
    let boost = throttle.with(ActionState::BOOST, true);
    let mut plain = drive_sim_at_speed(250.0, 8, 3_500_000.0);
    let mut boosted = drive_sim_at_speed(250.0, 8, 3_500_000.0);
    for _ in 0..250 {
        plain.tick(throttle);
        boosted.tick(boost);
    }
    let a = plain.snapshot();
    let b = boosted.snapshot();

    assert!(!a.boost_active);
    assert!(
        b.boost_active,
        "holding Boost with throttle should activate it"
    );
    assert!(
        b.power_w - a.power_w > 120_000.0,
        "Boost should add about 150 kW: {:.0} -> {:.0} W",
        a.power_w,
        b.power_w
    );
    assert!(
        a.battery_j - b.battery_j > 50_000.0,
        "Boost should deplete the battery: plain {:.0} J vs boost {:.0} J",
        a.battery_j,
        b.battery_j
    );
    assert!(b.speed_kmh > a.speed_kmh);
}

#[test]
fn harvesting_from_braking_charges_the_battery() {
    let dt = 0.002;
    let assists = Assists::default();
    let mut car = Car::new(CarParams::spec_2026());
    car.place_at_speed(0.0, 0.0, 0.0, 200.0 / 3.6, 6);
    car.state.battery_j = 2_000_000.0;
    let controls = CarControls {
        brake: 1.0,
        ..CarControls::default()
    };
    let before = car.state.battery_j;
    for _ in 0..250 {
        car.step(&controls, &assists, dt, 4);
    }
    assert!(
        car.state.harvest_power_w > 100_000.0,
        "braking should harvest strongly, got {:.0} W",
        car.state.harvest_power_w
    );
    assert!(car.state.battery_j > before + 20_000.0);
}

#[test]
fn harvesting_from_lift_off_part_throttle_and_superclip_charges_the_battery() {
    let dt = 0.002;
    let assists = Assists::default();

    // Lift-off / coasting harvests at 40% of MGU-K power.
    let mut car = Car::new(CarParams::spec_2026());
    car.place_at_speed(0.0, 0.0, 0.0, 90.0 / 3.6, 4);
    car.state.battery_j = 2_000_000.0;
    let before = car.state.battery_j;
    for _ in 0..250 {
        car.step(&CarControls::default(), &assists, dt, 4);
    }
    assert!(
        car.state.harvest_power_w > 100_000.0,
        "lifting off should harvest, got {:.0} W",
        car.state.harvest_power_w
    );
    assert!(car.state.battery_j > before + 10_000.0);

    // Part throttle at high speed: deployment has tapered below the
    // part-throttle harvest, so the battery charges.
    let mut car = Car::new(CarParams::spec_2026());
    car.place_at_speed(0.0, 0.0, 0.0, 330.0 / 3.6, 8);
    car.state.battery_j = 2_000_000.0;
    let half = CarControls {
        throttle: 0.5,
        ..CarControls::default()
    };
    let before = car.state.battery_j;
    for _ in 0..100 {
        car.step(&half, &assists, dt, 4);
    }
    assert!(
        car.state.harvest_power_w > 50_000.0,
        "part throttle should harvest, got {:.0} W",
        car.state.harvest_power_w
    );
    assert!(
        car.state.battery_j > before,
        "part-throttle harvest should exceed tapered deployment at 330 km/h"
    );

    // Superclip: flat out at 325 km/h with charge in the battery harvests and
    // slows the car (drive power is below ICE plus deployment).
    let full = CarControls {
        throttle: 1.0,
        ..CarControls::default()
    };
    let mut car = Car::new(CarParams::spec_2026());
    car.place_at_speed(0.0, 0.0, 0.0, 325.0 / 3.6, 8);
    car.state.battery_j = 2_500_000.0;
    for _ in 0..50 {
        car.step(&full, &assists, dt, 4);
    }
    assert!(
        car.state.harvest_power_w > 50_000.0,
        "superclip should harvest while flat out at 325 km/h, got {:.0} W",
        car.state.harvest_power_w
    );
    assert!(
        car.state.drive_power_w < 400_000.0 + car.state.deploy_power_w - 40_000.0,
        "superclip should reduce drive power below ICE + deployment"
    );
    // Below the superclip speed there is no flat-out harvest.
    let mut slow = Car::new(CarParams::spec_2026());
    slow.place_at_speed(0.0, 0.0, 0.0, 305.0 / 3.6, 8);
    slow.state.battery_j = 2_500_000.0;
    for _ in 0..50 {
        slow.step(&full, &assists, dt, 4);
    }
    assert_eq!(slow.state.harvest_power_w, 0.0);
    // A depleted battery is not superclipped back up.
    let mut low = Car::new(CarParams::spec_2026());
    low.place_at_speed(0.0, 0.0, 0.0, 325.0 / 3.6, 8);
    low.state.battery_j = 500_000.0;
    for _ in 0..50 {
        low.step(&full, &assists, dt, 4);
    }
    assert_eq!(low.state.harvest_power_w, 0.0);
}

fn lift_and_coast_segment(lift_at_250: bool) -> (u64, f64, f64, f64) {
    let track = monza();
    let mut session = Session::new(track, config());
    let mut at_250: Option<(u64, f64)> = None;
    while session.snapshot().tick < 60_000 {
        let snapshot = session.snapshot();
        let throttle = !(lift_at_250 && snapshot.s_m >= 250.0);
        let actions = straight_actions(&snapshot, throttle);
        session.tick(actions);
        let after = session.snapshot();
        if at_250.is_none() && after.s_m >= 250.0 {
            at_250 = Some((after.tick, after.battery_j));
        }
        if let Some((start_tick, start_battery)) = at_250
            && after.s_m >= 450.0
        {
            return (
                after.tick - start_tick,
                after.battery_j - start_battery,
                after.speed_kmh,
                after.s_m,
            );
        }
    }
    panic!("the straight segment from 250 m to 450 m did not finish");
}

#[test]
fn lift_and_coast_costs_time_and_charges_the_battery() {
    let (flat_ticks, flat_charge, flat_speed, _) = lift_and_coast_segment(false);
    let (coast_ticks, coast_charge, coast_speed, _) = lift_and_coast_segment(true);

    assert!(
        coast_ticks > flat_ticks + 100,
        "lifting and coasting should cost time: flat {flat_ticks} ticks, coast {coast_ticks} ticks"
    );
    assert!(
        flat_charge < -200_000.0,
        "flat out over the segment should deplete the battery, got {flat_charge:.0} J"
    );
    assert!(
        coast_charge > 100_000.0,
        "lift-and-coast should charge the battery, got {coast_charge:.0} J"
    );
    assert!(coast_speed < flat_speed);
}

// ---------------------------------------------------------------------------
// Brake bias and migration, differential, engine map
// ---------------------------------------------------------------------------

struct LockMetrics {
    front_lock_ticks: u32,
    rear_lock_ticks: u32,
    total_ticks: u32,
    first_front_lock: Option<u32>,
    first_rear_lock: Option<u32>,
}

fn full_brake_from_200(bias: f64, migration: u8) -> LockMetrics {
    let dt = 0.002;
    let assists = Assists::default();
    let mut car = Car::new(CarParams::spec_2026());
    car.place_at_speed(0.0, 0.0, 0.0, 200.0 / 3.6, 6);
    car.state.brake_bias = bias;
    car.state.brake_migration = migration;
    let controls = CarControls {
        brake: 1.0,
        ..CarControls::default()
    };
    let mut metrics = LockMetrics {
        front_lock_ticks: 0,
        rear_lock_ticks: 0,
        total_ticks: 0,
        first_front_lock: None,
        first_rear_lock: None,
    };
    for _ in 0..3000 {
        car.step(&controls, &assists, dt, 4);
        metrics.total_ticks += 1;
        if car.state.locked[0] || car.state.locked[1] {
            metrics.front_lock_ticks += 1;
            metrics.first_front_lock.get_or_insert(metrics.total_ticks);
        }
        if car.state.locked[2] || car.state.locked[3] {
            metrics.rear_lock_ticks += 1;
            metrics.first_rear_lock.get_or_insert(metrics.total_ticks);
        }
        if car.speed() < 0.3 {
            break;
        }
    }
    metrics
}

#[test]
fn brake_bias_changes_front_and_rear_lock_up_tendency() {
    let forward = full_brake_from_200(0.72, 0);
    let rearward = full_brake_from_200(0.45, 0);
    let forward_front = forward
        .first_front_lock
        .expect("front locks with forward bias");
    let rearward_front = rearward
        .first_front_lock
        .expect("front eventually locks with rearward bias");
    let forward_rear = forward
        .first_rear_lock
        .expect("rear eventually locks with forward bias");
    let rearward_rear = rearward
        .first_rear_lock
        .expect("rear locks with rearward bias");

    assert!(
        forward_front < rearward_front,
        "forward bias should lock the fronts earlier: {forward_front} vs {rearward_front} ticks"
    );
    assert!(
        rearward_rear < forward_rear,
        "rearward bias should lock the rears earlier: {rearward_rear} vs {forward_rear} ticks"
    );
    assert!(
        forward.front_lock_ticks * rearward.total_ticks
            > rearward.front_lock_ticks * forward.total_ticks,
        "forward bias should spend a larger share locked on the front axle"
    );
    assert!(
        rearward.rear_lock_ticks * forward.total_ticks
            > forward.rear_lock_ticks * rearward.total_ticks,
        "rearward bias should spend a larger share locked on the rear axle"
    );
}

#[test]
fn brake_migration_moves_bias_with_pedal_pressure_and_changes_lock_up() {
    let flat = full_brake_from_200(0.60, 0);
    let migrated = full_brake_from_200(0.60, 5);
    let flat_front = flat.first_front_lock.expect("front locks with flat bias");
    let migrated_front = migrated
        .first_front_lock
        .expect("front locks with migration");
    let flat_rear = flat.first_rear_lock.expect("rear locks with flat bias");
    let migrated_rear = migrated.first_rear_lock.expect("rear locks with migration");

    assert!(
        migrated_front < flat_front,
        "migration should add front bias at full pedal: {migrated_front} vs {flat_front} ticks"
    );
    assert!(
        flat_rear < migrated_rear,
        "migration should delay rear lock-up at full pedal: {flat_rear} vs {migrated_rear} ticks"
    );
    assert!(
        migrated.rear_lock_ticks * flat.total_ticks < flat.rear_lock_ticks * migrated.total_ticks,
        "migration should spend a smaller share locked on the rear axle"
    );
}

/// Runs a differential manoeuvre: `pedals` is `(brake, throttle, steer angle)`.
fn diff_manoeuvre(
    entry: u8,
    mid: u8,
    exit: u8,
    kmh: f64,
    gear: i8,
    pedals: (f64, f64, f64),
    ticks: u32,
) -> (f64, f64, f64, f64, DiffPhase) {
    let dt = 0.002;
    let assists = Assists::default();
    let mut car = Car::new(CarParams::spec_2026());
    car.place_at_speed(0.0, 0.0, 0.0, kmh / 3.6, gear);
    car.state.diff_entry = entry;
    car.state.diff_mid = mid;
    car.state.diff_exit = exit;
    let (brake, throttle, steer_angle) = pedals;
    let controls = CarControls {
        brake,
        throttle,
        steer_angle,
        ..CarControls::default()
    };
    let mut max_yaw_rate: f64 = 0.0;
    let mut max_sideslip_deg: f64 = 0.0;
    let mut max_slip_difference: f64 = 0.0;
    let mut max_speed_ms: f64 = 0.0;
    for _ in 0..ticks {
        car.step(&controls, &assists, dt, 4);
        max_yaw_rate = max_yaw_rate.max(car.state.yaw_rate.abs());
        max_sideslip_deg = max_sideslip_deg.max(car.body_slip_angle().to_degrees().abs());
        max_slip_difference =
            max_slip_difference.max((car.state.slip_ratio[2] - car.state.slip_ratio[3]).abs());
        max_speed_ms = max_speed_ms.max(car.speed());
    }
    (
        max_yaw_rate,
        max_sideslip_deg,
        max_slip_difference,
        max_speed_ms * 3.6,
        car.state.diff_phase,
    )
}

#[test]
fn differential_entry_mid_and_exit_each_change_car_behaviour() {
    // Entry (braking and steering): more entry lock reduces rotation and sideslip.
    let entry_open = diff_manoeuvre(0, 0, 0, 180.0, 5, (0.8, 0.0, 0.05), 300);
    let entry_locked = diff_manoeuvre(4, 0, 0, 180.0, 5, (0.8, 0.0, 0.05), 300);
    assert_eq!(entry_open.4, DiffPhase::Entry);
    assert_eq!(entry_locked.4, DiffPhase::Entry);
    assert!(
        entry_locked.0 < entry_open.0 && entry_locked.1 < entry_open.1 - 0.2,
        "entry lock should stabilise rotation: yaw {:.3}->{:.3}, sideslip {:.2}->{:.2} deg",
        entry_open.0,
        entry_locked.0,
        entry_open.1,
        entry_locked.1
    );

    // Mid (coasting and steering): more mid lock resists wheel speed difference
    // and cuts rotation.
    let mid_open = diff_manoeuvre(0, 0, 0, 150.0, 5, (0.0, 0.0, 0.06), 400);
    let mid_locked = diff_manoeuvre(0, 4, 0, 150.0, 5, (0.0, 0.0, 0.06), 400);
    assert_eq!(mid_open.4, DiffPhase::Mid);
    assert_eq!(mid_locked.4, DiffPhase::Mid);
    assert!(
        mid_locked.1 < mid_open.1 - 0.5 && mid_locked.0 < mid_open.0 - 0.03,
        "mid lock should settle the car: yaw {:.3}->{:.3}, sideslip {:.2}->{:.2} deg",
        mid_open.0,
        mid_locked.0,
        mid_open.1,
        mid_locked.1
    );

    // Exit (throttle and steering): more exit lock transfers torque away from
    // the spinning inside wheel for traction.
    let exit_open = diff_manoeuvre(0, 0, 0, 70.0, 2, (0.0, 1.0, 0.06), 400);
    let exit_locked = diff_manoeuvre(0, 0, 4, 70.0, 2, (0.0, 1.0, 0.06), 400);
    assert_eq!(exit_open.4, DiffPhase::Exit);
    assert_eq!(exit_locked.4, DiffPhase::Exit);
    assert!(
        exit_locked.2 < exit_open.2 - 0.5,
        "exit lock should reduce inside-wheel spin: {:.2} -> {:.2}",
        exit_open.2,
        exit_locked.2
    );
    assert!(
        exit_locked.3 > exit_open.3 + 5.0,
        "exit lock should improve traction: {:.1} -> {:.1} km/h",
        exit_open.3,
        exit_locked.3
    );
}

/// Runs the Monza start straight for `ticks` with the selected engine map set
/// through the MFD pages.
fn run_with_engine_map(map: EngineMap) -> Session {
    let track = monza();
    let mut session = Session::new(track, config());
    session.tick(ActionState::default().with(ActionState::MFD_OPEN, true));
    session.tick(ActionState::default().with(ActionState::MFD_NEXT_PAGE, true));
    session.tick(ActionState::default().with(ActionState::MFD_NEXT_PAGE, true));
    assert_eq!(session.snapshot().mfd.page, MfdPage::Energy);
    match map {
        EngineMap::Push => {
            session.tick(ActionState::default().with(ActionState::MFD_ADJUST_UP, true));
        }
        EngineMap::Save => {
            session.tick(ActionState::default().with(ActionState::MFD_ADJUST_DOWN, true));
        }
        EngineMap::Race => {}
    }
    session.tick(ActionState::default().with(ActionState::MFD_OPEN, true));
    assert_eq!(session.snapshot().engine_map, map);
    for _ in 0..2500 {
        let snapshot = session.snapshot();
        let actions = straight_actions(&snapshot, true);
        session.tick(actions);
    }
    session
}

#[test]
fn engine_map_changes_pace_and_fuel_consumption() {
    let save = run_with_engine_map(EngineMap::Save).snapshot();
    let race = run_with_engine_map(EngineMap::Race).snapshot();
    let push = run_with_engine_map(EngineMap::Push).snapshot();

    assert!(
        save.s_m < 590.0 && push.s_m < 590.0,
        "runs must stay on the straight"
    );
    assert!(
        push.s_m > save.s_m + 1.0,
        "Push should cover more ground than Save: {:.1} m vs {:.1} m",
        push.s_m,
        save.s_m
    );
    assert!(
        push.speed_kmh > save.speed_kmh + 1.0,
        "Push should be faster than Save: {:.1} km/h vs {:.1} km/h",
        push.speed_kmh,
        save.speed_kmh
    );
    assert!(
        push.fuel_used_kg > race.fuel_used_kg + 0.05
            && race.fuel_used_kg > save.fuel_used_kg + 0.05,
        "fuel burn should order Push > Race > Save: {:.3}, {:.3}, {:.3} kg",
        push.fuel_used_kg,
        race.fuel_used_kg,
        save.fuel_used_kg
    );
}

// ---------------------------------------------------------------------------
// MFD, HUD data and default keys
// ---------------------------------------------------------------------------

#[test]
fn mfd_pages_open_and_adjust_settings_without_pausing() {
    let track = monza();
    let mut session = Session::new(track, config());
    let open = ActionState::default().with(ActionState::MFD_OPEN, true);
    session.tick(open);
    let s = session.snapshot();
    assert!(s.mfd.open);
    assert_eq!(s.mfd.page, MfdPage::Brakes);
    assert_eq!(s.mfd.row, 0);

    // The session keeps running while the MFD is open: throttle still drives.
    for _ in 0..500 {
        session.tick(ActionState::default().with(ActionState::THROTTLE, true));
    }
    let driving = session.snapshot();
    assert!(!driving.paused);
    assert_eq!(driving.tick, s.tick + 500);
    assert!(
        driving.speed_kmh > 5.0,
        "the car should keep moving with the MFD open"
    );

    // Adjustments while closed are ignored.
    session.tick(open); // close
    assert!(!session.snapshot().mfd.open);
    let before = session.snapshot().brake_bias;
    session.tick(ActionState::default().with(ActionState::MFD_ADJUST_UP, true));
    assert_eq!(
        session.snapshot().brake_bias,
        before,
        "closed MFD ignores adjust"
    );

    // Reopen on Brakes: adjust brake bias and brake migration.
    session.tick(open);
    session.tick(ActionState::default().with(ActionState::MFD_ADJUST_UP, true));
    assert!((session.snapshot().brake_bias - 0.61).abs() < 1e-9);
    session.tick(ActionState::default().with(ActionState::MFD_SELECT_DOWN, true));
    assert_eq!(session.snapshot().mfd.row, 1);
    for expected in 1..=3u8 {
        session.tick(ActionState::default().with(ActionState::MFD_ADJUST_UP, true));
        assert_eq!(session.snapshot().brake_migration, expected);
    }
    session.tick(ActionState::default().with(ActionState::MFD_ADJUST_DOWN, true));
    assert_eq!(session.snapshot().brake_migration, 2);

    // Differential page: entry, mid and exit lock levels.
    let next_page = ActionState::default().with(ActionState::MFD_NEXT_PAGE, true);
    let up = ActionState::default().with(ActionState::MFD_ADJUST_UP, true);
    let down = ActionState::default().with(ActionState::MFD_SELECT_DOWN, true);
    session.tick(next_page);
    assert_eq!(session.snapshot().mfd.page, MfdPage::Differential);
    assert_eq!(session.snapshot().mfd.row, 0);
    session.tick(up);
    assert_eq!(session.snapshot().diff_entry, 1);
    session.tick(down);
    session.tick(up);
    session.tick(up);
    assert_eq!(session.snapshot().diff_mid, 2);
    session.tick(down);
    for _ in 0..6 {
        session.tick(up);
    }
    assert_eq!(session.snapshot().diff_exit, 4, "diff level clamps at 4");

    // Energy page: engine map cycles Save / Race / Push.
    session.tick(next_page);
    assert_eq!(session.snapshot().mfd.page, MfdPage::Energy);
    assert_eq!(session.snapshot().engine_map, EngineMap::Race);
    session.tick(up);
    assert_eq!(session.snapshot().engine_map, EngineMap::Push);
    session.tick(ActionState::default().with(ActionState::MFD_ADJUST_DOWN, true));
    session.tick(ActionState::default().with(ActionState::MFD_ADJUST_DOWN, true));
    assert_eq!(session.snapshot().engine_map, EngineMap::Save);
    session.tick(up);
    assert_eq!(session.snapshot().engine_map, EngineMap::Race);

    // Info page is read-only; the Pit page picks the Compound for the next
    // stop; pages then wrap back to Brakes.
    session.tick(next_page);
    assert_eq!(session.snapshot().mfd.page, MfdPage::Info);
    session.tick(up);
    assert_eq!(session.snapshot().engine_map, EngineMap::Race);
    session.tick(next_page);
    assert_eq!(session.snapshot().mfd.page, MfdPage::Pit);
    assert_eq!(session.snapshot().mfd.row, 0);
    assert_eq!(session.snapshot().pit_compound, Compound::Soft);
    session.tick(up);
    assert_eq!(session.snapshot().pit_compound, Compound::Medium);
    session.tick(ActionState::default().with(ActionState::MFD_ADJUST_DOWN, true));
    assert_eq!(session.snapshot().pit_compound, Compound::Soft);
    session.tick(ActionState::default().with(ActionState::MFD_ADJUST_DOWN, true));
    assert_eq!(session.snapshot().pit_compound, Compound::Hard);
    session.tick(next_page);
    assert_eq!(session.snapshot().mfd.page, MfdPage::Brakes);
    assert_eq!(session.snapshot().mfd.row, 0);

    // Direct brake-bias keys still work alongside the MFD.
    session.tick(open); // close the MFD
    session.tick(ActionState::default().with(ActionState::BIAS_FORWARD, true));
    assert!((session.snapshot().brake_bias - 0.62).abs() < 1e-9);
    session.tick(ActionState::default().with(ActionState::BIAS_REARWARD, true));
    session.tick(ActionState::default().with(ActionState::BIAS_REARWARD, true));
    assert!((session.snapshot().brake_bias - 0.60).abs() < 1e-9);
}

#[test]
fn default_advanced_keys_cover_the_2026_controls_and_are_rebindable() {
    let mut bindings = Bindings::default();
    let expected = [
        (Action::Throttle, Key::Char('W')),
        (Action::Brake, Key::Char('S')),
        (Action::SteerLeft, Key::Char('A')),
        (Action::SteerRight, Key::Char('D')),
        (Action::HalfThrottle, Key::Char('F')),
        (Action::HalfBrake, Key::Char('G')),
        (Action::GearDown, Key::Char('Q')),
        (Action::GearUp, Key::Char('E')),
        (Action::Boost, Key::Space),
        (Action::OvertakeMode, Key::Char('Z')),
        (Action::ActiveAero, Key::Char('X')),
        (Action::BrakeBiasRearward, Key::Char('[')),
        (Action::BrakeBiasForward, Key::Char(']')),
        (Action::MfdOpen, Key::Char('O')),
        (Action::MfdNextPage, Key::Tab),
        (Action::MfdAdjustDown, Key::Char(',')),
        (Action::MfdAdjustUp, Key::Char('.')),
        (Action::MfdSelectUp, Key::Char(';')),
        (Action::MfdSelectDown, Key::Char('\'')),
        (Action::LookBack, Key::Char('B')),
    ];
    for (action, key) in expected {
        assert_eq!(
            bindings.get(Layout::Advanced, action),
            Some(key),
            "Advanced {action:?}"
        );
    }
    for (action, new_key) in [
        (Action::OvertakeMode, Key::Char('V')),
        (Action::ActiveAero, Key::Char('Y')),
        (Action::MfdOpen, Key::Char('M')),
        (Action::MfdNextPage, Key::Char('I')),
        (Action::MfdSelectUp, Key::Char('U')),
        (Action::MfdSelectDown, Key::Char('J')),
        (Action::MfdAdjustUp, Key::Char('K')),
        (Action::MfdAdjustDown, Key::Char('L')),
    ] {
        bindings
            .rebind(Layout::Advanced, action, new_key)
            .expect("rebinding an unused key succeeds");
        assert_eq!(bindings.get(Layout::Advanced, action), Some(new_key));
        bindings
            .rebind(Layout::Advanced, action, new_key)
            .expect("rebinding to its own key is allowed");
    }
    let conflict = bindings
        .rebind(Layout::Advanced, Action::ActiveAero, Key::Char('V'))
        .expect_err("V is now Overtake Mode");
    assert_eq!(conflict.action, Action::OvertakeMode);
    let conflict = bindings
        .rebind(Layout::Advanced, Action::Throttle, Key::Char('B'))
        .expect_err("B is Look back");
    assert_eq!(conflict.action, Action::LookBack);
}
