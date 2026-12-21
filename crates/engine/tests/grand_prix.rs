//! Seam 1: headless tests for Grand Prix Qualifying and the Grand Prix race
//! on the public engine API (out-lap and flying lap, Track limits
//! invalidation, seeded AI times, grid ordering and the race from the grid).

use std::path::Path;

use engine::ai::{AI_PACE_OFFSET_RANGE, RACE_CAR_COUNT};
use engine::car::{Compound, WeatherPreset};
use engine::input::{ActionState, Preset, SteeringCalibration};
use engine::qualifying::{
    AI_QUALIFYING_PACE_SCALE, QUALIFYING_START_PAST_EXIT_M, QUALIFYING_START_SPEED_KMH,
    QualifyingPhase, QualifyingResult, QualifyingSession, QualifyingSnapshot,
};
use engine::race::{AiDifficulty, RaceConfig, RaceDistance, RacePhase, RaceSession, RaceSnapshot};
use engine::track::{TrackGeometry, TrackPack};

const SHIPPED_TRACKS: [&str; 5] = ["monza", "suzuka", "monaco", "cota", "buddh"];

fn load_track(name: &str) -> TrackGeometry {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../data/tracks/{name}.json"));
    let pack = TrackPack::load(&path).expect("the shipped track pack loads and validates");
    TrackGeometry::new(pack)
}

fn config(preset: Preset, difficulty: AiDifficulty, distance: RaceDistance) -> RaceConfig {
    RaceConfig {
        preset,
        calibration: SteeringCalibration::X,
        substeps: 4,
        seed: 130,
        weather: WeatherPreset::Dry,
        compound: Compound::Medium,
        distance,
        difficulty,
        team: 0,
        grid_slot: 20,
    }
}

fn throttle(_snap: &QualifyingSnapshot) -> ActionState {
    ActionState::default().with(ActionState::THROTTLE, true)
}

/// Ticks Qualifying with `actions` until `done` holds; returns the final snapshot.
fn tick_until(
    qualifying: &mut QualifyingSession,
    actions: impl Fn(&QualifyingSnapshot) -> ActionState,
    mut done: impl FnMut(&QualifyingSnapshot) -> bool,
) -> QualifyingSnapshot {
    for _ in 0..300_000 {
        let snap = qualifying.snapshot();
        if done(&snap) {
            return snap;
        }
        qualifying.tick(actions(&snap));
    }
    panic!("Qualifying did not reach the expected state in 600 s of simulation");
}

/// Drives the out-lap in about a second: places the player 40 m before the
/// line on the centreline and holds throttle until the phase becomes FlyingLap.
fn finish_out_lap_quickly(qualifying: &mut QualifyingSession) -> QualifyingSnapshot {
    let length = qualifying.track().length_m();
    qualifying.place_player(length - 40.0, 0.0, 0.0, 30.0, 3);
    let snap = tick_until(qualifying, throttle, |snap| {
        snap.phase == QualifyingPhase::FlyingLap
    });
    assert_eq!(snap.phase, QualifyingPhase::FlyingLap);
    snap
}

/// Finishes the flying lap in a few seconds: places the player `distance_m`
/// before the line at lateral offset `d_m` at 30 m/s in third gear and holds
/// throttle until Qualifying ends.
fn finish_flying_lap_quickly(
    qualifying: &mut QualifyingSession,
    distance_m: f64,
    d_m: f64,
) -> QualifyingSnapshot {
    let length = qualifying.track().length_m();
    qualifying.place_player(length - distance_m, d_m, 0.0, 30.0, 3);
    tick_until(qualifying, throttle, |snap| snap.phase.is_finished())
}

fn times_in_order(result: &QualifyingResult) -> Vec<Option<u64>> {
    result.entries.iter().map(|entry| entry.time_ms).collect()
}

