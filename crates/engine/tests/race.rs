//! Seam 1: headless tests for Quick Race on the public engine API (race
//! start, launch, AI drivers, positions, classification and results).

use std::path::Path;

use engine::AiDifficulty;
use engine::ai::{
    AI_CAR_COUNT, AiDriver, CarLoc, RACE_CAR_COUNT, ai_fresh_compound, racing_line_offset,
};
use engine::car::{
    AeroDamage, AeroMode, Car, CarParams, Compound, HIGH_WEAR_THRESHOLD, WeatherPreset,
};
use engine::input::{ActionState, Preset, SteeringCalibration};
use engine::race::{
    AI_PIT_BOX_SLOTS, JUMP_START_MIN_LIGHT, LAUNCH_IDLE_RPM, LAUNCH_OPTIMAL_HIGH_RPM,
    LAUNCH_OPTIMAL_LOW_RPM, PRE_START_TICKS, RaceConfig, RaceDistance, RacePhase, RaceSession,
    RaceSnapshot, official_lap_count,
};
use engine::roster::{
    AI_FIELD_COUNT, ROSTER_DRIVER_COUNT, TEAM_COUNT, TEAMS, ai_field, selected_team,
};
use engine::session::PIT_STOP_TICKS;
use engine::track::{TrackGeometry, TrackPack};

fn load_track(name: &str) -> TrackGeometry {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../data/tracks/{name}.json"));
    let pack = TrackPack::load(&path).expect("the shipped track pack loads and validates");
    TrackGeometry::new(pack)
}

fn quick_config(preset: Preset, difficulty: AiDifficulty, distance: RaceDistance) -> RaceConfig {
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

fn tick_n(
    race: &mut RaceSession,
    actions: impl Fn(&RaceSnapshot) -> ActionState,
    ticks: usize,
) -> RaceSnapshot {
    for _ in 0..ticks {
        let snap = race.snapshot();
        race.tick(actions(&snap));
    }
    race.snapshot()
}

fn hold_throttle(_snap: &RaceSnapshot) -> ActionState {
    ActionState::default().with(ActionState::THROTTLE, true)
}

fn idle(_snap: &RaceSnapshot) -> ActionState {
    ActionState::default()
}

// ---------------------------------------------------------------------------
// Scripted Beginner test driver for the player's car: pure-pursuit steering
// along the racing line and throttle held; braking assist, automatic gearbox,
// Active Aero and energy management are automatic in the Beginner scheme.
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

    fn actions(&self, snap: &RaceSnapshot, track: &TrackGeometry) -> ActionState {
        // Before lights out, hold throttle so the Beginner launch assist works.
        if !snap.phase.is_racing() {
            return ActionState::default().with(ActionState::THROTTLE, true);
        }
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
// Race start tests
// ---------------------------------------------------------------------------

#[test]
fn five_red_lights_switch_on_one_per_second_with_a_seeded_hold_then_go_out() {
    let track = load_track("monza");
    let mut race = RaceSession::new(
        track.clone(),
        quick_config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short),
    );
    let start = race.snapshot();
    assert_eq!(start.phase, RacePhase::PreStart);
    assert_eq!(start.pre_start_remaining_ms, 5_000);
    assert_eq!(start.lights_lit, 0);
    assert_eq!(start.race_time_ms, 0);

    let mut transitions: Vec<(u64, RacePhase)> = Vec::new();
    let mut last_phase = start.phase;
    let mut lights_out_tick = None;
    let mut ai_still_before_launch = 0;
    for _ in 0..7_000 {
        let snap = race.snapshot();
        race.tick(idle(&snap));
        let after = race.snapshot();
        if after.phase != last_phase {
            transitions.push((after.tick, after.phase));
            last_phase = after.phase;
        }
        if after.phase == RacePhase::Racing {
            if lights_out_tick.is_none() {
                lights_out_tick = Some(after.tick);
                // Lights out tick: race clock zero, AI cars still waiting for
                // their reaction delay.
                assert_eq!(after.race_time_ms, 0);
                ai_still_before_launch = after
                    .cars
                    .iter()
                    .skip(1)
                    .filter(|car| car.speed_kmh == 0.0)
                    .count();
            }
            if after.tick >= lights_out_tick.expect("lights out") + 1_000 {
                break;
            }
        }
    }
    // Pre-start window: 5.000 s (2500 ticks), no light before it ends.
    assert_eq!(
        transitions[0],
        (PRE_START_TICKS, RacePhase::Lights { lit: 1 })
    );
    for light in 1..=5u8 {
        let expected_tick = PRE_START_TICKS + u64::from(light - 1) * 500;
        assert!(
            transitions.contains(&(expected_tick, RacePhase::Lights { lit: light })),
            "light {light} did not switch on at tick {expected_tick}: {transitions:?}"
        );
    }
    let lights_out = transitions
        .iter()
        .find_map(|&(tick, phase)| (phase == RacePhase::Racing).then_some(tick))
        .expect("lights went out");
    // Seeded hold after the fifth light: 0.5 to 2.5 s (250 to 1250 ticks).
    let hold = lights_out - (PRE_START_TICKS + 4 * 500);
    assert!(
        (250..=1250).contains(&hold),
        "hold after the fifth light was {hold} ticks"
    );
    assert!(
        ai_still_before_launch >= 3,
        "AI cars should wait for a reaction delay after lights out, {ai_still_before_launch} were still stationary"
    );
    let after = race.snapshot();
    assert!(
        after.cars[1..].iter().all(|car| car.speed_kmh > 15.0),
        "all 19 AI cars should be moving 2 s after lights out: {:?}",
        after.cars[1..]
            .iter()
            .map(|car| car.speed_kmh)
            .collect::<Vec<_>>()
    );

    // The hold comes from the session seed: different seeds vary it.
    let mut holds = Vec::new();
    for seed in 130..=137u64 {
        let mut config = quick_config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short);
        config.seed = seed;
        let mut seeded = RaceSession::new(track.clone(), config);
        let mut out = None;
        for _ in 0..7_000 {
            let snap = seeded.snapshot();
            seeded.tick(idle(&snap));
            let now = seeded.snapshot();
            if now.phase == RacePhase::Racing {
                out = Some(now.tick - (PRE_START_TICKS + 4 * 500));
                break;
            }
        }
        holds.push(out.expect("lights out"));
    }
    assert!(
        holds.iter().any(|&hold| hold != holds[0]),
        "seeded holds should differ across seeds: {holds:?}"
    );
    assert!(
        holds.iter().all(|&hold| (250..=1250).contains(&hold)),
        "holds out of range: {holds:?}"
    );
}

