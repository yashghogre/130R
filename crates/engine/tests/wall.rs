//! Seam 1: headless tests for wall contact, barrier offsets and pit wall
//! openings through the public session and track geometry API.

#![allow(
    clippy::unwrap_used,
    reason = "integration tests unwrap expected results"
)]

use std::path::Path;

use engine::SteeringCalibration;
use engine::car::{Compound, WeatherPreset};
use engine::input::{ActionState, Preset};
use engine::session::{Session, SessionConfig};
use engine::sim::DEFAULT_SUBSTEPS;
use engine::track::{PIT_WALL_OPENING_HALF_WIDTH_M, Side, TrackGeometry, TrackPack};
use engine::wall::CAR_FOOTPRINT_M;

fn shipped(circuit: &str) -> TrackGeometry {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../data/tracks")
        .join(format!("{circuit}.json"));
    let pack = TrackPack::load(&path).expect("the shipped pack loads and validates");
    TrackGeometry::new(pack)
}

fn config() -> SessionConfig {
    SessionConfig {
        preset: Preset::Advanced,
        calibration: SteeringCalibration::X,
        substeps: DEFAULT_SUBSTEPS,
        seed: 130,
        weather: WeatherPreset::Dry,
        compound: Compound::Soft,
    }
}

/// Largest signed overrun of any footprint point past the left or right
/// barrier line at its own station, metres (negative means fully inside).
fn footprint_overrun(track: &TrackGeometry, x: f64, z: f64, yaw: f64, near_s: f64) -> f64 {
    let (sin_yaw, cos_yaw) = yaw.sin_cos();
    CAR_FOOTPRINT_M
        .iter()
        .map(|&(local_x, local_z)| {
            let px = x + sin_yaw * local_x + cos_yaw * local_z;
            let pz = z - cos_yaw * local_x + sin_yaw * local_z;
            let point = track.project_local_near(px, pz, near_s);
            let (left, right) = track.barrier_offsets(point.s);
            (point.d - left).max(-right - point.d)
        })
        .fold(f64::NEG_INFINITY, f64::max)
}

/// Smallest signed barrier clearances of all footprint points on the left
/// side (positive when the point is on the left of the left barrier line),
/// used to check a car stays on the pit side of a left pit wall.
fn min_left_clearance(track: &TrackGeometry, x: f64, z: f64, yaw: f64, near_s: f64) -> f64 {
    let (sin_yaw, cos_yaw) = yaw.sin_cos();
    CAR_FOOTPRINT_M
        .iter()
        .map(|&(local_x, local_z)| {
            let px = x + sin_yaw * local_x + cos_yaw * local_z;
            let pz = z - cos_yaw * local_x + sin_yaw * local_z;
            let point = track.project_local_near(px, pz, near_s);
            let (left, _) = track.barrier_offsets(point.s);
            point.d - left
        })
        .fold(f64::INFINITY, f64::min)
}

fn place_lateral(
    track: &TrackGeometry,
    station: f64,
    lateral: f64,
    yaw_offset: f64,
    speed_ms: f64,
    gear: i8,
) -> Session {
    let frame = track.frame(station);
    let yaw = frame.tangent_z.atan2(frame.tangent_x);
    let x = frame.x + frame.left_x * lateral;
    let z = frame.z + frame.left_z * lateral;
    let mut session = Session::new(track.clone(), config());
    session.place_car(x, z, yaw + yaw_offset, speed_ms, gear);
    session
}

fn snapshot_overrun(track: &TrackGeometry, session: &Session) -> f64 {
    let snap = session.snapshot();
    footprint_overrun(track, snap.x, snap.z, snap.yaw, snap.s_m)
}