// ---------------------------------------------------------------------------
// Scripted Beginner test driver for the player's car (same pure-pursuit
// steering along the racing line as `tests/race.rs`): throttle held and
// braking assist, automatic gearbox, Active Aero and energy automatic.
// ---------------------------------------------------------------------------

const DRIVER_LOOKAHEAD_S: f64 = 0.45;
const DRIVER_LOOKAHEAD_MIN_M: f64 = 7.0;
const DRIVER_LOOKAHEAD_MAX_M: f64 = 24.0;
const DRIVER_STEER_DEADBAND: f64 = 0.03;
const BEGINNER_LINE_USAGE: f64 = 0.75;

struct ScriptedPlayer {
    offsets: Vec<f64>,
    frame_s: Vec<f64>,
    length_m: f64,
}

impl ScriptedPlayer {
    fn new(track: &TrackGeometry) -> Self {
        let pack = track.pack();
        let frames = track.samples().frames();
        Self {
            offsets: pack
                .racing_line
                .offset_m
                .iter()
                .map(|offset| offset * BEGINNER_LINE_USAGE)
                .collect(),
            frame_s: frames.iter().map(|frame| frame.s_m).collect(),
            length_m: track.length_m(),
        }
    }

    fn racing_offset(&self, s_m: f64) -> f64 {
        let s = s_m.rem_euclid(self.length_m);
        let index = self.frame_s.partition_point(|&station| station <= s);
        let index = if index == 0 { 0 } else { index - 1 };
        let next = (index + 1) % self.offsets.len();
        let s0 = self.frame_s[index];
        let s1 = self.frame_s[next];
        let span = if next == 0 {
            self.length_m - s0
        } else {
            s1 - s0
        };
        let t = if span > 0.0 {
            ((s - s0) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.offsets[index] + (self.offsets[next] - self.offsets[index]) * t
    }

    fn actions(&self, snap: &QualifyingSnapshot, track: &TrackGeometry) -> ActionState {
        let player = &snap.player;
        let mut actions = ActionState::default();
        let speed = player.speed_kmh / 3.6;
        let lookahead =
            (DRIVER_LOOKAHEAD_S * speed).clamp(DRIVER_LOOKAHEAD_MIN_M, DRIVER_LOOKAHEAD_MAX_M);
        let target_s = player.s_m + lookahead;
        let frame = track.frame(target_s);
        let offset = self.racing_offset(target_s);
        let tx = frame.x + frame.left_x * offset;
        let tz = frame.z + frame.left_z * offset;
        let dx = tx - player.x;
        let dz = tz - player.z;
        let (sin_yaw, cos_yaw) = player.yaw.sin_cos();
        let x_t = dx * cos_yaw + dz * sin_yaw;
        let y_t = -dx * sin_yaw + dz * cos_yaw;
        let eta = y_t.atan2(x_t);
        let curvature = 2.0 * eta.sin() / lookahead;
        let desired_angle = (engine::car::SPEC_WHEELBASE_M * curvature).atan();
        let desired = (desired_angle / player.steer_lock_rad.max(1e-6)).clamp(-1.0, 1.0);
        if desired > player.steer_input + DRIVER_STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_LEFT, true);
        } else if desired < player.steer_input - DRIVER_STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_RIGHT, true);
        }
        actions.with(ActionState::THROTTLE, true)
    }
}

// ---------------------------------------------------------------------------
// Qualifying start, out-lap and flying lap
// ---------------------------------------------------------------------------