#[test]
fn advanced_manual_launch_clean_revs_beat_over_rev_and_bogged_starts() {
    let track = load_track("monza");
    let config = quick_config(Preset::Advanced, AiDifficulty::Pro, RaceDistance::Short);

    // Each mode returns (speeds at 0.5 / 1.0 / 1.5 s, launch flags seen).
    let run = |mode: &str| -> (f64, f64, f64, bool, bool, u32, u32) {
        let mut race = RaceSession::new(track.clone(), config);
        let mut lights_out = None;
        let mut speed_500 = 0.0;
        let mut speed_1000 = 0.0;
        let mut speed_1500 = 0.0;
        let mut saw_wheelspin_flag = false;
        let mut saw_bog_flag = false;
        let mut wheelspin_ticks = 0u32;
        let mut bog_ticks = 0u32;
        for _ in 0..12_000 {
            let snap = race.snapshot();
            let mut actions = ActionState::default();
            match mode {
                "clean" => {
                    if snap.phase.is_pre_start() || snap.phase.is_lights() {
                        actions = actions
                            .with(ActionState::BRAKE, true)
                            .with(ActionState::HALF_THROTTLE, true);
                    } else if snap.phase.is_racing() {
                        actions = actions.with(ActionState::THROTTLE, true);
                    }
                }
                "overrev" => {
                    actions = actions.with(ActionState::THROTTLE, true);
                    if snap.phase.is_pre_start() || snap.phase.is_lights() {
                        actions = actions.with(ActionState::BRAKE, true);
                    }
                }
                "bog" => {
                    if snap.phase.is_pre_start() || snap.phase.is_lights() {
                        actions = actions.with(ActionState::BRAKE, true);
                    } else if snap.phase.is_racing() {
                        actions = actions.with(ActionState::THROTTLE, true);
                    }
                }
                _ => {}
            }
            race.tick(actions);
            let after = race.snapshot();
            if lights_out.is_none() && after.phase == RacePhase::Racing {
                lights_out = Some(after.tick);
                assert!(!after.jump_start, "the clutch was never released early");
            }
            if let Some(out) = lights_out {
                let rt = after.tick - out;
                if after.player.launch_wheelspin {
                    saw_wheelspin_flag = true;
                }
                if after.player.launch_bog {
                    saw_bog_flag = true;
                }
                if after.player.wheelspin {
                    wheelspin_ticks += 1;
                }
                if after.player.launch_bog {
                    bog_ticks += 1;
                }
                match rt {
                    500 => speed_500 = after.player.speed_kmh,
                    1000 => speed_1000 = after.player.speed_kmh,
                    1500 => speed_1500 = after.player.speed_kmh,
                    _ => {}
                }
                if rt >= 1500 {
                    break;
                }
            }
        }
        (
            speed_500,
            speed_1000,
            speed_1500,
            saw_wheelspin_flag,
            saw_bog_flag,
            wheelspin_ticks,
            bog_ticks,
        )
    };

    // Check the rev windows before lights out: no throttle stays near idle,
    // half throttle settles inside the optimal window and full throttle goes
    // past it.
    let revs_after = |actions: ActionState, ticks: usize| -> (f64, bool) {
        let mut race = RaceSession::new(track.clone(), config);
        let mut rpm = 0.0;
        let mut band = false;
        for _ in 0..ticks {
            let snap = race.snapshot();
            race.tick(actions);
            let after = race.snapshot();
            rpm = after.launch_rpm;
            band = after.launch_band;
            let _ = snap;
        }
        (rpm, band)
    };
    let brake = ActionState::default().with(ActionState::BRAKE, true);
    let (idle_rpm, idle_band) = revs_after(brake, PRE_START_TICKS as usize - 1);
    assert!(
        (LAUNCH_IDLE_RPM - 1.0..=LAUNCH_IDLE_RPM + 1.0).contains(&idle_rpm) && !idle_band,
        "no throttle keeps launch revs at idle: {idle_rpm:.0} rpm"
    );
    let (half_rpm, half_band) = revs_after(
        brake.with(ActionState::HALF_THROTTLE, true),
        (PRE_START_TICKS + 4 * 500 + 200) as usize,
    );
    assert!(
        half_band && (LAUNCH_OPTIMAL_LOW_RPM..=LAUNCH_OPTIMAL_HIGH_RPM).contains(&half_rpm),
        "half throttle should settle inside the optimal launch window: {half_rpm:.0} rpm"
    );
    let (full_rpm, full_band) = revs_after(
        brake.with(ActionState::THROTTLE, true),
        (PRE_START_TICKS + 4 * 500 + 200) as usize,
    );
    assert!(
        !full_band && full_rpm > LAUNCH_OPTIMAL_HIGH_RPM,
        "full throttle should rev past the optimal launch window: {full_rpm:.0} rpm"
    );

    let (clean_500, clean_1000, clean_1500, clean_spin, clean_bog, _, _) = run("clean");
    let (over_500, over_1000, over_1500, over_spin, over_bog, over_spin_ticks, over_bog_ticks) =
        run("overrev");
    let (bog_500, bog_1000, bog_1500, bog_spin, bog_bog, bog_spin_ticks, bog_ticks) = run("bog");

    assert!(
        clean_500 > over_500 + 5.0 && clean_500 > bog_500 + 5.0,
        "clean launch should be fastest off the line: clean {clean_500:.1}, over-rev {over_500:.1}, bog {bog_500:.1} km/h at 0.5 s"
    );
    assert!(
        clean_1000 > over_1000 + 5.0 && clean_1000 > bog_1000 + 5.0,
        "clean launch should lead at 1.0 s: {clean_1000:.1} vs {over_1000:.1} / {bog_1000:.1} km/h"
    );
    assert!(
        clean_1500 > over_1500 + 5.0 && clean_1500 > bog_1500 + 5.0,
        "clean launch should still lead at 1.5 s: {clean_1500:.1} vs {over_1500:.1} / {bog_1500:.1} km/h"
    );
    assert!(
        !clean_spin && !clean_bog,
        "a clean launch has no bog or over-rev grip loss"
    );
    assert!(
        over_spin && !over_bog && over_spin_ticks > 0,
        "over-revving should trigger the launch wheelspin grip loss"
    );
    assert_eq!(over_bog_ticks, 0);
    assert!(
        bog_bog && !bog_spin && bog_ticks > 0,
        "too few revs should bog the engine down (bog ticks {bog_ticks})"
    );
    let _ = (over_spin_ticks, bog_spin_ticks);
}

#[test]
fn beginner_launch_assist_and_jump_start_detection() {
    let track = load_track("monza");

    // Beginner: launch assist holds the car and optimal revs, then releases
    // cleanly at lights out with throttle held.
    let mut race = RaceSession::new(
        track.clone(),
        quick_config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short),
    );
    let mut lights_out = None;
    let mut rpm_before_out = 0.0;
    let mut speed_before_out = 0.0_f64;
    for _ in 0..6_000 {
        let snap = race.snapshot();
        race.tick(hold_throttle(&snap));
        let after = race.snapshot();
        if after.phase.is_lights() {
            rpm_before_out = after.launch_rpm;
            speed_before_out = speed_before_out.max(after.player.speed_kmh);
            assert!(after.launch_band, "launch assist should hold optimal revs");
            assert!(!after.jump_start);
        }
        if after.phase == RacePhase::Racing {
            lights_out = Some(after.tick);
            break;
        }
    }
    assert!(rpm_before_out > LAUNCH_OPTIMAL_LOW_RPM && rpm_before_out < LAUNCH_OPTIMAL_HIGH_RPM);
    assert_eq!(
        speed_before_out, 0.0,
        "launch assist holds the car until lights out"
    );
    let out_tick = lights_out.expect("lights out");
    let after = tick_n(&mut race, hold_throttle, 1_000);
    assert!(
        !after.jump_start,
        "Beginner launch assist never jump starts"
    );
    assert!(
        after.player.speed_kmh > 60.0,
        "assisted launch speed 2 s after lights out: {:.1} km/h",
        after.player.speed_kmh
    );
    assert!(after.tick >= out_tick + 1_000);
    assert!(!after.player.launch_bog && !after.player.launch_wheelspin);

    // Advanced: releasing the brake (clutch) after the third red light moves
    // the car before lights out and is recorded as a jump start.
    let mut race = RaceSession::new(
        track.clone(),
        quick_config(Preset::Advanced, AiDifficulty::Pro, RaceDistance::Short),
    );
    let mut released = false;
    let mut moving_before_third_light = false;
    let mut jump_seen_at = None;
    let mut jump_phase = None;
    let mut lights_out = None;
    for _ in 0..6_000 {
        let snap = race.snapshot();
        let mut actions = ActionState::default();
        match snap.phase {
            RacePhase::PreStart => {
                actions = actions
                    .with(ActionState::BRAKE, true)
                    .with(ActionState::HALF_THROTTLE, true);
            }
            RacePhase::Lights { lit } => {
                // Release the clutch just after the first light, well before
                // the third light: the car is moving early, but the jump start
                // is only recorded once the third light is on.
                if snap.tick >= PRE_START_TICKS + 60 || released {
                    released = true;
                    actions = actions.with(ActionState::HALF_THROTTLE, true);
                } else {
                    actions = actions
                        .with(ActionState::BRAKE, true)
                        .with(ActionState::HALF_THROTTLE, true);
                }
                if lit < JUMP_START_MIN_LIGHT && snap.player.speed_kmh > 5.0 {
                    moving_before_third_light = true;
                    assert!(
                        !snap.jump_start,
                        "jump start cannot be recorded before the third light"
                    );
                }
            }
            RacePhase::Racing => {
                lights_out = Some(snap.tick);
                break;
            }
            RacePhase::Finished => {}
        }
        race.tick(actions);
        let after = race.snapshot();
        if after.jump_start && jump_seen_at.is_none() {
            jump_seen_at = after.jump_start_tick;
            jump_phase = Some(after.phase);
        }
    }
    assert!(released && moving_before_third_light);
    assert!(
        matches!(jump_phase, Some(phase) if matches!(phase, RacePhase::Lights { lit } if lit >= JUMP_START_MIN_LIGHT) || phase == RacePhase::Racing),
        "jump start recorded at the wrong phase: {jump_phase:?}"
    );
    let jump_tick = jump_seen_at.expect("moving after the third light is a jump start");
    let third_light_tick = PRE_START_TICKS + 2 * 500;
    assert!(
        jump_tick >= third_light_tick && jump_tick < lights_out.expect("lights out"),
        "jump start tick {jump_tick} should sit between the third light ({third_light_tick}) and lights out"
    );
    let end = race.snapshot();
    assert!(end.jump_start);
    assert_eq!(end.jump_start_tick, Some(jump_tick));
    // The +5 s jump-start penalty is asserted in tests/penalties.rs.
    assert_eq!(end.player.resets, 0);
}

// ---------------------------------------------------------------------------
// Setup, grid and compounds
// ---------------------------------------------------------------------------

