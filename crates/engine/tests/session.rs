//! Seam 1: the production headless session on Monza through the public API:
//! session clock, scripted lap, sector and lap timing, live delta, reset,
//! pause, replay determinism, frame-rate independence and step-halving.

use std::f64::consts::PI;
use std::path::Path;
use std::path::PathBuf;

use engine::car::{
    AeroMode, Compound, GEAR_RATIOS, REV_LIMIT_RPM, SPEC_WHEELBASE_M, WeatherPreset,
};
use engine::input::ActionState;
use engine::log::{InputLog, TrackId};
use engine::session::{
    Session, SessionConfig, SessionSnapshot, interpolate_pose, replay_log as replay_session,
};
use engine::sim::TickAccumulator;
use engine::track::{TrackGeometry, TrackPack};
use engine::{Preset, SteeringCalibration, TICK_MS};

const SEED: u64 = 130;

fn monza_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/tracks/monza.json")
}

fn monza() -> TrackGeometry {
    let pack = TrackPack::load(&monza_path()).expect("the shipped Monza pack loads and validates");
    TrackGeometry::new(pack)
}

fn config(substeps: u32) -> SessionConfig {
    SessionConfig {
        preset: Preset::Advanced,
        calibration: SteeringCalibration::X,
        substeps,
        seed: SEED,
        weather: WeatherPreset::Dry,
        compound: Compound::Soft,
    }
}

/// Scripted keyboard driver for a clean Monza lap. It follows the track pack's
/// racing line with pure-pursuit steering and a scaled, braking-aware version
/// of the pack speed profile using only canonical actions.
struct MonzaDriver {
    target_ms: Vec<f64>,
    offsets: Vec<f64>,
    frame_s: Vec<f64>,
    length_m: f64,
}

/// Scale on the track pack speed profile so the scripted driver stays inside
/// the car's real grip and braking (the pack profile assumes a higher limit).
const DRIVER_SPEED_SCALE: f64 = 0.76;
/// Comfortable braking deceleration used for the driver's backward pass, m/s^2.
const DRIVER_BRAKE_DECEL_MS2: f64 = 12.0;
/// Steering path between the centreline (0) and the pack racing line (1).
const DRIVER_LINE_USAGE: f64 = 0.55;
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
        // Backward pass twice around the closed lap so braking is planned
        // before every corner, wrapping across the start/finish line.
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

        // Pure-pursuit steering towards a point on the racing line ahead.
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

        // Speed: throttle below target, half or full brake above it.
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

        // Advanced opens Active Aero on the straights.
        if snapshot.preset == Preset::Advanced
            && track.in_straight_zone(snapshot.s_m)
            && snapshot.aero_mode == AeroMode::Corner
            && actions.throttle()
        {
            actions = actions.with(ActionState::AERO_TOGGLE, true);
        }

        // Manual gearbox in Advanced.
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

/// Records a scripted run until `laps` complete or `max_seconds` elapse.
fn record_scripted(
    track: &TrackGeometry,
    config: SessionConfig,
    laps: u32,
    max_seconds: f64,
) -> (InputLog, Session) {
    let mut session = Session::new(track.clone(), config);
    let driver = MonzaDriver::new(track);
    let max_ticks = (max_seconds * 1000.0 / TICK_MS as f64) as u64;
    let mut actions_log = Vec::new();
    while session.snapshot().lap <= laps && session.snapshot().tick < max_ticks {
        let snapshot = session.snapshot();
        let actions = driver.actions(&snapshot, track);
        session.tick(actions);
        actions_log.push(actions);
    }
    let log = InputLog {
        preset: config.preset,
        calibration: config.calibration,
        substeps: config.substeps,
        seed: config.seed,
        track: TrackId::Monza,
        weather: config.weather,
        compound: config.compound,
        actions: actions_log,
    };
    (log, session)
}

#[test]
fn a_new_session_starts_at_zero() {
    let session = Session::new(monza(), config(4));

    let snapshot = session.snapshot();
    assert_eq!(snapshot.tick, 0);
    assert_eq!(snapshot.elapsed_ms, 0);
    assert_eq!(snapshot.lap, 1);
    assert_eq!(session.config().seed, SEED);
    assert_eq!(snapshot.speed_kmh, 0.0);
    assert_eq!(snapshot.best_lap_ms, None);
    assert_eq!(snapshot.delta_ms, None);
}