#[test]
fn barrier_offsets_apply_exactly_at_inward_jumps() {
    // (circuit, jump station, side, offset just before, offset from the jump)
    let jumps = [
        ("cota", 420.0, Side::Right, 30.0, 12.0),
        ("cota", 700.0, Side::Left, 23.5, 13.0),
        ("monza", 5270.0, Side::Left, 20.0, 14.0),
        ("monza", 5330.0, Side::Left, 14.0, 8.4),
    ];
    for (circuit, jump, side, before, after) in jumps {
        let track = shipped(circuit);
        let offset_at = |s: f64| {
            let (left, right) = track.barrier_offsets(s);
            match side {
                Side::Left => left,
                Side::Right => right,
            }
        };
        assert!(
            (offset_at(jump - 0.001) - before).abs() < 1e-9,
            "{circuit}: just before {jump} m the offset should be {before}, got {:.3}",
            offset_at(jump - 0.001)
        );
        assert!(
            (offset_at(jump + 0.001) - after).abs() < 1e-9,
            "{circuit}: just after {jump} m the offset should jump immediately to {after}, got {:.3}",
            offset_at(jump + 0.001)
        );
    }

    // COTA right barrier jumps 30 -> 12 m at s = 420 m. A car coasting just
    // outside the new 12 m wall line (legal before the jump) must be clamped
    // at the exact station, not at the next centreline frame 423.95 m.
    let cota = shipped("cota");
    let mut session = place_lateral(&cota, 412.0, -13.0, 0.0, 15.0, 3);
    let mut max_overrun = f64::NEG_INFINITY;
    let mut reached_jump = false;
    for _ in 0..500 {
        session.tick(ActionState::default());
        let snap = session.snapshot();
        max_overrun = max_overrun.max(snapshot_overrun(&cota, &session));
        if snap.s_m > 421.0 {
            reached_jump = true;
        }
    }
    assert!(
        reached_jump,
        "the car should coast across the s = 420 m barrier jump"
    );
    assert!(
        max_overrun <= 0.03,
        "car footprint crossed the drawn wall after the inward jump: overrun {max_overrun:.3} m"
    );
    let end = session.snapshot();
    let (left, right) = cota.barrier_offsets(end.s_m);
    assert!((right - 12.0).abs() < 1e-9);
    assert!(
        end.d_m > -(right - 1.0),
        "car centre should be clamped inside the new 12 m wall: d {:.2}, left {left:.2}, right {right:.2}",
        end.d_m
    );
}

#[test]
fn whole_car_contact_keeps_every_footprint_corner_inside_the_wall_on_straights() {
    for circuit in ["monza", "suzuka", "buddh", "cota", "monaco"] {
        let track = shipped(circuit);
        let length = track.length_m();
        // Longest near-straight section on each circuit (barrier offsets stay
        // constant for tens of metres on both sides).
        let station: f64 = match circuit {
            "monza" => 300.0,
            "suzuka" => 300.0,
            "buddh" => 150.0,
            "cota" => 220.0,
            "monaco" => 80.0,
            _ => unreachable!(),
        };
        let station = station.min(length - 60.0);
        let (left, right) = track.barrier_offsets(station);
        for angle_deg in [0.0_f64, 10.0, 20.0] {
            let angle = angle_deg.to_radians();
            for side in [Side::Left, Side::Right] {
                let sign = match side {
                    Side::Left => 1.0,
                    Side::Right => -1.0,
                };
                let barrier = if sign > 0.0 { left } else { right };
                // Start one old half-width (1.0 m) from the wall: the old
                // model ignored the rim caps (1.062 m), the nose corners
                // (+3.07 m) and the steered front wheels (1.16 m).
                let lateral = sign * (barrier - 1.0);
                let mut session = place_lateral(&track, station, lateral, sign * angle, 18.0, 3);
                let mut max_overrun = f64::NEG_INFINITY;
                for tick in 0..120 {
                    let actions = if tick == 0 {
                        ActionState::default()
                    } else {
                        ActionState::default().with(ActionState::THROTTLE, true)
                    };
                    session.tick(actions);
                    max_overrun = max_overrun.max(snapshot_overrun(&track, &session));
                }
                assert!(
                    max_overrun <= 0.03,
                    "{circuit} {side:?} wall at {angle_deg} deg: footprint overran the barrier line by {max_overrun:.3} m"
                );
                let snap = session.snapshot();
                assert!(
                    snap.d_m.abs() < barrier,
                    "{circuit} {side:?} wall at {angle_deg} deg: car centre ended outside the barrier (d {:.2}, limit {barrier:.2})",
                    snap.d_m
                );
            }
        }
    }
}