#[test]
fn qualifying_starts_on_track_past_the_pit_exit_on_every_circuit() {
    for name in SHIPPED_TRACKS {
        let track = load_track(name);
        let mut qualifying = QualifyingSession::new(
            track.clone(),
            config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short),
        );
        let snap = qualifying.snapshot();
        let start_s = (track.pack().pit_lane.exit_s_m + QUALIFYING_START_PAST_EXIT_M)
            .rem_euclid(track.length_m());
        assert_eq!(
            snap.phase,
            QualifyingPhase::OutLap,
            "{name}: starts on the out-lap"
        );
        assert_eq!(snap.player.lap, 1, "{name}: the out-lap is lap 1");
        assert!(!snap.player.off_track, "{name}: starts on the track");
        assert_eq!(
            snap.player.pit_phase,
            engine::session::PitPhase::OnTrack,
            "{name}: starts on the circuit, not in the pit lane"
        );
        assert!(
            track.is_on_track(snap.player.s_m, snap.player.d_m),
            "{name}: start point {} is on the track ribbon",
            snap.player.s_m
        );
        assert!(
            (snap.player.s_m - start_s).abs() < 5.0,
            "{name}: starts past the pit exit at {start_s} m, got {} m",
            snap.player.s_m
        );
        assert!(
            (snap.player.speed_kmh - QUALIFYING_START_SPEED_KMH).abs() < 0.5,
            "{name}: rolls at the pit lane limit ({} km/h), got {} km/h",
            QUALIFYING_START_SPEED_KMH,
            snap.player.speed_kmh
        );
        // The 20-car classification before any line crossing: the player has
        // no time yet and sits last; the 19 AI cars have ascending times.
        let entries = snap.result.entries;
        assert_eq!(entries.len(), RACE_CAR_COUNT);
        assert!(entries[19].is_player, "{name}: player is provisional P20");
        assert_eq!(snap.result.player_position(), 20);
        assert_eq!(entries[19].time_ms, None);
        assert_eq!(snap.result.grid[19], 0);
        let mut previous = 0u64;
        for entry in &entries[..19] {
            assert!(!entry.is_player, "{name}: AI entries fill P1..P19");
            let time = entry.time_ms.expect("every AI car posts a time");
            assert!(time >= previous, "{name}: AI times ascend in grid order");
            assert!(!entry.name.is_empty() && !entry.team_name.is_empty());
            previous = time;
        }
        // Rolling start with throttle: the car accelerates and stays on track.
        for _ in 0..100 {
            let snap = qualifying.snapshot();
            qualifying.tick(throttle(&snap));
        }
        let snap = qualifying.snapshot();
        assert!(
            snap.player.speed_kmh > QUALIFYING_START_SPEED_KMH + 1.0,
            "{name}: throttle accelerates the rolling car, got {} km/h",
            snap.player.speed_kmh
        );
        assert!(
            !snap.player.off_track,
            "{name}: still on track 0.2 s after the start"
        );
    }
}

