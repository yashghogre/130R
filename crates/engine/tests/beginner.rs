//! Seam 1: headless tests for the Beginner scheme and every assist flag through
//! the public library API. Each aid is shown to intervene in the documented
//! situation in Beginner and to stay off in Advanced; the scripted Beginner lap
//! uses only the reduced key set (WASD plus Boost) with all aids automatic.

use std::path::Path;

use engine::car::{
    AeroMode, Compound, GEAR_RATIOS, REV_LIMIT_RPM, SPEC_WHEELBASE_M, WHEEL_RL, WHEEL_RR,
    WeatherPreset,
};
use engine::input::{Action, ActionState, Bindings, Key, Layout};
use engine::session::{Session, SessionSnapshot};
use engine::sim::{DriveSim, DriveSnapshot, SimConfig};
use engine::track::{TrackGeometry, TrackPack};
use engine::{Preset, SteeringCalibration};

const SEED: u64 = 130;
/// Canonical actions the reduced Beginner key set produces: WASD plus Boost.
const REDUCED_KEY_MASK: u32 = ActionState::THROTTLE
    | ActionState::BRAKE
    | ActionState::STEER_LEFT
    | ActionState::STEER_RIGHT
    | ActionState::BOOST;

fn monza() -> TrackGeometry {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/tracks/monza.json");
    let pack = TrackPack::load(&path).expect("the shipped Monza pack loads and validates");
    TrackGeometry::new(pack)
}

fn sim_config(preset: Preset) -> SimConfig {
    SimConfig {
        preset,
        calibration: SteeringCalibration::X,
        substeps: 4,
        seed: SEED,
        weather: WeatherPreset::Dry,
        compound: Compound::Soft,
    }
}

fn session(preset: Preset) -> Session {
    Session::new(monza(), sim_config(preset))
}

fn sim(preset: Preset) -> DriveSim {
    DriveSim::new(sim_config(preset))
}

fn placed_at_speed(preset: Preset, speed_kmh: f64, gear: i8) -> DriveSim {
    let mut drive = sim(preset);
    let (x, y, yaw) = drive.track.centerline(0.0);
    drive.car.place_at_speed(x, y, yaw, speed_kmh / 3.6, gear);
    drive
}

#[test]
fn preset_assist_flags_and_beginner_layout_match_the_scheme() {
    let beginner = Preset::Beginner.assists();
    for (name, enabled) in [
        ("steering_assist", beginner.steering_assist),
        ("traction_control", beginner.traction_control),
        ("abs", beginner.abs),
        ("braking_assist", beginner.braking_assist),
        ("pedal_help", beginner.pedal_help),
        ("racing_line", beginner.racing_line),
        ("auto_gearbox", beginner.auto_gearbox),
        ("auto_active_aero", beginner.auto_active_aero),
        ("auto_overtake_energy", beginner.auto_overtake_energy),
        ("off_track_recovery", beginner.off_track_recovery),
        ("launch_assist hook", beginner.launch_assist),
        ("pit_assist hook", beginner.pit_assist),
    ] {
        assert!(enabled, "Beginner should set {name}");
    }
    let advanced = Preset::Advanced.assists();
    assert_eq!(
        advanced,
        engine::Assists::default(),
        "Advanced turns every aid off"
    );

    // The session snapshot reports the chosen scheme and its assists.
    let beginner_session = session(Preset::Beginner);
    assert_eq!(beginner_session.snapshot().preset, Preset::Beginner);
    let advanced_session = session(Preset::Advanced);
    assert_eq!(advanced_session.snapshot().preset, Preset::Advanced);

    // Beginner driving keys are WASD plus Boost hold, with pause and camera cycle.
    let bindings = Bindings::default();
    let expected = [
        (Action::Throttle, Key::Char('W')),
        (Action::Brake, Key::Char('S')),
        (Action::SteerLeft, Key::Char('A')),
        (Action::SteerRight, Key::Char('D')),
        (Action::Boost, Key::Space),
        (Action::Pause, Key::Esc),
        (Action::CameraCycle, Key::Char('C')),
        (Action::LookBack, Key::Char('B')),
    ];
    assert_eq!(bindings.beginner.len(), expected.len());
    for (action, key) in expected {
        assert_eq!(
            bindings.get(Layout::Beginner, action),
            Some(key),
            "Beginner {action:?}"
        );
    }
    for action in [
        Action::HalfThrottle,
        Action::HalfBrake,
        Action::GearUp,
        Action::GearDown,
        Action::OvertakeMode,
        Action::ActiveAero,
        Action::ResetToTrack,
        Action::MfdOpen,
    ] {
        assert_eq!(
            bindings.get(Layout::Beginner, action),
            None,
            "Beginner should not bind {action:?}"
        );
    }
}

#[test]
fn beginner_steering_assist_is_grip_limited_and_ramps_slower_than_advanced() {
    let left = ActionState::default().with(ActionState::STEER_LEFT, true);
    let mut ramp_ticks = [0u32; 2];
    for (slot, preset) in [Preset::Beginner, Preset::Advanced].into_iter().enumerate() {
        let mut drive = sim(preset);
        loop {
            drive.tick(left);
            ramp_ticks[slot] += 1;
            assert!(
                ramp_ticks[slot] < 500,
                "{preset:?} steer never reached full input"
            );
            if drive.snapshot().steer_input.abs() >= 1.0 - 1e-9 {
                break;
            }
        }
    }
    // Beginner uses the 0.30 s ramp; Advanced uses 0.22 s with its faster
    // low-speed factor. Both are speed scaled at rest.
    assert!(
        ramp_ticks[0] > ramp_ticks[1],
        "Beginner should ramp slower than Advanced: {} vs {} ticks",
        ramp_ticks[0],
        ramp_ticks[1]
    );
    assert!(
        (110..=120).contains(&ramp_ticks[0]),
        "Beginner ramp took {} ticks",
        ramp_ticks[0]
    );
    assert!(
        (82..=88).contains(&ramp_ticks[1]),
        "Advanced ramp took {} ticks",
        ramp_ticks[1]
    );

    // At 200 km/h with a held steer key, Beginner holds a smaller front angle
    // below the grip limit; Advanced's larger lock over-drives the fronts.
    let mut angles = [0.0f64; 2];
    let mut slips = [0.0f64; 2];
    for (slot, preset) in [Preset::Beginner, Preset::Advanced].into_iter().enumerate() {
        let mut drive = placed_at_speed(preset, 200.0, 7);
        for tick in 0..350 {
            drive.tick(left);
            if tick >= 300 {
                let snapshot = drive.snapshot();
                angles[slot] = snapshot.steer_angle;
                slips[slot] = slips[slot].max(snapshot.max_slip_angle_deg);
            }
        }
    }
    assert!(
        angles[0] < angles[1] * 0.8 && angles[0] > angles[1] * 0.65,
        "Beginner grip-limited angle should be about 0.73 of Advanced: {:.4} vs {:.4} rad",
        angles[0],
        angles[1]
    );
    assert!(
        slips[0] < slips[1],
        "Advanced should scrub the fronts more: Beginner {:.2} deg vs Advanced {:.2} deg",
        slips[0],
        slips[1]
    );
}

