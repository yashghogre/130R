//! Seam 1: Time Trial records, Ghosts and Player profile persistence through
//! the public engine API. Ghosts are compressed canonical input logs; a valid
//! faster lap replaces the record and Ghost, invalid laps never do, and an
//! attached Ghost replays alongside the player without colliding with or
//! changing the player's simulation.

#![allow(
    clippy::unwrap_used,
    reason = "integration tests unwrap expected results"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use engine::car::{
    AeroMode, Compound, GEAR_RATIOS, REV_LIMIT_RPM, SPEC_WHEELBASE_M, WeatherPreset,
};
use engine::input::{ActionState, Preset, SteeringCalibration};
use engine::log::{InputLog, LogError, TrackId};
use engine::profile::{
    PROFILE_FILE_NAME, PROFILE_SCHEMA_VERSION, Profile, ProfileError, profile_path,
};
use engine::records::{RECORDS_SCHEMA_VERSION, Records};
use engine::session::{Session, SessionConfig, SessionSnapshot, replay_log as replay_session};
use engine::sim::DEFAULT_SUBSTEPS;
use engine::track::{TrackGeometry, TrackPack};

const SEED: u64 = 130;

fn monza() -> TrackGeometry {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/tracks/monza.json");
    let pack = TrackPack::load(&path).expect("the shipped Monza pack loads and validates");
    TrackGeometry::new(pack)
}