#[test]
fn qualifying_full_out_lap_and_flying_lap_times_only_the_flying_lap() {
    let track = load_track("monza");
    let mut qualifying = QualifyingSession::new(
        track.clone(),
        config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short),
    );
    let driver = ScriptedPlayer::new(&track);
    let mut out_lap_ms = None;
    let mut flying_clock_at_start = 0u64;
    let mut ticks = 0u32;
    loop {
        let snap = qualifying.snapshot();
        if snap.phase == QualifyingPhase::FlyingLap && out_lap_ms.is_none() {
            out_lap_ms = snap.player.last_lap_ms;
            flying_clock_at_start = snap.player.current_lap_ms;
            // The out-lap is recorded by the timed session but never counts.
            assert!(out_lap_ms.expect("the out-lap has a lap time") > 20_000);
            assert_eq!(
                snap.result.player_time_ms, None,
                "only the flying lap counts"
            );
            assert_eq!(snap.result.player_position(), 20);
        }
        if snap.phase.is_finished() {
            break;
        }
        assert!(!snap.player.off_track, "the scripted out-lap is clean");
        let actions = driver.actions(&snap, &track);
        qualifying.tick(actions);
        ticks += 1;
        assert!(ticks < 300_000, "a full out-lap and flying lap complete");
    }
    let snap = qualifying.snapshot();
    let result = snap.result;
    let out_lap_ms = out_lap_ms.expect("the out-lap completed");
    assert!(
        flying_clock_at_start < 1_000,
        "the flying-lap clock restarts at the line, got {flying_clock_at_start} ms"
    );
    let flying_ms = result
        .player_flying_lap_ms
        .expect("the flying lap time as driven is kept");
    assert_eq!(result.player_time_ms, Some(flying_ms));
    assert_eq!(Some(flying_ms), snap.player.last_lap_ms);
    assert!(!result.player_lap_invalid, "a clean flying lap counts");
    assert!(
        flying_ms > 70_000,
        "a full Monza flying lap takes over 70 s, got {flying_ms} ms"
    );
    assert_ne!(flying_ms, out_lap_ms, "only the flying lap counts");
    // The classification is the 20 cars sorted by flying-lap time.
    let times = times_in_order(&result);
    let mut previous: Option<u64> = None;
    for time in &times {
        if let Some(time) = *time
            && let Some(previous) = previous
        {
            assert!(time >= previous, "entries ascend by time: {times:?}");
        }
        previous = *time;
    }
    let position = usize::from(result.player_position());
    assert_eq!(
        result.grid[position - 1],
        0,
        "the player sits at his time's slot"
    );
    let entry = result.entry_for(0).expect("player entry exists");
    assert_eq!(entry.position as usize, position);
    assert_eq!(entry.time_ms, Some(flying_ms));
    assert_eq!(entry.team_name, "Asterion Motorsport");
    // The session is frozen once the flying lap is complete.
    let tick = snap.tick;
    let hash_before = qualifying.result();
    for _ in 0..50 {
        let snap = qualifying.snapshot();
        qualifying.tick(throttle(&snap));
    }
    assert_eq!(
        qualifying.snapshot().tick,
        tick,
        "Qualifying stops at the flag"
    );
    assert_eq!(qualifying.result(), hash_before);
}

#[test]
fn invalidated_flying_lap_gives_no_time_and_last_on_grid() {
    let track = load_track("monza");
    let race_config = config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short);
    let mut qualifying = QualifyingSession::new(track.clone(), race_config);
    finish_out_lap_quickly(&mut qualifying);
    // Flying lap off track on the right of the main straight before the line:
    // the right barrier is 12 m out and the track limit boundary is 7.5 m, so
    // 9.5 m right is off the track and clear of the wall. Throttle takes the
    // car across the line.
    let length = track.length_m();
    qualifying.place_player(length - 70.0, -9.5, 0.0, 80.0 / 3.6, 3);
    let mut saw_invalid = false;
    let snap = tick_until(&mut qualifying, throttle, |snap| {
        saw_invalid |= snap.player.lap_invalid;
        snap.phase.is_finished()
    });
    assert!(
        saw_invalid,
        "leaving the track raises lap_invalid on the flying lap"
    );
    let result = snap.result;
    assert!(
        result.player_lap_invalid,
        "the flying lap is recorded as invalid"
    );
    assert_eq!(
        result.player_time_ms, None,
        "an invalidated lap gives no time"
    );
    let driven = result
        .player_flying_lap_ms
        .expect("the invalidated flying lap time as driven is kept");
    assert!(driven > 500, "the invalidated lap crossed the line");
    assert_eq!(result.player_position(), 20, "no time is classified last");
    assert_eq!(result.grid[19], 0);
    let player = result.entry_for(0).expect("player entry exists");
    assert_eq!(player.position, 20);
    assert_eq!(player.time_ms, None);
    assert!(player.is_player);
    // Every AI car has a valid time ahead of the player.
    for entry in &result.entries[..19] {
        assert!(entry.time_ms.is_some(), "AI car {} has a time", entry.car);
    }
    // The race built from this classification starts the player last.
    let race = RaceSession::new_from_qualifying(track.clone(), race_config, &result);
    let race_snap = race.snapshot();
    assert_eq!(race_snap.order[19], 0, "the player starts P20 on the grid");
    assert_eq!(race_snap.cars[0].index, 0);
    let slot20 = track
        .pack()
        .grid_slots
        .iter()
        .find(|slot| slot.slot == 20)
        .expect("Monza has 20 grid slots");
    assert!(
        (race_snap.cars[0].s_m - slot20.s_m).abs() < 2.0,
        "the player's car is placed on grid slot 20 ({} m), got {} m",
        slot20.s_m,
        race_snap.cars[0].s_m
    );
}