#[test]
fn beginner_traction_control_and_abs_prevent_wheelspin_and_lockups_that_advanced_allows() {
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);

    // Full throttle from rest: Advanced spins the rears; Beginner TC keeps slip low.
    let mut launch = Vec::new();
    for preset in [Preset::Beginner, Preset::Advanced] {
        let mut drive = sim(preset);
        let mut wheelspin_ticks = 0u32;
        let mut max_rear_slip = 0.0f64;
        for _ in 0..760 {
            drive.tick(throttle);
            let snapshot = drive.snapshot();
            if snapshot.wheelspin {
                wheelspin_ticks += 1;
            }
            max_rear_slip = max_rear_slip.max(
                drive.car.state.slip_ratio[WHEEL_RL].max(drive.car.state.slip_ratio[WHEEL_RR]),
            );
        }
        launch.push((drive.snapshot(), wheelspin_ticks, max_rear_slip));
    }
    let (beginner, beginner_spin_ticks, beginner_slip) = &launch[0];
    let (advanced, advanced_spin_ticks, advanced_slip) = &launch[1];
    assert_eq!(
        *beginner_spin_ticks, 0,
        "Beginner TC should prevent wheelspin"
    );
    assert!(
        *beginner_slip < 0.2,
        "Beginner rear slip should stay low, peaked at {beginner_slip:.3}"
    );
    assert!(
        *advanced_spin_ticks > 300,
        "Advanced full throttle should spin the rears, saw {advanced_spin_ticks} wheelspin ticks"
    );
    assert!(
        *advanced_slip > 1.0,
        "Advanced rear slip should run away, peaked at {advanced_slip:.3}"
    );
    assert!(
        beginner.speed_kmh > advanced.speed_kmh,
        "TC puts the power down sooner: {:.1} vs {:.1} km/h",
        beginner.speed_kmh,
        advanced.speed_kmh
    );

    // Full brake from 200 km/h in 6th: Advanced locks both axles, Beginner ABS never does.
    let brake = ActionState::default().with(ActionState::BRAKE, true);
    let mut stops = Vec::new();
    for preset in [Preset::Beginner, Preset::Advanced] {
        let mut drive = placed_at_speed(preset, 200.0, 6);
        let mut front_locks = 0u32;
        let mut rear_locks = 0u32;
        let mut ticks = 0u32;
        while ticks < 3000 {
            drive.tick(brake);
            ticks += 1;
            let snapshot = drive.snapshot();
            if snapshot.front_lock {
                front_locks += 1;
            }
            if snapshot.rear_lock {
                rear_locks += 1;
            }
            if snapshot.speed_kmh < 1.0 {
                break;
            }
        }
        stops.push((front_locks, rear_locks, ticks));
    }
    let (beg_front, beg_rear, beg_stop) = stops[0];
    let (adv_front, adv_rear, adv_stop) = stops[1];
    assert_eq!(
        (beg_front, beg_rear),
        (0, 0),
        "Beginner ABS should never lock a wheel"
    );
    assert!(
        adv_front > 1000 && adv_rear > 1000,
        "Advanced full brake should lock both axles: front {adv_front}, rear {adv_rear} ticks"
    );
    assert!(
        beg_stop < adv_stop,
        "ABS should stop sooner than locked wheels: {beg_stop} vs {adv_stop} ticks"
    );
}

#[test]
fn beginner_pedal_ramps_are_slower_and_pedal_help_cuts_pedals_while_advanced_help_stays_off() {
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);
    let brake = ActionState::default().with(ActionState::BRAKE, true);

    // Pedal ramps after 30 ticks (60 ms).
    let mut throttle_at_30 = [0.0f64; 2];
    let mut brake_at_30 = [0.0f64; 2];
    for (slot, preset) in [Preset::Beginner, Preset::Advanced].into_iter().enumerate() {
        let mut drive = sim(preset);
        for _ in 0..30 {
            drive.tick(throttle);
        }
        throttle_at_30[slot] = drive.snapshot().throttle;
        let mut drive = sim(preset);
        for _ in 0..30 {
            drive.tick(brake);
        }
        brake_at_30[slot] = drive.snapshot().brake;
    }
    // Beginner throttle rise 0.25 s, brake 0.18 s; Advanced 0.12 s and 0.08 s.
    assert!(
        (throttle_at_30[0] - 0.24).abs() < 0.01 && (throttle_at_30[1] - 0.50).abs() < 0.01,
        "throttle after 60 ms: Beginner {:.2}, Advanced {:.2}",
        throttle_at_30[0],
        throttle_at_30[1]
    );
    assert!(
        (brake_at_30[0] - 0.33).abs() < 0.015 && (brake_at_30[1] - 0.75).abs() < 0.01,
        "brake after 60 ms: Beginner {:.2}, Advanced {:.2}",
        brake_at_30[0],
        brake_at_30[1]
    );
    assert!(throttle_at_30[0] < throttle_at_30[1]);
    assert!(brake_at_30[0] < brake_at_30[1]);

    // Pedal help: full throttle launch in Beginner trims throttle when the rears
    // slip; Advanced's help stays at 1.0.
    let mut launch_help = [1.0f64; 2];
    for (slot, preset) in [Preset::Beginner, Preset::Advanced].into_iter().enumerate() {
        let mut drive = sim(preset);
        for _ in 0..760 {
            drive.tick(throttle);
            let snapshot = drive.snapshot();
            launch_help[slot] = launch_help[slot].min(snapshot.help_throttle);
            assert_eq!(
                snapshot.help_brake, 1.0,
                "no brake is pressed during launch"
            );
        }
    }
    assert!(
        launch_help[0] < 0.8,
        "Beginner pedal help should trim throttle on launch slip, minimum was {:.2}",
        launch_help[0]
    );
    assert_eq!(launch_help[1], 1.0, "Advanced pedal help stays off");

    // Full brake from 200 km/h: Beginner's brake help cuts the brake; Advanced
    // stays at 1.0.
    let mut brake_help = [1.0f64; 2];
    for (slot, preset) in [Preset::Beginner, Preset::Advanced].into_iter().enumerate() {
        let mut drive = placed_at_speed(preset, 200.0, 6);
        for _ in 0..500 {
            drive.tick(brake);
            let snapshot = drive.snapshot();
            brake_help[slot] = brake_help[slot].min(snapshot.help_brake);
            assert_eq!(
                snapshot.help_throttle, 1.0,
                "no throttle is pressed while braking"
            );
        }
    }
    assert!(
        brake_help[0] < 0.5,
        "Beginner pedal help should cut the brake on lock-up slip, minimum was {:.2}",
        brake_help[0]
    );
    assert_eq!(brake_help[1], 1.0, "Advanced brake help stays off");
}