#[test]
fn whole_car_contact_keeps_the_car_inside_at_the_worst_corners() {
    let corners = [
        ("monza", 620.0, "Rettifilo right"),
        ("monza", 660.0, "Rettifilo left"),
        ("monza", 1857.0, "Roggia left"),
        ("monza", 1889.0, "Roggia right"),
        ("suzuka", 2988.0, "Hairpin"),
        ("suzuka", 5465.0, "Turn 16"),
        ("monaco", 2112.0, "Nouvelle Chicane"),
        ("buddh", 1968.0, "Turn 4"),
        ("cota", 3480.0, "Turn 12"),
    ];
    for (circuit, station, name) in corners {
        let track = shipped(circuit);
        let (left, right) = track.barrier_offsets(station);
        for side in [Side::Left, Side::Right] {
            let (sign, barrier) = match side {
                Side::Left => (1.0, left),
                Side::Right => (-1.0, right),
            };
            // Place the car parallel to the centreline with its centre only
            // 0.5 m inside the wall line, so the body overlaps the wall deeply.
            let lateral = sign * (barrier - 0.5);
            let mut session = place_lateral(&track, station, lateral, 0.0, 12.0, 2);
            let mut max_overrun = f64::NEG_INFINITY;
            for _ in 0..120 {
                session.tick(ActionState::default());
                max_overrun = max_overrun.max(snapshot_overrun(&track, &session));
            }
            assert!(
                max_overrun <= 0.03,
                "{name} ({circuit} s={station} m) {side:?}: footprint overran the barrier line by {max_overrun:.3} m"
            );
        }
    }
}

#[test]
fn pit_wall_openings_cover_the_lane_crossings_and_nothing_else() {
    // Measured pit path ∩ pit wall crossings per circuit (m).
    let crossings = [
        ("monza", [69.17, 5406.24], 45.0, 100.0),
        ("suzuka", [523.59, 5666.42], 480.0, 600.0),
        ("buddh", [91.17, 4819.30], 30.0, 170.0),
        ("cota", [77.53, 5315.88], 30.0, 130.0),
        ("monaco", [143.32, 3203.33], 100.0, 170.0),
    ];
    for (circuit, expected, track_side_before, track_side_after) in crossings {
        let track = shipped(circuit);
        let openings = track.pit_wall_openings();
        assert_eq!(
            openings.len(),
            2,
            "{circuit}: expected one opening per pit path crossing, got {openings:?}"
        );
        for crossing in expected {
            assert!(
                openings
                    .iter()
                    .any(|&(start, end)| crossing >= start && crossing <= end),
                "{circuit}: opening list {openings:?} does not cover the crossing at {crossing:.2} m"
            );
            // The wall point at the crossing lies within the opening half-width
            // of the pit lane path.
            let barrier = track
                .pack()
                .barriers
                .iter()
                .find(|b| {
                    b.kind == engine::track::BarrierKind::PitWall
                        && b.start_s_m <= crossing
                        && crossing <= b.end_s_m
                })
                .expect("pit wall covers the crossing");
            let frame = track.frame(crossing);
            let sign = match barrier.side {
                Side::Left => 1.0,
                Side::Right => -1.0,
            };
            let wx = frame.x + frame.left_x * sign * barrier.offset_m;
            let wz = frame.z + frame.left_z * sign * barrier.offset_m;
            let distance = track.project_pit_lane(wx, wz).distance_m;
            assert!(
                distance <= PIT_WALL_OPENING_HALF_WIDTH_M,
                "{circuit}: wall point at the crossing is {distance:.2} m from the pit path"
            );
        }
        for &(start, end) in openings {
            assert!(
                end - start >= 15.0 && end - start <= 60.0,
                "{circuit}: opening {start:.2}–{end:.2} m is not sized for the pit lane and car"
            );
            // The wall is present just outside each opening edge.
            let span_len = track.length_m();
            let before = (start - 1.0).rem_euclid(span_len);
            let after = (end + 1.0).rem_euclid(span_len);
            for s in [before, after] {
                assert!(
                    !track.in_pit_wall_opening(s),
                    "{circuit}: station {s:.2} m just outside opening {start:.2}–{end:.2} should not be open"
                );
            }
        }
        // The old corridor wall-off stretches outside the openings are solid
        // barriers again.
        for station in [track_side_before, track_side_after] {
            assert!(
                !track.in_pit_wall_opening(station),
                "{circuit}: station {station} m should be outside the pit wall openings"
            );
        }
    }
}