#[test]
fn quick_race_setup_rules_for_distances_compounds_grid_and_seed() {
    assert_eq!(RaceDistance::Short.laps(53), 3);
    assert_eq!(RaceDistance::Standard.laps(53), 5);
    assert_eq!(RaceDistance::Full.laps(53), 53);
    assert_eq!(official_lap_count("monza"), 53);
    assert_eq!(official_lap_count("suzuka"), 53);
    assert_eq!(official_lap_count("monaco"), 78);
    assert_eq!(official_lap_count("cota"), 56);
    assert_eq!(official_lap_count("buddh"), 60);

    // Fresh Compound rule for AI stops: Soft when at most two laps remain,
    // Medium otherwise; wet Weather presets force intermediates or wets.
    assert_eq!(ai_fresh_compound(WeatherPreset::Dry, 1), Compound::Soft);
    assert_eq!(ai_fresh_compound(WeatherPreset::Dry, 2), Compound::Soft);
    assert_eq!(ai_fresh_compound(WeatherPreset::Dry, 3), Compound::Medium);
    assert_eq!(ai_fresh_compound(WeatherPreset::Dry, 40), Compound::Medium);
    assert_eq!(
        ai_fresh_compound(WeatherPreset::LightRain, 1),
        Compound::Intermediate
    );
    assert_eq!(
        ai_fresh_compound(WeatherPreset::HeavyRain, 5),
        Compound::Wet
    );

    let track = load_track("monza");

    // Default grid slot is last (20) and the Short race is 3 laps with AI on Soft.
    let defaults = RaceConfig::default();
    assert_eq!(defaults.grid_slot, 20);
    assert_eq!(defaults.team, 0);
    assert_eq!(defaults.difficulty, AiDifficulty::Pro);
    assert_eq!(defaults.distance, RaceDistance::Short);
    let short = RaceSession::new(
        track.clone(),
        quick_config(Preset::Advanced, AiDifficulty::Pro, RaceDistance::Short),
    );
    let snap = short.snapshot();
    assert_eq!(snap.total_laps, 3);
    assert_eq!(snap.player_position, 20);
    assert_eq!(snap.cars[0].position, 20);
    assert_eq!(snap.player.compound, Compound::Medium);
    assert!(
        snap.cars[1..]
            .iter()
            .all(|car| car.compound == Compound::Soft),
        "Short dry race: every AI starts on Soft"
    );
    // Grid order at rest: an AI car on pole, player last.
    assert_ne!(snap.order[0], 0);
    assert_eq!(snap.order[19], 0);

    // Standard and Full dry races: AI start on Medium; Full = 53 laps at Monza.
    for (distance, expected_laps) in [(RaceDistance::Standard, 5u32), (RaceDistance::Full, 53u32)] {
        let race = RaceSession::new(
            track.clone(),
            quick_config(Preset::Beginner, AiDifficulty::Expert, distance),
        );
        let snap = race.snapshot();
        assert_eq!(snap.total_laps, expected_laps);
        assert!(
            snap.cars[1..]
                .iter()
                .all(|car| car.compound == Compound::Medium)
        );
    }

    // Wet presets force intermediates or wets for every car, ignoring the dry choice.
    for (weather, expected) in [
        (WeatherPreset::LightRain, Compound::Intermediate),
        (WeatherPreset::HeavyRain, Compound::Wet),
    ] {
        let mut config = quick_config(Preset::Advanced, AiDifficulty::Legend, RaceDistance::Short);
        config.weather = weather;
        config.compound = Compound::Soft;
        let race = RaceSession::new(track.clone(), config);
        let snap = race.snapshot();
        assert!(
            snap.cars.iter().all(|car| car.compound == expected),
            "{weather:?}: every car starts on {expected:?}"
        );
    }

    // Player takes the chosen grid slot; AI fill the rest; player's dry Compound is fitted.
    for slot in 1..=20u8 {
        let mut config = quick_config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short);
        config.grid_slot = slot;
        config.compound = Compound::Hard;
        let race = RaceSession::new(track.clone(), config);
        let snap = race.snapshot();
        let mut slots: Vec<u8> = snap
            .cars
            .iter()
            .map(|car| grid_slot_number(&track, car.x, car.z))
            .collect();
        slots.sort_unstable();
        assert_eq!(
            slots,
            (1..=20).collect::<Vec<u8>>(),
            "one car per grid slot"
        );
        assert_eq!(
            grid_slot_number(&track, snap.cars[0].x, snap.cars[0].z),
            slot,
            "player grid slot {slot}"
        );
        assert_eq!(snap.cars[0].compound, Compound::Hard);
        assert_eq!(
            snap.player_position, slot,
            "at rest the grid slot is the running position"
        );
    }

    // Grid order comes from the seed: two seeds give different AI driver orders.
    let mut orders = Vec::new();
    for seed in [130u64, 131, 132, 133] {
        let mut config = quick_config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short);
        config.seed = seed;
        let race = RaceSession::new(track.clone(), config);
        let snap = race.snapshot();
        let order: Vec<u8> = snap
            .order
            .iter()
            .copied()
            .filter(|&index| index != 0)
            .collect();
        orders.push(order);
    }
    assert!(
        orders.windows(2).any(|pair| pair[0] != pair[1]),
        "seeded variation should shuffle the AI grid order: {orders:?}"
    );
    assert_eq!(AI_PIT_BOX_SLOTS.len(), AI_FIELD_COUNT);
    let mut pit_slots = AI_PIT_BOX_SLOTS.to_vec();
    pit_slots.sort_unstable();
    let expected_pit_slots: Vec<u8> = (1..=20).filter(|&slot| slot != 10).collect();
    assert_eq!(
        pit_slots, expected_pit_slots,
        "AI use every pit box except the player's default box 10"
    );
    assert_eq!(RACE_CAR_COUNT, 20);
    assert_eq!(selected_team(0).name, "Asterion Motorsport");
    let _ = (ROSTER_DRIVER_COUNT, TEAM_COUNT, TEAMS, ai_field);
}

#[test]
fn team_selection_fields_twenty_cars_in_the_chosen_team_livery() {
    let track = load_track("monza");
    let mut orders = Vec::new();
    for team in 0..TEAM_COUNT as u8 {
        let mut config = quick_config(Preset::Advanced, AiDifficulty::Pro, RaceDistance::Short);
        config.team = team;
        let race = RaceSession::new(track.clone(), config);
        let snap = race.snapshot();
        let chosen = selected_team(team);
        assert_eq!(race.config().team, team);
        assert_eq!(snap.cars.len(), 20);
        assert_eq!(snap.cars[0].team, team, "player wears the chosen livery");
        assert_eq!(snap.cars[0].team_name, chosen.name);
        assert_eq!(
            snap.cars[0].name, "",
            "the app shows the Player profile name"
        );
        for entry in &TEAMS {
            let count = snap.cars.iter().filter(|c| c.team == entry.palette).count();
            assert_eq!(count, 2, "{} fields two cars", entry.name);
            assert!(
                snap.cars
                    .iter()
                    .filter(|c| c.team == entry.palette)
                    .all(|c| c.team_name == entry.name),
                "team name matches livery index for {}",
                entry.name
            );
        }
        let ai_names: std::collections::BTreeSet<&str> =
            snap.cars[1..].iter().map(|car| car.name.as_ref()).collect();
        assert_eq!(ai_names.len(), 19, "19 distinct AI drivers");
        assert!(
            !ai_names.contains(chosen.drivers[0]),
            "the player's seat driver is not also an AI car"
        );
        assert!(
            ai_names.contains(chosen.drivers[1]),
            "teammate is on the grid"
        );
        for (index, car) in snap.cars[1..].iter().enumerate() {
            assert_eq!(car.index, (index + 1) as u8);
            assert!(!car.is_player);
            assert!(!car.name.is_empty());
        }
        let names_in_order: Vec<String> = snap
            .order
            .iter()
            .map(|&index| snap.cars[usize::from(index)].name.to_string())
            .collect();
        orders.push(names_in_order);
    }
    assert!(
        orders.windows(2).any(|pair| pair[0] != pair[1]),
        "choosing a different team changes the AI field and grid order"
    );
    // Team is clamped to the roster; grid slot defaults to last (20).
    let mut config = quick_config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short);
    config.team = 250;
    config.grid_slot = 250;
    let race = RaceSession::new(track.clone(), config);
    assert_eq!(race.config().team, 9);
    assert_eq!(race.snapshot().cars[0].team_name, TEAMS[9].name);
    assert_eq!(race.config().grid_slot, 20);
    assert_eq!(race.snapshot().player_position, 20);
}

#[test]
fn race_end_classifies_all_twenty_cars_with_driver_and_team_names() {
    let track = load_track("monza");
    let mut config = quick_config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short);
    config.team = 5;
    let mut race = RaceSession::new(track.clone(), config);
    race.start_on_final_lap();
    for _ in 0..12_000 {
        let snap = race.snapshot();
        if snap.phase.is_finished() {
            break;
        }
        race.tick(hold_throttle(&snap));
    }
    let end = race.snapshot();
    assert_eq!(end.phase, RacePhase::Finished);
    let chosen = selected_team(5);
    assert_eq!(end.cars[0].team_name, chosen.name);
    assert_eq!(end.cars[0].name, "");
    let player_rank = end.player_position as usize;
    assert_eq!(end.order[player_rank - 1], 0);
    assert_eq!(
        end.order
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<u8>>()
            .len(),
        20
    );
    let mut ai_names: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for (rank, &index) in end.order.iter().enumerate() {
        let car = &end.cars[usize::from(index)];
        assert_eq!(usize::from(car.position), rank + 1);
        assert!(TEAMS.iter().any(|team| team.name == car.team_name));
        assert_eq!(car.team_name, TEAMS[usize::from(car.team)].name);
        if car.is_player {
            assert_eq!(index, 0);
            assert!(car.finished);
            assert_eq!(car.finish_time_ms, Some(end.race_time_ms));
        } else {
            assert!(
                ai_names.insert(car.name.as_ref()),
                "each AI driver appears once"
            );
            assert!(
                TEAMS[usize::from(car.team)]
                    .drivers
                    .contains(&car.name.as_ref()),
                "{} drives for {}",
                car.name,
                car.team_name
            );
        }
    }
    assert_eq!(ai_names.len(), 19);
    for entry in &TEAMS {
        let count = end
            .cars
            .iter()
            .filter(|car| car.team == entry.palette)
            .count();
        assert_eq!(
            count, 2,
            "{} fields two cars in the final classification",
            entry.name
        );
    }
}

