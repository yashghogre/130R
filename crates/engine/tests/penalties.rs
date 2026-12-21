//! Seam 1: headless tests for track limits, lap invalidation and race
//! penalties on the public engine API (Monza track pack).

use std::path::Path;

use engine::AiDifficulty;
use engine::ai::RACE_CAR_COUNT;
use engine::car::{Compound, WeatherPreset};
use engine::input::{ActionState, Preset, SteeringCalibration};
use engine::race::{
    COLLISION_PENALTY_MS, HEAVY_COLLISION_PENALTY_MS, JUMP_START_PENALTY_MS,
    PIT_SPEEDING_PENALTY_MS, PenaltyKind, RESET_TO_TRACK_PENALTY_MS, RaceConfig, RaceDistance,
    RacePhase, RaceSession, RaceSnapshot, TRACK_LIMITS_PENALTY_MS, TRACK_LIMITS_PENALTY_STRIKE,
};
use engine::session::{Session, SessionConfig};
use engine::sim::DEFAULT_SUBSTEPS;
use engine::track::{TrackGeometry, TrackPack};

fn monza() -> TrackGeometry {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/tracks/monza.json");
    let pack = TrackPack::load(&path).expect("the shipped Monza pack loads and validates");
    TrackGeometry::new(pack)
}

fn session_config(preset: Preset) -> SessionConfig {
    SessionConfig {
        preset,
        calibration: SteeringCalibration::X,
        substeps: DEFAULT_SUBSTEPS,
        seed: 130,
        weather: WeatherPreset::Dry,
        compound: Compound::Soft,
    }
}