#[test]
fn beginner_automatic_gearbox_shifts_up_and_down_and_ignores_manual_shifts() {
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);

    // Throttle from rest: the automatic box climbs one gear at a time, and
    // manual shift bits make no difference in Beginner.
    let mut automatic = sim(Preset::Beginner);
    let mut with_manual_bits = sim(Preset::Beginner);
    let mut gears_seen = Vec::new();
    for tick in 0..3000 {
        automatic.tick(throttle);
        let manual = match tick {
            50 => throttle.with(ActionState::SHIFT_UP, true),
            100 => throttle.with(ActionState::SHIFT_DOWN, true),
            150 => throttle.with(ActionState::SHIFT_UP, true),
            _ => throttle,
        };
        with_manual_bits.tick(manual);
        let gear = automatic.snapshot().gear;
        assert_eq!(
            with_manual_bits.snapshot().gear,
            gear,
            "manual shift bits must be ignored in Beginner at tick {tick}"
        );
        if gears_seen.last() != Some(&gear) {
            gears_seen.push(gear);
        }
        assert!(
            automatic.snapshot().rpm <= engine::car::REV_LIMIT_RPM + 1.0,
            "automatic shifts must keep the engine below the rev limit"
        );
    }
    assert!(
        automatic.snapshot().gear >= 6,
        "automatic gearbox should climb through the gears, ended in {}",
        automatic.snapshot().gear
    );
    assert!(
        gears_seen.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "upshifts should step one gear at a time: {gears_seen:?}"
    );

    // Lifting and braking: the automatic box downshifts one gear at a time.
    let mut braking = sim(Preset::Beginner);
    for _ in 0..2500 {
        braking.tick(throttle);
    }
    let peak_gear = braking.snapshot().gear;
    assert!(
        peak_gear >= 6,
        "car should be in a high gear before braking"
    );
    let brake = ActionState::default().with(ActionState::BRAKE, true);
    let mut downshifts = 0u32;
    let mut previous_gear = peak_gear;
    for _ in 0..900 {
        braking.tick(brake);
        let snapshot = braking.snapshot();
        assert!(
            snapshot.rpm <= engine::car::REV_LIMIT_RPM + 1.0,
            "automatic downshifts must not over-rev, rpm {:.0}",
            snapshot.rpm
        );
        if snapshot.gear != previous_gear {
            assert_eq!(
                snapshot.gear,
                previous_gear - 1,
                "downshifts should step one gear at a time"
            );
            downshifts += 1;
            previous_gear = snapshot.gear;
        }
    }
    assert!(
        downshifts >= 2,
        "braking from gear {peak_gear} should downshift the automatic box, saw {downshifts} downshifts"
    );

    // Manual shifts at rest are ignored too: Beginner stays in first.
    let mut rest = sim(Preset::Beginner);
    rest.tick(ActionState::default().with(ActionState::SHIFT_UP, true));
    assert_eq!(rest.snapshot().gear, 1);
    rest.tick(ActionState::default().with(ActionState::SHIFT_DOWN, true));
    assert_eq!(rest.snapshot().gear, 1);

    // Advanced: no automatic shifts; the manual paddle actions work.
    let mut advanced = sim(Preset::Advanced);
    for _ in 0..1500 {
        advanced.tick(throttle);
    }
    assert_eq!(
        advanced.snapshot().gear,
        1,
        "Advanced stays in first without manual shifts"
    );
    advanced.tick(ActionState::default().with(ActionState::SHIFT_UP, true));
    assert_eq!(
        advanced.snapshot().gear,
        2,
        "Advanced manual shift-up selects second"
    );

    // Reverse is reachable in Beginner by holding brake at rest, and holding
    // throttle walks the automatic box back up to first so it is never a trap.
    let mut reversing = sim(Preset::Beginner);
    let brake = ActionState::default().with(ActionState::BRAKE, true);
    for _ in 0..400 {
        reversing.tick(brake);
    }
    assert_eq!(
        reversing.snapshot().gear,
        -1,
        "holding brake at rest selects reverse"
    );
    let mut left_reverse = false;
    for _ in 0..400 {
        reversing.tick(throttle);
        if reversing.snapshot().gear >= 1 {
            left_reverse = true;
            break;
        }
    }
    assert!(
        left_reverse,
        "throttle should leave reverse for first gear in the automatic box"
    );
}