#[test]
fn the_session_clock_advances_at_a_fixed_500_hz() {
    let mut session = Session::new(monza(), config(4));
    let idle = ActionState::default();
    for _ in 0..500 {
        session.tick(idle);
    }

    assert_eq!(TICK_MS, 2);
    let snapshot = session.snapshot();
    assert_eq!(snapshot.tick, 500);
    assert_eq!(snapshot.elapsed_ms, 1_000);
    assert_eq!(snapshot.current_lap_ms, 1_000);
}

#[test]
fn scripted_monza_lap_completes_cleanly_with_sector_and_lap_timing() {
    let track = monza();
    let (log, session) = record_scripted(&track, config(4), 1, 180.0);
    let snapshot = session.snapshot();
    let result = session.replay_result();

    assert_eq!(
        result.laps_completed, 1,
        "the scripted driver should complete one Monza lap"
    );
    assert_eq!(
        result.off_track_ticks, 0,
        "the scripted lap should stay on track"
    );
    assert_eq!(result.resets, 0);

    let lap_ms = snapshot.last_lap_ms.expect("a recorded lap time");
    assert!((90_000..=140_000).contains(&lap_ms), "lap time {lap_ms} ms");
    assert_eq!(snapshot.best_lap_ms, Some(lap_ms));
    assert_eq!(snapshot.lap, 2);
    assert_eq!(snapshot.current_lap_ms, 0);
    assert_eq!(snapshot.sector_times, [None, None, None]);
    assert_eq!(snapshot.current_sector, 1);

    let sectors = snapshot.last_sector_times.expect("last lap sector times");
    assert!(sectors.iter().all(|&sector| sector > 0));
    assert_eq!(
        sectors.iter().sum::<u64>(),
        lap_ms,
        "sector times add up to the lap"
    );
    assert_eq!(
        snapshot.best_sector_times,
        [Some(sectors[0]), Some(sectors[1]), Some(sectors[2]),]
    );
    // The track pack splits are 0-1760, 1760-3890 and 3890-end.
    assert!(sectors[0] > 25_000 && sectors[1] > 30_000 && sectors[2] > 20_000);
    assert_eq!(log.track, TrackId::Monza);
    assert_eq!(log.tick_count() as u64 * TICK_MS, snapshot.elapsed_ms);
}

