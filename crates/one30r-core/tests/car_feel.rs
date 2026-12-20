//! Spike 2 (car feel) invariants through the public simulation API:
//! tyre model, load sensitivity, friction ellipse, gearbox, input layer,
//! Active Aero, determinism, convergence and the A/B evidence.

use one30r_core::car;
use one30r_core::car::{AeroMode, Assists, Car, CarControls, CarParams};
use one30r_core::eval;
use one30r_core::input;
use one30r_core::input::{ActionState, DriverInput, InputParams, Preset, SteeringCalibration};
use one30r_core::log::{InputLog, LogError};
use one30r_core::sim;
use one30r_core::sim::{DriveSim, SimConfig, TickAccumulator};

const DT: f64 = 0.002;

fn step_sim(sim: &mut DriveSim, actions: ActionState, ticks: u32) {
    for _ in 0..ticks {
        sim.tick(actions);
    }
}

#[test]
fn tyres_peak_near_six_degrees_and_load_sensitivity_costs_grip() {
    let params = CarParams::spec_2026();
    let mut best_angle = 0.0;
    let mut best_value = 0.0;
    for i in 0..=2000 {
        let angle = i as f64 / 2000.0 * 0.5;
        let value = car::magic_formula(angle, params.b_lat, params.c_lat, params.e_lat);
        if value > best_value {
            best_value = value;
            best_angle = angle;
        }
    }
    let peak_deg = best_angle.to_degrees();
    assert!(
        (5.4..=6.6).contains(&peak_deg),
        "lateral peak slip angle was {peak_deg:.2} deg"
    );
    assert!(best_value > 0.98);

    let mut best_kappa = 0.0;
    let mut best_long = 0.0;
    for i in 0..=2000 {
        let kappa = i as f64 / 2000.0 * 0.4;
        let value = car::magic_formula(kappa, params.b_long, params.c_long, params.e_long);
        if value > best_long {
            best_long = value;
            best_kappa = kappa;
        }
    }
    assert!(
        (0.08..=0.14).contains(&best_kappa),
        "longitudinal peak slip ratio was {best_kappa:.3}"
    );
    // Past the peak the curve falls away, so a locked wheel gives less grip.
    let locked = -car::magic_formula(1.0, params.b_long, params.c_long, params.e_long);
    assert!(
        locked < best_long * 0.95,
        "locked wheel keeps too much grip"
    );

    assert!(params.peak_mu(1500.0) > params.peak_mu(4000.0));
    assert_eq!(params.gear_ratios.len(), 8);
    assert!(params.gear_ratios.windows(2).all(|pair| pair[0] > pair[1]));
}

#[test]
fn friction_ellipse_bounds_combined_wheel_force() {
    let mut car = Car::new(CarParams::spec_2026());
    let params = InputParams::for_preset(Preset::Advanced, SteeringCalibration::X);
    let mut driver = DriverInput::new();
    let actions = ActionState::default()
        .with(ActionState::THROTTLE, true)
        .with(ActionState::STEER_LEFT, true);
    let mut max_combined = 0.0_f64;
    for _ in 0..1500 {
        let controls = driver.update(&car, actions, Preset::Advanced, SteeringCalibration::X, DT);
        car.step(&controls, &params.assists, DT, 4);
        for wheel in 0..4 {
            let load = car.state.wheel_load[wheel];
            let fx = car.state.tyre_fx[wheel];
            let fy = car.state.tyre_fy[wheel];
            if load > 1.0 {
                let limit = load * car.params.peak_mu(load) * car.params.grip_scale;
                let combined = fx.hypot(fy);
                assert!(
                    combined <= limit * 1.0001 + 1e-6,
                    "wheel {wheel}: force {combined:.1} exceeds friction limit {limit:.1}"
                );
                max_combined = max_combined.max(combined / limit);
            }
        }
    }
    assert!(car.state.yaw.abs() > 0.1, "the car should have turned");
    assert!(
        max_combined > 0.9,
        "the test should reach the friction limit"
    );
}