fn quick_config(preset: Preset, distance: RaceDistance, grid_slot: u8) -> RaceConfig {
    RaceConfig {
        preset,
        calibration: SteeringCalibration::X,
        substeps: DEFAULT_SUBSTEPS,
        seed: 130,
        weather: WeatherPreset::Dry,
        compound: Compound::Medium,
        distance,
        difficulty: AiDifficulty::Pro,
        team: 0,
        grid_slot,
    }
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

/// Ticks through the pre-start window and lights until the race is running.
fn tick_to_racing(race: &mut RaceSession, preset: Preset) -> RaceSnapshot {
    for _ in 0..20_000 {
        let snap = race.snapshot();
        if snap.phase == RacePhase::Racing {
            return snap;
        }
        let actions = match snap.phase {
            RacePhase::PreStart | RacePhase::Lights { .. } if preset == Preset::Advanced => {
                ActionState::default()
                    .with(ActionState::BRAKE, true)
                    .with(ActionState::HALF_THROTTLE, true)
            }
            RacePhase::PreStart | RacePhase::Lights { .. } => {
                ActionState::default().with(ActionState::THROTTLE, true)
            }
            _ => ActionState::default(),
        };
        race.tick(actions);
    }
    panic!("race never reached the green flag");
}

fn tick_n(race: &mut RaceSession, ticks: usize) -> RaceSnapshot {
    for _ in 0..ticks {
        race.tick(ActionState::default());
    }
    race.snapshot()
}

/// Signed lateral offset beyond the left (positive `side`) or right (negative
/// `side`) track-limit boundary by `beyond_m` metres.
fn beyond_edge(track: &TrackGeometry, s_m: f64, side: f64, beyond_m: f64) -> f64 {
    let (left, right) = track.width_at(s_m);
    if side >= 0.0 {
        left + beyond_m
    } else {
        -(right + beyond_m)
    }
}

// ---------------------------------------------------------------------------
// Out-of-track detection and lap invalidation
// ---------------------------------------------------------------------------

#[test]
fn out_of_track_fires_only_when_no_part_of_the_car_touches_boundary_or_track() {
    let track = monza();
    // The Monza back straight has 6.5 m half-widths and 14 m barriers, so
    // even a sideways car placed beyond the track edge sits clear of the walls.
    let station = 4300.0;
    let (left, right) = track.width_at(station);
    let cases: [(f64, f64, bool, &str); 9] = [
        (0.0, 0.0, false, "centreline"),
        (left - 0.5, 0.0, false, "inside the left edge"),
        (left + 0.99, 0.0, false, "car overlapping the left boundary"),
        (
            left + 1.0,
            0.0,
            false,
            "car just touching the left boundary",
        ),
        (left + 1.01, 0.0, true, "car fully past the left boundary"),
        (
            -(right + 1.0),
            0.0,
            false,
            "car just touching the right boundary",
        ),
        (
            -(right + 1.02),
            0.0,
            true,
            "car fully past the right boundary",
        ),
        (
            left + 2.75,
            std::f64::consts::FRAC_PI_2,
            false,
            "sideways car touching the left boundary with its tail",
        ),
        (
            left + 2.9,
            std::f64::consts::FRAC_PI_2,
            true,
            "sideways car fully past the left boundary",
        ),
    ];
    for (d_m, yaw_offset, expected_off_track, label) in cases {
        let mut session = Session::new(track.clone(), session_config(Preset::Advanced));
        place_session_car(&mut session, &track, station, d_m, yaw_offset, 0.0, 1);
        session.tick(ActionState::default());
        let snap = session.snapshot();
        assert_eq!(
            snap.off_track, expected_off_track,
            "{label}: d = {d_m:.3} m (left {left:.2} m, right {right:.2} m), off_track = {}",
            snap.off_track
        );
    }
}

#[test]
fn timed_session_invalidates_out_of_track_laps_and_never_makes_them_best() {
    let track = monza();
    let length = track.length_m();
    let mut session = Session::new(track.clone(), session_config(Preset::Advanced));
    let start = session.snapshot();
    assert!(!start.lap_invalid && !start.last_lap_invalid);

    // (a) A clean short lap from near the line (scenario setup) becomes the
    // best lap.
    place_session_car(&mut session, &track, length - 30.0, 0.0, 0.0, 40.0, 6);
    let mut valid_lap_ms = None;
    for _ in 0..2_000 {
        session.tick(ActionState::default());
        let snap = session.snapshot();
        if snap.lap >= 2 {
            assert!(!snap.last_lap_invalid, "on-track lap is valid");
            assert!(!snap.lap_invalid);
            valid_lap_ms = snap.last_lap_ms;
            assert_eq!(snap.best_lap_ms, valid_lap_ms);
            break;
        }
    }
    let valid_lap_ms = valid_lap_ms.expect("valid lap completes");
    let best_before = session.snapshot().best_lap_ms;
    assert_eq!(best_before, Some(valid_lap_ms));

    // (b) A faster lap that leaves the track before the line is invalidated:
    // it shows as the last lap but is never the best lap, and the new lap
    // starts invalid while the car is still outside the boundary. The right
    // side is used because the Monza pit lane corridor runs along the left.
    let edge = beyond_edge(&track, length - 10.0, -1.0, 2.0);
    place_session_car(&mut session, &track, length - 10.0, edge, 0.0, 45.0, 6);
    let mut saw_invalid_current = false;
    let mut invalid_lap_ms = None;
    for _ in 0..2_000 {
        session.tick(ActionState::default());
        let snap = session.snapshot();
        if snap.lap == 2 {
            assert!(snap.off_track, "car is outside the boundary");
            assert!(snap.lap_invalid, "leaving the track invalidates the lap");
            saw_invalid_current = true;
            break;
        }
    }
    assert!(
        saw_invalid_current,
        "the current lap shows the invalid state while off track"
    );
    for _ in 0..2_000 {
        session.tick(ActionState::default());
        let snap = session.snapshot();
        if snap.lap >= 3 {
            assert!(snap.last_lap_invalid, "off-track lap is marked invalid");
            invalid_lap_ms = snap.last_lap_ms;
            assert!(
                invalid_lap_ms.expect("last lap time kept") < valid_lap_ms,
                "the invalid lap is faster than the valid best, so only invalidation keeps it out of best"
            );
            assert_eq!(
                snap.best_lap_ms,
                Some(valid_lap_ms),
                "an invalid lap never becomes the best lap"
            );
            assert!(snap.lap_invalid, "the next lap also starts off track");
            break;
        }
    }
    assert!(
        invalid_lap_ms.is_some(),
        "the off-track lap completes and is reported as invalid"
    );

    // (c) A race session keeps every lap eligible (no lap invalidation) and
    // records the same boundary excursion as a track-limit strike instead.
    let mut race = RaceSession::new(
        track.clone(),
        quick_config(Preset::Advanced, RaceDistance::Short, 6),
    );
    tick_to_racing(&mut race, Preset::Advanced);
    let off_d = beyond_edge(&track, 300.0, 1.0, 2.0);
    race.place_player(300.0, off_d, 0.0, 5.0, 2);
    race.tick(ActionState::default());
    let snap = race.snapshot();
    assert!(snap.player.off_track);
    assert!(
        !snap.player.lap_invalid,
        "races use strikes, not invalidation"
    );
    assert_eq!(snap.cars[0].track_limit_strikes, 1);
}

// ---------------------------------------------------------------------------
// Race track-limit strikes, pit speeding, jump start, collision and reset
// ---------------------------------------------------------------------------

#[test]
fn race_track_limits_warn_on_the_first_strike_and_penalise_from_the_third() {
    let track = monza();
    let mut race = RaceSession::new(
        track.clone(),
        quick_config(Preset::Advanced, RaceDistance::Short, 6),
    );
    tick_to_racing(&mut race, Preset::Advanced);
    let station = 300.0;
    let off_d = beyond_edge(&track, station, 1.0, 2.0);

    // Strike 1: warning only, no time added.
    race.place_player(station, off_d, 0.0, 5.0, 2);
    race.tick(ActionState::default());
    let snap = race.snapshot();
    assert_eq!(snap.cars[0].track_limit_strikes, 1);
    assert_eq!(snap.cars[0].penalty_ms, 0);
    let notice = snap.last_notice.expect("warning notice");
    assert_eq!(notice.kind, PenaltyKind::TrackLimitsWarning);
    assert_eq!(notice.car, 0);
    assert_eq!(notice.time_ms, 0);
    assert!(snap.current_notice().is_some());

    // Back on track, then strike 2: still no penalty.
    race.place_player(station, 0.0, 0.0, 5.0, 2);
    race.tick(ActionState::default());
    assert!(!race.snapshot().player.off_track);
    race.place_player(station, off_d, 0.0, 5.0, 2);
    race.tick(ActionState::default());
    let snap = race.snapshot();
    assert_eq!(snap.cars[0].track_limit_strikes, 2);
    assert_eq!(snap.cars[0].penalty_ms, 0);

    // Strike 3 and every strike after: +5 s each.
    for strike in 3..=5u32 {
        race.place_player(station, 0.0, 0.0, 5.0, 2);
        race.tick(ActionState::default());
        race.place_player(station, off_d, 0.0, 5.0, 2);
        race.tick(ActionState::default());
        let snap = race.snapshot();
        assert_eq!(snap.cars[0].track_limit_strikes, strike);
        assert_eq!(
            snap.cars[0].penalty_ms,
            u64::from(strike - TRACK_LIMITS_PENALTY_STRIKE + 1) * TRACK_LIMITS_PENALTY_MS
        );
        let notice = snap.last_notice.expect("track-limit penalty notice");
        assert_eq!(notice.kind, PenaltyKind::TrackLimits);
        assert_eq!(notice.car, 0);
        assert_eq!(notice.time_ms, TRACK_LIMITS_PENALTY_MS);
    }
}

#[test]
fn pit_speeding_adds_five_seconds_once_per_overspeed_episode_and_exempts_pit_assist() {
    let track = monza();
    let lane_s = 200.0;
    let lane_frame = track.pit_lane_frame(lane_s);
    let point = track.project(lane_frame.x, lane_frame.z);
    assert!(track.in_pit_corridor(lane_frame.x, lane_frame.z));
    assert!(
        !track.is_on_track(point.s, point.d),
        "the test station is on dedicated pit lane tarmac past the entry overlap"
    );
    let track_frame = track.frame(point.s);
    let yaw_offset = lane_frame.tangent_z.atan2(lane_frame.tangent_x)
        - track_frame.tangent_z.atan2(track_frame.tangent_x);
    let limit_kmh = track.pit_lane_speed_limit_kmh();

    // Advanced over the limit on dedicated pit lane tarmac: +5 s once, even
    // while the speed stays above the limit for several ticks.
    let mut race = RaceSession::new(
        track.clone(),
        quick_config(Preset::Advanced, RaceDistance::Short, 6),
    );
    tick_to_racing(&mut race, Preset::Advanced);
    race.place_player(point.s, point.d, yaw_offset, 110.0 / 3.6, 5);
    race.tick(ActionState::default());
    let snap = race.snapshot();
    assert_eq!(snap.player.pit_phase, engine::PitPhase::InLane);
    assert!(
        snap.player.speed_kmh > limit_kmh,
        "overspeed is real: {:.1} km/h against the {:.0} km/h limit",
        snap.player.speed_kmh,
        limit_kmh
    );
    assert_eq!(snap.cars[0].penalty_ms, PIT_SPEEDING_PENALTY_MS);
    let notice = snap.last_notice.expect("pit speeding notice");
    assert_eq!(notice.kind, PenaltyKind::PitSpeeding);
    assert_eq!(notice.car, 0);
    assert_eq!(notice.time_ms, PIT_SPEEDING_PENALTY_MS);
    tick_n(&mut race, 5);
    assert_eq!(
        race.snapshot().cars[0].penalty_ms,
        PIT_SPEEDING_PENALTY_MS,
        "one speeding episode adds one penalty"
    );

    // Under the limit on the same lane tarmac: no penalty.
    let mut clean = RaceSession::new(
        track.clone(),
        quick_config(Preset::Advanced, RaceDistance::Short, 6),
    );
    tick_to_racing(&mut clean, Preset::Advanced);
    clean.place_player(point.s, point.d, yaw_offset, 70.0 / 3.6, 4);
    tick_n(&mut clean, 10);
    let snap = clean.snapshot();
    assert_eq!(snap.player.pit_phase, engine::PitPhase::InLane);
    assert_eq!(snap.cars[0].penalty_ms, 0);
    assert_eq!(snap.cars[0].track_limit_strikes, 0);
    assert!(snap.last_notice.is_none());

    // Beginner Pit Assist owns the throttle in the lane and brakes
    // automatically, so it is exempt even when the car enters over the limit.
    let mut assisted = RaceSession::new(
        track.clone(),
        quick_config(Preset::Beginner, RaceDistance::Short, 6),
    );
    tick_to_racing(&mut assisted, Preset::Beginner);
    assisted.place_player(point.s, point.d, yaw_offset, 110.0 / 3.6, 5);
    assisted.tick(ActionState::default());
    let snap = assisted.snapshot();
    assert_eq!(snap.player.pit_phase, engine::PitPhase::InLane);
    assert!(snap.player.speed_kmh > limit_kmh + 1.0);
    assert_eq!(snap.cars[0].penalty_ms, 0);
    assert!(snap.last_notice.is_none());

    // AI car over the limit on dedicated pit lane tarmac gets the same +5 s.
    let mut ai_race = RaceSession::new(
        track.clone(),
        quick_config(Preset::Advanced, RaceDistance::Short, 6),
    );
    tick_to_racing(&mut ai_race, Preset::Advanced);
    tick_n(&mut ai_race, 600);
    ai_race.place_ai_car(1, point.s, point.d, yaw_offset, 110.0 / 3.6, 5);
    ai_race.tick(ActionState::default());
    let snap = ai_race.snapshot();
    assert_eq!(snap.cars[1].pit_phase, engine::PitPhase::InLane);
    assert_eq!(snap.cars[1].penalty_ms, PIT_SPEEDING_PENALTY_MS);
    let notice = snap.last_notice.expect("AI pit speeding notice");
    assert_eq!(notice.kind, PenaltyKind::PitSpeeding);
    assert_eq!(notice.car, 1);
    tick_n(&mut ai_race, 5);
    assert_eq!(
        ai_race.snapshot().cars[1].penalty_ms,
        PIT_SPEEDING_PENALTY_MS
    );
}

#[test]
fn jump_start_adds_five_seconds_at_lights_out_with_a_notice() {
    let track = monza();
    // From pole no car sits ahead, so the moving car cannot also collide
    // with a stationary grid car while the jump start is detected.
    let mut race = RaceSession::new(
        track.clone(),
        quick_config(Preset::Advanced, RaceDistance::Short, 1),
    );
    let mut released = false;
    let mut lights_out = None;
    let mut snap_at_lights_out = None;
    for _ in 0..8_000 {
        let snap = race.snapshot();
        let mut actions = ActionState::default();
        match snap.phase {
            RacePhase::PreStart => {
                actions = actions
                    .with(ActionState::BRAKE, true)
                    .with(ActionState::HALF_THROTTLE, true);
            }
            RacePhase::Lights { lit } => {
                if lit >= 3 || released {
                    released = true;
                    actions = actions.with(ActionState::HALF_THROTTLE, true);
                } else {
                    actions = actions
                        .with(ActionState::BRAKE, true)
                        .with(ActionState::HALF_THROTTLE, true);
                }
            }
            RacePhase::Racing => {
                lights_out = Some(snap.tick);
                snap_at_lights_out = Some(snap);
                break;
            }
            RacePhase::Finished => {}
        }
        race.tick(actions);
    }
    let _ = lights_out.expect("lights out");
    let snap = snap_at_lights_out.expect("snapshot at lights out");
    assert!(released && snap.jump_start, "the release was a jump start");
    assert_eq!(snap.cars[0].penalty_ms, JUMP_START_PENALTY_MS);
    let notice = snap.last_notice.expect("jump start notice");
    assert_eq!(notice.kind, PenaltyKind::JumpStart);
    assert_eq!(notice.car, 0);
    assert_eq!(notice.time_ms, JUMP_START_PENALTY_MS);
    assert_eq!(notice.tick, snap.tick);
    assert!(snap.current_notice().is_some());
    // The notice expires after PENALTY_NOTICE_MS, the penalty stays.
    let later = tick_n(&mut race, 2_100);
    assert!(later.tick - snap.tick >= 2_100);
    assert!(later.current_notice().is_none());
    assert_eq!(later.cars[0].penalty_ms, JUMP_START_PENALTY_MS);
}

#[test]
fn collisions_add_five_seconds_or_ten_for_a_heavy_hit_to_the_car_at_fault() {
    let track = monza();
    let closing_speeds = [
        (5.0, COLLISION_PENALTY_MS, PenaltyKind::Collision),
        (
            20.0,
            HEAVY_COLLISION_PENALTY_MS,
            PenaltyKind::HeavyCollision,
        ),
    ];

    // Player drives into a stationary AI car: player at fault. The AI car is
    // placed far ahead at 1200 m so no other AI car is nearby.
    for (closing_ms, expected_penalty, expected_kind) in closing_speeds {
        let mut race = RaceSession::new(
            track.clone(),
            quick_config(Preset::Advanced, RaceDistance::Short, 6),
        );
        tick_to_racing(&mut race, Preset::Advanced);
        tick_n(&mut race, 600);
        race.place_ai_car(2, 1_200.0, 0.0, 0.0, 0.0, 1);
        race.place_player(1_200.0 - 5.4, 0.0, 0.0, closing_ms, 3);
        race.tick(ActionState::default());
        let snap = race.snapshot();
        assert!(snap.cars[0].contacts >= 1, "the cars made contact");
        assert_eq!(snap.cars[0].penalty_ms, expected_penalty);
        assert_eq!(snap.cars[2].penalty_ms, 0, "the car hit is not at fault");
        let notice = snap.last_notice.expect("collision notice");
        assert_eq!(notice.kind, expected_kind);
        assert_eq!(notice.car, 0);
        assert_eq!(notice.time_ms, expected_penalty);
    }

    // AI car drives into the stationary player: AI at fault.
    for (closing_ms, expected_penalty, expected_kind) in closing_speeds {
        let mut race = RaceSession::new(
            track.clone(),
            quick_config(Preset::Advanced, RaceDistance::Short, 6),
        );
        tick_to_racing(&mut race, Preset::Advanced);
        tick_n(&mut race, 600);
        race.place_player(1_200.0, 0.0, 0.0, 0.0, 1);
        race.place_ai_car(1, 1_200.0 - 5.4, 0.0, 0.0, closing_ms, 3);
        race.tick(ActionState::default());
        let snap = race.snapshot();
        assert!(snap.cars[1].contacts >= 1, "the AI car made contact");
        assert_eq!(snap.cars[0].penalty_ms, 0);
        assert_eq!(snap.cars[1].penalty_ms, expected_penalty);
        let notice = snap.last_notice.expect("AI collision notice");
        assert_eq!(notice.kind, expected_kind);
        assert_eq!(notice.car, 1);
        assert_eq!(notice.time_ms, expected_penalty);
    }
}

#[test]
fn reset_to_track_key_adds_five_seconds_of_race_time_and_a_notice() {
    let track = monza();
    let mut race = RaceSession::new(
        track.clone(),
        quick_config(Preset::Advanced, RaceDistance::Short, 6),
    );
    tick_to_racing(&mut race, Preset::Advanced);
    tick_n(&mut race, 500);
    let before = race.snapshot();
    assert_eq!(before.cars[0].penalty_ms, 0);
    race.tick(ActionState::default().with(ActionState::RESET, true));
    let after = race.snapshot();
    assert_eq!(after.player.resets, 1);
    assert_eq!(after.cars[0].penalty_ms, RESET_TO_TRACK_PENALTY_MS);
    let notice = after.last_notice.expect("reset notice");
    assert_eq!(notice.kind, PenaltyKind::ResetToTrack);
    assert_eq!(notice.car, 0);
    assert_eq!(notice.time_ms, RESET_TO_TRACK_PENALTY_MS);
    assert!(
        after.player.current_lap_ms < before.player.current_lap_ms + 5_000,
        "the race serves the reset as race time at the end, not as a 5 s lap-time add"
    );
}

#[test]
fn ai_cars_receive_track_limit_strikes_and_time_penalties_like_the_player() {
    let track = monza();
    let mut race = RaceSession::new(
        track.clone(),
        quick_config(Preset::Advanced, RaceDistance::Short, 6),
    );
    tick_to_racing(&mut race, Preset::Advanced);
    tick_n(&mut race, 600);
    let station = 300.0;
    let off_d = beyond_edge(&track, station, 1.0, 2.0);
    for strike in 1..=4u32 {
        race.place_ai_car(1, station, off_d, 0.0, 5.0, 2);
        race.tick(ActionState::default());
        let snap = race.snapshot();
        assert!(snap.cars[1].off_track, "AI car left the track");
        assert_eq!(snap.cars[1].track_limit_strikes, strike);
        let expected = if strike < TRACK_LIMITS_PENALTY_STRIKE {
            0
        } else {
            u64::from(strike - TRACK_LIMITS_PENALTY_STRIKE + 1) * TRACK_LIMITS_PENALTY_MS
        };
        assert_eq!(snap.cars[1].penalty_ms, expected, "strike {strike}");
        if strike == 1 {
            let notice = snap.last_notice.expect("AI warning");
            assert_eq!(notice.kind, PenaltyKind::TrackLimitsWarning);
            assert_eq!(notice.car, 1);
        }
        if strike >= TRACK_LIMITS_PENALTY_STRIKE {
            let notice = snap.last_notice.expect("AI track-limit penalty");
            assert_eq!(notice.kind, PenaltyKind::TrackLimits);
            assert_eq!(notice.car, 1);
            assert_eq!(notice.time_ms, TRACK_LIMITS_PENALTY_MS);
        }
        race.place_ai_car(1, station, 0.0, 0.0, 5.0, 2);
        race.tick(ActionState::default());
        assert!(!race.snapshot().cars[1].off_track);
    }
}

// ---------------------------------------------------------------------------
// Results order and times after penalties
// ---------------------------------------------------------------------------

#[test]
fn penalties_are_added_to_final_times_and_reorder_the_results() {
    let track = monza();
    // Beginner from last on the final-lap diagnostic start: cars ahead
    // finish before the player, including T. Okafor (car 7).
    let mut race = RaceSession::new(
        track.clone(),
        quick_config(Preset::Beginner, RaceDistance::Short, 20),
    );
    race.start_on_final_lap();
    let mut penalised = false;
    for _ in 0..40_000 {
        let snap = race.snapshot();
        if snap.phase == RacePhase::Finished {
            break;
        }
        // As soon as T. Okafor (car 7) has finished, give it three track-limit
        // strikes: +5 s drops it behind the player.
        if !penalised && snap.cars[7].finished && !snap.cars[0].finished {
            let station = 300.0;
            let off_d = beyond_edge(&track, station, 1.0, 2.0);
            for _ in 0..TRACK_LIMITS_PENALTY_STRIKE {
                race.place_ai_car(7, station, off_d, 0.0, 5.0, 2);
                race.tick(ActionState::default());
                race.place_ai_car(7, station, 0.0, 0.0, 5.0, 2);
                race.tick(ActionState::default());
            }
            penalised = true;
            continue;
        }
        race.tick(ActionState::default().with(ActionState::THROTTLE, true));
    }
    assert!(penalised, "T. Okafor finished before the player");
    let end = race.snapshot();
    assert_eq!(end.phase, RacePhase::Finished);
    let okafor = &end.cars[7];
    let player = &end.cars[0];
    assert_eq!(okafor.penalty_ms, TRACK_LIMITS_PENALTY_MS);
    assert_eq!(
        okafor.final_time_ms,
        Some(okafor.finish_time_ms.expect("road finish") + TRACK_LIMITS_PENALTY_MS)
    );
    assert_eq!(player.penalty_ms, 0);
    assert_eq!(player.final_time_ms, player.finish_time_ms);
    assert!(
        okafor.final_time_ms.expect("final time") > player.final_time_ms.expect("final time"),
        "the penalty drops T. Okafor behind the player: Okafor {:?} vs player {:?}",
        okafor.final_time_ms,
        player.final_time_ms
    );
    assert!(
        player.position < okafor.position,
        "results order includes penalties: player P{} vs Okafor P{}",
        player.position,
        okafor.position
    );
    // Every finished car is ordered by final time including penalties.
    for rank in 1..RACE_CAR_COUNT {
        let ahead = &end.cars[usize::from(end.order[rank - 1])];
        let behind = &end.cars[usize::from(end.order[rank])];
        if let (Some(ta), Some(tb)) = (ahead.final_time_ms, behind.final_time_ms) {
            assert!(ta <= tb, "final times order the results: {ta} <= {tb}");
        }
    }
    assert_eq!(end.order.to_vec(), {
        // Finished cars sort first by final time including penalties; the
        // remaining unfinished cars follow in running order.
        let finished: Vec<u8> = end
            .order
            .iter()
            .copied()
            .filter(|&index| end.cars[usize::from(index)].final_time_ms.is_some())
            .collect();
        assert!(finished.contains(&0) && finished.contains(&7));
        assert!(
            end.order[..finished.len()]
                .iter()
                .all(|&index| end.cars[usize::from(index)].final_time_ms.is_some()),
            "every finished car sorts ahead of unfinished cars: {:?}",
            end.order
        );
        let mut sorted = finished.clone();
        sorted.sort_by_key(|&index| {
            (
                end.cars[usize::from(index)]
                    .final_time_ms
                    .unwrap_or(u64::MAX),
                index,
            )
        });
        assert_eq!(finished, sorted);
        end.order.to_vec()
    });
}