#[test]
fn out_lap_excursion_does_not_invalidate_a_clean_flying_lap() {
    let track = load_track("monza");
    let mut qualifying = QualifyingSession::new(
        track.clone(),
        config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short),
    );
    // Out-lap start off the right edge of the main straight: Beginner's
    // automatic off-track recovery returns the car to the centreline before
    // the line, so the out-lap is recorded invalid but the flying lap starts
    // clean.
    let length = track.length_m();
    qualifying.place_player(length - 70.0, -9.5, 0.0, 80.0 / 3.6, 3);
    let mut out_lap_invalid = false;
    let flying = tick_until(&mut qualifying, throttle, |snap| {
        out_lap_invalid |= snap.player.lap_invalid;
        snap.phase == QualifyingPhase::FlyingLap
    });
    assert!(out_lap_invalid, "the out-lap itself went off track");
    assert!(
        !flying.player.lap_invalid,
        "the flying lap starts clean once the car is back on track at the line"
    );
    let snap = finish_flying_lap_quickly(&mut qualifying, 60.0, 0.0);
    assert!(
        snap.result.player_time_ms.is_some() && !snap.result.player_lap_invalid,
        "a clean flying lap counts even after an out-lap excursion"
    );
}

#[test]
fn valid_flying_lap_sets_the_grid_slot_and_both_schemes_finish_qualifying() {
    for preset in [Preset::Beginner, Preset::Advanced] {
        let track = load_track("monza");
        let race_config = config(preset, AiDifficulty::Pro, RaceDistance::Short);
        let mut qualifying = QualifyingSession::new(track.clone(), race_config);
        let out_snap = finish_out_lap_quickly(&mut qualifying);
        assert_eq!(out_snap.result.player_time_ms, None);
        // A clean short flying lap on the centreline: faster than every AI
        // time, so the player takes pole.
        let snap = finish_flying_lap_quickly(&mut qualifying, 60.0, 0.0);
        let result = snap.result;
        let time = result
            .player_time_ms
            .unwrap_or_else(|| panic!("{preset:?}: a valid flying lap sets a time"));
        assert!(!result.player_lap_invalid);
        assert!(
            time > 500 && time < 10_000,
            "short clean lap took {time} ms"
        );
        assert_eq!(
            result.player_position(),
            1,
            "{preset:?}: fastest time takes pole"
        );
        assert_eq!(result.grid[0], 0);
        assert_eq!(result.entries[0].car, 0);
        assert!(result.entries[0].is_player);
        assert_eq!(result.entries[0].time_ms, Some(time));
        let ai_fastest = result.entries[1].time_ms.expect("P2 is an AI car");
        assert!(
            time < ai_fastest,
            "the player's time sorts ahead of the AI times"
        );
        let race = RaceSession::new_from_qualifying(track.clone(), race_config, &result);
        assert_eq!(race.snapshot().order[0], 0, "{preset:?}: pole starts P1");
    }
}

// ---------------------------------------------------------------------------
// Generated AI times and the grid
// ---------------------------------------------------------------------------

#[test]
fn identical_seeds_reproduce_identical_grids_and_other_seeds_differ() {
    let track = load_track("monza");
    for difficulty in AiDifficulty::ALL {
        let race_config = config(Preset::Beginner, difficulty, RaceDistance::Short);
        let first = QualifyingSession::new(track.clone(), race_config).result();
        let second = QualifyingSession::new(track.clone(), race_config).result();
        assert_eq!(
            first, second,
            "{difficulty:?}: same seed gives the identical grid"
        );
        let mut other_config = race_config;
        other_config.seed = 131;
        let other = QualifyingSession::new(track.clone(), other_config).result();
        assert_ne!(
            times_in_order(&first),
            times_in_order(&other),
            "{difficulty:?}: a different seed changes the seeded AI times"
        );
        assert_eq!(first.grid.len(), RACE_CAR_COUNT);
        assert_eq!(
            first.entries[19].car, 0,
            "{difficulty:?}: player without a time is P20"
        );
    }
}