#[test]
fn replay_of_the_recorded_lap_matches_live_state_at_every_frame_rate() {
    let track = monza();
    let (log, session) = record_scripted(&track, config(4), 1, 180.0);
    let live_result = session.replay_result();
    let live_snapshot = session.snapshot();

    // Round-trips through the canonical log bytes and a file.
    let bytes = log.to_bytes();
    let decoded = InputLog::from_bytes(&bytes).expect("a session log decodes");
    assert_eq!(decoded, log);
    assert_eq!(decoded.track, TrackId::Monza);
    let path = std::env::temp_dir().join(format!(
        "130r-session-log-{}-{}.bin",
        std::process::id(),
        live_result.ticks
    ));
    log.save(&path).expect("save Monza log");
    let loaded = InputLog::load(&path).expect("load Monza log");
    let _ = std::fs::remove_file(&path);
    assert_eq!(loaded, log);

    // Two headless replays give the same state history and lap time as live.
    let first = replay_session(&track, &log);
    let second = replay_session(&track, &log);
    assert_eq!(first, live_result);
    assert_eq!(second, first);
    assert_eq!(first.laps_completed, 1);
    assert_eq!(first.last_lap_ms, live_snapshot.last_lap_ms);
    assert_eq!(first.best_lap_ms, live_snapshot.best_lap_ms);

    // A fresh session driven by the same canonical actions has the same
    // snapshot, including sector times and live delta.
    let mut replayed = Session::new(track.clone(), config(4));
    for action in &log.actions {
        replayed.tick(*action);
    }
    assert_eq!(replayed.snapshot(), live_snapshot);
    assert_eq!(replayed.track().length_m(), track.length_m());

    // Frame-rate independence: 30, 60, 144 and 240 fps render loops feeding
    // the same 2 ms ticks produce the same state and interpolate smoothly.
    for fps in [30u64, 60, 144, 240] {
        let frame_ns = 1_000_000_000 / fps;
        let mut sim = Session::new(track.clone(), config(4));
        let mut accumulator = TickAccumulator::new();
        let total = log.actions.len() as u64;
        let mut frames = 0u64;
        while sim.snapshot().tick < total {
            let due = accumulator.frame(frame_ns);
            let before = sim.snapshot();
            for _ in 0..due {
                let tick = sim.snapshot().tick;
                if tick >= total {
                    break;
                }
                sim.tick(log.actions[tick as usize]);
            }
            let after = sim.snapshot();
            let alpha = accumulator.alpha();
            assert!((0.0..1.0).contains(&alpha));
            let pose = interpolate_pose(&before, &after, alpha);
            assert!(pose.x.is_finite() && pose.z.is_finite() && pose.yaw.is_finite());
            frames += 1;
        }
        assert_eq!(
            sim.replay_result(),
            live_result,
            "render at {fps} fps diverged"
        );
        let expected_frames = (total * 2_000_000) / frame_ns;
        assert!(
            (frames as i64 - expected_frames as i64).abs() <= 2,
            "{fps} fps rendered {frames} frames, expected about {expected_frames}"
        );
    }

    // Interpolation: exact endpoints, midpoint position, shortest-arc heading.
    let mut a = live_snapshot;
    let mut b = live_snapshot;
    a.x = 10.0;
    a.z = 20.0;
    a.yaw = 3.1;
    b.x = 30.0;
    b.z = 60.0;
    b.yaw = -3.1;
    let start = interpolate_pose(&a, &b, 0.0);
    assert_eq!((start.x, start.z, start.yaw), (10.0, 20.0, 3.1));
    let end = interpolate_pose(&a, &b, 1.0);
    assert!((end.x - 30.0).abs() < 1e-12 && (end.z - 60.0).abs() < 1e-12);
    assert!(
        (end.yaw - (-3.1 + 2.0 * PI)).abs() < 1e-12,
        "heading should take the short way across pi, got {}",
        end.yaw
    );
    let mid = interpolate_pose(&a, &b, 0.5);
    assert!((mid.x - 20.0).abs() < 1e-12 && (mid.z - 40.0).abs() < 1e-12);
    assert!(
        (mid.yaw.abs() - PI).abs() < 1e-9,
        "heading should cross pi, got {}",
        mid.yaw
    );
}

fn trace_time(trace: &[(f64, f64)], s_m: f64) -> f64 {
    let index = trace.partition_point(|&(s, _)| s < s_m);
    if index == 0 {
        return trace[0].1;
    }
    if index >= trace.len() {
        return trace[trace.len() - 1].1;
    }
    let (s0, t0) = trace[index - 1];
    let (s1, t1) = trace[index];
    if s1 <= s0 {
        return t1;
    }
    t0 + (t1 - t0) * (s_m - s0) / (s1 - s0)
}

