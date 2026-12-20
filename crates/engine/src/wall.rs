//! Whole-car wall contact shared by the player and AI cars.
//!
//! The car body is a convex footprint in car-local metres (right +x, forward
//! +z): front-wing corners, the steered front-wheel envelope, body sides,
//! rear tyres and rear-wing endplates. Contact projects only those footprint
//! points onto a local centreline window around the car, translates the car
//! off the deepest barrier overlap and then removes its velocity into the
//! wall. No heap allocation and no full-track projection per call.

use crate::car::Car;
use crate::sim::WALL_IMPACT_SPEED_LOSS_MS;
use crate::track::{BarrierKind, Side, TrackModel, TrackPoint};

/// Front-wing corner reach ahead of the car centre, metres.
pub const CAR_FRONT_EXTENT_M: f64 = 3.07;
/// Rear-wing endplate reach behind the car centre, metres.
pub const CAR_REAR_EXTENT_M: f64 = 2.39;
/// Widest body half-width at the rim caps and rear tyres, metres.
pub const CAR_HALF_WIDTH_M: f64 = 1.062;
/// Half-width swept by the front wheels steered to 0.42 rad, metres.
pub const CAR_STEERED_HALF_WIDTH_M: f64 = 1.16;
/// Footprint outline points in car-local metres: `(x right, z forward)`.
/// The steered front wheels sweep ±1.16 m between z = 1.469 m and 1.971 m.
pub const CAR_FOOTPRINT_M: [(f64, f64); 12] = [
    (0.946, CAR_FRONT_EXTENT_M),
    (CAR_STEERED_HALF_WIDTH_M, 1.971),
    (CAR_STEERED_HALF_WIDTH_M, 1.469),
    (CAR_HALF_WIDTH_M, 0.0),
    (CAR_HALF_WIDTH_M, -1.58),
    (0.538, -CAR_REAR_EXTENT_M),
    (-0.538, -CAR_REAR_EXTENT_M),
    (-CAR_HALF_WIDTH_M, -1.58),
    (-CAR_HALF_WIDTH_M, 0.0),
    (-CAR_STEERED_HALF_WIDTH_M, 1.469),
    (-CAR_STEERED_HALF_WIDTH_M, 1.971),
    (-0.946, CAR_FRONT_EXTENT_M),
];
/// Largest lateral reach of any footprint point from the car centre, metres
/// (`sqrt(3.07² + 1.16²)` rounded up), for the cheap no-contact window check.
const CAR_FOOTPRINT_REACH_M: f64 = 3.3;
/// Resolver passes: a curved wall can still overlap another footprint point
/// after the deepest one is moved out, and each pass re-checks every point.
const MAX_CONTACT_PASSES: usize = 8;

/// Resolves wall contact for `car` at its freshly projected position `after`
/// and returns the updated track point. On contact the car is clamped so no
/// footprint point crosses a barrier line, its velocity into the wall is
/// removed (scrubbing forward speed on a damaging hit) and Aero damage is
/// applied from the closing speed.
///
/// Pit walls are side-aware: the wall is absent at openings where the pit
/// lane path crosses it, a car on the track side is clamped at the wall line
/// outside openings, and a car already on the pit side is kept on the pit
/// side instead of being snapped back to the track.
pub fn resolve_wall_contact<T: TrackModel>(
    track: &T,
    car: &mut Car,
    after: TrackPoint,
) -> TrackPoint {
    let Some((min_left, min_right)) = track.barrier_offsets_near(after.s, CAR_FOOTPRINT_REACH_M)
    else {
        return after;
    };
    if after.d + CAR_FOOTPRINT_REACH_M < min_left && after.d - CAR_FOOTPRINT_REACH_M > -min_right {
        return after;
    }

    let (mut x, mut z) = (car.state.x, car.state.y);
    let yaw = car.state.yaw;
    let (sin_yaw, cos_yaw) = yaw.sin_cos();
    let mut contact: Option<(Side, f64, f64)> = None;
    for _ in 0..MAX_CONTACT_PASSES {
        let centre = track.project_local_near(x, z, after.s);
        let mut worst: Option<(f64, Side, f64, f64)> = None;
        for (local_x, local_z) in CAR_FOOTPRINT_M {
            let px = x + sin_yaw * local_x + cos_yaw * local_z;
            let pz = z - cos_yaw * local_x + sin_yaw * local_z;
            let point = track.project_local_near(px, pz, centre.s);
            for side in [Side::Left, Side::Right] {
                let Some(barrier) = track.barrier_contact(point.s, side) else {
                    continue;
                };
                if barrier.open {
                    continue;
                }
                let side_sign = match side {
                    Side::Left => 1.0,
                    Side::Right => -1.0,
                };
                let centre_beyond = centre.d * side_sign > barrier.offset_m;
                let (penetration, approach_sign) =
                    if barrier.kind == BarrierKind::PitWall && centre_beyond {
                        // On the pit side: the wall blocks the way back to the
                        // track; the track-side clamp does not apply.
                        (barrier.offset_m - point.d * side_sign, -side_sign)
                    } else {
                        // Track-side clamp: the point is past the wall line.
                        (point.d * side_sign - barrier.offset_m, side_sign)
                    };
                if penetration > 0.0 && worst.is_none_or(|(deepest, ..)| penetration > deepest) {
                    worst = Some((penetration, side, point.s, approach_sign));
                }
            }
        }
        let Some((penetration, side, station, approach_sign)) = worst else {
            break;
        };
        let (_, _, track_yaw) = track.centerline(station);
        let (sin_track, cos_track) = track_yaw.sin_cos();
        let (left_x, left_z) = (-sin_track, cos_track);
        let shift = -approach_sign * penetration;
        x += left_x * shift;
        z += left_z * shift;
        contact = Some((side, station, approach_sign));
    }

    if let Some((_, station, approach_sign)) = contact {
        let (_, _, track_yaw) = track.centerline(station);
        let (sin_track, cos_track) = track_yaw.sin_cos();
        let (tangent_x, tangent_z) = (cos_track, sin_track);
        let (left_x, left_z) = (-sin_track, cos_track);
        let state = &mut car.state;
        let (sin_state, cos_state) = state.yaw.sin_cos();
        let vx = state.u * cos_state - state.v * sin_state;
        let vz = state.u * sin_state + state.v * cos_state;
        let lateral = vx * left_x + vz * left_z;
        let impact_speed = approach_sign * lateral;
        let forward = vx * tangent_x + vz * tangent_z;
        let kept_forward = if impact_speed >= crate::car::AERO_DAMAGE_MIN_IMPACT_MS {
            forward / (1.0 + impact_speed / WALL_IMPACT_SPEED_LOSS_MS)
        } else {
            forward
        };
        let new_vx = tangent_x * kept_forward;
        let new_vz = tangent_z * kept_forward;
        state.x = x;
        state.y = z;
        state.u = new_vx * cos_state + new_vz * sin_state;
        state.v = -new_vx * sin_state + new_vz * cos_state;
        car.apply_impact(impact_speed.max(0.0));
    }
    track.project_local_near(x, z, after.s)
}