#[test]
fn grid_sorts_all_twenty_cars_by_qualifying_time() {
    let track = load_track("monza");
    for seed in [1u64, 7, 130, 131, 9_999] {
        let mut race_config = config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short);
        race_config.seed = seed;
        let result = QualifyingSession::new(track.clone(), race_config).result();
        let mut cars: Vec<u8> = result.grid.to_vec();
        cars.sort_unstable();
        assert_eq!(
            cars,
            (0u8..RACE_CAR_COUNT as u8).collect::<Vec<_>>(),
            "seed {seed}: the grid holds each of the 20 cars once"
        );
        for (rank, entry) in result.entries.iter().enumerate() {
            assert_eq!(entry.position as usize, rank + 1, "positions are 1..=20");
            assert_eq!(entry.car, result.grid[rank], "entries and grid agree");
            assert_eq!(result.entry_for(entry.car), Some(entry));
        }
        // AI times never decrease down the grid; the player without a time
        // is last.
        let ai_times: Vec<u64> = result.entries[..19]
            .iter()
            .map(|entry| entry.time_ms.expect("AI car has a time"))
            .collect();
        let mut sorted = ai_times.clone();
        sorted.sort_unstable();
        assert_eq!(ai_times, sorted, "seed {seed}: the grid is ordered by time");
        assert!(result.entries[19].is_player);
        // Each AI entry carries its roster driver and team.
        let field = engine::roster::ai_field(0);
        for entry in &result.entries[..19] {
            let driver = field
                .iter()
                .find(|driver| driver.name == entry.name)
                .unwrap_or_else(|| panic!("seed {seed}: {} is in the AI field", entry.name));
            assert_eq!(entry.team, driver.team);
            assert_eq!(
                entry.team_name,
                engine::roster::selected_team(driver.team).name
            );
        }
    }
}