#[test]
fn live_delta_tracks_the_best_lap_and_grows_when_the_driver_slows() {
    let track = monza();
    let driver = MonzaDriver::new(&track);
    let mut session = Session::new(track.clone(), config(4));
    let length = track.length_m();
    let max_ticks = 300_000u64;

    // Lap 1: establish the best lap and record its (s, time) trace.
    let mut lap1_trace: Vec<(f64, f64)> = vec![(0.0, 0.0)];
    let mut lap1_ms = None;
    while lap1_ms.is_none() && session.snapshot().tick < max_ticks {
        let snapshot = session.snapshot();
        assert_eq!(snapshot.delta_ms, None, "no delta before a best lap exists");
        let actions = driver.actions(&snapshot, &track);
        session.tick(actions);
        let after = session.snapshot();
        if let Some(lap) = after.last_lap_ms {
            lap1_ms = Some(lap);
            lap1_trace.push((length, lap as f64));
        } else {
            lap1_trace.push((after.s_m, after.current_lap_ms as f64));
        }
    }
    let lap1 = lap1_ms.expect("lap 1 completes");
    let after_lap1 = session.snapshot();
    assert_eq!(after_lap1.best_lap_ms, Some(lap1));
    assert!(
        after_lap1.delta_ms.is_some_and(f64::is_finite),
        "delta appears as soon as a best lap exists"
    );

    // Lap 2: the live delta matches an independent lookup on lap 1's trace.
    let mut checked = 0u32;
    let mut lap2_ticks = 0u32;
    while session.snapshot().lap == 2 && lap2_ticks < 20_000 {
        let snapshot = session.snapshot();
        let actions = driver.actions(&snapshot, &track);
        session.tick(actions);
        lap2_ticks += 1;
        let after = session.snapshot();
        if after.lap != 2 {
            break;
        }
        let delta = after
            .delta_ms
            .expect("delta appears once a best lap exists");
        if after.tick.is_multiple_of(2000) {
            let expected = after.current_lap_ms as f64 - trace_time(&lap1_trace, after.s_m);
            assert!(
                (delta - expected).abs() < 0.01,
                "delta {delta:.3} ms vs trace {expected:.3} ms at s={:.1}",
                after.s_m
            );
            checked += 1;
        }
    }
    assert!(checked >= 10, "checked live delta {checked} times on lap 2");
    assert_eq!(session.snapshot().lap, 2, "still on lap 2 before slowing");

    // Deliberately slow down: the delta to the best lap must grow.
    let before = session.snapshot();
    let before_delta = before.delta_ms.expect("delta mid-lap");
    let mut slowed_ticks = 0;
    for _ in 0..1500 {
        let snapshot = session.snapshot();
        if snapshot.lap != 2 {
            break;
        }
        let mut actions = driver.actions(&snapshot, &track);
        actions = actions
            .with(ActionState::THROTTLE, false)
            .with(ActionState::HALF_THROTTLE, false)
            .with(ActionState::BRAKE, false)
            .with(ActionState::HALF_BRAKE, false);
        session.tick(actions);
        slowed_ticks += 1;
    }
    assert_eq!(slowed_ticks, 1500, "still on the same lap while slowing");
    let after_slow = session.snapshot().delta_ms.expect("delta after slowing");
    assert!(
        after_slow > before_delta + 200.0,
        "slowing should grow the delta: before {before_delta:.1} ms, after {after_slow:.1} ms"
    );
}

#[test]
fn reset_to_track_returns_to_the_centreline_with_a_penalty_and_keeps_the_lap_clock() {
    let track = monza();
    let driver = MonzaDriver::new(&track);
    let mut session = Session::new(track.clone(), config(4));

    // Drive a short way, pulling to one side.
    for _ in 0..3000 {
        let snapshot = session.snapshot();
        let mut actions = driver.actions(&snapshot, &track);
        if snapshot.tick > 2500 {
            actions = actions.with(ActionState::STEER_LEFT, true);
        }
        session.tick(actions);
    }
    let before = session.snapshot();
    assert!(before.s_m > 1.0);
    assert!(before.current_lap_ms > 5_000);

    session.tick(ActionState::default().with(ActionState::RESET, true));
    let after = session.snapshot();
    assert_eq!(after.resets, 1);
    assert!(after.speed_kmh < 0.01, "reset stops the car");
    assert!(
        after.d_m.abs() < 1e-6,
        "reset puts the car on the centreline"
    );
    assert!(
        (after.s_m - before.s_m).abs() < 0.5,
        "reset keeps the car at the same station: {} -> {}",
        before.s_m,
        after.s_m
    );
    assert_eq!(after.gear, 1);
    assert_eq!(after.aero_mode, AeroMode::Corner);
    assert!(!after.off_track);
    assert_eq!(after.lap, 1, "a reset is not a lap");
    assert_eq!(after.last_lap_ms, None);
    assert_eq!(
        after.current_lap_ms,
        before.current_lap_ms + TICK_MS + 5_000,
        "reset adds the 5 s penalty to the current lap"
    );
    assert_eq!(after.tick, before.tick + 1);

    // The session continues normally after the reset.
    for _ in 0..100 {
        session.tick(ActionState::default());
    }
    let later = session.snapshot();
    assert_eq!(later.resets, 1);
    assert_eq!(later.current_lap_ms, after.current_lap_ms + 200);
    assert!(later.speed_kmh < 0.01);
}