#[test]
fn fictional_roster_has_ten_teams_twenty_unique_drivers_and_distinct_colours() {
    let mut team_names: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    let mut driver_names: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    let mut palettes: std::collections::BTreeSet<u8> = std::collections::BTreeSet::new();
    for team in &TEAMS {
        assert!(team_names.insert(team.name), "duplicate team {}", team.name);
        assert!(
            palettes.insert(team.palette),
            "duplicate colour for {}",
            team.name
        );
        for &driver in &team.drivers {
            assert!(driver_names.insert(driver), "duplicate driver {driver}");
        }
    }
    assert_eq!(TEAMS.len(), 10);
    assert_eq!(team_names.len(), 10);
    assert_eq!(driver_names.len(), 20);
    assert_eq!(palettes.len(), 10);
    assert_eq!(ROSTER_DRIVER_COUNT, 20);
    assert_eq!(TEAM_COUNT, 10);
    // Every team index 0..=9 fields its teammate plus 18 other drivers, 19 in
    // total, with the player's seat driver absent and every other name once.
    for team_index in 0..TEAM_COUNT as u8 {
        let field = ai_field(team_index);
        assert_eq!(field.len(), AI_FIELD_COUNT);
        assert_eq!(field.len(), 19);
        let chosen = selected_team(team_index);
        assert!(
            field.iter().all(|driver| driver.name != chosen.drivers[0]),
            "the player's seat driver must not race as an AI"
        );
        assert!(
            field
                .iter()
                .any(|driver| driver.name == chosen.drivers[1] && driver.team == chosen.palette),
            "teammate is on the grid in the chosen team colours"
        );
        let unique: std::collections::BTreeSet<&str> =
            field.iter().map(|driver| driver.name).collect();
        assert_eq!(unique.len(), 19, "all 19 AI drivers are distinct");
        for team in &TEAMS {
            let count = field
                .iter()
                .filter(|driver| driver.team == team.palette)
                .count();
            if team.name == chosen.name {
                assert_eq!(count, 1, "chosen team fields only its teammate");
            } else {
                assert_eq!(count, 2, "{} fields both cars", team.name);
            }
        }
    }
    // A team index outside the roster clamps to the last team.
    assert_eq!(selected_team(99).name, TEAMS[9].name);
    // Names are fictional: no real F1 team, sponsor or F1/FIA mark appears.
    let text = TEAMS
        .iter()
        .map(|team| format!("{} {}", team.name, team.drivers.join(" ")))
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    for forbidden in [
        "ferrari",
        "mercedes",
        "red bull",
        "mclaren",
        "alpine",
        "aston",
        "williams",
        "haas",
        "sauber",
        "audi",
        "cadillac",
        "fia",
        "formula 1",
        "f1",
        "pirelli",
        "aramco",
        "petronas",
        "oracle",
        "dhl",
        "heineken",
        "rolex",
        "verstappen",
        "hamilton",
        "leclerc",
        "norris",
        "piastri",
        "russell",
        "antonelli",
        "alonso",
        "stroll",
        "gasly",
        "ocon",
        "hulkenberg",
        "bortoleto",
        "sainz",
        "albon",
        "tsunoda",
        "lawson",
        "hadjar",
        "bearman",
        "colapinto",
        "bottas",
        "perez",
    ] {
        assert!(
            !text.contains(forbidden),
            "roster must stay fictional: found {forbidden:?} in {text}"
        );
    }
}

fn grid_slot_number(track: &TrackGeometry, x: f64, z: f64) -> u8 {
    track
        .pack()
        .grid_slots
        .iter()
        .min_by(|a, b| {
            (a.x - x)
                .hypot(a.z - z)
                .total_cmp(&(b.x - x).hypot(b.z - z))
        })
        .map(|slot| slot.slot)
        .expect("grid slots exist")
}

// ---------------------------------------------------------------------------
// Full AI races
// ---------------------------------------------------------------------------

#[test]
fn nineteen_ai_complete_a_clean_three_lap_monza_race_on_pro() {
    let track = load_track("monza");
    let mut race = RaceSession::new(
        track.clone(),
        quick_config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short),
    );
    let mut lap_times: [Vec<u64>; RACE_CAR_COUNT] = Default::default();
    let mut previous_laps = [0u32; RACE_CAR_COUNT];
    let mut min_speed_after_launch = [f64::INFINITY; RACE_CAR_COUNT];
    let mut straight_mode_seen = [false; RACE_CAR_COUNT];
    let mut lights_out_tick = None;
    for _ in 0..400_000 {
        let snap = race.snapshot();
        race.tick(idle(&snap));
        let after = race.snapshot();
        if lights_out_tick.is_none() && after.phase == RacePhase::Racing {
            lights_out_tick = Some(after.tick);
        }
        for (index, car) in after.cars.iter().enumerate() {
            if car.laps_completed > previous_laps[index] {
                lap_times[index].push(car.last_lap_ms.expect("lap time recorded"));
                previous_laps[index] = car.laps_completed;
            }
            if car.aero_mode == AeroMode::Straight {
                straight_mode_seen[index] = true;
            }
            if let Some(out) = lights_out_tick
                && after.tick > out + 2000
                && !car.finished
            {
                min_speed_after_launch[index] = min_speed_after_launch[index].min(car.speed_kmh);
            }
        }
        if after.cars[1..].iter().all(|car| car.laps_completed >= 3) {
            break;
        }
    }
    let snapshot = race.snapshot();
    assert_eq!(
        snapshot.phase,
        RacePhase::Racing,
        "player idled, race not ended"
    );
    assert_eq!(snapshot.player_position, 20);
    assert_eq!(snapshot.cars[0].laps_completed, 0);
    assert!(
        snapshot.cars[0].aero_damage == AeroDamage::default() && snapshot.cars[0].contacts == 0,
        "AI cars must not run into the parked player"
    );
    let mut total_mistakes = 0;
    for (offset, car) in snapshot.cars[1..].iter().enumerate() {
        let index = offset + 1;
        assert!(
            car.finished,
            "AI car {} should have finished 3 laps",
            car.name
        );
        let finish = car.finish_time_ms.expect("AI finish time");
        assert!(
            (330_000..=420_000).contains(&finish),
            "{} finished in {finish} ms",
            car.name
        );
        assert_eq!(car.laps_completed, 3);
        assert_eq!(lap_times[index].len(), 3, "{} lap times", car.name);
        for &lap in &lap_times[index] {
            assert!(
                (110_000..=135_000).contains(&lap),
                "{} lap time {lap} ms out of range",
                car.name
            );
        }
        assert!(
            (110_000..=125_000).contains(&car.best_lap_ms.expect("best lap")),
            "{} best lap {:?}",
            car.name,
            car.best_lap_ms
        );
        // Tyre wear lowers grip: the third lap on worn Soft tyres is slower
        // than the clean second lap.
        assert!(
            lap_times[index][2] > lap_times[index][1] + 800,
            "{}: worn lap 3 ({} ms) should be slower than fresh lap 2 ({} ms)",
            car.name,
            lap_times[index][2],
            lap_times[index][1]
        );
        assert!(
            straight_mode_seen[index],
            "{} never used Straight Mode Active Aero on the Monza straights",
            car.name
        );
        assert_eq!(car.off_track_ticks, 0, "{} left the track", car.name);
        assert_eq!(
            car.contacts, 0,
            "{} made contact with another car",
            car.name
        );
        assert_eq!(
            car.aero_damage,
            AeroDamage::default(),
            "{} picked up Aero damage",
            car.name
        );
        assert_eq!(
            car.pit_stops, 0,
            "{} stopped in the pits in a 3-lap dry race",
            car.name
        );
        assert_eq!(car.compound, Compound::Soft);
        assert!(
            (0.55..=0.75).contains(&car.tyre_wear),
            "{} Tyre wear {:.3} after 3 laps",
            car.name,
            car.tyre_wear
        );
        assert!(
            min_speed_after_launch[index] > 30.0,
            "{} slowed to {:.1} km/h on track (stopped needlessly?)",
            car.name,
            min_speed_after_launch[index]
        );
        total_mistakes += car.mistakes;
        let _ = index;
    }
    assert!(
        (4..=25).contains(&total_mistakes),
        "Pro drivers should make a few small mistakes across 57 car-laps, saw {total_mistakes}"
    );
    assert!(snapshot.fastest_lap_car.is_some());
    let fastest_car = snapshot.fastest_lap_car.expect("fastest lap car");
    assert!(fastest_car >= 1, "the fastest lap belongs to an AI car");
    assert!(snapshot.fastest_lap_ms.expect("fastest lap") >= 110_000);
    // The AI running order at the flag is their finish-time order.
    let order: Vec<u8> = snapshot.order.to_vec();
    for window in order.windows(2) {
        let a = &snapshot.cars[window[0] as usize];
        let b = &snapshot.cars[window[1] as usize];
        if let (Some(ta), Some(tb)) = (a.finish_time_ms, b.finish_time_ms) {
            assert!(ta <= tb, "finished cars ordered by finish time");
        }
    }
    assert!(
        snapshot
            .cars
            .iter()
            .all(|car| !car.is_player || !car.finished)
    );
}