#[test]
fn beginner_active_aero_switches_automatically_while_advanced_needs_the_toggle() {
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);

    // Beginner: full throttle in the start Straight Mode zone opens the wings
    // with no toggle; lifting and braking close them.
    let mut beginner = session(Preset::Beginner);
    let mut opened = false;
    while beginner.snapshot().tick < 4000 {
        beginner.tick(throttle);
        let snapshot = beginner.snapshot();
        if snapshot.s_m > 100.0 && snapshot.speed_kmh > 100.0 {
            assert_eq!(
                snapshot.aero_mode,
                AeroMode::Straight,
                "Beginner opens Straight Mode automatically on full throttle in a zone"
            );
            opened = true;
            break;
        }
    }
    assert!(
        opened,
        "Beginner never reached the test station in the start zone"
    );
    beginner.tick(ActionState::default());
    assert_eq!(
        beginner.snapshot().aero_mode,
        AeroMode::Corner,
        "lifting closes the Beginner wings"
    );
    beginner.tick(throttle);
    assert_eq!(
        beginner.snapshot().aero_mode,
        AeroMode::Straight,
        "full throttle re-opens the Beginner wings inside the zone"
    );
    beginner.tick(throttle.with(ActionState::BRAKE, true));
    assert_eq!(
        beginner.snapshot().aero_mode,
        AeroMode::Corner,
        "braking closes the Beginner wings"
    );

    // Advanced: the same full throttle never opens the wings without a toggle;
    // the toggle opens them inside the zone.
    let mut advanced = session(Preset::Advanced);
    let mut toggled = false;
    while advanced.snapshot().tick < 4000 {
        let snapshot = advanced.snapshot();
        let mut actions = throttle;
        if snapshot.s_m > 100.0 && snapshot.speed_kmh > 100.0 && !toggled {
            assert_eq!(
                snapshot.aero_mode,
                AeroMode::Corner,
                "Advanced never opens Active Aero without its toggle"
            );
            actions = throttle.with(ActionState::AERO_TOGGLE, true);
            toggled = true;
        }
        advanced.tick(actions);
        if toggled {
            assert_eq!(
                advanced.snapshot().aero_mode,
                AeroMode::Straight,
                "Advanced opens Straight Mode with the toggle inside the zone"
            );
            break;
        }
    }
    assert!(
        toggled,
        "the Advanced session never reached the toggle station"
    );
}

#[test]
fn off_track_recovery_returns_beginner_to_the_track_and_never_runs_in_advanced() {
    // Place the car on the tarmac run-off beside the Monza main straight,
    // 1.2 m beyond the track-limit boundary (inside the 12 m barrier), so the
    // whole car counts as off track without touching a wall.
    let place_off_track = |preset: Preset| -> Session {
        let track = monza();
        let mut session = Session::new(track.clone(), sim_config(preset));
        let station = 300.0;
        let frame = track.frame(station);
        let yaw = frame.tangent_z.atan2(frame.tangent_x);
        let lateral = 8.7;
        let x = frame.x + frame.left_x * lateral;
        let z = frame.z + frame.left_z * lateral;
        session.place_car(x, z, yaw, 20.0, 3);
        session
    };
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);

    let mut beginner = place_off_track(Preset::Beginner);
    let mut first_off_tick = None;
    let mut recovered = None;
    for _ in 0..2500 {
        beginner.tick(throttle);
        let snapshot = beginner.snapshot();
        if snapshot.off_track && first_off_tick.is_none() {
            first_off_tick = Some(snapshot.tick);
        }
        if snapshot.resets == 1 {
            recovered = Some(snapshot);
            break;
        }
    }
    let off_tick = first_off_tick.expect("the Beginner car should start off the track");
    let recovered =
        recovered.expect("Beginner off-track recovery should return the car to the track");
    let delay_ms = (recovered.tick - off_tick) * engine::TICK_MS;
    assert!(
        (900..=1100).contains(&delay_ms),
        "recovery should wait about one second off track, took {delay_ms} ms"
    );
    assert_eq!(recovered.resets, 1);
    assert!(!recovered.off_track);
    assert!(
        recovered.d_m.abs() < 0.05,
        "the recovered car sits on the centreline, d = {:.3} m",
        recovered.d_m
    );
    let expected_kmh = engine::sim::OFF_TRACK_RECOVERY_SPEED_MS * 3.6;
    assert!(
        (recovered.speed_kmh - expected_kmh).abs() < 0.5,
        "the recovered car rejoins rolling at the capped recovery speed {expected_kmh:.1} km/h, got {:.1} km/h",
        recovered.speed_kmh
    );
    assert!(
        recovered.speed_kmh > 35.0,
        "rolling recovery must not stop dead: {:.1} km/h",
        recovered.speed_kmh
    );
    // The car keeps rolling forward along the centreline on the next tick.
    let before_s = recovered.s_m;
    beginner.tick(ActionState::default());
    let rolled = beginner.snapshot();
    assert!(!rolled.off_track);
    assert!(
        rolled.s_m > before_s && rolled.speed_kmh > 35.0,
        "the recovered car should roll forward: s {before_s:.1} -> {:.1} m, {:.1} km/h",
        rolled.s_m,
        rolled.speed_kmh
    );
    // No 5 s lap penalty: the clock is just the ticks elapsed since the start.
    assert_eq!(recovered.current_lap_ms, recovered.tick * engine::TICK_MS);
    // The next tick stays on track instead of running off again.
    beginner.tick(ActionState::default());
    assert!(!beginner.snapshot().off_track);

    // Advanced never recovers automatically with the same inputs.
    let mut advanced = place_off_track(Preset::Advanced);
    let mut advanced_went_off = false;
    for _ in 0..2500 {
        advanced.tick(throttle);
        let snapshot = advanced.snapshot();
        if snapshot.off_track {
            advanced_went_off = true;
        }
        assert_eq!(
            snapshot.resets, 0,
            "Advanced must never reset to track automatically"
        );
    }
    assert!(
        advanced_went_off,
        "the Advanced car should also start off the track"
    );
    assert!(
        advanced.snapshot().off_track,
        "the Advanced car stays off track until the driver recovers it"
    );
}

#[test]
fn beginner_boost_hold_still_adds_power_and_drains_the_battery() {
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);
    let boost = throttle.with(ActionState::BOOST, true);
    let mut plain = session(Preset::Beginner);
    let mut boosted = session(Preset::Beginner);
    for _ in 0..200 {
        plain.tick(throttle);
        boosted.tick(throttle);
    }
    for _ in 0..100 {
        plain.tick(throttle);
        boosted.tick(boost);
    }
    let a = plain.snapshot();
    let b = boosted.snapshot();
    assert!(!a.boost_active);
    assert!(
        b.boost_active,
        "holding Boost with throttle activates it in Beginner too"
    );
    assert_eq!(a.assist_brake, 0.0);
    assert_eq!(b.assist_brake, 0.0);
    assert!(
        b.power_w - a.power_w > 120_000.0,
        "Boost should add about 150 kW: {:.0} -> {:.0} W",
        a.power_w,
        b.power_w
    );
    assert!(
        a.battery_j - b.battery_j > 10_000.0,
        "Boost should drain the battery: plain {:.0} J vs boost {:.0} J",
        a.battery_j,
        b.battery_j
    );
}