#[test]
fn gearbox_rejects_over_rev_selects_reverse_and_has_shift_cut() {
    let mut car = Car::new(CarParams::spec_2026());
    let assists = Assists::default();

    // 72.4 m/s in 7th sits just below the rev limit; 6th would over-rev.
    car.place_at_speed(0.0, 0.0, 0.0, 72.4, 7);
    assert!(car.current_rpm() < car.params.rev_limit_rpm);
    let rpm_in_sixth = car.rpm_for(6, &car.state);
    assert!(rpm_in_sixth > car.params.rev_limit_rpm);

    let down = CarControls {
        shift_down: true,
        ..CarControls::default()
    };
    car.step(&down, &assists, DT, 4);
    assert_eq!(car.state.gear, 7, "over-rev downshift must be rejected");

    // At a lower speed the same downshift is accepted and starts a shift cut.
    car.place_at_speed(0.0, 0.0, 0.0, 50.0, 7);
    car.step(&down, &assists, DT, 4);
    assert_eq!(car.state.gear, 6);
    assert!(car.state.shift_timer > 0.0);
    let mut ticks_after_shift = 1u32;
    while car.state.shift_timer > 0.0 && ticks_after_shift < 100 {
        car.step(&CarControls::default(), &assists, DT, 4);
        ticks_after_shift += 1;
    }
    // 80 ms shift cut = 40 ticks of 2 ms.
    assert!(
        (39..=41).contains(&ticks_after_shift),
        "shift cut lasted {ticks_after_shift} ticks"
    );

    // Upshifts walk through all eight gears and stop at the eighth.
    car.place_at_speed(0.0, 0.0, 0.0, 20.0, 1);
    let up = CarControls {
        shift_up: true,
        ..CarControls::default()
    };
    for expected in 2..=8i8 {
        car.step(&up, &assists, DT, 4);
        assert_eq!(car.state.gear, expected);
        car.state.shift_timer = 0.0;
    }
    car.step(&up, &assists, DT, 4);
    assert_eq!(car.state.gear, 8, "there is no ninth gear");

    // Holding brake at a standstill selects reverse; throttle drives backwards.
    let mut car = Car::new(CarParams::spec_2026());
    let brake = CarControls {
        brake: 1.0,
        ..CarControls::default()
    };
    for _ in 0..200 {
        car.step(&brake, &assists, DT, 4);
    }
    assert_eq!(
        car.state.gear, -1,
        "holding brake at rest should select reverse"
    );
    let throttle = CarControls {
        throttle: 1.0,
        ..CarControls::default()
    };
    for _ in 0..200 {
        car.step(&throttle, &assists, DT, 4);
    }
    assert_eq!(car.state.gear, -1, "throttle in reverse must back up");
    assert!(
        car.state.u < -0.5,
        "reverse should drive the car backwards, u was {}",
        car.state.u
    );
    // Leaving reverse is a gearbox action: upshift to neutral, then to first.
    let up = CarControls {
        shift_up: true,
        ..CarControls::default()
    };
    car.step(&up, &assists, DT, 4);
    assert_eq!(car.state.gear, 0);
    car.step(&up, &assists, DT, 4);
    assert_eq!(car.state.gear, 1);
    // First gear then drives forwards again.
    for _ in 0..1000 {
        car.step(&throttle, &assists, DT, 4);
    }
    assert!(
        car.state.u > 0.0,
        "first gear should drive the car forwards, u was {}",
        car.state.u
    );
}