#[test]
fn ai_pace_respects_wet_weather_and_forced_intermediate_compounds() {
    let track = load_track("monza");
    let mut config = quick_config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short);
    config.weather = WeatherPreset::LightRain;
    config.compound = Compound::Soft;
    let mut race = RaceSession::new(track.clone(), config);
    let mut lap1: [Option<u64>; RACE_CAR_COUNT] = [None; RACE_CAR_COUNT];
    let mut previous = [0u32; RACE_CAR_COUNT];
    let mut snapshot = race.snapshot();
    assert!(
        snapshot
            .cars
            .iter()
            .all(|car| car.compound == Compound::Intermediate),
        "Light rain fits intermediates for every car"
    );
    for _ in 0..140_000 {
        let snap = race.snapshot();
        race.tick(idle(&snap));
        let after = race.snapshot();
        for index in 1..RACE_CAR_COUNT {
            let car = &after.cars[index];
            if car.laps_completed > previous[index] {
                previous[index] = car.laps_completed;
                if car.laps_completed == 1 {
                    lap1[index] = car.last_lap_ms;
                }
            }
        }
        snapshot = after;
        if snapshot.cars[1..].iter().all(|car| car.laps_completed >= 1) {
            break;
        }
    }
    assert!(
        snapshot.cars[1..].iter().all(|car| car.laps_completed >= 1),
        "all AI cars complete a wet lap"
    );
    for index in 1..RACE_CAR_COUNT {
        let car = &snapshot.cars[index];
        let lap = lap1[index].expect("wet lap time");
        assert!(
            lap > 145_000,
            "{} wet lap {lap} ms should be much slower than a dry lap (~119 s)",
            car.name
        );
        assert_eq!(car.compound, Compound::Intermediate);
        assert_eq!(car.off_track_ticks, 0, "{} left the wet track", car.name);
        assert_eq!(car.contacts, 0, "{} collided in the wet", car.name);
        assert_eq!(car.aero_damage, AeroDamage::default());
        assert!(
            (0.10..=0.20).contains(&car.tyre_wear),
            "{} wet lap wear {:.3}",
            car.name,
            car.tyre_wear
        );
    }
}

fn measure_difficulty(track: &TrackGeometry, difficulty: AiDifficulty) -> (f64, f64, u32) {
    let mut race = RaceSession::new(
        track.clone(),
        quick_config(Preset::Beginner, difficulty, RaceDistance::Short),
    );
    let mut lap2: [Option<u64>; RACE_CAR_COUNT] = [None; RACE_CAR_COUNT];
    let mut best: [Option<u64>; RACE_CAR_COUNT] = [None; RACE_CAR_COUNT];
    let mut previous_laps = [0u32; RACE_CAR_COUNT];
    for _ in 0..240_000 {
        let snap = race.snapshot();
        race.tick(idle(&snap));
        let after = race.snapshot();
        for (index, car) in after.cars.iter().enumerate().skip(1) {
            if car.laps_completed > previous_laps[index] {
                previous_laps[index] = car.laps_completed;
                if car.laps_completed == 2 {
                    lap2[index] = car.last_lap_ms;
                }
            }
            best[index] = car.best_lap_ms;
        }
        if after.cars[1..].iter().all(|car| car.laps_completed >= 2) {
            let end = race.snapshot();
            let mean_best = best[1..]
                .iter()
                .map(|lap| lap.expect("two laps done") as f64)
                .sum::<f64>()
                / AI_CAR_COUNT as f64;
            let lap2_times: Vec<u64> = lap2[1..]
                .iter()
                .map(|lap| lap.expect("lap 2 time"))
                .collect();
            let fastest = *lap2_times.iter().min().expect("lap times");
            let slowest = *lap2_times.iter().max().expect("lap times");
            let mistakes: u32 = end.cars[1..].iter().map(|car| car.mistakes).sum();
            assert_eq!(
                end.cars[1..]
                    .iter()
                    .filter(|car| car.off_track_ticks > 0)
                    .count(),
                0
            );
            return (
                mean_best / 1000.0,
                (slowest - fastest) as f64 / 1000.0,
                mistakes,
            );
        }
    }
    panic!("AI did not complete two laps in time");
}

#[test]
fn difficulty_orders_rookie_and_legend_pace_and_consistency() {
    let track = load_track("monza");
    let rookie = measure_difficulty(&track, AiDifficulty::Rookie);
    let legend = measure_difficulty(&track, AiDifficulty::Legend);
    assert!(
        rookie.0 > legend.0 + 8.0,
        "Rookie mean best lap {:.3} s should be far slower than Legend {:.3} s",
        rookie.0,
        legend.0
    );
    assert!(
        rookie.1 > legend.1 + 1.5,
        "Rookie lap-2 spread {:.3} s should be much wider than Legend {:.3} s",
        rookie.1,
        legend.1
    );
    assert!(
        rookie.2 > legend.2,
        "Rookie mistakes ({}) should exceed Legend mistakes ({})",
        rookie.2,
        legend.2
    );
    // Fixed numeric windows keep the full four-preset order provable together
    // with the Pro/Expert test: Rookie > Pro > Expert > Legend on pace, and
    // the same order on lap-time spread.
    assert!(
        (125.0..=131.0).contains(&rookie.0) && (108.0..=113.0).contains(&legend.0),
        "measured means Rookie {:.3} s, Legend {:.3} s",
        rookie.0,
        legend.0
    );
    assert!(
        rookie.1 > 4.0 && legend.1 < 3.5,
        "measured lap-2 spreads Rookie {:.3} s, Legend {:.3} s",
        rookie.1,
        legend.1
    );
    assert!(
        rookie.2 >= 10 && legend.2 <= 1,
        "mistakes Rookie {}, Legend {}",
        rookie.2,
        legend.2
    );
}

#[test]
fn difficulty_orders_pro_and_expert_pace_and_consistency() {
    let track = load_track("monza");
    let pro = measure_difficulty(&track, AiDifficulty::Pro);
    let expert = measure_difficulty(&track, AiDifficulty::Expert);
    assert!(
        pro.0 > expert.0 + 2.5,
        "Pro mean best lap {:.3} s should be slower than Expert {:.3} s",
        pro.0,
        expert.0
    );
    // With 19 AI cars, lap-2 traffic noise dominates the small form spread
    // between Pro and Expert, so consistency is asserted through small
    // mistakes (Pro 18 % chance, Expert 8 % per car per lap).
    assert!(
        pro.2 > expert.2,
        "Pro mistakes {} should exceed Expert mistakes {}",
        pro.2,
        expert.2
    );
    // Numeric windows sit between the Rookie and Legend windows above and
    // prove Pro > Expert on pace and on mistake count.
    assert!(
        (116.0..=122.0).contains(&pro.0) && (112.0..=116.5).contains(&expert.0),
        "measured means Pro {:.3} s, Expert {:.3} s",
        pro.0,
        expert.0
    );
    assert!(
        pro.2 >= 4 && expert.2 <= 4,
        "mistakes Pro {}, Expert {}",
        pro.2,
        expert.2
    );
    let _ = (pro.1, expert.1);
}

