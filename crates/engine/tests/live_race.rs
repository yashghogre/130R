//! Seam 1: headless tests for the shared race engine in live mode: 2-8 human
//! cars, zero AI cars, per-human rules and classification.

#![allow(clippy::unwrap_used, reason = "test code asserts on known fixtures")]

use std::path::Path;

use engine::car::{Compound, WeatherPreset};
use engine::input::{ActionState, Preset, SteeringCalibration};
use engine::qualifying::{QualifyingEntry, QualifyingResult};
use engine::race::{
    COLLISION_PENALTY_MS, JUMP_START_PENALTY_MS, LIVE_FINISH_GRACE_MS, LIVE_PIT_BOX_SLOTS,
    MAX_LIVE_SEATS, PIT_SPEEDING_PENALTY_MS, PenaltyKind, RESET_TO_TRACK_PENALTY_MS, RaceConfig,
    RaceDistance, RacePhase, RaceSession, SeatConfig, TRACK_LIMITS_PENALTY_MS,
    TRACK_LIMITS_PENALTY_STRIKE,
};
use engine::roster::selected_team;
use engine::session::{LaunchOutcome, PitPhase, SECTOR_COUNT, Session, SessionConfig};
use engine::sim::DEFAULT_SUBSTEPS;
use engine::track::{TrackGeometry, TrackModel, TrackPack};

fn load_track(name: &str) -> TrackGeometry {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../data/tracks/{name}.json"));
    let pack = TrackPack::load(&path).expect("the shipped track pack loads and validates");
    TrackGeometry::new(pack)
}

fn live_config(weather: WeatherPreset, seed: u64) -> RaceConfig {
    RaceConfig {
        preset: Preset::Beginner,
        calibration: SteeringCalibration::X,
        substeps: DEFAULT_SUBSTEPS,
        seed,
        weather,
        compound: Compound::Medium,
        distance: RaceDistance::Short,
        difficulty: engine::AiDifficulty::Pro,
        team: 0,
        grid_slot: 20,
    }
}

fn seat(
    team: u8,
    preset: Preset,
    calibration: SteeringCalibration,
    compound: Compound,
) -> SeatConfig {
    SeatConfig {
        team,
        preset,
        calibration,
        compound,
    }
}

fn mixed_seats(count: usize) -> Vec<SeatConfig> {
    (0..count)
        .map(|index| {
            let preset = if index % 2 == 0 {
                Preset::Beginner
            } else {
                Preset::Advanced
            };
            let calibration = if index % 3 == 0 {
                SteeringCalibration::X
            } else {
                SteeringCalibration::Y
            };
            let compound = match index % 3 {
                0 => Compound::Soft,
                1 => Compound::Medium,
                _ => Compound::Hard,
            };
            seat((index as u8 * 3) % 10, preset, calibration, compound)
        })
        .collect()
}