#[test]
fn steering_ramps_lock_curve_and_pedals_match_the_presets() {
    let adv = InputParams::for_preset(Preset::Advanced, SteeringCalibration::X);
    let beg = InputParams::for_preset(Preset::Beginner, SteeringCalibration::X);

    // Speed-sensitive ramp multiplier: 1.3x at 60 km/h easing to 0.8x at 200 km/h.
    assert!((input::steering_speed_factor(&adv, 60.0) - 1.3).abs() < 1e-12);
    assert!((input::steering_speed_factor(&adv, 200.0) - 0.8).abs() < 1e-12);
    assert!((input::steering_speed_factor(&adv, 250.0) - 0.8).abs() < 1e-12);
    assert!((input::steering_speed_factor(&adv, 130.0) - 1.05).abs() < 1e-9);
    let factors: Vec<f64> = [60.0, 100.0, 130.0, 160.0, 200.0]
        .iter()
        .map(|speed| input::steering_speed_factor(&adv, *speed))
        .collect();
    assert!(factors.windows(2).all(|pair| pair[0] >= pair[1]));

    // Steering at rest uses the 1.3x slow-speed factor: 0.22 / 1.3 = 0.169 s = 85 ticks.
    let car = Car::new(CarParams::spec_2026());
    let left = ActionState::default().with(ActionState::STEER_LEFT, true);
    let mut driver = DriverInput::new();
    let full_lock = input::steering_lock_angle(&car, &adv);
    let mut ticks = 0u32;
    loop {
        ticks += 1;
        let controls = driver.update(&car, left, Preset::Advanced, SteeringCalibration::X, DT);
        if controls.steer_angle.abs() >= full_lock - 1e-9 {
            break;
        }
        assert!(ticks < 500, "steer-in never reached full lock");
    }
    assert_eq!(ticks, 85, "steer-in should take 0.22 s / 1.3 at rest");

    // Release returns to centre in 0.14 s = 70 ticks, not speed scaled.
    let mut release_ticks = 0u32;
    loop {
        release_ticks += 1;
        let controls = driver.update(
            &car,
            ActionState::default(),
            Preset::Advanced,
            SteeringCalibration::X,
            DT,
        );
        if controls.steer_angle == 0.0 {
            break;
        }
        assert!(release_ticks < 500, "steer-out never returned to centre");
    }
    assert!(
        (70..=71).contains(&release_ticks),
        "steer-out should take 0.14 s, took {release_ticks} ticks"
    );

    // Pedal ramps: Advanced throttle 0.12 s (60 ticks) and brake 0.08 s (40 ticks).
    let ticks_to_pedal =
        |preset: Preset, calibration: SteeringCalibration, bit: u16, target: f64| -> u32 {
            let car = Car::new(CarParams::spec_2026());
            let mut driver = DriverInput::new();
            let actions = ActionState::default().with(bit, true);
            let mut count = 0u32;
            loop {
                count += 1;
                let controls = driver.update(&car, actions, preset, calibration, DT);
                let value = if bit == ActionState::THROTTLE || bit == ActionState::HALF_THROTTLE {
                    controls.throttle
                } else {
                    controls.brake
                };
                if value >= target - 1e-9 {
                    return count;
                }
                assert!(count < 1000, "pedal never reached its target");
            }
        };
    assert_eq!(
        ticks_to_pedal(
            Preset::Advanced,
            SteeringCalibration::X,
            ActionState::THROTTLE,
            1.0
        ),
        60
    );
    assert_eq!(
        ticks_to_pedal(
            Preset::Advanced,
            SteeringCalibration::X,
            ActionState::BRAKE,
            1.0
        ),
        40
    );
    assert_eq!(
        ticks_to_pedal(
            Preset::Advanced,
            SteeringCalibration::X,
            ActionState::HALF_THROTTLE,
            0.5
        ),
        30
    );
    assert_eq!(
        ticks_to_pedal(
            Preset::Advanced,
            SteeringCalibration::X,
            ActionState::HALF_BRAKE,
            0.5
        ),
        20
    );
    let beginner_half = ticks_to_pedal(
        Preset::Beginner,
        SteeringCalibration::X,
        ActionState::HALF_THROTTLE,
        0.5,
    );
    assert!(
        (62..=64).contains(&beginner_half),
        "Beginner half throttle took {beginner_half} ticks"
    );

    // Lock curve: fixed low-speed cap, falling with speed, Beginner below grip,
    // Advanced above grip. At 240 km/h the ratio is 0.92 / 1.25.
    let mut locks = Vec::new();
    for speed_kmh in [20.0, 100.0, 180.0, 240.0] {
        let mut car = Car::new(CarParams::spec_2026());
        car.place_at_speed(0.0, 0.0, 0.0, speed_kmh / 3.6, 8);
        let lock_adv = input::steering_lock_angle(&car, &adv);
        let lock_beg = input::steering_lock_angle(&car, &beg);
        assert!(lock_adv <= adv.low_speed_lock_rad + 1e-12);
        assert!(lock_beg <= lock_adv + 1e-12);
        if speed_kmh == 20.0 {
            assert!((lock_adv - 0.35).abs() < 1e-9);
        } else {
            assert!(lock_beg < lock_adv);
        }
        locks.push((lock_adv, lock_beg));
    }
    assert!(locks[1].0 > locks[2].0 && locks[2].0 > locks[3].0);
    let ratio = locks[3].1 / locks[3].0;
    assert!((ratio - 0.92 / 1.25).abs() < 1e-6, "ratio was {ratio}");

    // Preset assists and gearbox.
    assert!(beg.assists.traction_control && beg.assists.abs && beg.assists.pedal_help);
    assert!(beg.auto_gearbox);
    assert!(!adv.assists.traction_control && !adv.assists.abs && !adv.assists.pedal_help);
    assert!(!adv.auto_gearbox);
    assert!(beg.steer_rise_time() > adv.steer_rise_time());
    assert_eq!(
        input::steering_cal(SteeringCalibration::Y).rise_time,
        0.28,
        "calibration Y is the calmer candidate"
    );
}