#[test]
fn track_cars_cannot_cross_the_pit_wall_along_the_old_wall_off_corridor() {
    // Monza s = 41–116 and Buddh s = 0–180 were switched off before: both
    // stretches are outside the computed openings and must clamp track cars.
    for (circuit, station, lateral, wall_offset) in [
        ("monza", 44.0_f64, 7.1_f64, 8.4_f64),
        ("buddh", 168.0_f64, 7.2_f64, 8.6_f64),
    ] {
        let track = shipped(circuit);
        assert!(
            !track.in_pit_wall_opening(station),
            "{circuit} s={station} should be outside the opening"
        );
        let mut session = place_lateral(&track, station, lateral, 0.0, 12.0, 2);
        let actions = ActionState::default()
            .with(ActionState::THROTTLE, true)
            .with(ActionState::STEER_LEFT, true);
        let mut max_overrun = f64::NEG_INFINITY;
        for _ in 0..200 {
            session.tick(actions);
            max_overrun = max_overrun.max(snapshot_overrun(&track, &session));
        }
        assert!(
            max_overrun <= 0.03,
            "{circuit}: track car crossed the pit wall at s={station}: overrun {max_overrun:.3} m (wall at {wall_offset} m)"
        );
        let snap = session.snapshot();
        assert!(
            snap.d_m < wall_offset,
            "{circuit}: car centre should stay on the track side of the pit wall: d {:.2}, wall {wall_offset}",
            snap.d_m
        );
    }
}

#[test]
fn pit_lane_car_stays_on_the_pit_side_of_the_pit_wall() {
    let track = shipped("monza");
    // Monza box 10 sits on the pit lane centre at lateral +11.5 m, beyond the
    // 8.4 m pit wall on the main straight.
    let station = 5583.51;
    let (left, _) = track.barrier_offsets(station);
    assert!((left - 8.4).abs() < 1e-9);
    assert!(!track.in_pit_wall_opening(station));
    let mut session = place_lateral(&track, station, 11.52, 0.0, 0.0, 1);
    for _ in 0..10 {
        session.tick(ActionState::default());
        let snap = session.snapshot();
        assert!(
            snap.d_m > left + 1.0,
            "pit lane car was snapped towards the track: d {:.2} m, wall {left} m",
            snap.d_m
        );
        let clearance = min_left_clearance(&track, snap.x, snap.z, snap.yaw, snap.s_m);
        assert!(
            clearance >= -0.03,
            "pit lane car crossed back over the pit wall: nearest footprint clearance {clearance:.3} m"
        );
    }
    // Driving forward along the lane centre must not be trapped by the wall
    // or by the track-side clamp.
    let frame = track.frame(station);
    let yaw = frame.tangent_z.atan2(frame.tangent_x);
    let forward = ActionState::default().with(ActionState::THROTTLE, true);
    let mut session = Session::new(track.clone(), config());
    session.place_car(
        frame.x + frame.left_x * 11.52,
        frame.z + frame.left_z * 11.52,
        yaw,
        15.0,
        3,
    );
    let start_s = station;
    for _ in 0..100 {
        session.tick(forward);
    }
    let snap = session.snapshot();
    let advanced = (snap.s_m - start_s).rem_euclid(track.length_m());
    assert!(
        advanced > 1.0,
        "pit lane car should keep moving forward along the lane: advanced {advanced:.2} m"
    );
    let clearance = min_left_clearance(&track, snap.x, snap.z, snap.yaw, snap.s_m);
    assert!(
        clearance >= -0.03,
        "pit lane car crossed the pit wall while driving: {clearance:.3} m"
    );
}