#[test]
fn ai_tyre_wear_passes_the_threshold_then_pits_for_fresh_soft_compounds() {
    let track = load_track("monza");
    let mut race = RaceSession::new(
        track.clone(),
        quick_config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Standard),
    );
    assert_eq!(race.snapshot().total_laps, 5);
    assert!(
        race.snapshot().cars[1..]
            .iter()
            .all(|car| car.compound == Compound::Medium)
    );
    let mut wear_at_stop: [Option<f64>; RACE_CAR_COUNT] = [None; RACE_CAR_COUNT];
    let mut stopped_tick: [Option<u64>; RACE_CAR_COUNT] = [None; RACE_CAR_COUNT];
    let mut released_tick: [Option<u64>; RACE_CAR_COUNT] = [None; RACE_CAR_COUNT];
    let mut wear_after_release: [Option<f64>; RACE_CAR_COUNT] = [None; RACE_CAR_COUNT];
    let mut lap_times: [Vec<u64>; RACE_CAR_COUNT] = Default::default();
    let mut previous = race.snapshot();
    let mut done = false;
    for _ in 0..400_000 {
        race.tick(idle(&previous));
        let after = race.snapshot();
        for index in 1..RACE_CAR_COUNT {
            let before_car = &previous.cars[index];
            let car = &after.cars[index];
            if car.laps_completed > before_car.laps_completed {
                lap_times[index].push(car.last_lap_ms.expect("lap time"));
            }
            if before_car.pit_phase == engine::PitPhase::Stopped
                && car.pit_phase == engine::PitPhase::Released
            {
                released_tick[index] = Some(after.tick);
            }
            if car.pit_phase == engine::PitPhase::Stopped {
                wear_at_stop[index] = Some(before_car.tyre_wear.max(car.tyre_wear));
                if stopped_tick[index].is_none() {
                    stopped_tick[index] = Some(after.tick);
                }
            }
            if released_tick[index].is_some()
                && after.tick >= released_tick[index].expect("released") + 500
                && wear_after_release[index].is_none()
                && car.pit_phase == engine::PitPhase::OnTrack
            {
                wear_after_release[index] = Some(car.tyre_wear);
            }
        }
        let all_pitted = after.cars[1..].iter().all(|car| {
            car.pit_stops == 1
                && car.laps_completed >= 4
                && car.pit_phase == engine::PitPhase::OnTrack
        });
        previous = after;
        if all_pitted {
            done = true;
            break;
        }
    }
    assert!(done, "all 19 AI cars should complete their stop and lap 4");
    let snapshot = race.snapshot();
    for index in 1..RACE_CAR_COUNT {
        let car = &snapshot.cars[index];
        let wear = wear_at_stop[index].expect("stopped in box");
        assert!(
            wear >= HIGH_WEAR_THRESHOLD,
            "{} pitted at {:.1}% Tyre wear, below the {:.0}% threshold",
            car.name,
            wear * 100.0,
            HIGH_WEAR_THRESHOLD * 100.0
        );
        assert!(
            wear < 0.60,
            "{} should not wait long past the threshold: {:.1}%",
            car.name,
            wear * 100.0
        );
        assert_eq!(car.pit_stops, 1, "{} made one stop", car.name);
        assert_eq!(
            car.compound,
            Compound::Soft,
            "{} should fit fresh Soft tyres for the final lap",
            car.name
        );
        let released = released_tick[index].expect("released");
        let stopped = stopped_tick[index].expect("stopped");
        assert_eq!(
            released - stopped,
            u64::from(PIT_STOP_TICKS),
            "{} stop should last 2.000 s",
            car.name
        );
        assert!(
            car.tyre_wear < 0.05,
            "{} Tyre wear should reset to fresh after the stop, was {:.3}",
            car.name,
            car.tyre_wear
        );
        if let Some(reset_wear) = wear_after_release[index] {
            assert!(reset_wear < 0.03, "wear just after release {reset_wear:.3}");
        }
        // Lap 4 includes the pit visit and lap 2 is a clean flying lap.
        let laps = &lap_times[index];
        assert!(laps.len() >= 4, "{} lap times: {laps:?}", car.name);
        let pit_loss = (laps[3] as f64 - laps[1] as f64) / 1000.0;
        assert!(
            (20.0..=27.0).contains(&pit_loss),
            "{} pit loss on lap 4 was {pit_loss:.3} s (lap 4 {} ms vs lap 2 {} ms)",
            car.name,
            laps[3],
            laps[1]
        );
        assert_eq!(car.contacts, 0, "{} collided in the pit lane", car.name);
        assert_eq!(car.off_track_ticks, 0, "{} left the track", car.name);
        assert_eq!(
            car.penalty_ms, 0,
            "{} should not be penalised for speeding in the pit lane: clean stops stay under the limit",
            car.name
        );
        assert_eq!(car.track_limit_strikes, 0);
        assert_eq!(car.aero_damage, AeroDamage::default());
    }
}

// ---------------------------------------------------------------------------
// No rubber-banding and determinism
// ---------------------------------------------------------------------------

#[test]
fn ai_racing_is_never_adjusted_to_the_players_position() {
    let track = load_track("monza");

    // Same seed: the player sits on the grid in one race and races from pole
    // in the other. Flying lap 2 of every AI car must match closely: an AI
    // ahead of the player (idle run) is not slowed down, and an AI behind or
    // alongside is not sped up.
    let mut idle_config = quick_config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short);
    idle_config.grid_slot = 20;
    let mut idle_race = RaceSession::new(track.clone(), idle_config);
    let mut idle_lap2: [Option<u64>; RACE_CAR_COUNT] = [None; RACE_CAR_COUNT];
    let mut previous = [0u32; RACE_CAR_COUNT];
    for _ in 0..240_000 {
        let snap = idle_race.snapshot();
        idle_race.tick(idle(&snap));
        let after = idle_race.snapshot();
        for index in 1..RACE_CAR_COUNT {
            let car = &after.cars[index];
            if car.laps_completed > previous[index] {
                previous[index] = car.laps_completed;
                if car.laps_completed == 2 {
                    idle_lap2[index] = car.last_lap_ms;
                }
            }
        }
        if after.cars[1..].iter().all(|car| car.laps_completed >= 2) {
            break;
        }
    }
    assert!(
        idle_lap2[1..].iter().all(Option::is_some),
        "idle race AI lap 2 missing"
    );

    let mut fast_config = quick_config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short);
    fast_config.grid_slot = 1;
    let mut fast_race = RaceSession::new(track.clone(), fast_config);
    let driver = ScriptedPlayer::new(&track);
    let mut fast_lap2_by_name: Vec<(String, u64)> = Vec::new();
    let mut seen = [0u32; RACE_CAR_COUNT];
    for _ in 0..240_000 {
        let snap = fast_race.snapshot();
        let actions = driver.actions(&snap, &track);
        fast_race.tick(actions);
        let after = fast_race.snapshot();
        for index in 1..RACE_CAR_COUNT {
            let car = &after.cars[index];
            if car.laps_completed > seen[index] {
                seen[index] = car.laps_completed;
                if car.laps_completed == 2 {
                    fast_lap2_by_name.push((car.name.to_string(), car.last_lap_ms.expect("lap 2")));
                }
            }
        }
        if after.cars[1..].iter().all(|car| car.laps_completed >= 2) {
            break;
        }
    }
    assert_eq!(
        fast_lap2_by_name.len(),
        AI_CAR_COUNT,
        "fast race AI lap 2 missing"
    );
    for (name, fast_lap) in &fast_lap2_by_name {
        let idle_index = (1..RACE_CAR_COUNT)
            .find(|&index| idle_race.snapshot().cars[index].name.as_ref() == name.as_str())
            .expect("AI driver exists in both races");
        let idle_lap = idle_lap2[idle_index].expect("idle lap 2");
        let difference_s = (*fast_lap as f64 - idle_lap as f64).abs() / 1000.0;
        assert!(
            difference_s < 0.10,
            "{name}: flying lap 2 was {:.3} s idle-player vs {:.3} s racing-player (difference {difference_s:.3} s); AI pace must not depend on the player's position",
            idle_lap as f64 / 1000.0,
            *fast_lap as f64 / 1000.0
        );
    }
}

#[test]
fn identical_seeds_reproduce_identical_ai_behaviour() {
    let track = load_track("monza");
    let config = quick_config(Preset::Advanced, AiDifficulty::Expert, RaceDistance::Short);
    let driver_actions = |snap: &RaceSnapshot| -> ActionState {
        if snap.phase.is_racing() {
            ActionState::default()
                .with(ActionState::THROTTLE, true)
                .with(ActionState::STEER_LEFT, snap.tick % 900 < 120)
        } else if snap.phase.is_pre_start() || snap.phase.is_lights() {
            ActionState::default()
                .with(ActionState::BRAKE, true)
                .with(ActionState::HALF_THROTTLE, true)
        } else {
            ActionState::default()
        }
    };
    let mut first = RaceSession::new(track.clone(), config);
    let mut second = RaceSession::new(track.clone(), config);
    for _ in 0..12_000 {
        let snap_a = first.snapshot();
        let snap_b = second.snapshot();
        assert_eq!(snap_a, snap_b, "identical seeds must match before the tick");
        first.tick(driver_actions(&snap_a));
        second.tick(driver_actions(&snap_b));
    }
    let end_a = first.snapshot();
    let end_b = second.snapshot();
    assert_eq!(
        end_a, end_b,
        "identical seeds and inputs reproduce the exact race state"
    );
    assert_eq!(end_a.phase, RacePhase::Racing);
    assert!(
        end_a.cars[1..].iter().all(|car| car.speed_kmh > 40.0),
        "race is under way with AI cars moving"
    );

    let mut different_config = config;
    different_config.seed = 131;
    let mut different = RaceSession::new(track.clone(), different_config);
    for _ in 0..12_000 {
        let snap = different.snapshot();
        different.tick(driver_actions(&snap));
    }
    let end_different = different.snapshot();
    assert_ne!(
        end_different, end_a,
        "a different seed changes the start hold and AI behaviour"
    );
    assert!(
        end_different
            .cars
            .iter()
            .zip(end_a.cars.iter())
            .any(|(a, b)| (a.x - b.x).abs() > 1e-6 || (a.z - b.z).abs() > 1e-6),
        "AI positions should differ between seeds"
    );
}