#[test]
fn beginner_gearbox_is_automatic_and_advanced_is_manual() {
    let mut beginner = DriveSim::new(SimConfig {
        preset: Preset::Beginner,
        ..SimConfig::default()
    });
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);
    step_sim(&mut beginner, throttle, 2500); // 5 s
    assert!(
        beginner.snapshot().gear > 2,
        "automatic gearbox should have upshifted, gear was {}",
        beginner.snapshot().gear
    );

    let mut advanced = DriveSim::new(SimConfig::default());
    step_sim(&mut advanced, throttle, 500);
    assert_eq!(
        advanced.snapshot().gear,
        1,
        "Advanced ignores automatic shifts; the half-pedal key is the traction aid"
    );

    // Half throttle from rest is the traction-safe Advanced launch.
    let mut advanced = DriveSim::new(SimConfig::default());
    let half = ActionState::default().with(ActionState::HALF_THROTTLE, true);
    step_sim(&mut advanced, half, 1500);
    let snapshot = advanced.snapshot();
    assert!(snapshot.speed_kmh > 40.0, "half-throttle launch was slow");
    assert!(
        snapshot.max_slip_angle_deg < 10.0,
        "half-throttle launch should stay tidy"
    );
}

#[test]
fn active_aero_opens_only_in_straight_zones_and_closes_on_brake_or_lift() {
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);

    // Beginner: automatic. Full throttle down the first straight opens it,
    // lifting closes it.
    let mut beginner = DriveSim::new(SimConfig {
        preset: Preset::Beginner,
        ..SimConfig::default()
    });
    step_sim(&mut beginner, ActionState::default(), 1);
    assert_eq!(beginner.snapshot().aero_mode, AeroMode::Corner);
    step_sim(&mut beginner, throttle, 1700);
    assert!(
        beginner.snapshot().s > 20.0,
        "car should be inside the straight zone"
    );
    assert_eq!(beginner.snapshot().aero_mode, AeroMode::Straight);
    step_sim(&mut beginner, ActionState::default(), 1);
    assert_eq!(beginner.snapshot().aero_mode, AeroMode::Corner);

    // Advanced: manual toggle only works inside the zone while on full throttle,
    // and braking closes it immediately.
    let mut advanced = DriveSim::new(SimConfig::default());
    let toggle = throttle.with(ActionState::AERO_TOGGLE, true);
    advanced.tick(toggle);
    assert_eq!(
        advanced.snapshot().aero_mode,
        AeroMode::Corner,
        "toggle outside a Straight Mode zone is ignored"
    );
    let half = ActionState::default().with(ActionState::HALF_THROTTLE, true);
    step_sim(&mut advanced, half, 2000);
    assert!(advanced.snapshot().s > 20.0, "car should be in the zone");
    assert_eq!(
        advanced.snapshot().aero_mode,
        AeroMode::Corner,
        "Advanced does not open the wings without the toggle"
    );
    advanced.tick(toggle);
    assert_eq!(advanced.snapshot().aero_mode, AeroMode::Straight);
    advanced.tick(throttle);
    assert_eq!(
        advanced.snapshot().aero_mode,
        AeroMode::Straight,
        "stays open while on full throttle inside the zone"
    );
    let braking = ActionState::default()
        .with(ActionState::THROTTLE, true)
        .with(ActionState::BRAKE, true);
    advanced.tick(braking);
    assert_eq!(advanced.snapshot().aero_mode, AeroMode::Corner);
    // It stays closed after the brake is released until toggled again.
    advanced.tick(throttle);
    assert_eq!(advanced.snapshot().aero_mode, AeroMode::Corner);
}