// ---------------------------------------------------------------------------
// Scripted Monza driver
// ---------------------------------------------------------------------------

/// Scale on the track pack speed profile so the scripted Advanced driver stays
/// inside the car's real grip and braking (the pack profile assumes a higher limit).
const DRIVER_SPEED_SCALE: f64 = 0.76;
/// Comfortable braking deceleration used for the Advanced driver's backward
/// pass, m/s^2.
const DRIVER_BRAKE_DECEL_MS2: f64 = 12.0;
/// Steering path between the centreline (0) and the pack racing line (1) for
/// the reduced-key Beginner driver.
const BEGINNER_LINE_USAGE: f64 = 0.75;
/// Steering path towards the pack racing line for the Advanced driver.
const ADVANCED_LINE_USAGE: f64 = 0.55;
/// Pure-pursuit lookahead: 0.45 s of travel, clamped to 7-24 m.
const DRIVER_LOOKAHEAD_S: f64 = 0.45;
const DRIVER_LOOKAHEAD_MIN_M: f64 = 7.0;
const DRIVER_LOOKAHEAD_MAX_M: f64 = 24.0;
const DRIVER_STEER_DEADBAND: f64 = 0.03;
const DRIVER_BELOW_MARGIN_MS: f64 = 0.4;
const DRIVER_ABOVE_MARGIN_MS: f64 = 0.5;
const DRIVER_FULL_BRAKE_BAND_MS: f64 = 2.0;
/// Advanced uses the half-pedal key below this speed (130 km/h).
const DRIVER_HALF_THROTTLE_BELOW_MS: f64 = 36.1;
const DRIVER_SHIFT_UP_RPM: f64 = 12_500.0;
const DRIVER_SHIFT_DOWN_RPM: f64 = 7_000.0;

/// Scripted keyboard driver for a clean Monza lap. in Beginner it presses only
/// throttle and steering keys (the reduced key set) and leaves braking to the
/// braking assist; in Advanced it scripts every control by hand.
struct MonzaDriver {
    target_ms: Vec<f64>,
    offsets: Vec<f64>,
    frame_s: Vec<f64>,
    length_m: f64,
}

