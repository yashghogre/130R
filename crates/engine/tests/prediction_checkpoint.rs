//! Seam 1: exact prediction checkpoint export / restore and replay accuracy.
//!
//! A live human car's exported state restores on a fresh session and running
//! the same canonical inputs reproduces the host car's state hash, every
//! `SessionSnapshot` field (except the trace-derived live delta) and
//! continued behaviour exactly.

#![allow(clippy::unwrap_used, reason = "test code asserts on known fixtures")]

use std::path::Path;

use engine::car::{Compound, WeatherPreset};
use engine::input::{ActionState, Preset, SteeringCalibration};
use engine::race::{RaceConfig, RaceDistance, RaceSession, SeatConfig};
use engine::session::{Session, SessionSnapshot};
use engine::sim::DEFAULT_SUBSTEPS;
use engine::track::{TrackGeometry, TrackPack};

fn load_track(name: &str) -> TrackGeometry {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../data/tracks/{name}.json"));
    let pack = TrackPack::load(&path).expect("the shipped track pack loads and validates");
    TrackGeometry::new(pack)
}

fn live_config() -> RaceConfig {
    RaceConfig {
        preset: Preset::Beginner,
        calibration: SteeringCalibration::X,
        substeps: DEFAULT_SUBSTEPS,
        seed: 130,
        weather: WeatherPreset::Dry,
        compound: Compound::Medium,
        distance: RaceDistance::Short,
        difficulty: engine::AiDifficulty::Pro,
        team: 0,
        grid_slot: 20,
    }
}

fn seats() -> [SeatConfig; 2] {
    [
        SeatConfig {
            team: 0,
            preset: Preset::Beginner,
            calibration: SteeringCalibration::X,
            compound: Compound::Medium,
        },
        SeatConfig {
            team: 4,
            preset: Preset::Advanced,
            calibration: SteeringCalibration::Y,
            compound: Compound::Soft,
        },
    ]
}

fn throttle() -> ActionState {
    ActionState::default().with(ActionState::THROTTLE, true)
}

fn masked(mut snapshot: SessionSnapshot) -> SessionSnapshot {
    // `delta_ms` is computed from the derived lap trace (host timing truth in
    // multiplayer), not from the checkpointed simulation state.
    snapshot.delta_ms = None;
    snapshot
}

#[test]
fn exported_human_state_replays_exactly_like_the_host_car() {
    let track = load_track("monza");
    let seats = seats();
    let mut race = RaceSession::new_live(track.clone(), live_config(), &seats);
    race.skip_start_sequence();
    let inputs = [throttle(), ActionState::default()];
    for _ in 0..300 {
        race.tick_many(&inputs);
    }

    let exported = race.export_human(0).expect("seat 0 exports");
    let cloned = race.checkpoint_human(0).expect("seat 0 checkpoint");
    assert_eq!(
        cloned.export().expect("checkpoint exports"),
        exported,
        "HumanCheckpoint::export matches RaceSession::export_human"
    );

    // Fresh client-side prediction session on the same local track pack.
    let mut replica = Session::new(track.clone(), exported.session.sim.config);
    assert!(replica.restore_checkpoint(&exported.session));
    assert_eq!(replica.state_hash(), cloned.session().state_hash());
    assert_eq!(replica.history_hash(), cloned.session().history_hash());
    assert_eq!(
        masked(replica.snapshot()),
        masked(race.snapshot_for(0).player),
        "restored snapshot matches the host car"
    );

    // Replay 200 varied ticks on both: throttle, steering, braking and lift.
    let script: Vec<ActionState> = (0..200)
        .map(|tick| {
            let mut action = ActionState::default();
            if tick < 130 || (160..190).contains(&tick) {
                action = action.with(ActionState::THROTTLE, true);
            }
            if (70..110).contains(&tick) {
                action = action.with(ActionState::STEER_LEFT, true);
            }
            if (130..160).contains(&tick) {
                action = action.with(ActionState::BRAKE, true);
            }
            if (170..180).contains(&tick) {
                action = action.with(ActionState::STEER_RIGHT, true);
            }
            if tick == 180 {
                action = action.with(ActionState::RESET, true);
            }
            action
        })
        .collect();
    let mut host_inputs = [ActionState::default(), ActionState::default()];
    for (index, action) in script.iter().enumerate() {
        host_inputs[0] = *action;
        race.tick_many(&host_inputs);
        replica.tick(*action);
        if index % 25 == 24 {
            let host_state = race.export_human(0).expect("host exports while replaying");
            assert_eq!(
                host_state.session,
                replica.export_checkpoint().expect("replica exports"),
                "checkpoint fields stay identical at tick {}",
                index + 1
            );
        }
    }

    let host_after = race.export_human(0).expect("host exports after replay");
    let host_cp = race
        .checkpoint_human(0)
        .expect("host checkpoint after replay");
    let replica_after = replica
        .export_checkpoint()
        .expect("replica exports after replay");
    assert_eq!(host_after.session, replica_after);
    assert_eq!(replica.state_hash(), host_cp.session().state_hash());
    assert_eq!(replica.history_hash(), host_cp.session().history_hash());
    let got = masked(replica.snapshot());
    let want = masked(race.snapshot_for(0).player);
    assert_eq!(got, want, "continued behaviour matches the host car");
    assert_eq!(got.tick, want.tick);
    assert_eq!(got.speed_kmh, want.speed_kmh);
    assert_eq!(got.lap, want.lap);
    assert_eq!(got.pit_phase, want.pit_phase);
    assert_eq!(got.tyre_wear, want.tyre_wear);
    assert_eq!(got.aero_damage, want.aero_damage);
}