#[test]
fn ai_times_follow_difficulty_pace_form_spread_compounds_and_weather() {
    let track = load_track("monza");
    let reference_s = track.pack().racing_line.speed_model.estimated_lap_time_s;
    let mut ranges = Vec::new();
    for difficulty in AiDifficulty::ALL {
        let race_config = config(Preset::Beginner, difficulty, RaceDistance::Short);
        let result = QualifyingSession::new(track.clone(), race_config).result();
        let times: Vec<u64> = result.entries[..19]
            .iter()
            .map(|entry| entry.time_ms.expect("AI car has a time"))
            .collect();
        let min = *times.iter().min().expect("19 times");
        let max = *times.iter().max().expect("19 times");
        ranges.push((difficulty, min, max));
        // Each generated time sits on the difficulty's pace curve: ideal lap
        // time times the calibration, divided by base pace and grip, with the
        // seeded pace offset (±0.2 %) and lap form spread (±spread).
        let grip = Compound::Soft.grip_scale() * WeatherPreset::Dry.grip_scale();
        let center = reference_s * AI_QUALIFYING_PACE_SCALE / (difficulty.base_pace() * grip);
        let tolerance = AI_PACE_OFFSET_RANGE + difficulty.lap_form_spread() + 1e-4;
        for &time in &times {
            let ratio = (time as f64 / 1000.0) / center;
            assert!(
                (ratio - 1.0).abs() <= tolerance,
                "{difficulty:?}: {:.3} s is outside {tolerance:.4} of the {:.3} s pace centre",
                time as f64 / 1000.0,
                center
            );
        }
    }
    // Every car of a higher AI difficulty is faster than every car of the
    // next lower difficulty, and Legend is tighter than Rookie.
    for pair in ranges.windows(2) {
        let (slower, slow_min, slow_max) = pair[0];
        let (faster, fast_min, fast_max) = pair[1];
        assert!(
            slow_min > fast_max,
            "{slower:?} ({slow_min}..{slow_max} ms) is slower than {faster:?} ({fast_min}..{fast_max} ms)"
        );
    }
    let (rookie, rookie_min, rookie_max) = ranges[0];
    let (legend, legend_min, legend_max) = ranges[3];
    assert!(
        (legend_max - legend_min) < (rookie_max - rookie_min) / 3,
        "{legend:?} spread {} ms is far tighter than {rookie:?} spread {} ms",
        legend_max - legend_min,
        rookie_max - rookie_min
    );
    // Dry starting Compounds: Short runs Soft, Standard runs Medium, so the
    // generated Standard times are slower for the same difficulty and seed.
    let short = QualifyingSession::new(
        track.clone(),
        config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short),
    )
    .result();
    let standard = QualifyingSession::new(
        track.clone(),
        config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Standard),
    )
    .result();
    let short_fastest = short.entries[0].time_ms.expect("AI time");
    let standard_fastest = standard.entries[0].time_ms.expect("AI time");
    assert!(
        standard_fastest > short_fastest,
        "Medium (Standard) is slower than Soft (Short): {standard_fastest} vs {short_fastest}"
    );
    // Wet Weather presets force slower Compounds: Light rain < Heavy rain.
    let mut light_config = config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short);
    light_config.weather = WeatherPreset::LightRain;
    let light = QualifyingSession::new(track.clone(), light_config).result();
    let mut heavy_config = light_config;
    heavy_config.weather = WeatherPreset::HeavyRain;
    let heavy = QualifyingSession::new(track.clone(), heavy_config).result();
    let light_fastest = light.entries[0].time_ms.expect("AI time");
    let heavy_fastest = heavy.entries[0].time_ms.expect("AI time");
    assert!(
        heavy_fastest > light_fastest && light_fastest > short_fastest,
        "Dry {short_fastest} < Light rain {light_fastest} < Heavy rain {heavy_fastest}"
    );
}

// ---------------------------------------------------------------------------
// Grand Prix race from the Qualifying grid
// ---------------------------------------------------------------------------