fn pre_start_actions(seats: &[SeatConfig]) -> Vec<ActionState> {
    seats
        .iter()
        .map(|seat| match seat.preset {
            Preset::Beginner => ActionState::default().with(ActionState::THROTTLE, true),
            Preset::Advanced => ActionState::default()
                .with(ActionState::BRAKE, true)
                .with(ActionState::HALF_THROTTLE, true),
        })
        .collect()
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
// Determinism and car composition
// ---------------------------------------------------------------------------

#[test]
fn live_races_with_two_four_and_eight_humans_are_deterministic_and_have_no_ai() {
    let track = load_track("monza");
    for count in [2usize, 4, 8] {
        let seats = mixed_seats(count);
        let config = live_config(WeatherPreset::Dry, 130);
        let mut first = RaceSession::new_live(track.clone(), config, &seats);
        let mut second = RaceSession::new_live(track.clone(), config, &seats);
        first.skip_start_sequence();
        second.skip_start_sequence();
        assert_eq!(first.state_hash(), second.state_hash());
        let start = first.snapshot();
        assert_eq!(start.cars.len(), count);
        assert_eq!(start.order.len(), count);
        assert_eq!(start.order, (0..count as u8).collect::<Vec<_>>());
        assert!(start.cars.iter().all(|car| car.name.is_empty()));
        assert_eq!(start.cars.iter().filter(|car| car.is_player).count(), 1);

        for tick in 0..1_500u64 {
            let inputs: Vec<ActionState> = (0..count)
                .map(|seat_index| {
                    let steer_left = (tick + seat_index as u64 * 37) % 500 < 60;
                    let steer_right = (tick + seat_index as u64 * 53) % 500 < 60;
                    ActionState::default()
                        .with(ActionState::THROTTLE, true)
                        .with(ActionState::STEER_LEFT, steer_left)
                        .with(ActionState::STEER_RIGHT, steer_right)
                })
                .collect();
            first.tick_many(&inputs);
            second.tick_many(&inputs);
            if tick % 250 == 0 || tick + 1 == 1_500 {
                assert_eq!(
                    first.snapshot(),
                    second.snapshot(),
                    "snapshots differ at tick {tick} for {count} seats"
                );
                assert_eq!(
                    first.state_hash(),
                    second.state_hash(),
                    "state hashes differ at tick {tick} for {count} seats"
                );
            }
        }
        let end = first.snapshot();
        assert_eq!(end.cars.len(), count);
        assert_eq!(end.order.len(), count);
        assert!(
            end.cars.iter().all(|car| car.name.is_empty()),
            "live races have no AI cars (AI cars carry driver names)"
        );
        assert_eq!(end.phase, RacePhase::Racing);
    }
}

// ---------------------------------------------------------------------------
// Each human car runs the production Session rules
// ---------------------------------------------------------------------------

fn reference_session(
    track: &TrackGeometry,
    config: RaceConfig,
    seat: &SeatConfig,
    seat_index: usize,
) -> Session {
    let grid = track
        .pack()
        .grid_slots
        .iter()
        .find(|grid| grid.slot == (seat_index + 1) as u8)
        .expect("grid slot exists");
    let (_, _, yaw) = track.centerline(grid.s_m);
    let mut session = Session::new(
        track.clone(),
        SessionConfig {
            preset: seat.preset,
            calibration: seat.calibration,
            substeps: config.substeps.max(1),
            seed: config.seed,
            weather: config.weather,
            compound: config.weather.starting_compound(seat.compound),
        },
    );
    session.place_car(grid.x, grid.z, yaw, 0.0, 1);
    session.set_grid_start(true);
    session.set_lap_invalidation(false);
    session.set_reset_penalty_ms(0);
    session.set_pit_box(LIVE_PIT_BOX_SLOTS[seat_index]);
    session
}

#[test]
fn each_human_car_matches_a_production_session_for_the_same_inputs() {
    let track = load_track("monza");
    let seats = vec![
        seat(0, Preset::Beginner, SteeringCalibration::X, Compound::Soft),
        seat(3, Preset::Advanced, SteeringCalibration::Y, Compound::Hard),
        seat(7, Preset::Beginner, SteeringCalibration::Y, Compound::Hard),
    ];
    let config = live_config(WeatherPreset::Dry, 131);
    let mut race = RaceSession::new_live(track.clone(), config, &seats);
    let mut references: Vec<Option<Session>> = vec![None; seats.len()];
    for _ in 0..20_000 {
        let snap = race.snapshot();
        if snap.phase == RacePhase::Racing {
            break;
        }
        let inputs = pre_start_actions(&seats);
        race.tick_many(&inputs);
        let after = race.snapshot();
        if after.phase == RacePhase::Racing {
            // The lights-out tick itself stepped every Session for the first
            // time with the same pre-start actions.
            for (seat_index, seat_config) in seats.iter().enumerate() {
                let mut reference = reference_session(&track, config, seat_config, seat_index);
                reference.begin_launch(LaunchOutcome::Clean);
                // The race feeds each human the live gap to the car ahead at
                // the grid: pole has none, the others sit 8 m (0.53 s) behind.
                if seat_index > 0 {
                    reference.set_car_ahead_gap_s(Some(0.5));
                }
                reference.tick(inputs[seat_index]);
                references[seat_index] = Some(reference);
            }
        }
    }
    assert!(
        references.iter().all(Option::is_some),
        "the race started and every reference Session was created"
    );

    for tick in 0..1_500u64 {
        let inputs: Vec<ActionState> = seats
            .iter()
            .enumerate()
            .map(|(seat_index, seat_config)| {
                let throttle = tick % 200 < 150;
                let steer_left = (tick + seat_index as u64 * 31) % 400 < 40;
                match seat_config.preset {
                    Preset::Beginner => ActionState::default()
                        .with(ActionState::THROTTLE, throttle)
                        .with(ActionState::STEER_LEFT, steer_left),
                    Preset::Advanced => ActionState::default()
                        .with(ActionState::HALF_THROTTLE, throttle)
                        .with(ActionState::BRAKE, tick % 200 >= 150)
                        .with(ActionState::STEER_LEFT, steer_left)
                        .with(ActionState::SHIFT_UP, tick % 200 == 40 || tick % 200 == 90),
                }
            })
            .collect();
        race.tick_many(&inputs);
        for (seat_index, reference) in references.iter_mut().enumerate() {
            let reference = reference.as_mut().expect("reference Session exists");
            reference.tick(inputs[seat_index]);
        }
        if tick % 250 == 0 || tick + 1 == 1_500 {
            for (seat_index, reference) in references.iter().enumerate() {
                let reference = reference.as_ref().expect("reference Session exists");
                let viewer = race.snapshot_for(seat_index as u8);
                assert_eq!(
                    viewer.player,
                    reference.snapshot(),
                    "seat {seat_index} Session snapshot diverged at tick {tick}"
                );
                let car = &viewer.cars[seat_index];
                let snap = reference.snapshot();
                assert_eq!(car.laps_completed, snap.lap.saturating_sub(1));
                assert_eq!(car.pit_phase, snap.pit_phase);
                assert_eq!(car.compound, snap.compound);
                assert_eq!(car.tyre_wear, snap.tyre_wear);
                assert_eq!(car.x, snap.x);
                assert_eq!(car.z, snap.z);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Lights, free-rev launch and jump start per human
// ---------------------------------------------------------------------------

#[test]
fn lights_launch_and_jump_start_are_tracked_per_human() {
    let track = load_track("monza");
    // Seat 0: Advanced half throttle, releases brake after light 3 (jump start).
    // Seat 1: Beginner launch assist (cannot jump start).
    // Seat 2: Advanced full throttle, holds brake until lights out (over-rev).
    let seats = vec![
        seat(
            0,
            Preset::Advanced,
            SteeringCalibration::X,
            Compound::Medium,
        ),
        seat(
            1,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
        seat(
            2,
            Preset::Advanced,
            SteeringCalibration::X,
            Compound::Medium,
        ),
    ];
    let mut race = RaceSession::new_live(track, live_config(WeatherPreset::Dry, 130), &seats);
    let mut saw_release_before_lights = false;
    let mut lights_out = None;
    for _ in 0..20_000 {
        let snap = race.snapshot();
        if snap.phase == RacePhase::Racing {
            lights_out = Some(snap);
            break;
        }
        let lit = snap.lights_lit;
        let mut inputs = pre_start_actions(&seats);
        if lit >= 3 {
            // Seat 0 releases the brake and creeps forward: jump start.
            inputs[0] = ActionState::default().with(ActionState::HALF_THROTTLE, true);
            saw_release_before_lights = true;
        }
        // Seat 2 holds brake and full throttle for the over-rev.
        inputs[2] = ActionState::default()
            .with(ActionState::BRAKE, true)
            .with(ActionState::THROTTLE, true);
        race.tick_many(&inputs);
        let after = race.snapshot();
        if after.tick >= 1_500 && after.phase == RacePhase::PreStart && lit == 0 {
            // Long enough during the pre-start window for the free-revving
            // engines to reach their per-seat targets.
            let viewer0 = race.snapshot_for(0);
            let viewer1 = race.snapshot_for(1);
            let viewer2 = race.snapshot_for(2);
            assert!(
                (viewer0.launch_rpm - engine::race::LAUNCH_HALF_REV_RPM).abs() < 50.0,
                "seat 0 Advanced half throttle revs toward 9,500 rpm, was {:.0}",
                viewer0.launch_rpm
            );
            assert!(
                (viewer1.launch_rpm - engine::race::LAUNCH_ASSIST_RPM).abs() < 50.0,
                "seat 1 Beginner assist holds 10,500 rpm, was {:.0}",
                viewer1.launch_rpm
            );
            assert!(
                (viewer2.launch_rpm - engine::race::LAUNCH_FULL_REV_RPM).abs() < 50.0,
                "seat 2 Advanced full throttle revs toward 13,800 rpm, was {:.0}",
                viewer2.launch_rpm
            );
            assert!(viewer0.launch_band);
            assert!(viewer1.launch_band);
            assert!(!viewer2.launch_band);
            assert!(!viewer0.jump_start && !viewer1.jump_start && !viewer2.jump_start);
        }
    }
    assert!(saw_release_before_lights);
    let snap = lights_out.expect("lights out");
    assert!(snap.jump_start, "seat 0 moved early");
    let viewer0 = race.snapshot_for(0);
    assert!(viewer0.jump_start);
    assert!(viewer0.jump_start_tick.is_some());
    let viewer1 = race.snapshot_for(1);
    assert!(!viewer1.jump_start);
    assert_eq!(viewer1.jump_start_tick, None);
    // Seat 0's jump start is served at lights out (+5 s); the others are clean.
    assert_eq!(viewer0.cars[0].penalty_ms, JUMP_START_PENALTY_MS);
    assert_eq!(viewer0.cars[1].penalty_ms, 0);
    assert_eq!(viewer0.cars[2].penalty_ms, 0);
    assert_eq!(
        viewer0.last_notice.map(|notice| notice.kind),
        Some(PenaltyKind::JumpStart)
    );
    assert_eq!(viewer0.last_notice.map(|notice| notice.car), Some(0));
    // Advanced full throttle over-revs on launch; Beginner assist does not.
    assert!(!viewer0.cars[2].dnf);
    let after = race.snapshot();
    assert!(!after.player.launch_wheelspin);
    assert!(race.snapshot_for(2).player.launch_wheelspin);
}

// ---------------------------------------------------------------------------
// Contacts, track limits, pit speeding and reset penalties per human
// ---------------------------------------------------------------------------

#[test]
fn human_track_limits_reset_and_pit_speeding_penalties_apply_per_car() {
    let track = load_track("monza");
    let seats = vec![
        seat(
            0,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
        seat(
            1,
            Preset::Advanced,
            SteeringCalibration::X,
            Compound::Medium,
        ),
    ];
    let mut race =
        RaceSession::new_live(track.clone(), live_config(WeatherPreset::Dry, 130), &seats);
    race.skip_start_sequence();
    race.tick_many(&[ActionState::default(), ActionState::default()]);

    // Track limits on seat 1 only: warning, second strike, third strike +5 s.
    let station = 300.0;
    let off_d = beyond_edge(&track, station, 1.0, 2.0);
    for strike in 1..=3u32 {
        race.place_human(1, station, off_d, 0.0, 5.0, 2);
        race.tick_many(&[ActionState::default(), ActionState::default()]);
        let snap = race.snapshot();
        assert!(snap.cars[1].off_track);
        assert_eq!(snap.cars[1].track_limit_strikes, strike);
        assert_eq!(snap.cars[0].track_limit_strikes, 0);
        let expected = if strike < TRACK_LIMITS_PENALTY_STRIKE {
            0
        } else {
            TRACK_LIMITS_PENALTY_MS
        };
        assert_eq!(snap.cars[1].penalty_ms, expected);
        assert_eq!(snap.cars[0].penalty_ms, 0);
        let notice = snap.last_notice.expect("track-limit notice for seat 1");
        assert_eq!(notice.car, 1);
        if strike == 1 {
            assert_eq!(notice.kind, PenaltyKind::TrackLimitsWarning);
            assert_eq!(notice.time_ms, 0);
        } else if strike == 3 {
            assert_eq!(notice.kind, PenaltyKind::TrackLimits);
            assert_eq!(notice.time_ms, TRACK_LIMITS_PENALTY_MS);
        }
        race.place_human(1, station, 0.0, 0.0, 5.0, 2);
        race.tick_many(&[ActionState::default(), ActionState::default()]);
    }
    assert_eq!(race.snapshot().cars[1].penalty_ms, TRACK_LIMITS_PENALTY_MS);
    assert_eq!(race.snapshot().cars[0].penalty_ms, 0);

    // Reset-to-track penalty for seat 1 only.
    race.tick_many(&[
        ActionState::default(),
        ActionState::default().with(ActionState::RESET, true),
    ]);
    let snap = race.snapshot();
    assert_eq!(snap.player.resets, 0);
    assert_eq!(race.snapshot_for(1).player.resets, 1);
    assert_eq!(
        snap.cars[1].penalty_ms,
        TRACK_LIMITS_PENALTY_MS + RESET_TO_TRACK_PENALTY_MS
    );
    assert_eq!(snap.cars[0].penalty_ms, 0);
    assert_eq!(snap.last_notice.map(|notice| notice.car), Some(1));
    assert_eq!(
        snap.last_notice.map(|notice| notice.kind),
        Some(PenaltyKind::ResetToTrack)
    );

    // Pit-lane speeding on dedicated lane tarmac: Advanced seat 1 is +5 s; the
    // Beginner seat is exempt only when its own car is in its lane.
    let lane_s = 200.0;
    let lane_frame = track.pit_lane_frame(lane_s);
    let point = track.project(lane_frame.x, lane_frame.z);
    assert!(track.in_pit_corridor(lane_frame.x, lane_frame.z));
    assert!(!track.is_on_track(point.s, point.d));
    let track_frame = track.frame(point.s);
    let yaw_offset = lane_frame.tangent_z.atan2(lane_frame.tangent_x)
        - track_frame.tangent_z.atan2(track_frame.tangent_x);
    let before = snap.cars[1].penalty_ms;
    race.place_human(1, point.s, point.d, yaw_offset, 110.0 / 3.6, 5);
    race.tick_many(&[ActionState::default(), ActionState::default()]);
    let snap = race.snapshot();
    assert_eq!(snap.cars[1].pit_phase, PitPhase::InLane);
    assert!(snap.cars[1].speed_kmh > 80.0);
    assert_eq!(
        snap.cars[1].penalty_ms,
        before + PIT_SPEEDING_PENALTY_MS,
        "Advanced seat 1 gets the pit-speeding penalty"
    );
    assert_eq!(snap.cars[0].penalty_ms, 0);
    assert_eq!(snap.last_notice.map(|notice| notice.car), Some(1));
    assert_eq!(
        snap.last_notice.map(|notice| notice.kind),
        Some(PenaltyKind::PitSpeeding)
    );
    // The same lane overspeed in the Beginner seat is exempt: its own
    // penalty stays zero while Pit Assist owns the throttle.
    let mut assisted = RaceSession::new_live(
        track.clone(),
        live_config(WeatherPreset::Dry, 130),
        &[
            seat(
                0,
                Preset::Beginner,
                SteeringCalibration::X,
                Compound::Medium,
            ),
            seat(
                1,
                Preset::Beginner,
                SteeringCalibration::X,
                Compound::Medium,
            ),
        ],
    );
    assisted.skip_start_sequence();
    assisted.tick_many(&[ActionState::default(), ActionState::default()]);
    assisted.place_human(0, point.s, point.d, yaw_offset, 110.0 / 3.6, 5);
    assisted.tick_many(&[ActionState::default(), ActionState::default()]);
    let snap = assisted.snapshot();
    assert_eq!(snap.cars[0].pit_phase, PitPhase::InLane);
    assert!(snap.cars[0].speed_kmh > 81.0);
    assert_eq!(snap.cars[0].penalty_ms, 0);
    assert_eq!(snap.cars[1].penalty_ms, 0);
}

#[test]
fn human_human_contacts_use_apply_contact_and_penalise_the_car_at_fault() {
    let track = load_track("monza");
    let seats = vec![
        seat(
            0,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
        seat(
            1,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
        seat(
            2,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
    ];
    let mut race =
        RaceSession::new_live(track.clone(), live_config(WeatherPreset::Dry, 130), &seats);
    race.skip_start_sequence();
    race.tick_many(&[ActionState::default(); 3]);

    // Seat 1 drives into stationary seat 0 at 5 m/s closing: light collision,
    // seat 1 at fault (+5 s), seat 0 not at fault; both get contact impulses
    // and Aero damage through Session::apply_contact.
    race.place_human(0, 1_200.0, 0.0, 0.0, 0.0, 1);
    race.place_human(1, 1_200.0 - 5.4, 0.0, 0.0, 5.0, 2);
    race.place_human(2, 4_300.0, 0.0, 0.0, 0.0, 1);
    race.tick_many(&[ActionState::default(); 3]);
    let snap = race.snapshot();
    assert!(snap.cars[0].contacts >= 1, "seat 0 was hit");
    assert!(snap.cars[1].contacts >= 1, "seat 1 made contact");
    assert_eq!(snap.cars[2].contacts, 0);
    assert_eq!(snap.cars[1].penalty_ms, COLLISION_PENALTY_MS);
    assert_eq!(snap.cars[0].penalty_ms, 0);
    assert_eq!(snap.last_notice.map(|notice| notice.car), Some(1));
    assert_eq!(
        snap.last_notice.map(|notice| notice.kind),
        Some(PenaltyKind::Collision)
    );
    assert!(
        snap.cars[0].speed_kmh > 0.1,
        "seat 0 received the contact impulse: {:.3} km/h",
        snap.cars[0].speed_kmh
    );
    assert!(snap.cars[0].aero_damage.front_wing);
    assert!(snap.cars[1].aero_damage.front_wing);
    assert!(!snap.cars[0].aero_damage.floor);
}

// ---------------------------------------------------------------------------
// Overtake Mode gap feed with zero AI cars
// ---------------------------------------------------------------------------

#[test]
fn overtake_mode_unlocks_from_another_human_with_zero_ai() {
    let track = load_track("monza");
    let length = track.length_m();
    let detection_s = track.pack().overtake[0].detection_s_m;
    let seats = vec![
        seat(
            0,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
        seat(
            1,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
    ];
    let mut race =
        RaceSession::new_live(track.clone(), live_config(WeatherPreset::Dry, 130), &seats);
    race.skip_start_sequence();
    race.tick_many(&[ActionState::default(); 2]);
    assert_eq!(race.snapshot().phase, RacePhase::Racing);

    // Cross the start line once so both cars finish their grid roll-off.
    race.place_human(0, length - 2.0, 0.0, 0.0, 55.0, 6);
    race.place_human(1, length - 8.0, 0.0, 0.0, 55.0, 6);
    let mut roll_off = false;
    for _ in 0..200 {
        race.tick_many(&[ActionState::default(); 2]);
        if race.snapshot().cars[0].laps_completed == 0
            && race.snapshot_for(0).player.s_m < 100.0
            && race.snapshot().cars[0].s_m < 100.0
            && race.snapshot().cars[1].s_m < 100.0
            && race.snapshot().cars[0].laps_completed == 0
        {
            // Both have passed the line onto the main straight.
            let viewer = race.snapshot_for(0).player;
            if viewer.s_m < 100.0 && viewer.s_m > 1.0 {
                roll_off = true;
                break;
            }
        }
    }
    assert!(roll_off, "the cars rolled off the grid across the line");

    // Seat 1 is 30 m (about 0.55 s) ahead of seat 0 at the detection point.
    race.place_human(0, detection_s - 2.0, 0.0, 0.0, 55.0, 6);
    race.place_human(1, detection_s + 28.0, 0.0, 0.0, 55.0, 6);
    let mut crossed = false;
    for _ in 0..200 {
        race.tick_many(&[ActionState::default(); 2]);
        let viewer = race.snapshot_for(0);
        if viewer.player.leader_crossed_detection {
            crossed = true;
            assert!(
                viewer.player.overtake_pending,
                "a 30 m (0.55 s) gap to seat 1 arms Overtake Mode"
            );
            assert!(!viewer.player.overtake_available);
            break;
        }
    }
    assert!(crossed, "seat 0 crossed the Overtake detection point");

    // Complete lap 1: crossing the line unlocks the pending Overtake Mode for
    // lap 2 and Beginner's energy assist switches it on automatically.
    race.place_human(0, length - 2.0, 0.0, 0.0, 55.0, 6);
    race.place_human(1, 60.0, 0.0, 0.0, 55.0, 6);
    let mut lap_two = None;
    for _ in 0..300 {
        race.tick_many(&[ActionState::default(); 2]);
        let viewer = race.snapshot_for(0);
        if viewer.player.lap == 2 {
            lap_two = Some(viewer);
            break;
        }
    }
    let viewer = lap_two.expect("seat 0 completed lap 1");
    assert!(viewer.player.overtake_available);
    assert!(viewer.player.overtake_active);
    assert!(!viewer.player.overtake_pending);
    assert_eq!(viewer.player.battery_capacity_j, 4_500_000.0);
}

// ---------------------------------------------------------------------------
// Distinct pit boxes and pit stops for every live seat
// ---------------------------------------------------------------------------

#[test]
fn live_seats_get_distinct_pit_boxes_and_both_boxes_work_for_every_seat() {
    let track = load_track("cota");
    assert_eq!(LIVE_PIT_BOX_SLOTS.len(), MAX_LIVE_SEATS);
    let mut sorted = LIVE_PIT_BOX_SLOTS.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), MAX_LIVE_SEATS, "pit boxes are distinct");
    assert!(!LIVE_PIT_BOX_SLOTS.contains(&1), "box 1 is never used");
    assert_eq!(LIVE_PIT_BOX_SLOTS[0], engine::DEFAULT_PIT_BOX_SLOT);

    let seats: Vec<SeatConfig> = (0..MAX_LIVE_SEATS)
        .map(|index| {
            seat(
                index as u8,
                Preset::Beginner,
                SteeringCalibration::X,
                match index % 3 {
                    0 => Compound::Soft,
                    1 => Compound::Medium,
                    _ => Compound::Hard,
                },
            )
        })
        .collect();
    let mut race =
        RaceSession::new_live(track.clone(), live_config(WeatherPreset::Dry, 130), &seats);
    for (seat_index, &box_slot) in LIVE_PIT_BOX_SLOTS.iter().enumerate() {
        let viewer = race.snapshot_for(seat_index as u8);
        assert_eq!(
            viewer.player.pit_box_slot, box_slot,
            "seat {seat_index} owns its pit box"
        );
    }
    race.skip_start_sequence();
    let initial = [ActionState::default(); MAX_LIVE_SEATS];
    race.tick_many(&initial[..]);
    assert_eq!(race.snapshot().phase, RacePhase::Racing);

    // Place every seat stationary in its own pit box. Pit Assist runs the
    // 2 s stop, fits fresh tyres and releases the car; the race counts one
    // stop for every seat with no pit-speeding penalty.
    for (seat_index, &box_slot) in LIVE_PIT_BOX_SLOTS.iter().enumerate() {
        let pit_box = track.pit_box(box_slot).expect("pit box exists");
        let lane_s = track
            .pit_box_lane_s_m(box_slot)
            .expect("pit box lane station exists");
        let frame = track.pit_lane_frame(lane_s);
        let yaw = frame.tangent_z.atan2(frame.tangent_x);
        race.place_human_at(seat_index as u8, pit_box.x, pit_box.z, yaw, 0.0, 1);
    }
    let mut saw_stopped = [false; MAX_LIVE_SEATS];
    let mut stops = [0u8; MAX_LIVE_SEATS];
    for _ in 0..1_500 {
        race.tick_many(&initial[..]);
        let snap = race.snapshot();
        let mut all_done = true;
        for seat_index in 0..MAX_LIVE_SEATS {
            let car = &snap.cars[seat_index];
            if car.pit_phase == PitPhase::Stopped {
                saw_stopped[seat_index] = true;
            }
            stops[seat_index] = car.pit_stops;
            if car.pit_stops < 1 {
                all_done = false;
            }
        }
        if all_done {
            break;
        }
    }
    let snap = race.snapshot();
    for seat_index in 0..MAX_LIVE_SEATS {
        assert!(
            saw_stopped[seat_index],
            "seat {seat_index} reached its own box and stopped"
        );
        assert_eq!(
            stops[seat_index], 1,
            "seat {seat_index} completed one pit stop"
        );
        assert_eq!(
            snap.cars[seat_index].penalty_ms, 0,
            "seat {seat_index} was not penalised in its own box"
        );
        let box_slot = LIVE_PIT_BOX_SLOTS[seat_index];
        assert_eq!(
            race.snapshot_for(seat_index as u8).player.pit_box_slot,
            box_slot
        );
    }
}

// ---------------------------------------------------------------------------
// Live finish rule, grace cap, classification and DNF
// ---------------------------------------------------------------------------

#[test]
fn live_race_ends_when_all_humans_finish_or_when_the_grace_cap_expires() {
    let track = load_track("monza");
    let length = track.length_m();
    let seats = vec![
        seat(
            0,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
        seat(
            1,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
    ];

    // (a) All humans finish: seat 0 finishes first but the race keeps running
    // until seat 1 crosses the line, then ends at once.
    let mut race =
        RaceSession::new_live(track.clone(), live_config(WeatherPreset::Dry, 130), &seats);
    race.start_on_final_lap();
    race.skip_start_sequence();
    race.place_human(0, length - 8.0, 0.0, 0.0, 30.0, 4);
    race.place_human(1, length - 90.0, 0.0, 0.0, 30.0, 4);
    let mut first_finished = None;
    let mut ended = None;
    for _ in 0..20_000 {
        race.tick_many(&[
            ActionState::default().with(ActionState::THROTTLE, true),
            ActionState::default().with(ActionState::THROTTLE, true),
        ]);
        let snap = race.snapshot();
        if first_finished.is_none() && snap.cars[0].finished {
            assert_eq!(
                snap.phase,
                RacePhase::Racing,
                "one finisher does not end a live race while another human is running"
            );
            first_finished = Some(snap.cars[0].finish_time_ms.expect("seat 0 finish time"));
        }
        if snap.phase == RacePhase::Finished {
            ended = Some(snap);
            break;
        }
    }
    let first_finish = first_finished.expect("seat 0 crossed the line first");
    let end = ended.expect("the race ended when every human finished");
    assert_eq!(end.cars[0].finish_time_ms, Some(first_finish));
    let second_finish = end.cars[1].finish_time_ms.expect("seat 1 finish time");
    assert!(second_finish >= first_finish);
    assert_eq!(end.race_time_ms, second_finish);
    assert!(end.cars.iter().all(|car| car.finished && !car.dnf));
    assert_eq!(end.order, vec![0, 1]);

    // (b) Grace cap: seat 0 finishes, seat 1 stays running; the race stays live
    // for exactly LIVE_FINISH_GRACE_MS of race clock and then classifies the
    // running car by running order.
    let mut race =
        RaceSession::new_live(track.clone(), live_config(WeatherPreset::Dry, 130), &seats);
    race.start_on_final_lap();
    race.skip_start_sequence();
    race.place_human(0, length - 8.0, 0.0, 0.0, 30.0, 4);
    race.place_human(1, 5_500.0, 0.0, 0.0, 0.0, 1);
    let mut finish_time = None;
    let mut ended = None;
    for _ in 0..80_000 {
        race.tick_many(&[
            ActionState::default().with(ActionState::THROTTLE, true),
            ActionState::default(),
        ]);
        let snap = race.snapshot();
        if finish_time.is_none() && snap.cars[0].finished {
            finish_time = snap.cars[0].finish_time_ms;
            assert_eq!(snap.phase, RacePhase::Racing);
        }
        if snap.phase == RacePhase::Finished {
            ended = Some(snap);
            break;
        }
    }
    let finish_time = finish_time.expect("seat 0 finished before the grace cap test");
    let end = ended.expect("the grace cap ended the live race");
    assert_eq!(
        end.race_time_ms,
        finish_time + LIVE_FINISH_GRACE_MS,
        "grace cap is 60 s of race clock after the first finisher"
    );
    assert!(end.cars[0].finished);
    assert_eq!(end.cars[0].finish_time_ms, Some(finish_time));
    assert!(!end.cars[1].finished);
    assert_eq!(end.cars[1].finish_time_ms, None);
    assert!(
        !end.cars[1].dnf,
        "a running car is not DNF after the grace cap"
    );
    assert_eq!(end.cars[1].position, 2);
    assert_eq!(end.order, vec![0, 1]);
}

#[test]
fn withdraw_marks_a_car_dnf_and_dnf_never_outranks_finished_or_running_cars() {
    let track = load_track("monza");
    let length = track.length_m();
    let seats = vec![
        seat(
            0,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
        seat(
            1,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
        seat(
            2,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
    ];
    let mut race =
        RaceSession::new_live(track.clone(), live_config(WeatherPreset::Dry, 130), &seats);
    race.start_on_final_lap();
    race.skip_start_sequence();
    // Seat 2 is closest to the line; seat 1 is ahead of seat 0.
    race.place_human(0, length - 200.0, 0.0, 0.0, 20.0, 3);
    race.place_human(1, length - 10.0, 0.0, 0.0, 30.0, 4);
    race.place_human(2, length - 4.0, 0.0, 0.0, 30.0, 4);
    race.tick_many(&[ActionState::default(); 3]);
    assert_eq!(race.snapshot().phase, RacePhase::Racing);
    // Seat 1 has the most progress of the running cars but is withdrawn: it
    // must not outrank the running seat 0 or seat 2.
    let before = race.snapshot();
    assert!(before.cars[1].s_m > before.cars[0].s_m || before.cars[1].laps_completed > 0);
    assert!(race.withdraw(1));
    assert!(!race.withdraw(1), "withdrawing twice is a no-op");
    assert!(!race.withdraw(9), "an unknown seat is not withdrawn");
    let snap = race.snapshot();
    assert!(snap.cars[1].dnf);
    assert!(!snap.cars[1].finished);
    assert_eq!(snap.cars[1].finish_time_ms, None);
    assert_eq!(snap.cars[1].final_time_ms, None);
    assert_eq!(*snap.order.last().expect("last classified car"), 1);
    assert_eq!(snap.cars[1].position, 3);
    // Seat 1 is never stepped again after withdrawal.
    let frozen = snap.cars[1].clone();

    let throttle = ActionState::default().with(ActionState::THROTTLE, true);
    let mut ended = None;
    for _ in 0..20_000 {
        race.tick_many(&[throttle, throttle, throttle]);
        let snap = race.snapshot();
        assert_eq!(snap.cars[1].x, frozen.x);
        assert_eq!(snap.cars[1].z, frozen.z);
        assert_eq!(snap.cars[1].s_m, frozen.s_m);
        assert_eq!(*snap.order.last().expect("last classified car"), 1);
        if snap.phase == RacePhase::Finished {
            ended = Some(snap);
            break;
        }
    }
    let end = ended.expect("seat 0 finished and the grace cap ended the race");
    assert!(end.cars[2].finished);
    assert!(end.cars[0].finished);
    assert!(end.cars[1].dnf);
    let order: Vec<usize> = end.order.iter().map(|&index| usize::from(index)).collect();
    assert_eq!(order.len(), 3);
    assert_eq!(order[2], 1, "the DNF car is classified last");
    assert_eq!(end.cars[1].position, 3);
    assert!(end.cars[0].finished && end.cars[2].finished);
    assert!(!race.withdraw(2), "a finished car cannot be withdrawn");
    assert_eq!(race.snapshot(), end, "the finished race is frozen");
}

#[test]
fn withdrawing_the_last_running_human_ends_the_live_race() {
    let track = load_track("monza");
    let seats = vec![
        seat(
            0,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
        seat(
            1,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
    ];
    let mut race = RaceSession::new_live(track, live_config(WeatherPreset::Dry, 130), &seats);
    race.skip_start_sequence();
    race.tick_many(&[ActionState::default(); 2]);
    assert_eq!(race.snapshot().phase, RacePhase::Racing);
    assert!(race.withdraw(0));
    assert_eq!(
        race.snapshot().phase,
        RacePhase::Racing,
        "one DNF does not end the race while another human runs"
    );
    assert!(race.withdraw(1));
    let snap = race.snapshot();
    assert_eq!(snap.phase, RacePhase::Finished);
    assert!(snap.cars.iter().all(|car| car.dnf && !car.finished));
    assert_eq!(snap.order, vec![0, 1], "DNF cars classify by car index");
}

// ---------------------------------------------------------------------------
// Snapshot viewer fields and Clone data
// ---------------------------------------------------------------------------

#[test]
fn snapshot_for_marks_the_viewer_car_and_fills_viewer_fields() {
    let track = load_track("monza");
    let seats = vec![
        seat(0, Preset::Advanced, SteeringCalibration::X, Compound::Soft),
        seat(4, Preset::Beginner, SteeringCalibration::Y, Compound::Hard),
        seat(
            9,
            Preset::Advanced,
            SteeringCalibration::X,
            Compound::Medium,
        ),
    ];
    let mut race = RaceSession::new_live(track, live_config(WeatherPreset::Dry, 130), &seats);
    // 1,500 ticks is inside the pre-start window (2,500 ticks).
    for _ in 0..1_500 {
        race.tick_many(&[
            ActionState::default()
                .with(ActionState::BRAKE, true)
                .with(ActionState::HALF_THROTTLE, true),
            ActionState::default().with(ActionState::THROTTLE, true),
            ActionState::default()
                .with(ActionState::BRAKE, true)
                .with(ActionState::THROTTLE, true),
        ]);
    }
    let default_view = race.snapshot();
    assert_eq!(default_view, race.snapshot_for(0));
    let expected_rpms = [
        (engine::race::LAUNCH_HALF_REV_RPM, true),
        (engine::race::LAUNCH_ASSIST_RPM, true),
        (engine::race::LAUNCH_FULL_REV_RPM, false),
    ];
    for seat_index in 0..seats.len() {
        let viewer = race.snapshot_for(seat_index as u8);
        assert_eq!(viewer.cars.iter().filter(|car| car.is_player).count(), 1);
        let me = viewer.player_car().expect("viewer car marked is_player");
        assert_eq!(usize::from(me.index), seat_index);
        assert_eq!(viewer.player_position, me.position);
        assert_eq!(viewer.player_gap_ahead_ms, me.gap_ahead_ms);
        assert_eq!(viewer.player.preset, seats[seat_index].preset);
        assert_eq!(viewer.player.calibration, seats[seat_index].calibration);
        assert_eq!(
            viewer.player.compound, seats[seat_index].compound,
            "Dry keeps each seat's chosen starting Compound"
        );
        assert_eq!(me.compound, seats[seat_index].compound);
        assert_eq!(me.team, seats[seat_index].team);
        assert_eq!(me.team_name, selected_team(seats[seat_index].team).name);
        assert_eq!(me.name, "");
        let (expected_rpm, in_band) = expected_rpms[seat_index];
        assert!(
            (viewer.launch_rpm - expected_rpm).abs() < 50.0,
            "seat {seat_index} launch rpm {:.0} vs {expected_rpm}",
            viewer.launch_rpm
        );
        assert_eq!(viewer.launch_band, in_band);
        assert_eq!(viewer.player.rpm, viewer.launch_rpm);
        assert_eq!(viewer.player.gear, 1);
        assert_eq!(viewer.player.speed_kmh, 0.0);
        assert_eq!(viewer.player.current_lap_ms, 0);
        assert_eq!(viewer.player.sector_times, [None; SECTOR_COUNT]);
        assert!(!viewer.jump_start);
        // The position order is shared across views; only is_player moves.
        assert_eq!(viewer.order, default_view.order);
    }
    // Snapshots are Clone data, not Copy; a clone is independent.
    let mut copy = default_view.clone();
    assert_eq!(copy, default_view);
    copy.cars[0].penalty_ms = 12_345;
    assert_ne!(copy, default_view);
    // Wet Weather presets force every seat's starting Compound.
    let wet_seats = vec![
        seat(0, Preset::Beginner, SteeringCalibration::X, Compound::Soft),
        seat(1, Preset::Advanced, SteeringCalibration::Y, Compound::Hard),
    ];
    for (weather, expected) in [
        (WeatherPreset::LightRain, Compound::Intermediate),
        (WeatherPreset::HeavyRain, Compound::Wet),
    ] {
        let wet = RaceSession::new_live(load_track("monza"), live_config(weather, 130), &wet_seats);
        for seat_index in 0..wet_seats.len() {
            let viewer = wet.snapshot_for(seat_index as u8);
            assert_eq!(viewer.player.compound, expected);
            assert_eq!(viewer.cars[seat_index].compound, expected);
            assert!(viewer.cars.iter().all(|car| car.compound == expected));
        }
    }
}

// ---------------------------------------------------------------------------
// State hash and checkpoint/replay seam
// ---------------------------------------------------------------------------

#[test]
fn state_hash_replays_identically_and_changes_with_a_perturbed_input() {
    let track = load_track("monza");
    let seats = vec![
        seat(0, Preset::Beginner, SteeringCalibration::X, Compound::Soft),
        seat(4, Preset::Advanced, SteeringCalibration::Y, Compound::Hard),
        seat(9, Preset::Beginner, SteeringCalibration::X, Compound::Hard),
    ];
    let config = live_config(WeatherPreset::Dry, 130);
    let mut first = RaceSession::new_live(track.clone(), config, &seats);
    let mut second = RaceSession::new_live(track.clone(), config, &seats);
    let mut perturbed = RaceSession::new_live(track.clone(), config, &seats);
    first.skip_start_sequence();
    second.skip_start_sequence();
    perturbed.skip_start_sequence();
    assert_eq!(first.state_hash(), second.state_hash());
    assert_eq!(first.state_hash(), perturbed.state_hash());

    for tick in 0..800u64 {
        let inputs = vec![
            ActionState::default()
                .with(ActionState::THROTTLE, true)
                .with(ActionState::STEER_LEFT, tick % 300 < 30),
            ActionState::default()
                .with(ActionState::HALF_THROTTLE, tick % 5 != 0)
                .with(ActionState::STEER_RIGHT, tick % 250 < 40),
            ActionState::default()
                .with(ActionState::THROTTLE, true)
                .with(ActionState::STEER_LEFT, tick % 400 < 20),
        ];
        first.tick_many(&inputs);
        second.tick_many(&inputs);
        assert_eq!(
            first.state_hash(),
            second.state_hash(),
            "replay hash at tick {tick}"
        );
        if tick == 500 {
            let mut changed = inputs.clone();
            changed[1] = ActionState::default().with(ActionState::THROTTLE, true);
            perturbed.tick_many(&changed);
            assert_ne!(
                perturbed.state_hash(),
                first.state_hash(),
                "a perturbed seat 1 input changes the race state hash"
            );
        } else {
            perturbed.tick_many(&inputs);
        }
    }
    assert_eq!(first.snapshot(), second.snapshot());

    // State hash includes session-level state the bare DriveSim hash misses:
    // opening the MFD changes the race hash while the drive state is equal.
    let mut plain = RaceSession::new_live(track.clone(), config, &seats);
    let mut mfd = RaceSession::new_live(track.clone(), config, &seats);
    plain.skip_start_sequence();
    mfd.skip_start_sequence();
    plain.tick_many(&[ActionState::default(); 3]);
    mfd.tick_many(&[
        ActionState::default().with(ActionState::MFD_OPEN, true),
        ActionState::default(),
        ActionState::default(),
    ]);
    assert_eq!(
        plain.snapshot().cars[0].penalty_ms,
        mfd.snapshot().cars[0].penalty_ms
    );
    assert_ne!(
        plain.state_hash(),
        mfd.state_hash(),
        "MFD state is part of the race state hash"
    );

    // A different seed changes the race hash from the start.
    let mut other_seed = RaceSession::new_live(track, live_config(WeatherPreset::Dry, 131), &seats);
    other_seed.skip_start_sequence();
    assert_ne!(first.state_hash(), other_seed.state_hash());
}

#[test]
fn checkpoint_and_restore_replays_one_human_car_for_prediction() {
    let track = load_track("monza");
    let seats = vec![
        seat(
            0,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
        seat(1, Preset::Beginner, SteeringCalibration::Y, Compound::Hard),
    ];
    let config = live_config(WeatherPreset::Dry, 130);
    let mut race = RaceSession::new_live(track.clone(), config, &seats);
    race.skip_start_sequence();
    race.tick_many(&[ActionState::default(); 2]);
    assert_eq!(race.snapshot().phase, RacePhase::Racing);
    // Park seat 0 well ahead of seat 1 on the main straight, so seat 0's
    // live gap is always None in both races and its state cannot depend on
    // seat 1; no contact occurs.
    race.place_human(0, 500.0, 0.0, 0.0, 0.0, 1);
    race.place_human(1, 300.0, 0.0, 0.0, 0.0, 1);
    for _ in 0..50 {
        let inputs = [
            ActionState::default().with(ActionState::THROTTLE, true),
            ActionState::default().with(ActionState::THROTTLE, true),
        ];
        race.tick_many(&inputs);
    }
    assert!(race.checkpoint_human(9).is_none());
    let checkpoint = race.checkpoint_human(1).expect("seat 1 checkpoint");
    let mut expected = race.clone();
    let mut corrupted = race.clone();
    let steps = 300usize;
    let mut seat1_actions = Vec::with_capacity(steps);
    for tick in 0..steps {
        // Both cars get the same inputs in the expected race, staying side by
        // side at the same station so both live gaps stay None.
        let action = ActionState::default()
            .with(ActionState::THROTTLE, true)
            .with(ActionState::STEER_LEFT, tick % 120 < 6);
        seat1_actions.push(action);
        expected.tick_many(&[action, action]);
        // Corrupt seat 1 in the second race by leaving it idle.
        corrupted.tick_many(&[action, ActionState::default()]);
    }
    assert_ne!(expected.state_hash(), corrupted.state_hash());
    assert_eq!(
        corrupted.snapshot_for(0).player,
        expected.snapshot_for(0).player,
        "seat 0 is unaffected by seat 1's corrupted inputs"
    );
    // Restoring the T-state checkpoint puts seat 1 back at the start of the
    // window; replaying the unacked inputs into the checkpoint Session brings
    // it to the current tick (the prediction loop for ticket 38).
    assert!(corrupted.restore_human(1, &checkpoint));
    assert!(!corrupted.restore_human(9, &checkpoint));
    assert_eq!(
        corrupted.snapshot_for(1).player,
        race.snapshot_for(1).player,
        "restore_human sets seat 1 back to the checkpoint state"
    );
    let mut predicted = checkpoint.clone();
    for action in &seat1_actions {
        predicted.session_mut().tick(*action);
    }
    assert_eq!(
        predicted.session().snapshot(),
        expected.snapshot_for(1).player,
        "checkpoint Session replay matches the authoritative seat 1 snapshot"
    );
    assert!(corrupted.restore_human(1, &predicted));
    assert_eq!(
        corrupted.snapshot(),
        expected.snapshot(),
        "restoring the checkpoint replay reproduces the authoritative view"
    );
    // Full authoritative state equality: restore the host's checkpoint taken
    // at the current tick (prediction alone does not know the race-fed gap
    // fields, which are not part of the driver-facing SessionSnapshot).
    let expected_checkpoint = expected.checkpoint_human(1).expect("current seat 1 state");
    assert!(corrupted.restore_human(1, &expected_checkpoint));
    assert_eq!(
        corrupted.state_hash(),
        expected.state_hash(),
        "restoring a checkpoint reproduces the exact race state"
    );
}

fn qualifying_result(config: &RaceConfig, player_slot: u8) -> QualifyingResult {
    let field = engine::roster::ai_field(config.team);
    let mut grid = [0u8; 20];
    let mut ai_car = 20u8 - 1;
    for (slot, cell) in grid.iter_mut().enumerate() {
        if slot + 1 == usize::from(player_slot) {
            *cell = 0;
        } else {
            *cell = ai_car;
            ai_car -= 1;
        }
    }
    let entries: [QualifyingEntry; 20] = std::array::from_fn(|slot| {
        let car = grid[slot];
        if car == 0 {
            QualifyingEntry {
                position: (slot + 1) as u8,
                car: 0,
                is_player: true,
                name: "",
                team: config.team,
                team_name: selected_team(config.team).name,
                time_ms: Some(80_000),
            }
        } else {
            let driver = &field[usize::from(car - 1)];
            QualifyingEntry {
                position: (slot + 1) as u8,
                car,
                is_player: false,
                name: driver.name,
                team: driver.team,
                team_name: selected_team(driver.team).name,
                time_ms: Some(80_000 + u64::from(car) * 137),
            }
        }
    });
    QualifyingResult {
        entries,
        grid,
        player_time_ms: Some(80_000),
        player_lap_invalid: false,
        player_flying_lap_ms: Some(80_000),
    }
}

#[test]
fn new_from_qualifying_uses_the_qualifying_grid_and_forced_compounds() {
    let track = load_track("monza");
    let mut config = live_config(WeatherPreset::Dry, 130);
    config.preset = Preset::Advanced;
    config.compound = Compound::Hard;
    config.team = 3;
    let result = qualifying_result(&config, 8);
    let mut race = RaceSession::new_from_qualifying(track.clone(), config, &result);
    let snap = race.snapshot();
    assert_eq!(snap.cars.len(), 20);
    assert_eq!(snap.order, result.grid, "solo grid follows Qualifying");
    assert_eq!(snap.cars[0].team, 3);
    assert_eq!(snap.cars[0].compound, Compound::Hard);
    assert!(
        snap.cars[1..]
            .iter()
            .all(|car| car.compound == Compound::Soft),
        "Short Dry race starts every AI car on Soft"
    );
    // The solo race still ends when seat 0 crosses the line on the final lap.
    race.start_on_final_lap();
    let line_s = race.track().length_m() - 20.0;
    race.skip_start_sequence();
    race.place_player(line_s, 0.0, 0.0, 30.0, 4);
    let mut finished = false;
    for _ in 0..20_000 {
        let snap = race.snapshot();
        if snap.phase == RacePhase::Finished {
            assert_eq!(snap.order[0], 0);
            assert_eq!(snap.cars[0].finish_time_ms, Some(snap.race_time_ms));
            assert_eq!(snap.player_position, 1);
            finished = true;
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
    assert!(finished, "the player's final-lap crossing ends a solo race");
    // A live race has no AI cars and only the lobby seats.
    let seats = vec![
        seat(
            0,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
        seat(
            1,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Medium,
        ),
    ];
    let live = RaceSession::new_live(track, live_config(WeatherPreset::Dry, 130), &seats);
    assert_eq!(live.snapshot().cars.len(), seats.len());
    assert_eq!(live.snapshot().order.len(), seats.len());
    assert!(live.snapshot().cars.iter().all(|car| car.name.is_empty()));
    assert_eq!(engine::AI_CAR_COUNT + 1, 20);
}