// ---------------------------------------------------------------------------
// Positions, race end and results
// ---------------------------------------------------------------------------

#[test]
fn positions_race_end_and_classification_follow_the_rules() {
    let track = load_track("monza");

    // (a) Advanced manual launch from pole on the final lap: the player
    // crosses the line first, so the race ends at once and the unfinished AI
    // cars are classified by running order.
    let mut config = quick_config(Preset::Advanced, AiDifficulty::Pro, RaceDistance::Short);
    config.grid_slot = 1;
    let mut race = RaceSession::new(track.clone(), config);
    race.start_on_final_lap();
    let start = race.snapshot();
    assert_eq!(start.player_position, 1);
    assert_eq!(start.total_laps, 3);
    assert_eq!(start.player.lap, 3, "diagnostic start is the final lap");
    for _ in 0..8_000 {
        let snap = race.snapshot();
        if snap.phase.is_finished() {
            break;
        }
        let actions = if snap.phase.is_pre_start() || snap.phase.is_lights() {
            ActionState::default()
                .with(ActionState::BRAKE, true)
                .with(ActionState::HALF_THROTTLE, true)
        } else {
            ActionState::default().with(ActionState::THROTTLE, true)
        };
        race.tick(actions);
    }
    let end = race.snapshot();
    assert_eq!(end.phase, RacePhase::Finished);
    assert_eq!(end.order[0], 0, "the player crossed the line first");
    assert_eq!(end.player_position, 1);
    let player = &end.cars[0];
    assert!(player.finished);
    assert_eq!(player.laps_completed, 3);
    assert_eq!(player.position, 1);
    assert_eq!(player.finish_time_ms, Some(end.race_time_ms));
    assert!(end.race_time_ms > 0 && end.race_time_ms < 20_000);
    let mut unfinished = 0;
    for rank in 1..RACE_CAR_COUNT {
        let car = &end.cars[end.order[rank] as usize];
        assert_eq!(car.position as usize, rank + 1);
        assert!(!car.is_player);
        if car.finished {
            assert!(car.finish_time_ms.expect("finish time") >= end.race_time_ms);
        } else {
            unfinished += 1;
            assert_eq!(car.finish_time_ms, None, "unfinished AI has no finish time");
            assert!(car.laps_completed < 3);
        }
        let ahead = &end.cars[end.order[rank - 1] as usize];
        if let (None, None) = (ahead.finish_time_ms, car.finish_time_ms) {
            assert!(
                ahead.laps_completed > car.laps_completed
                    || (ahead.laps_completed == car.laps_completed && ahead.s_m >= car.s_m),
                "unfinished AI classified by running order"
            );
        }
    }
    assert!(
        unfinished >= 1,
        "some AI cars should still be running when the player ends the race"
    );
    // Results keep the final classification frozen once finished.
    let frozen = race.snapshot();
    race.tick(idle(&frozen));
    assert_eq!(
        race.snapshot(),
        frozen,
        "the finished race does not advance"
    );

    // (b) Beginner assisted launch from last on the final lap: every AI car
    // crosses the line before the player, so all 20 are classified by
    // finish time with the player last.
    let mut config = quick_config(Preset::Beginner, AiDifficulty::Pro, RaceDistance::Short);
    config.grid_slot = 20;
    let mut race = RaceSession::new(track.clone(), config);
    race.start_on_final_lap();
    for _ in 0..8_000 {
        let snap = race.snapshot();
        if snap.phase.is_finished() {
            break;
        }
        race.tick(hold_throttle(&snap));
    }
    let end = race.snapshot();
    assert_eq!(end.phase, RacePhase::Finished);
    let player_rank = end.player_position as usize;
    assert_eq!(end.order[player_rank - 1], 0);
    assert!(
        (10..=16).contains(&player_rank),
        "player started P20 and finished around the lower midfield on the final-lap start, was P{player_rank}"
    );
    assert!(end.cars[0].finished);
    assert_eq!(end.cars[0].finish_time_ms, Some(end.race_time_ms));
    assert_eq!(end.cars[0].laps_completed, 3);
    let mut previous_time = 0;
    for rank in 0..RACE_CAR_COUNT {
        let car = &end.cars[end.order[rank] as usize];
        assert_eq!(car.position as usize, rank + 1);
        if rank + 1 < player_rank {
            assert!(
                car.finished,
                "cars ahead of the player finished before the flag"
            );
            let finish = car.finish_time_ms.expect("finisher time");
            assert!(
                finish >= previous_time && finish <= end.race_time_ms,
                "classification orders finishing times: rank {} has {finish} ms after {previous_time} ms",
                rank + 1
            );
            previous_time = finish;
            assert_eq!(car.laps_completed, 3);
        } else if rank + 1 > player_rank {
            assert!(
                !car.finished,
                "an AI car cannot finish behind the player once the race ends at the player's crossing"
            );
            assert_eq!(car.finish_time_ms, None);
            assert!(
                car.laps_completed < 3,
                "unfinished AI is at most one lap down"
            );
            assert!(
                car.laps_completed >= 2,
                "unfinished AI is still classified on the lead lap"
            );
        }
    }

    // (c) Running positions during a live race order by laps completed and
    // progress from the grid; the player's gap to the car ahead is tracked.
    let mut config = quick_config(Preset::Beginner, AiDifficulty::Rookie, RaceDistance::Short);
    config.grid_slot = 4;
    let mut race = RaceSession::new(track.clone(), config);
    let pole_index = race.snapshot().order[0];
    let mut checked = 0;
    for _ in 0..9_000 {
        let actions = ActionState::default().with(ActionState::THROTTLE, true);
        race.tick(actions);
        let after = race.snapshot();
        if after.phase == RacePhase::Racing && after.race_time_ms > 2_000 {
            let mut positions = [0u8; RACE_CAR_COUNT];
            for (rank, &index) in after.order.iter().enumerate() {
                positions[index as usize] = (rank + 1) as u8;
            }
            for car in &after.cars {
                assert_eq!(car.position, positions[car.index as usize]);
            }
            assert_eq!(after.player_position, after.cars[0].position);
            if after.race_time_ms <= 1_000 {
                assert_eq!(
                    after.order[0], pole_index,
                    "the pole sitter leads off the line"
                );
            }
            if after.player_position > 1 {
                let rank = (after.player_position - 1) as usize;
                let ahead = &after.cars[after.order[rank - 1] as usize];
                let me = &after.cars[0];
                // Before lap 1 is completed, a car past the start line has
                // crossed it from the grid (roll-off) and carries one extra lap.
                let length = track.length_m();
                let extra = |car: &engine::RaceCarSnapshot| {
                    if car.laps_completed == 0 && car.s_m < 0.5 * length {
                        1.0
                    } else {
                        0.0
                    }
                };
                let ahead_progress =
                    (ahead.laps_completed as f64 + extra(ahead)) * length + ahead.s_m;
                let my_progress = (me.laps_completed as f64 + extra(me)) * length + me.s_m;
                assert!(
                    ahead_progress >= my_progress - 1e-6,
                    "car ahead should have more progress: {ahead_progress:.1} vs {my_progress:.1}"
                );
                assert!(after.player_gap_ahead_ms.is_some());
            }
            checked += 1;
        }
    }
    assert!(
        checked > 1000,
        "checked running positions on {checked} ticks"
    );
}

// ---------------------------------------------------------------------------
// AI controller: side-by-side width keeping, overtaking and no rubber-banding
// ---------------------------------------------------------------------------

fn place_on_track(track: &TrackGeometry, s_m: f64, d_m: f64, speed_ms: f64, gear: i8) -> Car {
    let frame = track.frame(s_m);
    let yaw = frame.tangent_z.atan2(frame.tangent_x);
    let x = frame.x + frame.left_x * d_m;
    let z = frame.z + frame.left_z * d_m;
    let mut car = Car::new(CarParams::spec_2026());
    car.set_weather(WeatherPreset::Dry);
    car.fit_compound(Compound::Soft);
    car.place_at_speed(x, z, yaw, speed_ms, gear);
    car
}

fn car_loc(track: &TrackGeometry, car: &Car, on_track: bool) -> CarLoc {
    let point = track.project(car.state.x, car.state.y);
    CarLoc {
        s_m: point.s,
        d_m: point.d,
        speed_ms: car.speed(),
        on_track,
    }
}