#[test]
fn restore_human_state_rebuilds_the_seat_in_a_fresh_race() {
    let track = load_track("monza");
    let seats = seats();
    let mut host = RaceSession::new_live(track.clone(), live_config(), &seats);
    host.skip_start_sequence();
    let inputs = [throttle(), ActionState::default()];
    for _ in 0..400 {
        host.tick_many(&inputs);
    }
    let exported = host.export_human(0).expect("host exports seat 0");
    let checkpoint = host.checkpoint_human(0).expect("host checkpoint");

    let mut fresh = RaceSession::new_live(track.clone(), live_config(), &seats);
    assert!(fresh.restore_human_state(0, &exported));
    assert_eq!(fresh.export_human(0), Some(exported.clone()));
    let fresh_session = fresh.checkpoint_human(0).expect("fresh seat 0");
    let host_session = host.checkpoint_human(0).expect("host seat 0");
    assert_eq!(
        masked(fresh_session.session().snapshot()),
        masked(host_session.session().snapshot())
    );
    assert_eq!(
        fresh_session.session().state_hash(),
        host_session.session().state_hash()
    );

    // The original ticket 34 in-memory seam still round-trips.
    let mut legacy = RaceSession::new_live(track, live_config(), &seats);
    assert!(legacy.restore_human(0, &checkpoint));
    assert_eq!(legacy.export_human(0), Some(exported));
}

#[test]
fn exported_session_checkpoint_restores_into_a_same_config_session() {
    let track = load_track("monza");
    let config = live_config();
    let mut session = Session::new(
        track.clone(),
        engine::session::SessionConfig {
            preset: config.preset,
            calibration: config.calibration,
            substeps: config.substeps,
            seed: config.seed,
            weather: config.weather,
            compound: config.compound,
        },
    );
    let action = throttle();
    for _ in 0..100 {
        session.tick(action);
    }
    let checkpoint = session.export_checkpoint().expect("no ghost attached");
    let mut restored = Session::new(track, checkpoint.sim.config);
    assert!(restored.restore_checkpoint(&checkpoint));
    assert_eq!(restored.state_hash(), session.state_hash());
    assert_eq!(restored.history_hash(), session.history_hash());
    assert_eq!(masked(restored.snapshot()), masked(session.snapshot()));
    for tick in 0..50 {
        let action = if tick % 3 == 0 {
            ActionState::default().with(ActionState::BRAKE, true)
        } else {
            throttle()
        };
        session.tick(action);
        restored.tick(action);
    }
    assert_eq!(restored.state_hash(), session.state_hash());
    assert_eq!(masked(restored.snapshot()), masked(session.snapshot()));
}