#[test]
fn pause_freezes_the_session_clock_and_the_car_until_resumed() {
    let track = monza();
    let driver = MonzaDriver::new(&track);
    let mut session = Session::new(track.clone(), config(4));
    for _ in 0..3000 {
        let snapshot = session.snapshot();
        let actions = driver.actions(&snapshot, &track);
        session.tick(actions);
    }

    session.set_paused(true);
    let frozen = session.snapshot();
    assert!(frozen.paused);
    assert!(frozen.speed_kmh > 10.0);
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);
    for _ in 0..500 {
        session.tick(throttle);
    }
    assert_eq!(session.snapshot(), frozen, "paused ticks change nothing");
    assert_eq!(session.snapshot().elapsed_ms, frozen.elapsed_ms);
    assert_eq!(session.snapshot().tick, frozen.tick);

    // Toggle resumes, and the clock continues from where it froze.
    assert!(!session.toggle_pause());
    session.tick(ActionState::default());
    let resumed = session.snapshot();
    assert!(!resumed.paused);
    assert_eq!(resumed.tick, frozen.tick + 1);
    assert_eq!(resumed.elapsed_ms, frozen.elapsed_ms + TICK_MS);
    assert_eq!(resumed.current_lap_ms, frozen.current_lap_ms + TICK_MS);
}

#[test]
fn monza_step_halving_converges() {
    let track = monza();
    let steps = [1u32, 2, 4, 8];
    let mut rows = Vec::new();
    for substeps in steps {
        let (_, session) = record_scripted(&track, config(substeps), 1, 180.0);
        let snapshot = session.snapshot();
        let result = session.replay_result();
        let lap_ms = snapshot
            .last_lap_ms
            .unwrap_or_else(|| panic!("substeps {substeps} lost the lap"));
        assert_eq!(
            result.off_track_ticks, 0,
            "substeps {substeps} left the track"
        );
        rows.push((substeps, lap_ms));
        println!(
            "  substeps {substeps:>2} | internal step {:>7.4} ms | lap {lap_ms} ms",
            TICK_MS as f64 / f64::from(substeps)
        );
    }
    let change = |a: usize, b: usize| (rows[a].1 as i64 - rows[b].1 as i64).abs();
    let first = change(0, 1);
    let second = change(1, 2);
    let fine = change(2, 3);
    println!("  changes: 2->1 ms {first} ms, 1->0.5 ms {second} ms, 0.5->0.25 ms {fine} ms");
    assert!(
        second < first,
        "halving 2 ms to 1 ms changed {first} ms, 1 ms to 0.5 ms changed {second} ms"
    );
    assert!(
        fine <= second.max(20),
        "halving 1 ms to 0.5 ms changed {second} ms, 0.5 ms to 0.25 ms changed {fine} ms"
    );
    assert!(
        fine <= 250,
        "0.5 ms vs 0.25 ms lap time changed by {fine} ms"
    );
    assert!(rows.windows(2).all(|pair| pair[1].1 < pair[0].1));
}