#[test]
fn reset_returns_to_centreline_with_penalty_and_calibration_toggle_is_an_action() {
    let mut drive = DriveSim::new(SimConfig::default());
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);
    step_sim(&mut drive, throttle, 1000);
    assert!(drive.snapshot().s > 5.0);
    let before_reset = drive.snapshot();
    drive.tick(ActionState::default().with(ActionState::RESET, true));
    let snapshot = drive.snapshot();
    assert_eq!(snapshot.resets, 1);
    assert!(snapshot.d.abs() < 1e-9);
    assert!(snapshot.speed_kmh < 1.0);
    assert!(snapshot.current_lap_ms >= 5_000);
    assert!((snapshot.s - before_reset.s).abs() < 1.0);

    let mut drive = DriveSim::new(SimConfig::default());
    assert_eq!(drive.snapshot().calibration, SteeringCalibration::X);
    drive.tick(ActionState::default().with(ActionState::CYCLE_CALIBRATION, true));
    assert_eq!(drive.snapshot().calibration, SteeringCalibration::Y);
    drive.tick(ActionState::default().with(ActionState::CYCLE_CALIBRATION, true));
    assert_eq!(drive.snapshot().calibration, SteeringCalibration::X);
}

#[test]
fn scripted_laps_complete_cleanly_for_both_presets_and_calibrations() {
    for preset in [Preset::Beginner, Preset::Advanced] {
        for calibration in [SteeringCalibration::X, SteeringCalibration::Y] {
            let run = eval::record_scripted_run(preset, calibration, 4, 2, 140.0);
            assert_eq!(run.result.laps_completed, 2, "{preset:?} {calibration:?}");
            assert_eq!(run.result.off_track_ticks, 0, "{preset:?} {calibration:?}");
            let launch = run.first_lap_ms.expect("launch lap time");
            let flying = run.result.last_lap_ms.expect("flying lap time");
            assert!(
                (34_000..=42_000).contains(&launch),
                "{preset:?} {calibration:?} launch lap {launch} ms"
            );
            assert!(
                (32_000..=37_000).contains(&flying),
                "{preset:?} {calibration:?} flying lap {flying} ms"
            );
            assert!(run.max_lateral_g > 1.2 && run.max_lateral_g < 2.5);
        }
    }
}

#[test]
fn replay_is_identical_across_runs_and_render_frame_rates() {
    let run = eval::record_scripted_run(Preset::Advanced, SteeringCalibration::X, 4, 1, 90.0);
    assert_eq!(run.result.laps_completed, 1);
    let log = &run.log;

    // Same log, three replays.
    let first = sim::replay_log(log);
    let second = sim::replay_log(log);
    let third = sim::replay_log(log);
    assert_eq!(first, second);
    assert_eq!(second, third);
    assert_eq!(first, run.result);

    // A fresh recording gives the same state history and timing.
    let again = eval::record_scripted_run(Preset::Advanced, SteeringCalibration::X, 4, 1, 90.0);
    assert_eq!(again.result, run.result);
    assert_eq!(again.log, run.log);

    // Frame-rate independence: 30, 60, 144 and 240 fps render loops.
    for fps in [30u64, 60, 144, 240] {
        let frame_ns = 1_000_000_000 / fps;
        let (result, frames) = eval::replay_at_frame_rate(log, frame_ns);
        assert_eq!(result, first, "render at {fps} fps diverged");
        let expected_frames = (log.tick_count() as u64 * 2_000_000) / frame_ns;
        assert!(
            (frames as i64 - expected_frames as i64).abs() <= 2,
            "{fps} fps rendered {frames} frames, expected about {expected_frames}"
        );
    }

    // Accumulator arithmetic: 60 fps ticks eight times per frame at 2 ms.
    let mut accumulator = TickAccumulator::new();
    let due = accumulator.frame(16_666_666);
    assert_eq!(due, 8);
    assert!(accumulator.alpha() >= 0.0 && accumulator.alpha() < 1.0);
}