#[test]
fn grand_prix_race_starts_from_the_qualifying_grid_with_same_weather_and_compounds() {
    let track = load_track("monza");
    // Light rain, Standard Race distance, Pro, Boreal Racing (team 1).
    let mut wet_config = config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Standard);
    wet_config.weather = WeatherPreset::LightRain;
    wet_config.team = 1;
    let mut qualifying = QualifyingSession::new(track.clone(), wet_config);
    finish_out_lap_quickly(&mut qualifying);
    let result = finish_flying_lap_quickly(&mut qualifying, 60.0, 0.0).result;
    assert_eq!(result.player_position(), 1, "short valid lap takes pole");
    let mut race = RaceSession::new_from_qualifying(track.clone(), wet_config, &result);
    assert_eq!(race.total_laps(), 5, "Standard Race distance is 5 laps");
    let race_config = race.config();
    assert_eq!(race_config.weather, WeatherPreset::LightRain);
    assert_eq!(race_config.difficulty, AiDifficulty::Pro);
    assert_eq!(race_config.team, 1);
    assert_eq!(race_config.compound, Compound::Intermediate);
    let snap = race.snapshot();
    assert_eq!(snap.weather, WeatherPreset::LightRain);
    assert_eq!(snap.difficulty, AiDifficulty::Pro);
    assert_eq!(snap.cars.len(), RACE_CAR_COUNT);
    for car in &snap.cars {
        assert_eq!(
            car.compound,
            Compound::Intermediate,
            "Light rain fits intermediates"
        );
    }
    // Every car holds its Qualifying grid slot: P1 is on grid slot 1, P2 on
    // slot 2, and so on, for the player and all 19 AI cars.
    assert_grid_matches_qualifying(&track, &race, &result);
    assert_eq!(
        snap.order, result.grid,
        "the starting order is the Qualifying grid"
    );
    // The race runs its normal start sequence from that grid.
    let finished = tick_race_until(&mut race, |snap| snap.phase == RacePhase::Racing);
    assert_eq!(
        finished.phase,
        RacePhase::Racing,
        "lights out starts the race"
    );
    assert_eq!(finished.total_laps, 5);
    assert_eq!(finished.cars.len(), RACE_CAR_COUNT);

    // Dry Standard: the player's Hard choice is fitted to the player, the AI
    // keeps its Medium Compound rule, and the grid is still the Qualifying
    // order (not the Quick Race pace order).
    let mut dry_config = config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Standard);
    dry_config.compound = Compound::Hard;
    dry_config.team = 3;
    let mut qualifying = QualifyingSession::new(track.clone(), dry_config);
    finish_out_lap_quickly(&mut qualifying);
    let result = finish_flying_lap_quickly(&mut qualifying, 60.0, 0.0).result;
    let race = RaceSession::new_from_qualifying(track.clone(), dry_config, &result);
    let snap = race.snapshot();
    assert_eq!(snap.weather, WeatherPreset::Dry);
    assert_eq!(
        snap.cars[0].compound,
        Compound::Hard,
        "player's chosen dry Compound"
    );
    for car in &snap.cars[1..] {
        assert_eq!(
            car.compound,
            Compound::Medium,
            "Standard AI starts on Medium"
        );
    }
    assert_eq!(snap.cars[0].team_name, "Verdant Competition");
    assert_eq!(snap.cars[0].team, 3);
    assert_grid_matches_qualifying(&track, &race, &result);
    assert_eq!(snap.order, result.grid);

    // Dry Short: AI starts on Soft.
    let short_config = config(Preset::Beginner, AiDifficulty::Expert, RaceDistance::Short);
    let mut qualifying = QualifyingSession::new(track.clone(), short_config);
    finish_out_lap_quickly(&mut qualifying);
    let result = finish_flying_lap_quickly(&mut qualifying, 60.0, 0.0).result;
    let race = RaceSession::new_from_qualifying(track.clone(), short_config, &result);
    let snap = race.snapshot();
    assert_eq!(snap.total_laps, 3);
    assert_eq!(snap.difficulty, AiDifficulty::Expert);
    for car in &snap.cars[1..] {
        assert_eq!(car.compound, Compound::Soft, "Short AI starts on Soft");
    }
    assert_grid_matches_qualifying(&track, &race, &result);
}

/// True when race snapshot `snap` has the player and all 19 AI cars on the
/// circuit grid slot of their Qualifying position.
fn assert_grid_matches_qualifying(
    track: &TrackGeometry,
    race: &RaceSession,
    result: &QualifyingResult,
) {
    let snap = race.snapshot();
    for entry in &result.entries {
        let car = &snap.cars[usize::from(entry.car)];
        let slot = track
            .pack()
            .grid_slots
            .iter()
            .find(|slot| slot.slot == entry.position)
            .expect("the grid slot exists on the pack");
        assert!(
            (car.s_m - slot.s_m).abs() < 2.5,
            "car {} ({} place) should start on grid slot {} at {:.1} m, got {:.1} m",
            entry.car,
            entry.position,
            entry.position,
            slot.s_m,
            car.s_m
        );
    }
}

fn tick_race_until(race: &mut RaceSession, done: impl Fn(&RaceSnapshot) -> bool) -> RaceSnapshot {
    for _ in 0..30_000 {
        let snap = race.snapshot();
        if done(&snap) {
            return snap;
        }
        race.tick(ActionState::default());
    }
    panic!("the race did not reach the expected state");
}