#[test]
fn advanced_session_shifts_eight_gears_and_reverses_with_throttle() {
    let track = monza();
    let idle = ActionState::default();
    let up = idle.with(ActionState::SHIFT_UP, true);

    // Walk up through all eight forward gears with shift-cut gaps.
    let mut session = Session::new(track.clone(), config(4));
    for expected in 2..=8 {
        session.tick(up);
        for _ in 0..45 {
            session.tick(idle);
        }
        assert_eq!(session.snapshot().gear, expected);
    }
    session.tick(up);
    for _ in 0..45 {
        session.tick(idle);
    }
    assert_eq!(session.snapshot().gear, 8, "there is no ninth gear");

    // Holding brake at a standstill selects reverse; throttle backs the car up.
    let mut session = Session::new(track.clone(), config(4));
    let brake = idle.with(ActionState::BRAKE, true);
    for _ in 0..300 {
        session.tick(brake);
    }
    assert_eq!(session.snapshot().gear, -1, "brake hold selects reverse");
    let throttle = idle.with(ActionState::THROTTLE, true);
    for _ in 0..300 {
        session.tick(throttle);
    }
    let reversing = session.snapshot();
    assert_eq!(
        reversing.gear, -1,
        "throttle in reverse must not jump to first"
    );
    assert!(reversing.speed_kmh > 5.0, "reverse should move the car");
    assert!(
        reversing.s_m > track.length_m() - 5.0,
        "the car should back up across the start line, s was {:.2}",
        reversing.s_m
    );

    // Upshift twice leaves reverse: -1 -> neutral -> first.
    session.tick(up);
    assert_eq!(session.snapshot().gear, 0, "first upshift reaches neutral");
    session.tick(up);
    assert_eq!(session.snapshot().gear, 1, "second upshift selects first");
}

fn monaco() -> TrackGeometry {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/tracks/monaco.json");
    let pack = TrackPack::load(&path).expect("the shipped Monaco pack loads and validates");
    TrackGeometry::new(pack)
}

#[test]
fn monaco_straight_mode_zones_are_empty_so_active_aero_never_opens() {
    let track = monaco();
    assert!(
        track.pack().straight_mode_zones.is_empty(),
        "Monaco ships with Straight Mode disabled"
    );
    for step in 0..=100 {
        let s_m = track.length_m() * step as f64 / 100.0;
        assert!(!track.in_straight_zone(s_m), "s = {s_m:.1} m");
    }

    for preset in [Preset::Beginner, Preset::Advanced] {
        let mut session = Session::new(
            track.clone(),
            SessionConfig {
                preset,
                calibration: SteeringCalibration::X,
                substeps: 4,
                seed: SEED,
                weather: WeatherPreset::Dry,
                compound: Compound::Soft,
            },
        );
        let throttle = ActionState::default().with(ActionState::THROTTLE, true);
        for tick in 0..2000u32 {
            // Hammer the Active Aero toggle while on full throttle down the
            // start/finish straight; the mode must stay Corner throughout.
            let actions = if tick % 40 == 5 {
                throttle.with(ActionState::AERO_TOGGLE, true)
            } else {
                throttle
            };
            session.tick(actions);
            let snapshot = session.snapshot();
            assert_eq!(
                snapshot.aero_mode,
                AeroMode::Corner,
                "{preset:?} opened Active Aero at tick {tick} (s = {:.1} m)",
                snapshot.s_m
            );
        }
        assert!(
            session.snapshot().speed_kmh > 50.0,
            "the car should be moving"
        );
    }
}

#[test]
fn input_logs_record_buddh_and_reject_unknown_track_ids() {
    let log = InputLog {
        preset: Preset::Advanced,
        calibration: SteeringCalibration::X,
        substeps: 4,
        seed: SEED,
        track: TrackId::Buddh,
        weather: WeatherPreset::Dry,
        compound: Compound::Soft,
        actions: vec![ActionState::default().with(ActionState::THROTTLE, true)],
    };
    assert_eq!(TrackId::Buddh.as_u8(), 2);
    assert_eq!(TrackId::Buddh.label(), "buddh");
    assert_eq!(TrackId::from_u8(2), Some(TrackId::Buddh));
    assert_eq!(TrackId::from_u8(5), Some(TrackId::Monaco));
    assert_eq!(TrackId::from_u8(6), None);
    assert!(TrackId::SHIPPED.contains(&TrackId::Buddh));

    let bytes = log.to_bytes();
    let decoded = InputLog::from_bytes(&bytes).expect("Buddh log decodes");
    assert_eq!(decoded, log);
    assert_eq!(decoded.track, TrackId::Buddh);

    let mut bad = bytes.clone();
    bad[22] = 6;
    assert!(InputLog::from_bytes(&bad).is_err());
}