#[test]
fn input_log_round_trips_and_rejects_corrupt_bytes() {
    let run = eval::record_scripted_run(Preset::Beginner, SteeringCalibration::Y, 4, 1, 90.0);
    let mut log = run.log;
    // Include the calibration toggle bit in the log to prove all 14 bits survive.
    log.actions
        .push(ActionState::default().with(ActionState::CYCLE_CALIBRATION, true));
    let bytes = log.to_bytes();
    let decoded = InputLog::from_bytes(&bytes).expect("a saved log should decode");
    assert_eq!(decoded, log);

    let mut bad_magic = bytes.clone();
    bad_magic[0] = b'X';
    assert_eq!(InputLog::from_bytes(&bad_magic), Err(LogError::BadMagic));

    let truncated = &bytes[..bytes.len() - 1];
    assert!(matches!(
        InputLog::from_bytes(truncated),
        Err(LogError::Truncated | LogError::LengthMismatch { .. })
    ));

    let mut bad_preset = bytes.clone();
    bad_preset[8] = 9;
    assert_eq!(
        InputLog::from_bytes(&bad_preset),
        Err(LogError::BadPreset(9))
    );

    // Saving and loading a file round-trips too.
    let path = std::env::temp_dir().join(format!("130r-test-log-{}.bin", std::process::id()));
    log.save(&path).expect("save log");
    let loaded = InputLog::load(&path).expect("load log");
    let _ = std::fs::remove_file(&path);
    assert_eq!(loaded, log);
}

#[test]
fn step_halving_converges() {
    // Clean open-loop transient: error against a 64-substep reference falls
    // by roughly 2x each time the internal step is halved.
    let reference = eval::transient_run(Preset::Advanced, SteeringCalibration::X, 64, None);
    let mut errors = Vec::new();
    for substeps in [1u32, 2, 4, 8, 16] {
        let result = eval::transient_run(
            Preset::Advanced,
            SteeringCalibration::X,
            substeps,
            Some(&reference),
        );
        errors.push(result.error);
    }
    for window in errors.windows(2) {
        assert!(window[1] < window[0], "errors did not converge: {errors:?}");
    }
    let ratio_first = errors[0] / errors[1];
    assert!(
        (1.3..=3.0).contains(&ratio_first),
        "first-order convergence expected, ratio was {ratio_first}"
    );

    // Closed-loop keyboard lap: the lap time stops moving once the internal
    // step is 0.5 ms or finer (within a couple of timing ticks).
    let rows = eval::convergence_rows(Preset::Advanced, SteeringCalibration::X, &[1, 2, 4, 8]);
    assert_eq!(rows.len(), 4);
    for row in &rows {
        assert!(
            row.lap_ms.is_some(),
            "substeps {} lost the lap",
            row.substeps
        );
        assert_eq!(row.off_track_ticks, 0);
    }
    let lap = |index: usize| rows[index].lap_ms.expect("lap time") as i64;
    let coarse = (lap(0) - lap(2)).abs();
    let fine = (lap(2) - lap(3)).abs();
    assert!(
        fine <= 20,
        "0.5 ms vs 0.25 ms lap time changed by {fine} ms"
    );
    assert!(
        fine <= coarse.max(20),
        "halving the step should shrink the change: coarse {coarse} ms, fine {fine} ms"
    );
}

#[test]
fn steering_calibration_ab_and_presets_differ_measurably() {
    // A 90 ms tap at 220 km/h: calibration X is quicker than Y, and Beginner
    // is gentler than Advanced (below the grip limit).
    let adv_x =
        eval::steering_step_response(Preset::Advanced, SteeringCalibration::X, 220.0, 90, 700);
    let adv_y =
        eval::steering_step_response(Preset::Advanced, SteeringCalibration::Y, 220.0, 90, 700);
    let beg_x =
        eval::steering_step_response(Preset::Beginner, SteeringCalibration::X, 220.0, 90, 700);
    let beg_y =
        eval::steering_step_response(Preset::Beginner, SteeringCalibration::Y, 220.0, 90, 700);
    assert!(
        adv_x.peak_lateral_g > adv_y.peak_lateral_g + 0.2,
        "X {:.2} g vs Y {:.2} g",
        adv_x.peak_lateral_g,
        adv_y.peak_lateral_g
    );
    assert!(adv_x.time_to_half_g_ms < adv_y.time_to_half_g_ms);
    assert!(beg_x.peak_lateral_g < adv_x.peak_lateral_g);
    assert!(beg_y.peak_lateral_g < beg_x.peak_lateral_g);

    // Stability: a 1.5 s full-lock hold at 240 km/h never spins in any preset/calibration.
    for preset in [Preset::Advanced, Preset::Beginner] {
        for calibration in [SteeringCalibration::X, SteeringCalibration::Y] {
            let result = eval::steering_step_response(preset, calibration, 240.0, 1500, 2100);
            assert!(
                !result.spun,
                "{preset:?} {calibration:?} spun: sideslip {:.1} deg",
                result.max_sideslip_deg
            );
            assert!(result.max_sideslip_deg < 5.0);
            assert!(result.peak_lateral_g > 2.5, "the hold should corner hard");
        }
    }

    // Scripted flying laps are clean and close across calibrations: the A/B
    // choice is about feel, not raw pace.
    for preset in [Preset::Advanced, Preset::Beginner] {
        let x = eval::calibration_summary(preset, SteeringCalibration::X);
        let y = eval::calibration_summary(preset, SteeringCalibration::Y);
        assert_eq!(x.off_track_ticks, 0);
        assert_eq!(y.off_track_ticks, 0);
        let x_lap = x.flying_lap_ms.expect("X lap");
        let y_lap = y.flying_lap_ms.expect("Y lap");
        let difference = x_lap.abs_diff(y_lap);
        assert!(difference <= 200, "lap times differ by {difference} ms");
    }
}