fn config(preset: Preset, weather: WeatherPreset, compound: Compound) -> SessionConfig {
    SessionConfig {
        preset,
        calibration: SteeringCalibration::X,
        substeps: DEFAULT_SUBSTEPS,
        seed: SEED,
        weather,
        compound,
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let number = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("engine-tt-{}-{label}-{number}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp config dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A valid little log that keeps the car idle; used for record-table tests
/// where only the header and Ghost round-trip matter.
fn idle_log(track: TrackId, weather: WeatherPreset, ticks: usize) -> InputLog {
    InputLog {
        preset: Preset::Advanced,
        calibration: SteeringCalibration::X,
        substeps: DEFAULT_SUBSTEPS,
        seed: SEED,
        track,
        weather,
        compound: weather.starting_compound(Compound::Medium),
        actions: vec![ActionState::default(); ticks.max(1)],
    }
}

fn split_sectors(lap_ms: u64) -> [u64; 3] {
    let first = lap_ms / 3;
    let second = lap_ms / 3;
    [first, second, lap_ms - first - second]
}

/// Scripted keyboard driver for a clean Monza lap. It follows the track pack's
/// racing line with pure-pursuit steering and a scaled, braking-aware version
/// of the pack speed profile using only canonical actions (same driver as the
/// session tests).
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

fn record_scripted(
    track: &TrackGeometry,
    config: SessionConfig,
    laps: u32,
    max_seconds: f64,
) -> (InputLog, Session) {
    let mut session = Session::new(track.clone(), config);
    let driver = MonzaDriver::new(track);
    let max_ticks = (max_seconds * 1000.0 / engine::TICK_MS as f64) as u64;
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
        compound: config.weather.starting_compound(config.compound),
        actions: actions_log,
    };
    (log, session)
}

fn place_session_car(
    session: &mut Session,
    track: &TrackGeometry,
    s_m: f64,
    d_m: f64,
    yaw_offset: f64,
    speed_ms: f64,
    gear: i8,
) {
    let frame = track.frame(s_m);
    let x = frame.x + frame.left_x * d_m;
    let z = frame.z + frame.left_z * d_m;
    let yaw = frame.tangent_z.atan2(frame.tangent_x) + yaw_offset;
    session.place_car(x, z, yaw, speed_ms, gear);
}

fn beyond_edge(track: &TrackGeometry, s_m: f64, side: f64, beyond_m: f64) -> f64 {
    let (left, right) = track.width_at(s_m);
    if side >= 0.0 {
        left + beyond_m
    } else {
        -(right + beyond_m)
    }
}

// ---------------------------------------------------------------------------
// Records and Ghosts
// ---------------------------------------------------------------------------

#[test]
fn valid_faster_lap_sets_record_and_ghost_and_ghost_log_replays_to_same_state() {
    let track = monza();
    let cfg = config(Preset::Advanced, WeatherPreset::Dry, Compound::Soft);
    let (log, session) = record_scripted(&track, cfg, 1, 180.0);
    let snapshot = session.snapshot();
    let lap_ms = snapshot.best_lap_ms.expect("a valid best lap");
    assert_eq!(snapshot.last_lap_ms, Some(lap_ms));
    assert!(!snapshot.last_lap_invalid);
    let sectors = snapshot.last_sector_times.expect("sector times");
    assert_eq!(sectors.iter().sum::<u64>(), lap_ms);

    let mut records = Records::default();
    assert!(records.get(TrackId::Monza, WeatherPreset::Dry).is_none());
    assert!(
        records
            .submit_lap(
                TrackId::Monza,
                WeatherPreset::Dry,
                true,
                lap_ms,
                sectors,
                &log
            )
            .expect("record stored")
    );
    let stored = records
        .get(TrackId::Monza, WeatherPreset::Dry)
        .expect("stored record");
    assert_eq!(stored.lap_ms, lap_ms);
    assert_eq!(stored.sector_ms, sectors);

    let raw_len = log.to_bytes().len();
    let compressed_len = stored.ghost.compressed_len();
    assert!(
        compressed_len < raw_len,
        "Ghost compression should shrink the log: {compressed_len} vs {raw_len} bytes"
    );
    let decoded = stored.ghost.to_log().expect("Ghost decompresses");
    assert_eq!(decoded, log, "Ghost round-trips the canonical input log");

    // Replaying the Ghost log headlessly reproduces the same lap time and
    // the same final simulation state and history as live driving.
    let live = session.replay_result();
    let replay = replay_session(&track, &decoded);
    assert_eq!(replay.last_lap_ms, Some(lap_ms));
    assert_eq!(replay.best_lap_ms, Some(lap_ms));
    assert_eq!(replay.ticks, live.ticks);
    assert_eq!(replay.final_state_hash, live.final_state_hash);
    assert_eq!(replay.final_state_hash, session.state_hash());
    assert_eq!(replay.history_hash, live.history_hash);
    assert_eq!(replay.laps_completed, 1);
    assert_eq!(replay.off_track_ticks, 0);

    println!(
        "measured: Monza Advanced Dry Soft scripted lap {lap_ms} ms, raw log {raw_len} bytes, Ghost {} bytes ({:.1}x smaller)",
        compressed_len,
        raw_len as f64 / compressed_len as f64
    );
}

#[test]
fn invalid_and_slower_laps_never_overwrite_the_record_or_ghost() {
    let track = monza();
    let cfg = config(Preset::Advanced, WeatherPreset::Dry, Compound::Soft);
    let (log, session) = record_scripted(&track, cfg, 1, 180.0);
    let snapshot = session.snapshot();
    let lap_ms = snapshot.best_lap_ms.expect("a valid best lap");
    let sectors = snapshot.last_sector_times.expect("sector times");

    let mut records = Records::default();
    assert!(
        records
            .submit_lap(
                TrackId::Monza,
                WeatherPreset::Dry,
                true,
                lap_ms,
                sectors,
                &log
            )
            .unwrap()
    );
    let original = records
        .get(TrackId::Monza, WeatherPreset::Dry)
        .unwrap()
        .clone();

    // An invalidated lap that is faster than the record is ignored outright.
    let invalid_lap = lap_ms - 5_000;
    let invalid_sectors = split_sectors(invalid_lap);
    assert!(
        !records
            .submit_lap(
                TrackId::Monza,
                WeatherPreset::Dry,
                false,
                invalid_lap,
                invalid_sectors,
                &log,
            )
            .unwrap()
    );
    assert_eq!(
        records.get(TrackId::Monza, WeatherPreset::Dry),
        Some(&original),
        "an invalid lap never replaces the record or its Ghost"
    );

    // A valid but slower lap leaves the record and Ghost untouched.
    let slower_lap = lap_ms + 1_000;
    assert!(
        !records
            .submit_lap(
                TrackId::Monza,
                WeatherPreset::Dry,
                true,
                slower_lap,
                split_sectors(slower_lap),
                &log,
            )
            .unwrap()
    );
    assert_eq!(
        records.get(TrackId::Monza, WeatherPreset::Dry),
        Some(&original)
    );

    // A mismatched sector total is refused and changes nothing.
    let bad_sectors = [sectors[0], sectors[1], sectors[2] + 1];
    assert!(matches!(
        records.submit_lap(
            TrackId::Monza,
            WeatherPreset::Dry,
            true,
            lap_ms - 1_000,
            bad_sectors,
            &log,
        ),
        Err(LogError::SectorSumMismatch { .. })
    ));
    assert_eq!(
        records.get(TrackId::Monza, WeatherPreset::Dry),
        Some(&original)
    );

    // A faster valid lap with a different Ghost log replaces both.
    let mut faster_log = log.clone();
    faster_log.actions.push(ActionState::default());
    let faster_lap = lap_ms - 1_500;
    let faster_sectors = [sectors[0] - 500, sectors[1], sectors[2] - 1_000];
    assert_eq!(faster_sectors.iter().sum::<u64>(), faster_lap);
    assert!(
        records
            .submit_lap(
                TrackId::Monza,
                WeatherPreset::Dry,
                true,
                faster_lap,
                faster_sectors,
                &faster_log,
            )
            .unwrap()
    );
    let replaced = records
        .get(TrackId::Monza, WeatherPreset::Dry)
        .expect("new record")
        .clone();
    assert_eq!(replaced.lap_ms, faster_lap);
    assert_eq!(replaced.sector_ms, faster_sectors);
    assert_ne!(replaced.ghost, original.ghost);
    assert_eq!(replaced.ghost.to_log().unwrap(), faster_log);
    assert_eq!(original.ghost.to_log().unwrap(), log);

    // The old slower lap can never overwrite the faster record again.
    assert!(
        !records
            .submit_lap(
                TrackId::Monza,
                WeatherPreset::Dry,
                true,
                lap_ms,
                sectors,
                &log,
            )
            .unwrap()
    );
    assert_eq!(
        records.get(TrackId::Monza, WeatherPreset::Dry),
        Some(&replaced)
    );
}

#[test]
fn invalidated_timed_session_lap_keeps_the_record_and_its_ghost() {
    let track = monza();
    let length = track.length_m();
    let cfg = config(Preset::Advanced, WeatherPreset::Dry, Compound::Soft);
    let (clean_log, clean_session) = record_scripted(&track, cfg, 1, 180.0);
    let lap_ms = clean_session.snapshot().best_lap_ms.unwrap();
    let sectors = clean_session.snapshot().last_sector_times.unwrap();
    let mut records = Records::default();
    assert!(
        records
            .submit_lap(
                TrackId::Monza,
                WeatherPreset::Dry,
                true,
                lap_ms,
                sectors,
                &clean_log
            )
            .unwrap()
    );
    let original = records
        .get(TrackId::Monza, WeatherPreset::Dry)
        .unwrap()
        .clone();

    // A short clean lap near the line becomes the session best.
    let mut session = Session::new(track.clone(), cfg);
    place_session_car(&mut session, &track, length - 30.0, 0.0, 0.0, 40.0, 6);
    let mut valid_lap_ms = None;
    for _ in 0..2_000 {
        session.tick(ActionState::default());
        let snap = session.snapshot();
        if snap.lap >= 2 {
            assert!(!snap.last_lap_invalid);
            valid_lap_ms = snap.last_lap_ms;
            assert_eq!(snap.best_lap_ms, valid_lap_ms);
            break;
        }
    }
    let valid_lap_ms = valid_lap_ms.expect("short valid lap completes");
    assert!(session.snapshot().best_lap_ms == Some(valid_lap_ms));

    // A faster lap that leaves the track before the line is invalidated: it is
    // reported as last_lap_ms but never as the session best, so the record
    // update path sees no new best and the stored record/Ghost stay unchanged.
    let edge = beyond_edge(&track, length - 10.0, -1.0, 2.0);
    place_session_car(&mut session, &track, length - 10.0, edge, 0.0, 45.0, 6);
    let mut invalid_lap_ms = None;
    for _ in 0..2_000 {
        session.tick(ActionState::default());
        let snap = session.snapshot();
        if snap.lap >= 3 && snap.last_lap_invalid {
            invalid_lap_ms = snap.last_lap_ms;
            assert!(
                invalid_lap_ms.unwrap() < valid_lap_ms,
                "the invalid lap is faster, so only invalidation keeps it out of best"
            );
            assert_eq!(
                snap.best_lap_ms,
                Some(valid_lap_ms),
                "session best is still the earlier valid lap, not the faster invalid lap"
            );
            // Even if someone submitted the last lap using its own flags, the
            // invalid flag keeps it out of the record table.
            assert!(
                !records
                    .submit_lap(
                        TrackId::Monza,
                        WeatherPreset::Dry,
                        !snap.last_lap_invalid,
                        snap.last_lap_ms.unwrap(),
                        snap.last_sector_times.unwrap_or_default(),
                        &clean_log,
                    )
                    .unwrap_or(false)
            );
            break;
        }
    }
    assert!(invalid_lap_ms.is_some(), "the off-track lap completes");
    assert_eq!(
        records.get(TrackId::Monza, WeatherPreset::Dry),
        Some(&original),
        "the stored record and Ghost survive an invalidated lap"
    );
}

#[test]
fn ghost_drives_alongside_without_colliding_or_changing_the_player_simulation() {
    let track = monza();
    let cfg = config(Preset::Advanced, WeatherPreset::Dry, Compound::Soft);
    let (ghost_log, recorded) = record_scripted(&track, cfg, 1, 180.0);
    let lap_ms = recorded.snapshot().best_lap_ms.expect("recorded best lap");
    let ghost_ticks = ghost_log.actions.len();
    assert!(ghost_ticks > 10_000);

    // (a) A parked player: both cars start on the same spot; the Ghost drives
    // the recorded lap through/away from the parked car and never moves it,
    // and the parked session is bit-identical to the same session with no Ghost.
    let mut with_ghost = Session::new(track.clone(), cfg);
    with_ghost.attach_ghost(&ghost_log).expect("Ghost attaches");
    let mut baseline = Session::new(track.clone(), cfg);
    let start = with_ghost.snapshot();
    let ghost_start = start.ghost.expect("Ghost snapshot at the start");
    assert_eq!((ghost_start.x, ghost_start.z), (start.x, start.z));
    assert_eq!(ghost_start.tick, 0);
    assert!(!ghost_start.finished);
    let mut saw_ghost_moving = false;
    for tick in 1..=ghost_ticks + 500 {
        with_ghost.tick(ActionState::default());
        baseline.tick(ActionState::default());
        let snap = with_ghost.snapshot();
        let base = baseline.snapshot();
        assert_eq!(
            with_ghost.state_hash(),
            baseline.state_hash(),
            "tick {tick}: the Ghost must not affect player state"
        );
        assert_eq!(with_ghost.history_hash(), baseline.history_hash());
        assert_eq!((snap.x, snap.z, snap.yaw), (base.x, base.z, base.yaw));
        assert_eq!(snap.speed_kmh, 0.0, "the parked player stays parked");
        assert_eq!(snap.lap, 1, "the parked player stays on lap 1");
        let ghost = snap.ghost.expect("Ghost snapshot");
        assert_eq!(ghost.tick, (tick as u64).min(ghost_ticks as u64));
        if ghost.s_m > 50.0 && !ghost.finished {
            saw_ghost_moving = true;
        }
        if tick < ghost_ticks {
            assert!(!ghost.finished);
            assert!(
                ghost.best_lap_ms.is_none(),
                "Ghost has not finished the recorded lap before its last action"
            );
        }
        if tick >= ghost_ticks {
            assert!(ghost.finished, "Ghost finishes when the log ends");
            assert_eq!(
                ghost.best_lap_ms,
                Some(lap_ms),
                "Ghost matches the recorded lap time"
            );
            assert_eq!(ghost.last_lap_ms, Some(lap_ms));
            assert_eq!(ghost.tick, ghost_ticks as u64);
        }
    }
    assert!(saw_ghost_moving, "Ghost drove its recorded lap");
    let finished = with_ghost.snapshot().ghost.expect("finished Ghost");
    assert_eq!(finished.best_lap_ms, Some(lap_ms));
    assert_eq!(
        baseline.snapshot().ghost,
        None,
        "the baseline session has no Ghost"
    );

    // (b) A driving player: identical scripted inputs with and without the
    // Ghost produce identical player state, history, lap and sector times.
    let driver = MonzaDriver::new(&track);
    let mut solo = Session::new(track.clone(), cfg);
    let mut shadowed = Session::new(track.clone(), cfg);
    shadowed.attach_ghost(&ghost_log).expect("Ghost attaches");
    for tick in 0..12_000u64 {
        let actions = driver.actions(&solo.snapshot(), &track);
        solo.tick(actions);
        shadowed.tick(actions);
        if tick % 500 == 0 {
            assert_eq!(solo.state_hash(), shadowed.state_hash());
            assert_eq!(solo.history_hash(), shadowed.history_hash());
            let ghost = shadowed.snapshot().ghost.expect("Ghost present");
            assert_eq!(ghost.tick, tick + 1);
        }
    }
    let solo_snap = solo.snapshot();
    let shadow_snap = shadowed.snapshot();
    assert_eq!(solo.state_hash(), shadowed.state_hash());
    assert_eq!(solo.history_hash(), shadowed.history_hash());
    assert_eq!(solo_snap.last_lap_ms, shadow_snap.last_lap_ms);
    assert_eq!(solo_snap.best_lap_ms, shadow_snap.best_lap_ms);
    assert_eq!(solo_snap.last_sector_times, shadow_snap.last_sector_times);
    assert!(shadow_snap.ghost.is_some());
}

#[test]
fn records_are_separate_per_circuit_and_weather_preset() {
    let mut records = Records::default();
    let mut expected = Vec::new();
    for (track_index, track) in TrackId::SHIPPED.iter().enumerate() {
        for (weather_index, weather) in WeatherPreset::ALL.iter().enumerate() {
            let lap_ms = 100_000 + track_index as u64 * 1_000 + weather_index as u64 * 100;
            let sectors = split_sectors(lap_ms);
            let log = idle_log(*track, *weather, 3 + track_index + weather_index);
            assert!(records.get(*track, *weather).is_none());
            assert!(
                records
                    .submit_lap(*track, *weather, true, lap_ms, sectors, &log)
                    .unwrap()
            );
            expected.push((*track, *weather, lap_ms, sectors, log));
        }
    }
    assert_eq!(records.best.len(), 15);
    for (track, weather, lap_ms, sectors, log) in &expected {
        let stored = records.get(*track, *weather).expect("stored slot");
        assert_eq!(stored.lap_ms, *lap_ms);
        assert_eq!(stored.sector_ms, *sectors);
        assert_eq!(&stored.ghost.to_log().unwrap(), log);
    }

    // Overwriting one slot leaves every other circuit and Weather preset as-is.
    let faster_lap = 95_000;
    let faster_sectors = split_sectors(faster_lap);
    let faster_log = idle_log(TrackId::Monza, WeatherPreset::Dry, 9);
    assert!(
        records
            .submit_lap(
                TrackId::Monza,
                WeatherPreset::Dry,
                true,
                faster_lap,
                faster_sectors,
                &faster_log,
            )
            .unwrap()
    );
    assert_eq!(
        records.best_lap_ms(TrackId::Monza, WeatherPreset::Dry),
        Some(faster_lap)
    );
    assert_eq!(
        records
            .get(TrackId::Monza, WeatherPreset::Dry)
            .unwrap()
            .ghost
            .to_log()
            .unwrap(),
        faster_log
    );
    for (track, weather, lap_ms, _, _) in &expected {
        if (*track, *weather) == (TrackId::Monza, WeatherPreset::Dry) {
            continue;
        }
        assert_eq!(records.best_lap_ms(*track, *weather), Some(*lap_ms));
    }

    // Mismatched log headers are refused without touching the table.
    let before = records.clone();
    assert!(matches!(
        records.submit_lap(
            TrackId::Monza,
            WeatherPreset::Dry,
            true,
            80_000,
            split_sectors(80_000),
            &idle_log(TrackId::Monza, WeatherPreset::LightRain, 4),
        ),
        Err(LogError::GhostWeatherMismatch { .. })
    ));
    assert_eq!(records, before);
}

#[test]
fn ghost_attaches_only_to_its_recorded_circuit_and_weather_preset() {
    let track = monza();
    let dry = config(Preset::Advanced, WeatherPreset::Dry, Compound::Soft);
    let mut session = Session::new(track, dry);
    assert!(session.snapshot().ghost.is_none());

    let wrong_weather = idle_log(TrackId::Monza, WeatherPreset::LightRain, 5);
    assert!(matches!(
        session.attach_ghost(&wrong_weather),
        Err(LogError::GhostWeatherMismatch {
            expected: WeatherPreset::Dry,
            found: WeatherPreset::LightRain
        })
    ));
    assert!(session.snapshot().ghost.is_none());

    let wrong_track = idle_log(TrackId::Monaco, WeatherPreset::Dry, 5);
    assert!(matches!(
        session.attach_ghost(&wrong_track),
        Err(LogError::GhostTrackMismatch {
            expected: TrackId::Monza,
            found: TrackId::Monaco
        })
    ));
    assert!(session.snapshot().ghost.is_none());

    let right = idle_log(TrackId::Monza, WeatherPreset::Dry, 5);
    session
        .attach_ghost(&right)
        .expect("matching Ghost attaches");
    let ghost = session.snapshot().ghost.expect("Ghost snapshot");
    assert_eq!(ghost.tick, 0);
    assert_eq!(ghost.last_lap_ms, None);
}

// ---------------------------------------------------------------------------
// Player profile round-trip, atomic writes and schema behaviour
// ---------------------------------------------------------------------------

fn profile_entries(dir: &Path) -> Vec<String> {
    let mut entries: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    entries.sort();
    entries
}

#[test]
fn profile_round_trip_keeps_records_ghosts_atomic_writes_and_schema_checks() {
    let temp = TempDir::new("records-roundtrip");
    let dir = temp.path().join("config");
    let mut profile = Profile::new("Yash").unwrap();
    assert_eq!(profile.schema_version, PROFILE_SCHEMA_VERSION);
    assert!(profile.records.best.is_empty());

    let log = idle_log(TrackId::Monza, WeatherPreset::Dry, 40);
    let sectors = [300, 250, 450];
    assert!(
        profile
            .records
            .submit_lap(
                TrackId::Monza,
                WeatherPreset::Dry,
                true,
                1_000,
                sectors,
                &log
            )
            .unwrap()
    );
    profile.save_to_dir(&dir).unwrap();
    assert_eq!(
        profile_entries(&dir),
        vec![PROFILE_FILE_NAME.to_string()],
        "no temporary or sidecar files are left behind"
    );
    let raw = fs::read_to_string(profile_path(&dir)).unwrap();
    assert!(raw.contains("\"schema_version\": 3"), "{raw}");
    assert!(raw.contains("\"records\""), "{raw}");
    assert!(raw.contains("\"ghost\""), "{raw}");
    assert!(raw.contains("\"zlib\""), "{raw}");

    let loaded = Profile::load_from_dir(&dir)
        .unwrap()
        .expect("profile with records loads");
    assert_eq!(loaded, profile);
    let record = loaded
        .records
        .get(TrackId::Monza, WeatherPreset::Dry)
        .expect("loaded record");
    assert_eq!(record.lap_ms, 1_000);
    assert_eq!(record.sector_ms, sectors);
    assert_eq!(record.ghost.to_log().unwrap(), log);

    // An older profile (schema 1) without records loads with empty records and
    // is upgraded to the current schema on the next save.
    let legacy_dir = temp.path().join("legacy");
    fs::create_dir_all(&legacy_dir).unwrap();
    let legacy = "{\n  \"schema_version\": 1,\n  \"name\": \"Yash\",\n  \"settings\": {\"camera\": \"t_cam\"}\n}\n";
    fs::write(profile_path(&legacy_dir), legacy).unwrap();
    let older = Profile::load_from_dir(&legacy_dir)
        .unwrap()
        .expect("older profile loads");
    assert_eq!(older.schema_version, PROFILE_SCHEMA_VERSION);
    assert!(older.records.best.is_empty());
    assert_eq!(older.settings.team, 0);
    older.save_to_dir(&legacy_dir).unwrap();
    let upgraded = fs::read_to_string(profile_path(&legacy_dir)).unwrap();
    assert!(upgraded.contains("\"schema_version\": 3"), "{upgraded}");
    assert!(upgraded.contains("\"records\""), "{upgraded}");
    assert!(upgraded.contains("\"career\": null"), "{upgraded}");

    // A newer profile schema version fails clearly and is never overwritten.
    let newer_dir = temp.path().join("newer");
    fs::create_dir_all(&newer_dir).unwrap();
    let future = "{\n  \"schema_version\": 4,\n  \"name\": \"Future\"\n}\n";
    fs::write(profile_path(&newer_dir), future).unwrap();
    assert!(matches!(
        Profile::load_from_dir(&newer_dir),
        Err(ProfileError::NewerSchema { found: 4, .. })
    ));
    assert!(
        profile
            .save_to_dir(&newer_dir)
            .unwrap_err()
            .to_string()
            .contains("left unchanged")
    );
    assert_eq!(
        fs::read_to_string(profile_path(&newer_dir)).unwrap(),
        future
    );

    // A records table from a newer records schema is refused on load and save.
    let newer_records_dir = temp.path().join("newer-records");
    fs::create_dir_all(&newer_records_dir).unwrap();
    let newer_records = format!(
        "{{\"schema_version\": 2, \"name\": \"Yash\", \"settings\": {{}}, \"records\": {{\"schema_version\": {}, \"best\": {{}}}}}}",
        RECORDS_SCHEMA_VERSION + 1
    );
    fs::write(profile_path(&newer_records_dir), &newer_records).unwrap();
    let err = Profile::load_from_dir(&newer_records_dir).unwrap_err();
    assert!(matches!(err, ProfileError::Invalid { .. }), "{err:?}");
    assert!(err.to_string().contains("newer"), "{err}");
    assert_eq!(
        fs::read_to_string(profile_path(&newer_records_dir)).unwrap(),
        newer_records
    );

    // A corrupt Ghost is refused on load and never overwritten.
    let corrupt_dir = temp.path().join("corrupt-ghost");
    fs::create_dir_all(&corrupt_dir).unwrap();
    let corrupt = "{\"schema_version\": 2, \"name\": \"Yash\", \"settings\": {}, \"records\": {\"schema_version\": 1, \"best\": {\"1:0\": {\"lap_ms\": 1000, \"sector_ms\": [300, 250, 450], \"ghost\": {\"zlib\": \"AAAA\"}}}}}";
    fs::write(profile_path(&corrupt_dir), corrupt).unwrap();
    let err = Profile::load_from_dir(&corrupt_dir).unwrap_err();
    assert!(matches!(err, ProfileError::Invalid { .. }), "{err:?}");
    assert!(err.to_string().contains("Ghost"), "{err}");
    assert_eq!(
        fs::read_to_string(profile_path(&corrupt_dir)).unwrap(),
        corrupt
    );

    // A newer profile object cannot be saved and leaves an existing file alone.
    let mut future_profile = Profile::new("Yash").unwrap();
    future_profile.schema_version = PROFILE_SCHEMA_VERSION + 1;
    let untouched_dir = temp.path().join("untouched");
    assert!(matches!(
        future_profile.save_to_dir(&untouched_dir),
        Err(ProfileError::NewerSchema { .. })
    ));
    assert!(!profile_path(&untouched_dir).exists());

    // A team index outside the ten fictional teams is refused.
    let mut bad_team = Profile::new("Yash").unwrap();
    bad_team.settings.team = 10;
    let team_dir = temp.path().join("bad-team");
    assert!(matches!(
        bad_team.save_to_dir(&team_dir),
        Err(ProfileError::Invalid { .. })
    ));
    assert!(!profile_path(&team_dir).exists());
}