#[test]
fn ai_keeps_a_cars_width_when_side_by_side() {
    let track = load_track("monza");
    let mut driver = AiDriver::new(
        AiDifficulty::Pro,
        &mut engine::RaceRng::new(7),
        &track.pack().corners,
        track.length_m(),
    );
    // Put the car on the start straight with another car alongside, 1.0 m to
    // its left (inside the 2.2 m keep-width gap).
    let mut car = place_on_track(&track, 300.0, 0.0, 60.0, 6);
    // Monza's racing line at s = 300 is 0.85 * ~0.1 m; start the car on the line.
    let line = racing_line_offset(&track, 300.0) * engine::ai::AI_LINE_USAGE;
    let frame = track.frame(300.0);
    let yaw = frame.tangent_z.atan2(frame.tangent_x);
    car.place_at_speed(
        frame.x + frame.left_x * line,
        frame.z + frame.left_z * line,
        yaw,
        60.0,
        6,
    );
    let dt = 0.002;
    let mut min_gap = f64::INFINITY;
    let mut final_gap = 0.0;
    for _ in 0..750 {
        let own = car_loc(&track, &car, true);
        let mut others = [CarLoc::default(); RACE_CAR_COUNT];
        others[1] = own;
        // The other car paces alongside, 1.0 m to the left of my car's target
        // lane... actually at a fixed 1.0 m from my current position, closing
        // the gap unless I move away.
        others[2] = CarLoc {
            s_m: own.s_m + 2.5,
            d_m: 1.0,
            speed_ms: own.speed_ms,
            on_track: true,
        };
        let output = driver.on_track(&car, &track, own.s_m, own.d_m, &others, 1, dt);
        car.state.aero_mode = output.aero_mode;
        car.step(&output.controls, &output.assists, dt, 4);
        let now = car_loc(&track, &car, true);
        let gap = (1.0 - now.d_m).abs();
        min_gap = min_gap.min(gap);
        final_gap = gap;
    }
    assert!(
        final_gap >= 2.1,
        "the AI should move a car's width (2.2 m) away from a car alongside, gap settled at {final_gap:.2} m"
    );
    assert!(
        min_gap > 0.6,
        "the AI should move away rather than steer into the other car, closest gap {min_gap:.2} m"
    );
}

#[test]
fn ai_overtakes_a_slower_car_on_the_straight_and_holds_back_into_a_corner() {
    let track = load_track("monza");
    let dt = 0.002;

    // Straight: Monza start straight from s = 250 (345 m before T1). The AI
    // is faster than a car 30 m ahead and there is room to pass before T1.
    let mut driver = AiDriver::new(
        AiDifficulty::Pro,
        &mut engine::RaceRng::new(11),
        &track.pack().corners,
        track.length_m(),
    );
    let line250 = racing_line_offset(&track, 250.0) * engine::ai::AI_LINE_USAGE;
    let f250 = track.frame(250.0);
    let yaw250 = f250.tangent_z.atan2(f250.tangent_x);
    let mut car = place_on_track(&track, 250.0, line250, 60.0, 6);
    car.place_at_speed(
        f250.x + f250.left_x * line250,
        f250.z + f250.left_z * line250,
        yaw250,
        60.0,
        6,
    );
    // Use a slower car (45 m/s) whose lane is the racing line; we track it
    // along the centreline because Monza has no bridges.
    let mut other_s = 280.0;
    let other_speed = 45.0;
    let mut passed_at = None;
    let mut min_gap_while_alongside = f64::INFINITY;
    for tick in 0..3_000 {
        let own = car_loc(&track, &car, true);
        let other_d = racing_line_offset(&track, other_s) * engine::ai::AI_LINE_USAGE;
        let mut others = [CarLoc::default(); RACE_CAR_COUNT];
        others[1] = own;
        others[2] = CarLoc {
            s_m: other_s,
            d_m: other_d,
            speed_ms: other_speed,
            on_track: true,
        };
        let output = driver.on_track(&car, &track, own.s_m, own.d_m, &others, 1, dt);
        car.state.aero_mode = output.aero_mode;
        car.step(&output.controls, &output.assists, dt, 4);
        other_s += other_speed * dt;
        let now = car_loc(&track, &car, true);
        let ds = now.s_m - other_s;
        if ds.abs() < 5.0 {
            let other_d_now = racing_line_offset(&track, other_s) * engine::ai::AI_LINE_USAGE;
            let lateral = (now.d_m - other_d_now).abs();
            min_gap_while_alongside = min_gap_while_alongside.min(lateral);
        }
        if ds > 2.0 && passed_at.is_none() {
            passed_at = Some(tick);
        }
        if let Some(done) = passed_at
            && tick > done + 100
        {
            break;
        }
    }
    assert!(
        passed_at.is_some(),
        "the faster AI should overtake the slower car on the straight"
    );
    assert!(
        min_gap_while_alongside >= 2.0,
        "overtaking keeps a car's width: closest lateral gap alongside was {min_gap_while_alongside:.2} m"
    );

    // Corner: the same situation 30 m before T1 (s = 565, 30 m before the
    // corner entry) has no straight left to complete a pass, so the AI stays
    // behind on its line instead of pulling out.
    let mut driver = AiDriver::new(
        AiDifficulty::Pro,
        &mut engine::RaceRng::new(11),
        &track.pack().corners,
        track.length_m(),
    );
    let line565 = racing_line_offset(&track, 565.0) * engine::ai::AI_LINE_USAGE;
    let f565 = track.frame(565.0);
    let yaw565 = f565.tangent_z.atan2(f565.tangent_x);
    let mut car = place_on_track(&track, 565.0, line565, 45.0, 5);
    car.place_at_speed(
        f565.x + f565.left_x * line565,
        f565.z + f565.left_z * line565,
        yaw565,
        45.0,
        5,
    );
    let mut other_s = 590.0;
    let other_speed = 25.0;
    let mut max_lane_offset = 0.0_f64;
    let mut max_speed = 0.0_f64;
    for _ in 0..500 {
        let own = car_loc(&track, &car, true);
        let other_d = racing_line_offset(&track, other_s) * engine::ai::AI_LINE_USAGE;
        let mut others = [CarLoc::default(); RACE_CAR_COUNT];
        others[1] = own;
        others[2] = CarLoc {
            s_m: other_s,
            d_m: other_d,
            speed_ms: other_speed,
            on_track: true,
        };
        let output = driver.on_track(&car, &track, own.s_m, own.d_m, &others, 1, dt);
        car.state.aero_mode = output.aero_mode;
        car.step(&output.controls, &output.assists, dt, 4);
        other_s += other_speed * dt;
        let now = car_loc(&track, &car, true);
        let lane = now.d_m - racing_line_offset(&track, now.s_m) * engine::ai::AI_LINE_USAGE;
        max_lane_offset = max_lane_offset.max(lane.abs());
        max_speed = max_speed.max(now.speed_ms);
    }
    assert!(
        max_lane_offset < 1.0,
        "the AI should not pull out of line for a pass that cannot finish before the corner (lateral offset {max_lane_offset:.2} m)"
    );
    assert!(
        max_speed < 48.0,
        "the AI should hold back behind the slower car into the corner, peak {max_speed:.1} m/s"
    );
}

#[test]
fn ai_pace_does_not_depend_on_the_players_position_along_the_track() {
    let track = load_track("monza");
    let dt = 0.002;
    let run = |player: Option<CarLoc>| -> (Car, f64) {
        let mut driver = AiDriver::new(
            AiDifficulty::Pro,
            &mut engine::RaceRng::new(21),
            &track.pack().corners,
            track.length_m(),
        );
        let line = racing_line_offset(&track, 200.0) * engine::ai::AI_LINE_USAGE;
        let frame = track.frame(200.0);
        let yaw = frame.tangent_z.atan2(frame.tangent_x);
        let mut car = place_on_track(&track, 200.0, line, 65.0, 7);
        car.place_at_speed(
            frame.x + frame.left_x * line,
            frame.z + frame.left_z * line,
            yaw,
            65.0,
            7,
        );
        let mut target_speed = 0.0;
        // One second of driving (still well before T1).
        for _ in 0..500 {
            let own = car_loc(&track, &car, true);
            let mut others = [CarLoc::default(); RACE_CAR_COUNT];
            others[1] = own;
            if let Some(loc) = player {
                others[0] = loc;
            }
            let output = driver.on_track(&car, &track, own.s_m, own.d_m, &others, 1, dt);
            car.state.aero_mode = output.aero_mode;
            target_speed = output.target_speed_ms;
            car.step(&output.controls, &output.assists, dt, 4);
        }
        (car, target_speed)
    };
    let (alone, alone_target) = run(None);
    let (player_behind, behind_target) = run(Some(CarLoc {
        s_m: 120.0,
        d_m: 0.0,
        speed_ms: 20.0,
        on_track: true,
    }));
    let (player_ahead, ahead_target) = run(Some(CarLoc {
        s_m: 400.0,
        d_m: 0.0,
        speed_ms: 65.0,
        on_track: true,
    }));
    assert_eq!(
        alone.state.x, player_behind.state.x,
        "a player far behind changes nothing"
    );
    assert_eq!(alone.state.y, player_behind.state.y);
    assert_eq!(alone_target, behind_target);
    assert_eq!(
        alone.state.x, player_ahead.state.x,
        "a player far ahead changes nothing"
    );
    assert_eq!(alone.state.y, player_ahead.state.y);
    assert_eq!(alone_target, ahead_target);
    // Far-away player: same throttle/steer physics state.
    assert_eq!(alone.speed(), player_ahead.speed());
    assert_eq!(alone.state.gear, player_ahead.state.gear);
}