#[test]
fn input_log_round_trips_the_suzuka_track_id() {
    assert_eq!(
        engine::log::TrackId::for_circuit("monza"),
        Some(TrackId::Monza)
    );
    assert_eq!(
        engine::log::TrackId::for_circuit("suzuka"),
        Some(TrackId::Suzuka)
    );
    assert_eq!(
        engine::log::TrackId::for_circuit("buddh"),
        Some(TrackId::Buddh)
    );
    assert_eq!(
        engine::log::TrackId::for_circuit("cota"),
        Some(TrackId::Cota)
    );
    assert_eq!(
        engine::log::TrackId::for_circuit("monaco"),
        Some(TrackId::Monaco)
    );
    assert_eq!(engine::log::TrackId::for_circuit("unknown"), None);

    let log = InputLog {
        preset: Preset::Advanced,
        calibration: SteeringCalibration::X,
        substeps: engine::DEFAULT_SUBSTEPS,
        seed: 130,
        track: TrackId::Suzuka,
        weather: WeatherPreset::Dry,
        compound: Compound::Soft,
        actions: vec![
            engine::ActionState::default().with(engine::ActionState::THROTTLE, true);
            120
        ],
    };
    let decoded = InputLog::from_bytes(&log.to_bytes()).expect("Suzuka log decodes");
    assert_eq!(decoded, log);
    assert_eq!(decoded.track.label(), "suzuka");
    assert_eq!(TrackId::Suzuka.as_u8(), 4);
    assert_eq!(TrackId::from_u8(4), Some(TrackId::Suzuka));
    assert!(TrackId::SHIPPED.contains(&TrackId::Suzuka));
    assert_eq!(TrackId::SHIPPED.len(), 5);

    // A Suzuka log replays deterministically on the shipped Suzuka pack.
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/tracks/suzuka.json");
    let pack = engine::track::TrackPack::load(&path).expect("Suzuka pack loads");
    let track = engine::track::TrackGeometry::new(pack);
    let first = engine::session::replay_log(&track, &log);
    let second = engine::session::replay_log(&track, &log);
    assert_eq!(first, second);
    assert_eq!(first.ticks, 120);
    assert_eq!(first.off_track_ticks, 0);
}

#[test]
fn monaco_input_logs_round_trip_through_the_canonical_format() {
    let log = InputLog {
        preset: Preset::Advanced,
        calibration: SteeringCalibration::X,
        substeps: 4,
        seed: SEED,
        track: TrackId::Monaco,
        weather: WeatherPreset::Dry,
        compound: Compound::Soft,
        actions: vec![
            ActionState::default().with(ActionState::THROTTLE, true),
            ActionState::default().with(ActionState::AERO_TOGGLE, true),
        ],
    };
    let bytes = log.to_bytes();
    let decoded = InputLog::from_bytes(&bytes).expect("Monaco log decodes");
    assert_eq!(decoded, log);
    assert_eq!(decoded.track, TrackId::Monaco);
    assert_eq!(TrackId::Monaco.as_u8(), 5);
    assert_eq!(TrackId::from_u8(5), Some(TrackId::Monaco));
    assert_eq!(TrackId::Monaco.label(), "monaco");
    assert_eq!(TrackId::Monaco.display_name(), "Monaco");
    assert_eq!(TrackId::Monaco.pack_file(), Some("monaco.json"));

    // A Monaco session replays to the same state hash and stays on Corner Mode.
    let track = monaco();
    let first = replay_session(&track, &log);
    let second = replay_session(&track, &log);
    assert_eq!(first, second);
    assert_eq!(first.ticks, log.actions.len() as u64);
}

#[test]
fn snapshot_reports_the_shift_cut_while_a_gear_change_is_in_progress() {
    let track = monza();
    let idle = ActionState::default();
    let up = idle.with(ActionState::SHIFT_UP, true);
    let mut session = Session::new(track, config(4));
    assert!(!session.snapshot().shift_cut, "no cut before shifting");
    session.tick(up);
    assert!(
        session.snapshot().shift_cut,
        "an upshift starts the engine shift cut"
    );
    for _ in 0..60 {
        session.tick(idle);
    }
    assert!(
        !session.snapshot().shift_cut,
        "the 80 ms shift cut ends before 120 ms"
    );
}