impl MonzaDriver {
    fn new(track: &TrackGeometry, preset: Preset) -> Self {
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
        let line_usage = if preset == Preset::Beginner {
            BEGINNER_LINE_USAGE
        } else {
            ADVANCED_LINE_USAGE
        };
        Self {
            target_ms,
            offsets: pack
                .racing_line
                .offset_m
                .iter()
                .map(|offset| offset * line_usage)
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

        if snapshot.preset == Preset::Beginner {
            // New player: hold throttle and steer; braking assist, the automatic
            // gearbox, Active Aero, Overtake Mode and energy are all automatic.
            return actions.with(ActionState::THROTTLE, true);
        }

        // Advanced scripted driver: throttle, half-pedal, brake, manual shifts
        // and manual Active Aero toggles all come from canonical actions.
        let target = self.target_speed(snapshot.s_m);
        if speed < target - DRIVER_BELOW_MARGIN_MS {
            if snapshot.wheelspin {
                // Let the rear tyres bite again.
            } else if speed < DRIVER_HALF_THROTTLE_BELOW_MS {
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
        if track.in_straight_zone(snapshot.s_m)
            && snapshot.aero_mode == AeroMode::Corner
            && actions.throttle()
        {
            actions = actions.with(ActionState::AERO_TOGGLE, true);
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
}

/// What one scripted lap observed in the snapshots.
struct LapStats {
    action_bits: u32,
    assist_brake_ticks: u32,
    hard_brake_ticks: u32,
    min_help_throttle: f64,
    min_help_brake: f64,
    straight_ticks: u32,
    max_gear: i8,
    peak_deploy_w: f64,
    peak_harvest_w: f64,
    min_battery_j: f64,
}

/// Drives from rest until lap 2 begins (lap 1 completed) or `max_ticks` pass.
fn run_first_lap(track: &TrackGeometry, preset: Preset, gap_s: Option<f64>) -> (Session, LapStats) {
    let driver = MonzaDriver::new(track, preset);
    let mut session = Session::new(track.clone(), sim_config(preset));
    session.set_car_ahead_gap_s(gap_s);
    let mut stats = LapStats {
        action_bits: 0,
        assist_brake_ticks: 0,
        hard_brake_ticks: 0,
        min_help_throttle: 1.0,
        min_help_brake: 1.0,
        straight_ticks: 0,
        max_gear: 1,
        peak_deploy_w: 0.0,
        peak_harvest_w: 0.0,
        min_battery_j: f64::INFINITY,
    };
    let max_ticks = 140_000;
    while session.snapshot().tick < max_ticks && session.snapshot().lap < 2 {
        let snapshot = session.snapshot();
        let actions = driver.actions(&snapshot, track);
        stats.action_bits |= actions.bits();
        session.tick(actions);
        let after = session.snapshot();
        if after.assist_brake > 0.0 {
            stats.assist_brake_ticks += 1;
        }
        if after.assist_brake > 0.5 && after.speed_kmh > 120.0 {
            stats.hard_brake_ticks += 1;
        }
        stats.min_help_throttle = stats.min_help_throttle.min(after.help_throttle);
        stats.min_help_brake = stats.min_help_brake.min(after.help_brake);
        if after.aero_mode == AeroMode::Straight {
            stats.straight_ticks += 1;
        }
        stats.max_gear = stats.max_gear.max(after.gear);
        stats.peak_deploy_w = stats.peak_deploy_w.max(after.deploy_power_w);
        stats.peak_harvest_w = stats.peak_harvest_w.max(after.harvest_power_w);
        stats.min_battery_j = stats.min_battery_j.min(after.battery_j);
    }
    (session, stats)
}

#[test]
fn beginner_reduced_keys_complete_a_clean_monza_lap_with_every_aid_automatic() {
    let track = monza();
    let (mut session, stats) = run_first_lap(&track, Preset::Beginner, Some(0.9));
    let end = session.snapshot();
    assert_eq!(end.preset, Preset::Beginner);
    assert_eq!(
        end.lap, 2,
        "the scripted Beginner driver should complete lap 1"
    );
    let lap_ms = end.last_lap_ms.expect("lap time recorded");
    assert!(
        (90_000..=130_000).contains(&lap_ms),
        "scripted Beginner lap took {lap_ms} ms"
    );
    let replay = session.replay_result();
    assert_eq!(
        replay.off_track_ticks, 0,
        "the Beginner lap should stay on track"
    );
    assert_eq!(
        replay.resets, 0,
        "a clean lap should never need off-track recovery"
    );

    // The driver used only the reduced key set: WASD plus Boost.
    assert!(
        stats.action_bits & !REDUCED_KEY_MASK == 0,
        "Beginner lap used actions outside WASD plus Boost: 0x{:x}",
        stats.action_bits & !REDUCED_KEY_MASK
    );

    // Every automatic aid intervened during the lap without a manual key.
    assert!(
        stats.assist_brake_ticks > 1000 && stats.hard_brake_ticks > 20,
        "braking assist should brake for corners by itself: {} ticks, {} above half brake from speed",
        stats.assist_brake_ticks,
        stats.hard_brake_ticks
    );
    assert!(
        stats.min_help_throttle < 1.0,
        "pedal help should trim throttle on slip under full throttle, minimum was {:.2}",
        stats.min_help_throttle
    );
    assert!(
        stats.min_help_brake < 0.5,
        "pedal help should trim brake on lock-up slip, minimum was {:.2}",
        stats.min_help_brake
    );
    assert!(
        stats.straight_ticks > 1000,
        "automatic Active Aero should open Straight Mode in the zones, {} ticks",
        stats.straight_ticks
    );
    assert!(
        stats.max_gear >= 6,
        "automatic gearbox should climb the gears, reached {}",
        stats.max_gear
    );
    assert!(
        stats.peak_deploy_w > 200_000.0 && stats.peak_harvest_w > 50_000.0,
        "automatic energy should deploy and harvest: deploy {:.0} W, harvest {:.0} W",
        stats.peak_deploy_w,
        stats.peak_harvest_w
    );
    assert!(
        stats.min_battery_j < 3_900_000.0,
        "the battery should be used automatically during the lap"
    );

    // Lap 2: Overtake Mode unlocked at the lap-1 detection point is switched on
    // automatically with the extra 0.5 MJ, and the manual toggle is ignored.
    assert!(end.leader_crossed_detection);
    assert!(
        end.overtake_available,
        "a 0.9 s gap at the detection point unlocks Overtake Mode for lap 2"
    );
    assert!(
        end.overtake_active,
        "Beginner switches Overtake Mode on automatically"
    );
    assert!(!end.overtake_pending);
    assert_eq!(end.battery_capacity_j, 4_500_000.0);
    session.tick(ActionState::default().with(ActionState::OVERTAKE_TOGGLE, true));
    assert!(
        session.snapshot().overtake_active,
        "Beginner ignores the manual Overtake toggle and stays automatic"
    );
}

#[test]
fn advanced_keeps_every_assist_off_and_requires_the_overtake_toggle() {
    let track = monza();
    let (mut session, stats) = run_first_lap(&track, Preset::Advanced, Some(0.9));
    let end = session.snapshot();
    assert_eq!(end.preset, Preset::Advanced);
    assert_eq!(
        end.lap, 2,
        "the scripted Advanced driver should complete lap 1"
    );
    let replay = session.replay_result();
    assert_eq!(replay.off_track_ticks, 0);
    assert_eq!(replay.resets, 0);

    assert_eq!(
        stats.assist_brake_ticks, 0,
        "Advanced never brakes automatically"
    );
    assert_eq!(
        stats.min_help_throttle, 1.0,
        "Advanced pedal help stays off"
    );
    assert_eq!(stats.min_help_brake, 1.0, "Advanced pedal help stays off");
    // Active Aero and the gearbox were driven by hand in Advanced.
    assert!(
        stats.action_bits & ActionState::AERO_TOGGLE != 0,
        "Advanced used manual Active Aero toggles"
    );
    assert!(
        stats.action_bits & ActionState::SHIFT_UP != 0
            && stats.action_bits & ActionState::SHIFT_DOWN != 0,
        "Advanced used manual shifts"
    );
    assert!(
        stats.straight_ticks > 1000,
        "manual Active Aero opened Straight Mode in the zones, {} ticks",
        stats.straight_ticks
    );

    // Overtake Mode is unlocked on lap 2 but stays off until the driver toggles it.
    assert!(end.overtake_available);
    assert!(
        !end.overtake_active,
        "Advanced never switches Overtake Mode on automatically"
    );
    assert_eq!(end.battery_capacity_j, 4_500_000.0);
    session.tick(ActionState::default().with(ActionState::OVERTAKE_TOGGLE, true));
    assert!(
        session.snapshot().overtake_active,
        "the Advanced Overtake toggle activates the unlocked mode"
    );
}

/// Forward displacement from `start`, metres; negative means the car moved backward.
fn forward_displacement(snapshot: &DriveSnapshot, start: &DriveSnapshot) -> f64 {
    (snapshot.x - start.x) * start.yaw.cos() + (snapshot.y - start.y) * start.yaw.sin()
}

/// Holds brake from rest until reverse engages; returns the tick count.
fn tick_until_reverse(drive: &mut DriveSim, brake: ActionState) -> u64 {
    for tick in 1..=500u64 {
        drive.tick(brake);
        if drive.snapshot().gear == -1 {
            return tick;
        }
    }
    panic!("holding brake at rest never selected reverse within 500 ticks");
}

#[test]
fn beginner_holding_s_at_rest_selects_reverse_and_drives_backward() {
    let brake = ActionState::default().with(ActionState::BRAKE, true);
    let mut drive = sim(Preset::Beginner);
    let start = drive.snapshot();

    // S brakes to a standstill; the existing 0.35 s reverse-hold rule then
    // selects gear -1 while the car stays at rest.
    let mut reverse_tick = 0u64;
    for tick in 1..=500u64 {
        drive.tick(brake);
        let snapshot = drive.snapshot();
        if snapshot.gear == -1 {
            reverse_tick = tick;
            break;
        }
        assert_eq!(
            snapshot.gear, 1,
            "Beginner stays in first while braking at rest"
        );
        assert_eq!(
            snapshot.throttle, 0.0,
            "brake alone never raises throttle before reverse"
        );
        assert!(
            snapshot.speed_kmh.abs() < 1e-9,
            "braking at rest must not move the car"
        );
    }
    assert!(
        (210..=230).contains(&reverse_tick),
        "measured: 0.35 s hold plus the brake ramp selects reverse at tick 219, got {reverse_tick}"
    );
    assert_eq!(
        drive.snapshot().speed_kmh,
        0.0,
        "the car is at rest when reverse engages"
    );
    assert_eq!(
        forward_displacement(&drive.snapshot(), &start).abs(),
        0.0,
        "the car must not roll before reverse engages"
    );

    // While S stays held, the pedal mapping drives reverse: throttle rises on
    // the 0.25 s Beginner ramp and brake falls on the 0.12 s fall ramp, and
    // the automatic gearbox stays in gear -1.
    let mut peak_forward = 0.0f64;
    for tick in 1..=500u64 {
        drive.tick(brake);
        let snapshot = drive.snapshot();
        assert_eq!(snapshot.gear, -1, "S never leaves reverse at +{tick} ticks");
        peak_forward = peak_forward.max(forward_displacement(&snapshot, &start));
        if tick == 30 {
            assert!(
                (snapshot.throttle - 0.24).abs() < 1e-9,
                "throttle at +30 ticks: {}",
                snapshot.throttle
            );
            assert!(
                (snapshot.brake - 0.5).abs() < 1e-9,
                "brake at +30 ticks: {}",
                snapshot.brake
            );
        }
        if tick == 125 {
            assert!((snapshot.throttle - 1.0).abs() < 1e-9);
            assert!(snapshot.brake.abs() < 1e-9);
        }
    }
    let end = drive.snapshot();
    assert_eq!(end.gear, -1, "holding S keeps reverse gear");
    assert!(
        (end.throttle - 1.0).abs() < 1e-9,
        "held S fills the throttle pedal in reverse"
    );
    assert!(
        end.brake.abs() < 1e-9,
        "held S leaves the brake pedal empty in reverse"
    );
    assert!(
        peak_forward <= 1e-9,
        "reverse drive must never move the car forward, peak {peak_forward} m"
    );
    let backward = -forward_displacement(&end, &start);
    assert!(
        end.speed_kmh > 15.0,
        "holding S for 1 s after reverse accelerates backward, speed {:.2} km/h",
        end.speed_kmh
    );
    assert!(
        backward > 1.5,
        "holding S for 1 s after reverse covers measured 2.116 m backward, got {backward:.3} m"
    );
}

#[test]
fn beginner_releasing_s_ends_reverse_drive_and_car_coasts() {
    let brake = ActionState::default().with(ActionState::BRAKE, true);
    let mut drive = sim(Preset::Beginner);
    let _ = tick_until_reverse(&mut drive, brake);
    for _ in 0..500 {
        drive.tick(brake);
    }
    let release = drive.snapshot();
    assert_eq!(release.gear, -1);
    assert!(
        release.speed_kmh > 15.0,
        "the car is reversing before S is released"
    );

    // Releasing S ramps the throttle down over 0.15 s; the car then coasts in
    // reverse, slows toward rest and never creeps forward.
    let mut peak_forward = 0.0f64;
    for tick in 1..=3000u64 {
        drive.tick(ActionState::default());
        let snapshot = drive.snapshot();
        peak_forward = peak_forward.max(forward_displacement(&snapshot, &release));
        assert_eq!(
            snapshot.gear, -1,
            "coasting keeps reverse gear at tick {tick}"
        );
        assert!(
            snapshot.brake.abs() < 1e-9,
            "brake stays released at tick {tick}"
        );
        if tick == 75 {
            assert!(
                snapshot.throttle.abs() < 1e-9,
                "throttle falls to zero in 0.15 s"
            );
        }
        if tick == 500 {
            assert!(snapshot.throttle.abs() < 1e-9);
            assert!(
                snapshot.speed_kmh < release.speed_kmh,
                "coasting slows the car: {:.2} km/h at release, {:.2} km/h after 1 s",
                release.speed_kmh,
                snapshot.speed_kmh
            );
        }
        if tick == 2500 {
            assert!(
                snapshot.speed_kmh < 1.0,
                "coasts near rest by 5 s, speed {:.3} km/h",
                snapshot.speed_kmh
            );
        }
    }
    let end = drive.snapshot();
    assert!(
        peak_forward <= 1e-9,
        "coasting in reverse must never creep forward, peak {peak_forward} m"
    );
    assert!(
        end.speed_kmh < 1e-6,
        "the car comes to rest in reverse, speed {:.4} km/h",
        end.speed_kmh
    );
    assert!(
        forward_displacement(&end, &release) < -10.0,
        "measured 13.63 m of backward coasting before rest, got {:.2} m",
        -forward_displacement(&end, &release)
    );
}

#[test]
fn beginner_w_leaves_reverse_and_beats_s_when_both_held() {
    let brake = ActionState::default().with(ActionState::BRAKE, true);
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);
    let both = throttle.with(ActionState::BRAKE, true);

    // W from reverse shifts -1 -> 0 -> 1 in two ticks and drives forward; it
    // never uses the reverse drive.
    let mut drive = sim(Preset::Beginner);
    let start = drive.snapshot();
    for _ in 0..300 {
        drive.tick(brake);
    }
    let at_w = drive.snapshot();
    assert_eq!(at_w.gear, -1, "reverse is engaged before W is pressed");
    drive.tick(throttle);
    assert_eq!(
        drive.snapshot().gear,
        0,
        "first W tick shifts reverse to neutral"
    );
    drive.tick(throttle);
    assert_eq!(
        drive.snapshot().gear,
        1,
        "second W tick shifts neutral to first"
    );
    for _ in 2..500 {
        drive.tick(throttle);
    }
    let end = drive.snapshot();
    assert_eq!(end.gear, 1, "W leaves reverse for first gear");
    assert!(
        end.speed_kmh > 25.0,
        "W drives forward after reverse, speed {:.2} km/h",
        end.speed_kmh
    );
    assert!(
        forward_displacement(&end, &at_w) > 3.0,
        "measured 3.71 m forward in 1 s of W after reverse, got {:.3} m",
        forward_displacement(&end, &at_w)
    );
    assert!(
        forward_displacement(&end, &start) > 3.0,
        "the car ends ahead of its starting point, got {:.3} m",
        forward_displacement(&end, &start)
    );

    // W from rest never drives the car backward.
    let mut fresh = sim(Preset::Beginner);
    let fresh_start = fresh.snapshot();
    let mut min_forward = f64::INFINITY;
    for _ in 0..500 {
        fresh.tick(throttle);
        min_forward = min_forward.min(forward_displacement(&fresh.snapshot(), &fresh_start));
    }
    let fresh_end = fresh.snapshot();
    assert_eq!(fresh_end.gear, 1);
    assert!(
        min_forward > -1e-5,
        "W from rest must never move backward, min {min_forward} m"
    );
    assert!(
        fresh_end.speed_kmh > 25.0,
        "measured 27.57 km/h after 1 s of W, got {:.2}",
        fresh_end.speed_kmh
    );
    assert!(
        forward_displacement(&fresh_end, &fresh_start) > 2.5,
        "measured 2.957 m forward after 1 s of W, got {:.3} m",
        forward_displacement(&fresh_end, &fresh_start)
    );

    // W and S together from reverse: W wins the gearbox in two ticks and S
    // brakes the rolling car to rest instead of continuing backward.
    let mut drive = sim(Preset::Beginner);
    for _ in 0..720 {
        drive.tick(brake);
    }
    let at_both = drive.snapshot();
    assert_eq!(at_both.gear, -1);
    assert!(
        at_both.speed_kmh > 15.0,
        "car is reversing before W+S, speed {:.2}",
        at_both.speed_kmh
    );
    drive.tick(both);
    assert_eq!(
        drive.snapshot().gear,
        0,
        "W wins the first tick in reverse: neutral"
    );
    drive.tick(both);
    assert_eq!(
        drive.snapshot().gear,
        1,
        "W wins the second tick: first gear"
    );
    let mut most_backward = 0.0f64;
    let mut position_at_500 = 0.0;
    for tick in 3..=1000u64 {
        drive.tick(both);
        let snapshot = drive.snapshot();
        assert_eq!(snapshot.gear, 1, "W+S holds first gear at tick {tick}");
        let forward = forward_displacement(&snapshot, &at_both);
        most_backward = most_backward.max(-forward);
        if tick == 500 {
            position_at_500 = forward;
        }
    }
    let end = drive.snapshot();
    assert_eq!(end.gear, 1, "holding W+S keeps first gear");
    assert!(
        end.speed_kmh < 0.05,
        "S brakes the car to rest with W+S held, speed {:.3} km/h",
        end.speed_kmh
    );
    assert!((end.throttle - 1.0).abs() < 1e-9 && (end.brake - 1.0).abs() < 1e-9);
    let end_forward = forward_displacement(&end, &at_both);
    assert!(
        (end_forward - position_at_500).abs() < 1e-3,
        "W+S holds the car at rest, moved {:.4} m",
        end_forward - position_at_500
    );
    assert!(
        most_backward < 1.0,
        "S stops the rolling car within measured 0.80 m, rolled {most_backward:.3} m backward"
    );

    // W+S from rest stays in first gear at rest.
    let mut drive = sim(Preset::Beginner);
    let start = drive.snapshot();
    for tick in 1..=500u64 {
        drive.tick(both);
        let snapshot = drive.snapshot();
        assert_eq!(
            snapshot.gear, 1,
            "W+S at rest stays in first at tick {tick}"
        );
        assert!(
            forward_displacement(&snapshot, &start).abs() < 1e-6,
            "W+S at rest must not move the car"
        );
    }
    assert!(drive.snapshot().speed_kmh.abs() < 1e-6);
}

#[test]
fn advanced_reverse_stays_brake_and_w_is_the_reverse_throttle() {
    let brake = ActionState::default().with(ActionState::BRAKE, true);
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);
    let mut drive = sim(Preset::Advanced);
    let start = drive.snapshot();
    let reverse_tick = tick_until_reverse(&mut drive, brake);
    assert!(
        (180..=210).contains(&reverse_tick),
        "measured Advanced reverse at tick 194, got {reverse_tick}"
    );

    // S stays the brake in Advanced reverse: holding it after reverse engages
    // never drives the car backward.
    for _ in 0..500 {
        drive.tick(brake);
        let snapshot = drive.snapshot();
        assert_eq!(
            snapshot.gear, -1,
            "Advanced reverse is manual: S never changes gear"
        );
        assert!(
            snapshot.speed_kmh.abs() < 1e-9,
            "S stays the brake in Advanced reverse, speed {}",
            snapshot.speed_kmh
        );
        assert!(
            snapshot.throttle.abs() < 1e-9,
            "Advanced S never raises throttle"
        );
        assert!(
            (snapshot.brake - 1.0).abs() < 1e-9,
            "Advanced S holds full brake"
        );
        assert!(
            forward_displacement(&snapshot, &start).abs() < 1e-9,
            "the car stays at rest"
        );
    }

    // W is the reverse throttle in Advanced: gear stays -1 and the car backs up.
    let at_w = drive.snapshot();
    for _ in 0..500 {
        drive.tick(throttle);
    }
    let end = drive.snapshot();
    assert_eq!(end.gear, -1, "Advanced W holds reverse gear");
    assert!(
        end.speed_kmh > 18.0,
        "W drives backward in Advanced reverse, speed {:.2} km/h",
        end.speed_kmh
    );
    let backward = -forward_displacement(&end, &at_w);
    assert!(
        backward > 2.0,
        "measured 2.495 m backward after 1 s of W, got {backward:.3} m"
    );
    assert!(
        (end.throttle - 1.0).abs() < 1e-9 && end.brake.abs() < 1e-9,
        "Advanced W is throttle only"
    );
}