#[test]
fn physics_anchors_sit_inside_the_research_bands() {
    // Standing start with traction control (and Advanced with the half-pedal
    // launch): 2026 anchors are about 1.0 g to 100 km/h and 1.4 g 100-200.
    let beginner = eval::acceleration_run(
        Preset::Beginner,
        SteeringCalibration::X,
        30.0,
        AeroMode::Straight,
    );
    let t100 = beginner.time_to_100_ms.expect("reaches 100 km/h");
    let t200 = beginner.time_to_200_ms.expect("reaches 200 km/h");
    assert!((2_300..=3_200).contains(&t100), "0-100 was {t100} ms");
    let t100_200 = t200 - t100;
    assert!(
        (1_800..=2_800).contains(&t100_200),
        "100-200 took {t100_200} ms"
    );
    assert!(beginner.max_rear_slip < 0.3);
    let top_straight = beginner.final_speed_kmh;
    assert!(
        (330.0..=365.0).contains(&top_straight),
        "Straight Mode top speed was {top_straight} km/h"
    );

    let corner_aero = eval::acceleration_run(
        Preset::Beginner,
        SteeringCalibration::X,
        30.0,
        AeroMode::Corner,
    );
    assert!(
        corner_aero.final_speed_kmh < top_straight - 20.0,
        "Corner Mode should be clearly slower: {} vs {top_straight}",
        corner_aero.final_speed_kmh
    );

    let advanced = eval::acceleration_run(
        Preset::Advanced,
        SteeringCalibration::X,
        12.0,
        AeroMode::Straight,
    );
    assert!(advanced.time_to_100_ms.is_some());
    assert!(advanced.time_to_200_ms.is_some());
    assert!(
        advanced.max_rear_slip > beginner.max_rear_slip,
        "Advanced should show more wheelspin than Beginner's traction control"
    );

    // Braking from 200 km/h: Advanced full brake locks the wheels, Beginner ABS
    // cycles around the peak.
    let adv_full = eval::braking_run(Preset::Advanced, SteeringCalibration::X, 200.0, false);
    assert!(
        (2.1..=2.6).contains(&adv_full.average_decel_g),
        "Advanced full-brake average was {:.2} g",
        adv_full.average_decel_g
    );
    assert!(adv_full.lock_fraction > 0.5);
    let beg_full = eval::braking_run(Preset::Beginner, SteeringCalibration::X, 200.0, false);
    assert_eq!(beg_full.lock_fraction, 0.0);
    assert!(
        (2.2..=2.7).contains(&beg_full.average_decel_g),
        "Beginner ABS average was {:.2} g",
        beg_full.average_decel_g
    );
    assert!(beg_full.stop_distance_m < adv_full.stop_distance_m + 1.0);

    // Lateral grip band: 2.2-3.8 g at 120 km/h and 3.4-5.5 g at 240 km/h.
    let at_120 =
        eval::steering_step_response(Preset::Advanced, SteeringCalibration::X, 120.0, 1500, 2200);
    let at_240 =
        eval::steering_step_response(Preset::Advanced, SteeringCalibration::X, 240.0, 1500, 2200);
    assert!(
        (2.2..=3.8).contains(&at_120.peak_lateral_g),
        "120 km/h peak was {:.2} g",
        at_120.peak_lateral_g
    );
    assert!(
        (3.4..=5.5).contains(&at_240.peak_lateral_g),
        "240 km/h peak was {:.2} g",
        at_240.peak_lateral_g
    );
    assert!(at_240.peak_lateral_g > at_120.peak_lateral_g);
}
