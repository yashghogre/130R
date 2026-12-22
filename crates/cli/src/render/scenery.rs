//! Procedural circuit scenery generated from any track pack.
//!
//! Everything here is static geometry built once per session from the track
//! pack data: road ribbon with elevation and banking, edge lines, kerbs,
//! run-off, barriers, pit lane and boxes, start gantry with five lamps,
//! bridges (the Suzuka overpass), tunnels (the Monaco tunnel), harbour basins,
//! landmarks, grandstands, pit building, trees, marshal posts, big screens,
//! towers, trackside boards and the terrain skirt. Nothing is specific to one
//! circuit.

use engine::track::{
    BarrierKind, FeatureSpan, GRANDSTAND_DEPTH_M, GRANDSTAND_ROOF_CENTRE_Z_M,
    GRANDSTAND_ROOF_DEPTH_M, GRANDSTAND_ROOF_HALF_WIDTH_M, GRANDSTAND_WIDTH_M, RunOffSurface,
    SceneryKind, Side, TrackGeometry, TrackPack,
};

use super::car::WHEEL_POSITIONS;
use super::math::{Mat4, Vec3};
use super::mesh::{LoftRing, Mesh, SLOT_START_LAMP_BASE, SLOT_STATIC, START_LAMP_COUNT};

/// Static scenery vertices use slot 0 (vertex colour).
const S: f32 = SLOT_STATIC;
/// Height of the road mesh above the track-pack elevation profile and corner
/// banking, metres. Car placements add the same lift so tyres touch the road.
pub const ROAD_SURFACE_LIFT_M: f32 = 0.02;
const UP_ONLY: Vec3 = Vec3 {
    x: 0.0,
    y: 1.0,
    z: 0.0,
};

fn rgb(r: f32, g: f32, b: f32) -> [f32; 3] {
    [r, g, b]
}

/// Ground height of the track surface at station `s`, metres.
pub fn elevation_at(track: &TrackGeometry, s_m: f64) -> f32 {
    let anchors = &track.pack().elevation_profile.anchors;
    if anchors.is_empty() {
        return 0.0;
    }
    let length = track.length_m();
    if length <= 0.0 {
        return anchors[0].y_m as f32;
    }
    let s = s_m.rem_euclid(length);
    let count = anchors.len();
    let next = anchors.partition_point(|anchor| anchor.s_m <= s);
    let (a, b, a_s, b_s) = if next == 0 {
        (
            &anchors[count - 1],
            &anchors[0],
            anchors[count - 1].s_m - length,
            anchors[0].s_m,
        )
    } else if next >= count {
        (
            &anchors[count - 1],
            &anchors[0],
            anchors[count - 1].s_m,
            anchors[0].s_m + length,
        )
    } else {
        (
            &anchors[next - 1],
            &anchors[next],
            anchors[next - 1].s_m,
            anchors[next].s_m,
        )
    };
    let span = b_s - a_s;
    let t = if span > 0.0 {
        ((s - a_s) / span).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (a.y_m + (b.y_m - a.y_m) * t) as f32
}

/// Height added (or removed) on a banked corner at lateral offset `d_m`,
/// metres. The bank slope is clamped to the road width so run-off, kerbs and
/// barriers just outside the edge meet the raised road edge.
pub fn bank_rise(track: &TrackGeometry, s_m: f64, d_m: f64) -> f32 {
    let bank_deg = track.bank_deg_at(s_m);
    if bank_deg == 0.0 {
        return 0.0;
    }
    let (left_width, right_width) = track.width_at(s_m);
    let clamped = d_m.clamp(-right_width, left_width);
    (clamped * bank_deg.to_radians().tan()) as f32
}

/// World point at station `s`, signed lateral offset `d` (positive left) and
/// height `lift` above the track surface, including any corner banking.
pub fn surface_point(track: &TrackGeometry, s_m: f64, d_m: f64, lift: f32) -> Vec3 {
    let frame = track.frame(s_m);
    Vec3::new(
        (frame.x + frame.left_x * d_m) as f32,
        elevation_at(track, s_m) + lift + bank_rise(track, s_m, d_m),
        (frame.z + frame.left_z * d_m) as f32,
    )
}

/// Height, pitch and roll of a car resting on the road surface under its four
/// wheel contact patches at world `(x, z)` and heading `yaw` (radians),
/// using `near_s` as the local centreline window. A least-squares plane fit
/// `y = a + b·z + c·x` gives height `a + ROAD_SURFACE_LIFT_M` at the car
/// origin, pitch `atan(b)` (positive raises the nose) and roll `atan(-c)`
/// (positive raises the left side). Render-only; uses no simulation state.
pub fn car_ground_pose(
    track: &TrackGeometry,
    x: f64,
    z: f64,
    yaw: f64,
    near_s: f64,
) -> (f32, f32, f32) {
    let (sin_yaw, cos_yaw) = yaw.sin_cos();
    let mut sum_y = 0.0_f64;
    let mut sum_z = 0.0_f64;
    let mut sum_zz = 0.0_f64;
    let mut sum_x2 = 0.0_f64;
    let mut sum_zy = 0.0_f64;
    let mut sum_xy = 0.0_f64;
    for wheel in WHEEL_POSITIONS {
        let local_x = f64::from(wheel.x);
        let local_z = f64::from(wheel.z);
        let px = x + sin_yaw * local_x + cos_yaw * local_z;
        let pz = z - cos_yaw * local_x + sin_yaw * local_z;
        let point = track.project_local_near(px, pz, near_s);
        let height =
            f64::from(elevation_at(track, point.s)) + f64::from(bank_rise(track, point.s, point.d));
        sum_y += height;
        sum_z += local_z;
        sum_zz += local_z * local_z;
        sum_x2 += local_x * local_x;
        sum_zy += local_z * height;
        sum_xy += local_x * height;
    }
    let count = WHEEL_POSITIONS.len() as f64;
    let det = count * sum_zz - sum_z * sum_z;
    let a = (sum_y * sum_zz - sum_zy * sum_z) / det;
    let b = (count * sum_zy - sum_z * sum_y) / det;
    let c = if sum_x2 > 1e-12 { sum_xy / sum_x2 } else { 0.0 };
    (
        (a + f64::from(ROAD_SURFACE_LIFT_M)) as f32,
        b.atan() as f32,
        (-c).atan() as f32,
    )
}

fn station_list(start: f64, end: f64, step: f64, length: f64) -> Vec<f64> {
    let mut out = Vec::new();
    let mut push_range = |from: f64, to: f64| {
        if to <= from {
            return;
        }
        let count = ((to - from) / step).ceil().max(1.0) as usize;
        for i in 0..count {
            out.push(from + (to - from) * i as f64 / count as f64);
        }
    };
    if end >= start {
        push_range(start, end);
        out.push(end);
    } else {
        push_range(start, length);
        push_range(0.0, end);
        out.push(end);
    }
    out
}

/// Deterministic 0..1 hash for render-only placement (not simulation RNG).
fn hash01(a: u32, b: u32) -> f32 {
    let mut x = a.wrapping_mul(0x9e37_79b9) ^ b.wrapping_mul(0x85eb_ca6b);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2c1b_3c6d);
    x ^= x >> 12;
    x = x.wrapping_mul(0x297a_2d39);
    x ^= x >> 15;
    (x & 0x00ff_ffff) as f32 / 16_777_215.0
}

fn side_sign(side: Side) -> f64 {
    match side {
        Side::Left => 1.0,
        Side::Right => -1.0,
    }
}

fn edge_widths(track: &TrackGeometry, s_m: f64) -> (f64, f64) {
    track.width_at(s_m)
}

/// Builds the complete static scenery mesh for `track`.
pub fn build_scenery(track: &TrackGeometry) -> Mesh {
    let mut mesh = Mesh::new();
    let pack = track.pack();
    let length = track.length_m();
    push_road(&mut mesh, track);
    push_grid_marks(&mut mesh, track, pack);
    push_kerbs(&mut mesh, track, pack, length);
    push_runoff(&mut mesh, track, pack, length);
    push_barriers(&mut mesh, track, pack, length);
    push_pit_lane(&mut mesh, track, pack);
    push_start_gantry(&mut mesh, track, pack);
    push_bridges(&mut mesh, track, pack, length);
    push_tunnels(&mut mesh, track, pack, length);
    push_harbours(&mut mesh, track, pack);
    push_anchors(&mut mesh, track, pack);
    push_trees(&mut mesh, track);
    push_boards(&mut mesh, track, pack, length);
    push_terrain(&mut mesh, track);
    mesh
}

/// Racing-line ribbon half width, m (render-only).
const RACING_LINE_HALF_WIDTH_M: f64 = 0.35;
/// Height above the road surface so the ribbon does not z-fight the road, m.
const RACING_LINE_LIFT_M: f32 = 0.05;
/// Racing-line colour while braking (render-only; matches Textmode red).
const RACING_LINE_BRAKE_COLOUR: [f32; 3] = [0.95, 0.15, 0.10];
/// Racing-line colour at full throttle (render-only; matches Textmode green).
const RACING_LINE_THROTTLE_COLOUR: [f32; 3] = [0.12, 0.85, 0.25];
/// Racing-line colour while coasting or in a steady corner (render-only;
/// matches Textmode amber).
const RACING_LINE_COAST_COLOUR: [f32; 3] = [1.0, 0.78, 0.10];
/// Longitudinal deceleration below which the ribbon is braking, m/s^2,
/// from the slope of the pack speed profile (render-only).
const RACING_LINE_BRAKE_ACCEL_MS2: f64 = -3.0;
/// Longitudinal acceleration above which the ribbon is full throttle, m/s^2
/// (render-only; corners sit near zero).
const RACING_LINE_THROTTLE_ACCEL_MS2: f64 = 1.0;

/// Builds the Beginner racing-line ribbon: a strip that follows the track
/// pack's lateral offset along the road, coloured braking, coast or throttle
/// from the slope of its speed profile. Render-only; the 3D view adds it to
/// the static world only in Beginner.
pub fn build_racing_line(track: &TrackGeometry) -> Mesh {
    let mut mesh = Mesh::new();
    let pack = track.pack();
    let frames = track.samples().frames();
    let offsets = &pack.racing_line.offset_m;
    let speeds = &pack.racing_line.speed_kmh;
    let count = frames.len();
    if count == 0 || offsets.len() != count || speeds.len() != count {
        return mesh;
    }
    let length = track.length_m();
    for index in 0..count {
        let next = (index + 1) % count;
        let s0 = frames[index].s_m;
        let s1 = if next == 0 {
            frames[next].s_m + length
        } else {
            frames[next].s_m
        };
        let ds = (s1 - s0).max(1e-6);
        let v0 = speeds[index] / 3.6;
        let v1 = speeds[next] / 3.6;
        let accel = (v1 * v1 - v0 * v0) / (2.0 * ds);
        let colour = if accel < RACING_LINE_BRAKE_ACCEL_MS2 {
            RACING_LINE_BRAKE_COLOUR
        } else if accel > RACING_LINE_THROTTLE_ACCEL_MS2 {
            RACING_LINE_THROTTLE_COLOUR
        } else {
            RACING_LINE_COAST_COLOUR
        };
        let d0 = offsets[index];
        let d1 = offsets[next];
        mesh.push_quad_facing(
            surface_point(track, s0, d0 + RACING_LINE_HALF_WIDTH_M, RACING_LINE_LIFT_M),
            surface_point(track, s1, d1 + RACING_LINE_HALF_WIDTH_M, RACING_LINE_LIFT_M),
            surface_point(track, s1, d1 - RACING_LINE_HALF_WIDTH_M, RACING_LINE_LIFT_M),
            surface_point(track, s0, d0 - RACING_LINE_HALF_WIDTH_M, RACING_LINE_LIFT_M),
            UP_ONLY,
            colour,
            S,
        );
    }
    mesh
}

/// Raises a road deck with parapets and piers for each bridge span (the
/// Suzuka figure-of-eight overpass). The deck top is the ordinary road ribbon
/// at the span's elevation; the girders, underside slab, railings and piers
/// are added around it.
fn push_bridges(mesh: &mut Mesh, track: &TrackGeometry, pack: &TrackPack, length: f64) {
    let concrete = rgb(0.66, 0.67, 0.70);
    let girder = rgb(0.50, 0.53, 0.58);
    let accent = rgb(0.10, 0.32, 0.62);
    let underside = rgb(0.24, 0.25, 0.28);
    let down = Vec3::new(0.0, -1.0, 0.0);
    /// Deck slab and girder depth below the road surface, in metres.
    const GIRDER_BOTTOM: f32 = -1.25;
    /// Top of the girder, where the parapet begins, in metres.
    const GIRDER_TOP: f32 = 0.25;
    /// Top of the concrete parapet above the deck, in metres.
    const PARAPET_TOP: f32 = 1.25;
    /// Width of the girder and parapet outside the road edge, in metres.
    const EDGE_WIDTH: f64 = 0.65;

    for bridge in &pack.features.bridges {
        let stations = station_list(bridge.start_s_m, bridge.end_s_m, 3.0, length);
        for pair in stations.windows(2) {
            let (sa, sb) = (pair[0], pair[1]);
            if sb <= sa {
                continue;
            }
            let (lwa, rwa) = edge_widths(track, sa);
            let (lwb, rwb) = edge_widths(track, sb);
            let frame = track.frame(0.5 * (sa + sb));
            let left = Vec3::new(frame.left_x as f32, 0.0, frame.left_z as f32);
            for (sign, edge_a, edge_b) in [(1.0_f64, lwa, lwb), (-1.0_f64, -rwa, -rwb)] {
                let outward = left * (sign as f32);
                let inner_a = edge_a;
                let inner_b = edge_b;
                let outer_a = edge_a + sign * EDGE_WIDTH;
                let outer_b = edge_b + sign * EDGE_WIDTH;
                // Outer face of the box girder.
                mesh.push_quad_facing(
                    surface_point(track, sa, outer_a, GIRDER_BOTTOM),
                    surface_point(track, sb, outer_b, GIRDER_BOTTOM),
                    surface_point(track, sb, outer_b, GIRDER_TOP),
                    surface_point(track, sa, outer_a, GIRDER_TOP),
                    outward,
                    girder,
                    S,
                );
                // Inner face of the girder, facing the road below the deck edge.
                mesh.push_quad_facing(
                    surface_point(track, sa, inner_a, GIRDER_BOTTOM),
                    surface_point(track, sb, inner_b, GIRDER_BOTTOM),
                    surface_point(track, sb, inner_b, GIRDER_TOP),
                    surface_point(track, sa, inner_a, GIRDER_TOP),
                    outward * -1.0,
                    girder,
                    S,
                );
                // Concrete parapet on top of the girder.
                mesh.push_quad_facing(
                    surface_point(track, sa, outer_a, GIRDER_TOP),
                    surface_point(track, sb, outer_b, GIRDER_TOP),
                    surface_point(track, sb, outer_b, PARAPET_TOP),
                    surface_point(track, sa, outer_a, PARAPET_TOP),
                    outward,
                    concrete,
                    S,
                );
                let parapet_inner_a = edge_a + sign * (EDGE_WIDTH - 0.10);
                let parapet_inner_b = edge_b + sign * (EDGE_WIDTH - 0.10);
                mesh.push_quad_facing(
                    surface_point(track, sa, parapet_inner_a, GIRDER_TOP),
                    surface_point(track, sb, parapet_inner_b, GIRDER_TOP),
                    surface_point(track, sb, parapet_inner_b, PARAPET_TOP),
                    surface_point(track, sa, parapet_inner_a, PARAPET_TOP),
                    outward * -1.0,
                    concrete,
                    S,
                );
                mesh.push_quad_facing(
                    surface_point(track, sa, outer_a, PARAPET_TOP),
                    surface_point(track, sb, outer_b, PARAPET_TOP),
                    surface_point(track, sb, parapet_inner_b, PARAPET_TOP),
                    surface_point(track, sa, parapet_inner_a, PARAPET_TOP),
                    UP_ONLY,
                    concrete,
                    S,
                );
                // Coloured accent band along the outer girder face.
                mesh.push_quad_facing(
                    surface_point(track, sa, outer_a + sign * 0.02, 0.30),
                    surface_point(track, sb, outer_b + sign * 0.02, 0.30),
                    surface_point(track, sb, outer_b + sign * 0.02, 0.66),
                    surface_point(track, sa, outer_a + sign * 0.02, 0.66),
                    outward,
                    accent,
                    S,
                );
            }
            // Underside slab between the two girders, seen from the road below.
            mesh.push_quad_facing(
                surface_point(track, sa, lwa, GIRDER_BOTTOM),
                surface_point(track, sb, lwb, GIRDER_BOTTOM),
                surface_point(track, sb, -rwb, GIRDER_BOTTOM),
                surface_point(track, sa, -rwa, GIRDER_BOTTOM),
                down,
                underside,
                S,
            );
        }
        // Piers: two rows set in from the span ends, just outside both deck
        // edges, reaching from the deck underside down into the ground below.
        for inset in [7.0, 13.0] {
            for station in [bridge.start_s_m + inset, bridge.end_s_m - inset] {
                if station <= bridge.start_s_m || station >= bridge.end_s_m {
                    continue;
                }
                let (left_width, right_width) = edge_widths(track, station);
                for lateral in [left_width + 1.1, -(right_width + 1.1)] {
                    let top = surface_point(track, station, lateral, GIRDER_BOTTOM);
                    let projected = track.project(top.x as f64, top.z as f64);
                    let ground = terrain_height(
                        track,
                        top.x as f64,
                        top.z as f64,
                        projected.s,
                        projected.d,
                        0.0,
                        &harbour_frames(track),
                    )
                    .min(top.y - 0.5);
                    let height = (top.y - ground).max(0.5);
                    let centre = Vec3::new(top.x, ground + height * 0.5, top.z);
                    mesh.push_box(centre, Vec3::new(0.7, height * 0.5, 0.7), concrete, S);
                    // Pier cap under the girder.
                    mesh.push_box(
                        Vec3::new(top.x, top.y - 0.15, top.z),
                        Vec3::new(1.2, 0.28, 1.2),
                        girder,
                        S,
                    );
                }
            }
        }
    }
}

/// A harbour anchor's local frame: +x along the quay, +z away from the track.
fn harbour_frames(track: &TrackGeometry) -> Vec<Mat4> {
    track
        .pack()
        .scenery_anchors
        .iter()
        .filter(|anchor| anchor.kind == SceneryKind::Harbour)
        .map(|anchor| anchor_frame(track, anchor.s_m, anchor.lateral_m))
        .collect()
}

/// World XZ point in a harbour frame's local coordinates (x along, z away).
fn harbour_local(frame: &Mat4, x: f32, z: f32) -> (f32, f32) {
    let dx = x - frame.m[3][0];
    let dz = z - frame.m[3][2];
    (
        dx * frame.m[0][0] + dz * frame.m[0][2],
        dx * frame.m[2][0] + dz * frame.m[2][2],
    )
}

/// Basin half length along the quay, in metres. Monaco's start straight
/// curves, so a 60 m half-length made the straight quay walls cut across the
/// road at both ends; 24 m keeps every wall clear of the tarmac.
const HARBOUR_HALF_LENGTH_M: f32 = 24.0;
/// Quay wall thickness, metres.
const HARBOUR_WALL_THICKNESS_M: f32 = 1.2;
/// How far each quay cap overhangs its wall, metres.
const HARBOUR_CAP_OVERHANG_M: f32 = 0.3;
/// Near edge of the basin relative to the anchor (toward the track), metres.
const HARBOUR_NEAR_Z_M: f32 = -17.0;
/// Far edge of the basin relative to the anchor (away from the track), metres.
const HARBOUR_FAR_Z_M: f32 = 10.0;
/// Water surface height above the local reference plane, metres.
const HARBOUR_WATER_Y: f32 = -0.6;
/// Lowered seabed height under the basin, metres.
const HARBOUR_BED_Y: f32 = -2.7;

fn inside_harbour(frame: &Mat4, x: f32, z: f32, margin: f32) -> bool {
    let (local_x, local_z) = harbour_local(frame, x, z);
    local_x.abs() <= HARBOUR_HALF_LENGTH_M + margin
        && local_z >= HARBOUR_NEAR_Z_M - margin
        && local_z <= HARBOUR_FAR_Z_M + margin
}

fn push_harbours(mesh: &mut Mesh, track: &TrackGeometry, pack: &TrackPack) {
    let water = rgb(0.02, 0.17, 0.52);
    let water_light = rgb(0.05, 0.30, 0.68);
    let stone = rgb(0.70, 0.68, 0.63);
    let stone_dark = rgb(0.54, 0.52, 0.48);
    for anchor in pack
        .scenery_anchors
        .iter()
        .filter(|anchor| anchor.kind == SceneryKind::Harbour)
    {
        let frame = anchor_frame(track, anchor.s_m, anchor.lateral_m);
        let along = Vec3::new(frame.m[0][0], 0.0, frame.m[0][2]);
        let away = Vec3::new(frame.m[2][0], 0.0, frame.m[2][2]);
        let ground = Vec3::new(frame.m[3][0], 0.0, frame.m[3][2]);
        // Water surface: a few bands for a subtle rippled look.
        let bands = 5usize;
        let z_span = HARBOUR_FAR_Z_M - HARBOUR_NEAR_Z_M;
        for band in 0..bands {
            let z0 = HARBOUR_NEAR_Z_M + z_span * band as f32 / bands as f32;
            let z1 = HARBOUR_NEAR_Z_M + z_span * (band + 1) as f32 / bands as f32;
            let base = ground + Vec3::new(0.0, HARBOUR_WATER_Y, 0.0);
            let a = base + along * -HARBOUR_HALF_LENGTH_M + away * z0;
            let b = base + along * HARBOUR_HALF_LENGTH_M + away * z0;
            let c = base + along * HARBOUR_HALF_LENGTH_M + away * z1;
            let d = base + along * -HARBOUR_HALF_LENGTH_M + away * z1;
            let colour = if band % 2 == 0 { water } else { water_light };
            mesh.push_quad_facing(a, b, c, d, Vec3::new(0.0, 1.0, 0.0), colour, S);
        }
        // Quay walls around the basin (top just below the road edge).
        let quay_origin = ground;
        let basis = Mat4::from_basis(along, Vec3::new(0.0, 1.0, 0.0), away, quay_origin);
        let wall_top = 0.85f32;
        let wall_bottom = HARBOUR_BED_Y;
        let wall_height = wall_top - wall_bottom;
        let wall_centre_y = 0.5 * (wall_top + wall_bottom);
        let thickness = HARBOUR_WALL_THICKNESS_M;
        let length = HARBOUR_HALF_LENGTH_M * 2.0 + thickness;
        for z in [HARBOUR_NEAR_Z_M, HARBOUR_FAR_Z_M] {
            let model = basis
                .mul(&Mat4::translation(Vec3::new(0.0, wall_centre_y, z)))
                .mul(&Mat4::scaling(Vec3::new(length, wall_height, thickness)));
            mesh.push_box_transformed(&model, stone, S);
            let cap = basis
                .mul(&Mat4::translation(Vec3::new(0.0, wall_top + 0.06, z)))
                .mul(&Mat4::scaling(Vec3::new(
                    length + HARBOUR_CAP_OVERHANG_M,
                    0.12,
                    thickness + HARBOUR_CAP_OVERHANG_M,
                )));
            mesh.push_box_transformed(&cap, stone_dark, S);
        }
        let depth = HARBOUR_FAR_Z_M - HARBOUR_NEAR_Z_M;
        let mid_z = 0.5 * (HARBOUR_NEAR_Z_M + HARBOUR_FAR_Z_M);
        for x in [-HARBOUR_HALF_LENGTH_M, HARBOUR_HALF_LENGTH_M] {
            let model = basis
                .mul(&Mat4::translation(Vec3::new(x, wall_centre_y, mid_z)))
                .mul(&Mat4::scaling(Vec3::new(
                    thickness,
                    wall_height,
                    depth + thickness,
                )));
            mesh.push_box_transformed(&model, stone, S);
        }
        // Yachts moored in the basin (deterministic positions): white hulls
        // with coloured stripes, two-deck superstructures and tall masts so
        // they read above the quay wall from the cockpit and chase cameras.
        let yachts = [
            (-10.0f32, -11.0f32, 20.0f32, 14.0f32, 0.72f32),
            (9.0f32, 4.0f32, 16.0f32, 12.0f32, 0.16f32),
            (0.0f32, -3.5f32, 22.0f32, 16.0f32, 0.10f32),
        ];
        let hull = rgb(0.96, 0.96, 0.94);
        let teak = rgb(0.60, 0.43, 0.25);
        let glass = rgb(0.09, 0.13, 0.20);
        let mast_colour = rgb(0.90, 0.90, 0.88);
        for &(bx, bz, boat_length, mast_height, stripe_hue) in &yachts {
            let stripe = rgb(0.85 * stripe_hue, 0.20, 0.55 * (1.0 - stripe_hue) + 0.15);
            let model = basis.mul(&Mat4::translation(Vec3::new(bx, HARBOUR_WATER_Y, bz)));
            let width = 4.2f32;
            // Hull with a coloured waterline stripe and tapered bow.
            mesh.push_box_transformed(
                &model
                    .mul(&Mat4::translation(Vec3::new(0.0, 0.55, 0.0)))
                    .mul(&Mat4::scaling(Vec3::new(boat_length, 2.0, width))),
                hull,
                S,
            );
            mesh.push_box_transformed(
                &model
                    .mul(&Mat4::translation(Vec3::new(0.0, 0.25, 0.0)))
                    .mul(&Mat4::scaling(Vec3::new(
                        boat_length + 0.12,
                        0.55,
                        width + 0.10,
                    ))),
                stripe,
                S,
            );
            mesh.push_box_transformed(
                &model
                    .mul(&Mat4::translation(Vec3::new(boat_length * 0.44, 0.65, 0.0)))
                    .mul(&Mat4::scaling(Vec3::new(
                        boat_length * 0.32,
                        1.5,
                        width * 0.52,
                    ))),
                hull,
                S,
            );
            // Lower cabin, long dark window band, teak side deck.
            mesh.push_box_transformed(
                &model
                    .mul(&Mat4::translation(Vec3::new(
                        -boat_length * 0.06,
                        2.05,
                        0.0,
                    )))
                    .mul(&Mat4::scaling(Vec3::new(
                        boat_length * 0.55,
                        1.5,
                        width * 0.72,
                    ))),
                hull,
                S,
            );
            mesh.push_box_transformed(
                &model
                    .mul(&Mat4::translation(Vec3::new(
                        -boat_length * 0.06,
                        2.25,
                        0.0,
                    )))
                    .mul(&Mat4::scaling(Vec3::new(
                        boat_length * 0.44,
                        0.5,
                        width * 0.74,
                    ))),
                glass,
                S,
            );
            mesh.push_box_transformed(
                &model
                    .mul(&Mat4::translation(Vec3::new(
                        -boat_length * 0.36,
                        1.62,
                        0.0,
                    )))
                    .mul(&Mat4::scaling(Vec3::new(
                        boat_length * 0.24,
                        0.16,
                        width * 0.86,
                    ))),
                teak,
                S,
            );
            // Flybridge and radar arch.
            mesh.push_box_transformed(
                &model
                    .mul(&Mat4::translation(Vec3::new(
                        -boat_length * 0.12,
                        3.05,
                        0.0,
                    )))
                    .mul(&Mat4::scaling(Vec3::new(
                        boat_length * 0.34,
                        0.9,
                        width * 0.52,
                    ))),
                hull,
                S,
            );
            mesh.push_box_transformed(
                &model
                    .mul(&Mat4::translation(Vec3::new(
                        -boat_length * 0.12,
                        3.25,
                        0.0,
                    )))
                    .mul(&Mat4::scaling(Vec3::new(
                        boat_length * 0.26,
                        0.3,
                        width * 0.54,
                    ))),
                glass,
                S,
            );
            mesh.push_box_transformed(
                &model
                    .mul(&Mat4::translation(Vec3::new(-boat_length * 0.10, 3.8, 0.0)))
                    .mul(&Mat4::scaling(Vec3::new(
                        boat_length * 0.36,
                        0.22,
                        width * 0.62,
                    ))),
                stripe,
                S,
            );
            let mast_x = -boat_length * 0.10;
            let mast_bottom = model.transform_point(Vec3::new(mast_x, 3.8, 0.0));
            mesh.push_beam(
                mast_bottom,
                mast_bottom + Vec3::new(0.0, mast_height, 0.0),
                0.12,
                mast_colour,
                S,
            );
            let boom_from = mast_bottom + Vec3::new(0.0, 2.6, 0.0);
            mesh.push_beam(
                boom_from,
                boom_from + along * -(boat_length * 0.34),
                0.06,
                mast_colour,
                S,
            );
        }
    }
}

fn push_tunnels(mesh: &mut Mesh, track: &TrackGeometry, pack: &TrackPack, length: f64) {
    let wall_inner = rgb(0.56, 0.58, 0.61);
    let wall_outer = rgb(0.42, 0.43, 0.45);
    let ceiling = rgb(0.24, 0.25, 0.28);
    let deck = rgb(0.30, 0.33, 0.29);
    let portal = rgb(0.74, 0.74, 0.73);
    let lamp = rgb(1.0, 0.94, 0.74);
    for tunnel in &pack.features.tunnels {
        let clearance = tunnel.clearance_m as f32;
        let wall_extra = 1.3f64;
        let stations = station_list(tunnel.start_s_m, tunnel.end_s_m, 3.0, length);
        for (index, pair) in stations.windows(2).enumerate() {
            let (sa, sb) = (pair[0], pair[1]);
            if sb <= sa {
                continue;
            }
            let (lwa, rwa) = edge_widths(track, sa);
            let (lwb, rwb) = edge_widths(track, sb);
            let left_da = lwa + wall_extra;
            let left_db = lwb + wall_extra;
            let right_da = -(rwa + wall_extra);
            let right_db = -(rwb + wall_extra);
            // Side walls: inner and outer faces.
            for (da, db, inward_left) in [(left_da, left_db, false), (right_da, right_db, true)] {
                let base_a = surface_point(track, sa, da, 0.0);
                let base_b = surface_point(track, sb, db, 0.0);
                let top_a = surface_point(track, sa, da, clearance + 1.0);
                let top_b = surface_point(track, sb, db, clearance + 1.0);
                let frame = track.frame(sa);
                let left_vec = Vec3::new(frame.left_x as f32, 0.0, frame.left_z as f32);
                let toward = if inward_left {
                    left_vec * -1.0
                } else {
                    left_vec
                };
                mesh.push_quad_facing(base_a, base_b, top_b, top_a, toward, wall_inner, S);
                mesh.push_quad_facing(base_a, base_b, top_b, top_a, toward * -1.0, wall_outer, S);
            }
            // Ceiling (facing down) and the covered deck above it.
            mesh.push_quad_facing(
                surface_point(track, sa, left_da, clearance),
                surface_point(track, sb, left_db, clearance),
                surface_point(track, sb, right_db, clearance),
                surface_point(track, sa, right_da, clearance),
                Vec3::new(0.0, -1.0, 0.0),
                ceiling,
                S,
            );
            mesh.push_quad_facing(
                surface_point(track, sa, left_da, clearance + 1.0),
                surface_point(track, sb, left_db, clearance + 1.0),
                surface_point(track, sb, right_db, clearance + 1.0),
                surface_point(track, sa, right_da, clearance + 1.0),
                UP_ONLY,
                deck,
                S,
            );
            // Warm strip lights down the ceiling every other segment.
            if index % 2 == 0 {
                let mid_s = 0.5 * (sa + sb);
                let frame = track.frame(mid_s);
                let forward = Vec3::new(frame.tangent_x as f32, 0.0, frame.tangent_z as f32);
                let left = Vec3::new(frame.left_x as f32, 0.0, frame.left_z as f32);
                let (lw, rw) = edge_widths(track, mid_s);
                for lateral in [-(rw * 0.4), lw * 0.4] {
                    let origin = surface_point(track, mid_s, lateral, clearance - 0.08);
                    let model = Mat4::from_basis(forward, UP_ONLY, left, origin);
                    mesh.push_box_transformed(
                        &model.mul(&Mat4::scaling(Vec3::new(1.8, 0.10, 0.22))),
                        lamp,
                        S,
                    );
                }
            }
        }
        // Portal frames at both ends: piers outside the opening and a lintel
        // above the clearance height so the tunnel mouth stays open.
        for end_s in [tunnel.start_s_m, tunnel.end_s_m] {
            let frame = track.frame(end_s);
            let forward = Vec3::new(frame.tangent_x as f32, 0.0, frame.tangent_z as f32);
            let left = Vec3::new(frame.left_x as f32, 0.0, frame.left_z as f32);
            let (lw, rw) = edge_widths(track, end_s);
            let base = surface_point(track, end_s, 0.0, 0.0);
            let origin = Vec3::new(base.x, base.y, base.z);
            let model = Mat4::from_basis(forward, UP_ONLY, left, origin);
            let lintel_height = 1.7f32;
            let beam_top = clearance + lintel_height;
            mesh.push_box_transformed(
                &model
                    .mul(&Mat4::translation(Vec3::new(
                        0.0,
                        clearance + 0.5 * lintel_height,
                        0.0,
                    )))
                    .mul(&Mat4::scaling(Vec3::new(
                        1.2,
                        lintel_height,
                        (lw + rw + wall_extra * 2.0 + 1.2) as f32,
                    ))),
                portal,
                S,
            );
            let pier_offsets = [
                lw as f32 + wall_extra as f32 + 0.5,
                -(rw as f32 + wall_extra as f32 + 0.5),
            ];
            for offset in pier_offsets {
                mesh.push_box_transformed(
                    &model
                        .mul(&Mat4::translation(Vec3::new(0.0, 0.5 * beam_top, offset)))
                        .mul(&Mat4::scaling(Vec3::new(1.2, beam_top, 1.0))),
                    portal,
                    S,
                );
            }
        }
    }
}

fn push_road(mesh: &mut Mesh, track: &TrackGeometry) {
    let frames = track.samples().frames();
    let count = frames.len();
    let road_a = rgb(0.145, 0.15, 0.16);
    let road_b = rgb(0.165, 0.17, 0.182);
    let line = rgb(0.90, 0.90, 0.88);
    for i in 0..count {
        let a = &frames[i];
        let b = &frames[(i + 1) % count];
        let s0 = a.s_m;
        let s1 = if i + 1 == count {
            b.s_m + track.length_m()
        } else {
            b.s_m
        };
        let (lw0, rw0) = track.width_at(s0);
        let (lw1, rw1) = track.width_at(s1);
        let point = |_frame: &engine::track::Frame, s: f64, d: f64, lift: f32| -> Vec3 {
            surface_point(track, s, d, lift)
        };
        let colour = if (i / 6) % 2 == 0 { road_a } else { road_b };
        let lift = ROAD_SURFACE_LIFT_M;
        mesh.push_quad_facing(
            point(a, s0, lw0, lift),
            point(b, s1, lw1, lift),
            point(b, s1, -rw1, lift),
            point(a, s0, -rw0, lift),
            UP_ONLY,
            colour,
            S,
        );
        // White edge lines just inside both tarmac edges.
        let line_w = 0.22;
        let lift_line = 0.034;
        mesh.push_quad_facing(
            point(a, s0, lw0, lift_line),
            point(b, s1, lw1, lift_line),
            point(b, s1, lw1 - line_w, lift_line),
            point(a, s0, lw0 - line_w, lift_line),
            UP_ONLY,
            line,
            S,
        );
        mesh.push_quad_facing(
            point(a, s0, -rw0 + line_w, lift_line),
            point(b, s1, -rw1 + line_w, lift_line),
            point(b, s1, -rw1, lift_line),
            point(a, s0, -rw0, lift_line),
            UP_ONLY,
            line,
            S,
        );
    }

    // Checkered start/finish band across the road at the start line.
    let start = track.pack().start_finish.s_m;
    let s0 = start - 1.2;
    let s1 = start + 1.2;
    let (lw, rw) = edge_widths(track, start);
    let columns = 16usize;
    for col in 0..columns {
        let f0 = -rw + (lw + rw) * col as f64 / columns as f64;
        let f1 = -rw + (lw + rw) * (col + 1) as f64 / columns as f64;
        for (row, (sa, sb)) in [(s0, start), (start, s1)].into_iter().enumerate() {
            let colour = if (col + row) % 2 == 0 {
                rgb(0.95, 0.95, 0.93)
            } else {
                rgb(0.04, 0.04, 0.045)
            };
            mesh.push_quad_facing(
                surface_point(track, sa, f0, 0.045),
                surface_point(track, sb, f0, 0.045),
                surface_point(track, sb, f1, 0.045),
                surface_point(track, sa, f1, 0.045),
                UP_ONLY,
                colour,
                S,
            );
        }
    }

    // Thin white sector lines.
    for sector in &track.pack().sectors {
        let s = sector.end_s_m;
        if s <= 0.0 || s >= track.length_m() {
            continue;
        }
        let (lw, rw) = edge_widths(track, s);
        mesh.push_quad_facing(
            surface_point(track, s - 0.15, lw, 0.04),
            surface_point(track, s + 0.15, lw, 0.04),
            surface_point(track, s + 0.15, -rw, 0.04),
            surface_point(track, s - 0.15, -rw, 0.04),
            UP_ONLY,
            rgb(0.80, 0.86, 0.95),
            S,
        );
    }
}

fn push_grid_marks(mesh: &mut Mesh, track: &TrackGeometry, pack: &TrackPack) {
    // White bar at the front of each grid slot.
    for slot in &pack.grid_slots {
        let s = slot.s_m + 2.2;
        let d = slot.lateral_m;
        let half = 1.25;
        mesh.push_quad_facing(
            surface_point(track, s - 0.14, d + half, 0.042),
            surface_point(track, s + 0.14, d + half, 0.042),
            surface_point(track, s + 0.14, d - half, 0.042),
            surface_point(track, s - 0.14, d - half, 0.042),
            UP_ONLY,
            rgb(0.92, 0.92, 0.90),
            S,
        );
    }
}

fn push_kerbs(mesh: &mut Mesh, track: &TrackGeometry, pack: &TrackPack, length: f64) {
    let red = rgb(0.82, 0.09, 0.07);
    let white = rgb(0.93, 0.93, 0.91);
    for kerb in &pack.kerbs {
        let sign = side_sign(kerb.side);
        let stations = station_list(kerb.start_s_m, kerb.end_s_m, 1.6, length);
        for (index, pair) in stations.windows(2).enumerate() {
            let (sa, sb) = (pair[0], pair[1]);
            if sb <= sa {
                continue;
            }
            let (lwa, rwa) = edge_widths(track, sa);
            let (lwb, rwb) = edge_widths(track, sb);
            let inner_a = sign * if sign > 0.0 { lwa } else { rwa };
            let inner_b = sign * if sign > 0.0 { lwb } else { rwb };
            let outer_a = inner_a + sign * kerb.width_m;
            let outer_b = inner_b + sign * kerb.width_m;
            let colour = if index % 2 == 0 { red } else { white };
            mesh.push_quad_facing(
                surface_point(track, sa, inner_a, 0.05),
                surface_point(track, sb, inner_b, 0.05),
                surface_point(track, sb, outer_b, 0.07),
                surface_point(track, sa, outer_a, 0.07),
                UP_ONLY,
                colour,
                S,
            );
        }
    }
}

fn push_runoff(mesh: &mut Mesh, track: &TrackGeometry, pack: &TrackPack, length: f64) {
    for (run_index, run) in pack.run_off.iter().enumerate() {
        let sign = side_sign(run.side);
        let colour = match run.surface {
            RunOffSurface::Asphalt => rgb(0.21, 0.215, 0.225),
            RunOffSurface::Gravel => rgb(0.62, 0.54, 0.39),
            RunOffSurface::Grass => rgb(0.13, 0.33, 0.10),
        };
        let stations = station_list(run.start_s_m, run.end_s_m, 3.0, length);
        for (index, pair) in stations.windows(2).enumerate() {
            let (sa, sb) = (pair[0], pair[1]);
            if sb <= sa {
                continue;
            }
            let (lwa, rwa) = edge_widths(track, sa);
            let (lwb, rwb) = edge_widths(track, sb);
            let edge_a = sign * if sign > 0.0 { lwa } else { rwa };
            let edge_b = sign * if sign > 0.0 { lwb } else { rwb };
            let outer_a = edge_a + sign * run.width_m;
            let outer_b = edge_b + sign * run.width_m;
            let shade = 0.94 + 0.10 * hash01(run_index as u32, index as u32);
            let shaded = rgb(colour[0] * shade, colour[1] * shade, colour[2] * shade);
            mesh.push_quad_facing(
                surface_point(track, sa, edge_a, 0.012),
                surface_point(track, sb, edge_b, 0.012),
                surface_point(track, sb, outer_b, 0.012),
                surface_point(track, sa, outer_a, 0.012),
                UP_ONLY,
                shaded,
                S,
            );
        }
    }
}

/// Chord-deviation target used when subdividing barrier spans, metres. The
/// sampling below keeps every drawn chord within 2 cm of the true offset
/// curve.
const BARRIER_CHORD_TOLERANCE_M: f64 = 0.012;
/// Coarsest station step along a barrier (straights), metres.
const BARRIER_MAX_STEP_M: f64 = 3.0;
/// Finest station step along a barrier (tighter corners), metres.
const BARRIER_MIN_STEP_M: f64 = 0.125;

/// Horizontal point on a barrier line at station `s_m`, metres.
fn barrier_plan_point(track: &TrackGeometry, s_m: f64, offset_m: f64) -> (f64, f64) {
    let frame = track.frame(s_m);
    (
        frame.x + frame.left_x * offset_m,
        frame.z + frame.left_z * offset_m,
    )
}

/// Largest distance between the true barrier offset curve and the straight
/// chord from `sa` to `sb`, sampled at eighth points between the ends, metres.
fn barrier_chord_deviation(track: &TrackGeometry, offset_m: f64, sa: f64, sb: f64) -> f64 {
    let (ax, az) = barrier_plan_point(track, sa, offset_m);
    let (bx, bz) = barrier_plan_point(track, sb, offset_m);
    let dx = bx - ax;
    let dz = bz - az;
    let len = dx.hypot(dz);
    let mut worst = 0.0_f64;
    for step in 1..8 {
        let t = step as f64 / 8.0;
        let (mx, mz) = barrier_plan_point(track, sa + (sb - sa) * t, offset_m);
        let deviation = if len > 1e-12 {
            ((mx - ax) * dz - (mz - az) * dx).abs() / len
        } else {
            (mx - ax).hypot(mz - az)
        };
        worst = worst.max(deviation);
    }
    worst
}

/// Appends the stations of one barrier span, splitting an interval whenever
/// its chord cuts further than `BARRIER_CHORD_TOLERANCE_M` inside the true
/// offset curve.
fn push_barrier_interval(
    out: &mut Vec<f64>,
    track: &TrackGeometry,
    offset_m: f64,
    sa: f64,
    sb: f64,
    depth: u32,
) {
    if depth < 16
        && sb - sa > BARRIER_MIN_STEP_M
        && barrier_chord_deviation(track, offset_m, sa, sb) > BARRIER_CHORD_TOLERANCE_M
    {
        let middle = 0.5 * (sa + sb);
        push_barrier_interval(out, track, offset_m, sa, middle, depth + 1);
        push_barrier_interval(out, track, offset_m, middle, sb, depth + 1);
    } else {
        out.push(sb);
    }
}

/// Adaptive station list for a barrier span at signed lateral offset
/// `offset_m` (positive left): 3 m steps stay on straights and tighten on
/// curves until the drawn chords follow the barrier curve within tolerance.
fn barrier_stations(
    track: &TrackGeometry,
    offset_m: f64,
    start: f64,
    end: f64,
    length: f64,
) -> Vec<f64> {
    let coarse = station_list(start, end, BARRIER_MAX_STEP_M, length);
    let mut out = Vec::with_capacity(coarse.len() * 2);
    let Some(&first) = coarse.first() else {
        return out;
    };
    out.push(first);
    for pair in coarse.windows(2) {
        push_barrier_interval(&mut out, track, offset_m, pair[0], pair[1], 0);
    }
    out
}

/// Removes the station interval `opening` from a list of barrier sub-spans.
fn subtract_span_openings(spans: &[(f64, f64)], opening: (f64, f64)) -> Vec<(f64, f64)> {
    let (open_start, open_end) = opening;
    let mut out = Vec::with_capacity(spans.len() + 1);
    for &(start, end) in spans {
        if open_end <= start || open_start >= end {
            out.push((start, end));
            continue;
        }
        if open_start > start {
            out.push((start, open_start.min(end)));
        }
        if open_end < end {
            out.push((open_end.max(start), end));
        }
    }
    out
}

fn push_barriers(mesh: &mut Mesh, track: &TrackGeometry, pack: &TrackPack, length: f64) {
    for (barrier_index, barrier) in pack.barriers.iter().enumerate() {
        let sign = side_sign(barrier.side);
        let (colour, height, thickness) = match barrier.kind {
            BarrierKind::PitWall => (rgb(0.88, 0.89, 0.91), 1.1, 0.22),
            BarrierKind::ConcreteWall => (rgb(0.70, 0.72, 0.76), 1.15, 0.30),
            BarrierKind::Guardrail => (rgb(0.58, 0.62, 0.68), 0.75, 0.10),
            BarrierKind::TyreBarrier => (rgb(0.72, 0.16, 0.12), 0.95, 0.75),
        };
        let d = sign * barrier.offset_m;
        // Pit walls are omitted across the openings where the pit lane path
        // crosses the wall line.
        let mut spans = vec![(barrier.start_s_m, barrier.end_s_m)];
        if barrier.kind == BarrierKind::PitWall {
            for &opening in track.pit_wall_openings() {
                spans = subtract_span_openings(&spans, opening);
            }
        }
        let mut index = 0usize;
        for (span_start, span_end) in spans {
            if span_end - span_start <= 1e-6 {
                continue;
            }
            let stations = barrier_stations(track, d, span_start, span_end, length);
            for pair in stations.windows(2) {
                let (sa, sb) = (pair[0], pair[1]);
                if sb <= sa {
                    continue;
                }
                let base_a = surface_point(track, sa, d, 0.0);
                let base_b = surface_point(track, sb, d, 0.0);
                let top_a = base_a + Vec3::new(0.0, height, 0.0);
                let top_b = base_b + Vec3::new(0.0, height, 0.0);
                let frame = track.frame(0.5 * (sa + sb));
                let left = Vec3::new(frame.left_x as f32, 0.0, frame.left_z as f32);
                let toward_track = left * (-sign as f32);
                let thickness_colour = match barrier.kind {
                    BarrierKind::TyreBarrier => {
                        if (index + barrier_index).is_multiple_of(2) {
                            colour
                        } else {
                            rgb(0.86, 0.85, 0.82)
                        }
                    }
                    BarrierKind::Guardrail => {
                        if index.is_multiple_of(2) {
                            colour
                        } else {
                            rgb(0.50, 0.54, 0.60)
                        }
                    }
                    _ => colour,
                };
                // Inner face (facing the track), outer face and top cap.
                mesh.push_quad_facing(
                    base_a,
                    base_b,
                    top_b,
                    top_a,
                    toward_track,
                    thickness_colour,
                    S,
                );
                mesh.push_quad_facing(base_a, base_b, top_b, top_a, toward_track * -1.0, colour, S);
                let half = toward_track * (thickness * 0.5);
                mesh.push_quad_facing(
                    base_a + half + Vec3::new(0.0, height, 0.0),
                    base_b + half + Vec3::new(0.0, height, 0.0),
                    base_b - half + Vec3::new(0.0, height, 0.0),
                    base_a - half + Vec3::new(0.0, height, 0.0),
                    UP_ONLY,
                    rgb(0.78, 0.80, 0.84),
                    S,
                );
                // A coloured sponsor band on every few pit-wall segments.
                if barrier.kind == BarrierKind::PitWall && index % 5 == 2 {
                    let band = match (index / 5) % 4 {
                        0 => rgb(0.85, 0.12, 0.10),
                        1 => rgb(0.08, 0.25, 0.62),
                        2 => rgb(0.95, 0.78, 0.10),
                        _ => rgb(0.08, 0.55, 0.30),
                    };
                    let lift = Vec3::new(0.0, 0.20, 0.0);
                    let inset = toward_track * 0.012;
                    mesh.push_quad_facing(
                        base_a + lift + inset,
                        base_b + lift + inset,
                        base_b + lift + inset + Vec3::new(0.0, 0.42, 0.0),
                        base_a + lift + inset + Vec3::new(0.0, 0.42, 0.0),
                        toward_track,
                        band,
                        S,
                    );
                }
                index += 1;
            }
        }
    }
}

fn push_pit_lane(mesh: &mut Mesh, track: &TrackGeometry, pack: &TrackPack) {
    let path = &pack.pit_lane.path;
    if path.len() < 2 {
        return;
    }
    let half_width = 5.6f32;
    let asphalt = rgb(0.135, 0.14, 0.152);
    let line = rgb(0.85, 0.85, 0.83);
    let mut centers: Vec<(Vec3, Vec3)> = Vec::with_capacity(path.len());
    for i in 0..path.len() {
        // The pit lane path runs from entry to exit and is open: never wrap
        // the last point back to the first, or a chord is drawn across the
        // infield (the pit lane spans most of the lap at Monaco).
        let prev = path[i.saturating_sub(1)];
        let next = path[(i + 1).min(path.len() - 1)];
        let dx = (next[0] - prev[0]) as f32;
        let dz = (next[1] - prev[1]) as f32;
        let len = (dx * dx + dz * dz).sqrt().max(1e-6);
        let tangent = Vec3::new(dx / len, 0.0, dz / len);
        let left = Vec3::new(-tangent.z, 0.0, tangent.x);
        let point = track.project(path[i][0], path[i][1]);
        let lift = if track.is_on_track(point.s, point.d) {
            0.03
        } else {
            0.025
        };
        centers.push((
            Vec3::new(
                path[i][0] as f32,
                elevation_at(track, point.s) + lift,
                path[i][1] as f32,
            ),
            left,
        ));
    }
    // The pit lane is an open path from entry to exit; never close it back to
    // the start or the ribbon would cut across the infield.
    for i in 0..centers.len().saturating_sub(1) {
        let (a, left_a) = centers[i];
        let (b, left_b) = centers[i + 1];
        mesh.push_quad_facing(
            a + left_a * half_width,
            b + left_b * half_width,
            b - left_b * half_width,
            a - left_a * half_width,
            UP_ONLY,
            asphalt,
            S,
        );
        for sign in [1.0f32, -1.0] {
            let edge = left_a * (sign * (half_width - 0.15));
            let edge_b = left_b * (sign * (half_width - 0.15));
            mesh.push_quad_facing(
                a + left_a * (sign * half_width),
                b + left_b * (sign * half_width),
                b + edge_b,
                a + edge,
                UP_ONLY,
                line,
                S,
            );
        }
    }
    // Painted pit boxes: pale rectangle with a bright front line.
    for (index, box_slot) in pack.pit_lane.boxes.iter().enumerate() {
        let frame = track.frame(box_slot.s_m);
        let forward = Vec3::new(frame.tangent_x as f32, 0.0, frame.tangent_z as f32);
        let left = Vec3::new(frame.left_x as f32, 0.0, frame.left_z as f32);
        let origin = Vec3::new(
            box_slot.x as f32,
            elevation_at(track, box_slot.s_m) + 0.036,
            box_slot.z as f32,
        );
        let right = forward * -1.0;
        let model = Mat4::from_basis(right, Vec3::UP, left, origin);
        let colour = if index % 2 == 0 {
            rgb(0.82, 0.82, 0.80)
        } else {
            rgb(0.95, 0.78, 0.12)
        };
        // Box outline style rectangle (flat) plus a bright bar at the front.
        mesh.push_box_transformed(
            &model.mul(&Mat4::scaling(Vec3::new(3.0, 0.012, 2.4))),
            rgb(0.24, 0.25, 0.27),
            S,
        );
        mesh.push_box_transformed(
            &model
                .mul(&Mat4::translation(Vec3::new(0.0, 0.01, 1.0)))
                .mul(&Mat4::scaling(Vec3::new(3.0, 0.012, 0.3))),
            colour,
            S,
        );
        mesh.push_box_transformed(
            &model
                .mul(&Mat4::translation(Vec3::new(-1.35, 0.01, 0.0)))
                .mul(&Mat4::scaling(Vec3::new(0.25, 0.012, 2.4))),
            colour,
            S,
        );
        mesh.push_box_transformed(
            &model
                .mul(&Mat4::translation(Vec3::new(1.35, 0.01, 0.0)))
                .mul(&Mat4::scaling(Vec3::new(0.25, 0.012, 2.4))),
            colour,
            S,
        );
    }
}

fn push_start_gantry(mesh: &mut Mesh, track: &TrackGeometry, pack: &TrackPack) {
    let s = pack.start_finish.s_m;
    let frame = track.frame(s);
    let (lw, rw) = edge_widths(track, s);
    let forward = Vec3::new(frame.tangent_x as f32, 0.0, frame.tangent_z as f32);
    let left = Vec3::new(frame.left_x as f32, 0.0, frame.left_z as f32);
    let base_y = elevation_at(track, s);
    let center = Vec3::new(frame.x as f32, base_y, frame.z as f32);
    let steel = rgb(0.32, 0.35, 0.40);
    let pillar_offset = (lw.max(rw) + 1.3) as f32;
    for sign in [-1.0f32, 1.0] {
        let p = center + left * (sign * pillar_offset);
        mesh.push_beam(p, p + Vec3::new(0.0, 6.6, 0.0), 0.22, steel, S);
        // Lattice brace.
        mesh.push_beam(
            p + Vec3::new(0.0, 1.2, 0.0),
            p + forward * 1.1 + Vec3::new(0.0, 2.6, 0.0),
            0.07,
            steel,
            S,
        );
    }
    // Top truss and banner panel.
    let top = center + Vec3::new(0.0, 6.5, 0.0);
    let span = pillar_offset + 0.5;
    let across = left * (span * 2.0);
    mesh.push_beam(top - across * 0.5, top + across * 0.5, 0.26, steel, S);
    mesh.push_beam(
        top + Vec3::new(0.0, 0.75, 0.0) - across * 0.5,
        top + Vec3::new(0.0, 0.75, 0.0) + across * 0.5,
        0.12,
        steel,
        S,
    );
    for i in 0..8 {
        let t = -0.5 + i as f32 / 7.0;
        let a = top + across * t;
        mesh.push_beam(a, a + Vec3::new(0.0, 0.75, 0.0), 0.06, steel, S);
    }
    let banner_center = top + Vec3::new(0.0, 0.38, 0.0);
    mesh.push_box_transformed(
        &Mat4::from_basis(
            left * -(span * 2.0 - 0.4),
            Vec3::new(0.0, 0.62, 0.0),
            forward * 0.12,
            banner_center,
        ),
        rgb(0.07, 0.11, 0.30),
        S,
    );
    // Five red start lamps hanging under the truss, evenly spaced across.
    // Each lamp's lenses use their own shader slot (11..=15) so the 3D view
    // lights them from the race phase; the housing stays static slot 0.
    let housing = rgb(0.16, 0.17, 0.19);
    for i in 0..START_LAMP_COUNT {
        let t = (f32::from(i) - 2.0) * 0.42;
        let lamp_center = center + left * t + Vec3::new(0.0, 5.65, 0.0) - forward * 0.12;
        mesh.push_box(lamp_center, Vec3::new(0.24, 0.34, 0.12), housing, S);
        // Two lens faces (toward approaching cars and behind) in bright red.
        let lens_slot = SLOT_START_LAMP_BASE + f32::from(i);
        for dir in [-1.0f32, 1.0] {
            let face = lamp_center + forward * (dir * 0.125);
            let n = forward * dir;
            let u = left * 0.16;
            let v = Vec3::new(0.0, 0.24, 0.0);
            let red = rgb(1.0, 0.07, 0.04);
            mesh.push_quad_facing(
                face - u - v,
                face + u - v,
                face + u + v,
                face - u + v,
                n,
                red,
                lens_slot,
            );
        }
    }
}

/// Local frame for a scenery anchor: origin at the anchor, +x along the track
/// (flipped on the right side so the frame stays right-handed), +z away from
/// the track, +y up.
fn anchor_frame(track: &TrackGeometry, s_m: f64, lateral_m: f64) -> Mat4 {
    let frame = track.frame(s_m);
    let tangent = Vec3::new(frame.tangent_x as f32, 0.0, frame.tangent_z as f32);
    let left = Vec3::new(frame.left_x as f32, 0.0, frame.left_z as f32);
    let sign = if lateral_m >= 0.0 { 1.0 } else { -1.0 };
    let along = tangent * sign;
    let away = left * sign;
    // Buildings sit on the unbanked ground, not on the raised road plane.
    let origin = Vec3::new(
        (frame.x + frame.left_x * lateral_m) as f32,
        elevation_at(track, s_m),
        (frame.z + frame.left_z * lateral_m) as f32,
    );
    Mat4::from_basis(along, Vec3::UP, away, origin)
}

fn push_anchors(mesh: &mut Mesh, track: &TrackGeometry, pack: &TrackPack) {
    for (index, anchor) in pack.scenery_anchors.iter().enumerate() {
        let frame = anchor_frame(track, anchor.s_m, anchor.lateral_m);
        match anchor.kind {
            SceneryKind::Grandstand => push_grandstand(mesh, &frame, index),
            SceneryKind::PitBuilding => push_pit_building(mesh, &frame, pack.pit_lane.boxes.len()),
            SceneryKind::StartGantry => {} // built separately across the track
            SceneryKind::TreeCluster => {} // built with the validated tree placements
            SceneryKind::MarshalPost => push_marshal_post(mesh, &frame, index),
            SceneryKind::BigScreen => push_big_screen(mesh, &frame),
            SceneryKind::Tower => push_tower(mesh, &frame),
            SceneryKind::Harbour => {} // built with the harbour basins
            SceneryKind::Landmark => push_landmark(mesh, &frame, index),
        }
    }
}

/// Landmark footprint dimensions in the anchor frame (local `+z` is away from
/// the track), shared by `push_landmark` and the track-clearance test.
const LANDMARK_WIDTH_M: f32 = 38.0;
const LANDMARK_DEPTH_M: f32 = 16.0;
const LANDMARK_HEIGHT_M: f32 = 15.0;
/// Local `z` of the facade front, where the main body starts.
const LANDMARK_FRONT_Z_M: f32 = 4.0;
const LANDMARK_Z_CENTRE_M: f32 = LANDMARK_FRONT_Z_M + 0.5 * LANDMARK_DEPTH_M;
const LANDMARK_PLAZA_Z_M: f32 = -3.0;
const LANDMARK_PLAZA_WIDTH_M: f32 = LANDMARK_WIDTH_M + 12.0;
const LANDMARK_PLAZA_DEPTH_M: f32 = 16.0;
const LANDMARK_PORTICO_Z_M: f32 = LANDMARK_FRONT_Z_M - 1.1;
const LANDMARK_PORTICO_DEPTH_M: f32 = 2.4;

/// Ornate low-poly landmark building (for example the Casino de Monte-Carlo
/// at Casino Square): a stone plaza, a cream facade with rows of windows,
/// columns, a cornice and a mansard roof.
fn push_landmark(mesh: &mut Mesh, frame: &Mat4, index: usize) {
    let cream = rgb(0.90, 0.84, 0.69);
    let trim = rgb(0.97, 0.95, 0.88);
    let stone = rgb(0.74, 0.71, 0.65);
    let window = rgb(0.15, 0.19, 0.25);
    let roof = if index.is_multiple_of(2) {
        rgb(0.15, 0.42, 0.36)
    } else {
        rgb(0.60, 0.27, 0.18)
    };
    let width = LANDMARK_WIDTH_M;
    let depth = LANDMARK_DEPTH_M;
    let height = LANDMARK_HEIGHT_M;
    let z_centre = LANDMARK_Z_CENTRE_M;
    let front_z = LANDMARK_FRONT_Z_M;
    let box_at = |mesh: &mut Mesh, x: f32, y: f32, z: f32, sx: f32, sy: f32, sz: f32, colour| {
        mesh.push_box_transformed(
            &frame
                .mul(&Mat4::translation(Vec3::new(x, y, z)))
                .mul(&Mat4::scaling(Vec3::new(sx, sy, sz))),
            colour,
            S,
        );
    };
    // Stone plaza in front of the building and the main body.
    box_at(
        mesh,
        0.0,
        0.05,
        LANDMARK_PLAZA_Z_M,
        LANDMARK_PLAZA_WIDTH_M,
        0.1,
        LANDMARK_PLAZA_DEPTH_M,
        stone,
    );
    box_at(
        mesh,
        0.0,
        height * 0.5,
        z_centre,
        width,
        height,
        depth,
        cream,
    );
    box_at(
        mesh,
        0.0,
        1.0,
        z_centre,
        width + 1.2,
        2.0,
        depth + 1.0,
        stone,
    );
    box_at(
        mesh,
        0.0,
        height + 0.35,
        z_centre,
        width + 1.6,
        0.7,
        depth + 1.2,
        trim,
    );
    // Mansard roof with a flat top storey.
    box_at(
        mesh,
        0.0,
        height + 1.35,
        z_centre,
        width - 1.2,
        1.9,
        depth - 1.2,
        roof,
    );
    box_at(
        mesh,
        0.0,
        height + 2.9,
        z_centre,
        width - 9.0,
        1.3,
        depth - 6.0,
        roof,
    );
    // Three floors of tall windows along the facade facing the track.
    for floor in 0..3 {
        let y = 4.1 + floor as f32 * 3.5;
        for bay in 0..9 {
            let x = -width * 0.42 + bay as f32 * (width * 0.84 / 8.0);
            box_at(mesh, x, y, front_z - 0.08, 1.5, 2.1, 0.18, window);
            box_at(mesh, x, y - 1.25, front_z - 0.14, 1.9, 0.22, 0.25, trim);
        }
    }
    // Matching windows on both side walls so the building reads from either
    // approach to a corner such as Casino Square.
    for floor in 0..3 {
        let y = 4.1 + floor as f32 * 3.5;
        for side in [-1.0f32, 1.0] {
            let x_face = side * (width * 0.5 + 0.08);
            for bay in 0..4 {
                let z = front_z + 2.6 + bay as f32 * 3.5;
                box_at(mesh, x_face, y, z, 0.18, 2.1, 1.5, window);
                box_at(
                    mesh,
                    x_face + side * 0.06,
                    y - 1.25,
                    z,
                    0.25,
                    0.22,
                    1.9,
                    trim,
                );
            }
        }
    }
    // Central portico: six columns, entablature and pediment.
    for column in 0..6 {
        let x = -6.5 + column as f32 * 2.6;
        box_at(mesh, x, 3.2, front_z - 1.2, 0.55, 6.4, 0.55, trim);
    }
    box_at(
        mesh,
        0.0,
        6.6,
        LANDMARK_PORTICO_Z_M,
        15.0,
        0.7,
        LANDMARK_PORTICO_DEPTH_M,
        trim,
    );
    box_at(mesh, 0.0, 7.5, LANDMARK_PORTICO_Z_M, 11.5, 1.1, 1.8, cream);
    // Dark entrance doors behind the columns.
    box_at(mesh, 0.0, 2.3, front_z - 0.08, 4.6, 4.6, 0.2, window);
    // Corner pavilions flanking the central roof.
    for x in [-width * 0.34, width * 0.34] {
        box_at(mesh, x, height + 2.0, z_centre, 6.0, 4.0, 6.0, cream);
        box_at(mesh, x, height + 4.4, z_centre, 6.8, 0.9, 6.8, roof);
    }
}

fn push_grandstand(mesh: &mut Mesh, frame: &Mat4, index: usize) {
    let width = GRANDSTAND_WIDTH_M as f32;
    let depth = GRANDSTAND_DEPTH_M as f32;
    let roof_half_width = GRANDSTAND_ROOF_HALF_WIDTH_M as f32;
    let roof_centre_z = GRANDSTAND_ROOF_CENTRE_Z_M as f32;
    let roof_depth = GRANDSTAND_ROOF_DEPTH_M as f32;
    let concrete = rgb(0.62, 0.63, 0.65);
    let crowd: [[f32; 3]; 8] = [
        rgb(0.86, 0.20, 0.18),
        rgb(0.95, 0.82, 0.20),
        rgb(0.20, 0.45, 0.82),
        rgb(0.92, 0.92, 0.90),
        rgb(0.15, 0.62, 0.34),
        rgb(0.90, 0.45, 0.15),
        rgb(0.55, 0.30, 0.72),
        rgb(0.12, 0.55, 0.65),
    ];
    let roof_colours = [
        rgb(0.88, 0.10, 0.09),
        rgb(0.10, 0.22, 0.55),
        rgb(0.93, 0.93, 0.92),
        rgb(0.08, 0.42, 0.24),
    ];
    let tiers = 6usize;
    // Back wall and stepped seating rows rising away from the track.
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 4.2, depth + 0.4)))
            .mul(&Mat4::scaling(Vec3::new(width + 1.0, 8.4, 0.8))),
        concrete,
        S,
    );
    for tier in 0..tiers {
        let z = 1.2 + tier as f32 * 2.0;
        let y = 0.9 + tier as f32 * 1.08;
        // Riser.
        mesh.push_box_transformed(
            &frame
                .mul(&Mat4::translation(Vec3::new(0.0, y - 0.6, z - 0.55)))
                .mul(&Mat4::scaling(Vec3::new(width, 1.3, 1.6))),
            concrete,
            S,
        );
        // Seat row and two bands of spectators in varied colours.
        mesh.push_box_transformed(
            &frame
                .mul(&Mat4::translation(Vec3::new(0.0, y + 0.08, z)))
                .mul(&Mat4::scaling(Vec3::new(width - 1.0, 0.14, 0.9))),
            rgb(0.30, 0.32, 0.36),
            S,
        );
        let blocks = 12usize;
        for block in 0..blocks {
            let x = -width * 0.46 + block as f32 * (width * 0.92 / blocks as f32) + 0.6;
            let shade = hash01(index as u32 * 31 + tier as u32, block as u32);
            let colour = crowd[((shade * 7.99) as usize) % crowd.len()];
            if hash01(index as u32 + 7, tier as u32 * 17 + block as u32) > 0.22 {
                mesh.push_box_transformed(
                    &frame
                        .mul(&Mat4::translation(Vec3::new(x, y + 0.28, z + 0.05)))
                        .mul(&Mat4::scaling(Vec3::new(1.55, 0.36, 0.55))),
                    colour,
                    S,
                );
            }
        }
    }
    // Front barrier wall and cantilever roof with pillars.
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 0.55, 0.2)))
            .mul(&Mat4::scaling(Vec3::new(width + 0.8, 1.1, 0.35))),
        rgb(0.80, 0.82, 0.86),
        S,
    );
    let roof = roof_colours[index % roof_colours.len()];
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 9.2, roof_centre_z)))
            .mul(&Mat4::scaling(Vec3::new(
                roof_half_width * 2.0,
                0.35,
                roof_depth,
            ))),
        roof,
        S,
    );
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 8.85, 0.9)))
            .mul(&Mat4::scaling(Vec3::new(roof_half_width * 2.0, 0.45, 0.3))),
        rgb(0.20, 0.22, 0.26),
        S,
    );
    for x in [-width * 0.5, -width * 0.17, width * 0.17, width * 0.5] {
        mesh.push_box_transformed(
            &frame
                .mul(&Mat4::translation(Vec3::new(x, 4.6, depth + 0.3)))
                .mul(&Mat4::scaling(Vec3::new(0.35, 9.2, 0.35))),
            rgb(0.34, 0.36, 0.40),
            S,
        );
    }
}

fn push_pit_building(mesh: &mut Mesh, frame: &Mat4, boxes: usize) {
    let length = 190.0f32;
    let depth = 14.0f32;
    let white = rgb(0.90, 0.91, 0.93);
    // Main body, set back from the pit lane.
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 4.0, depth * 0.5 + 1.0)))
            .mul(&Mat4::scaling(Vec3::new(length, 6.0, depth))),
        white,
        S,
    );
    // Roof slab and fascia band.
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 7.25, depth * 0.5 + 0.4)))
            .mul(&Mat4::scaling(Vec3::new(length + 4.0, 0.42, depth + 2.2))),
        rgb(0.76, 0.78, 0.82),
        S,
    );
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 6.1, 1.0)))
            .mul(&Mat4::scaling(Vec3::new(length + 0.5, 0.85, 0.35))),
        rgb(0.80, 0.10, 0.09),
        S,
    );
    // Lower floor above the pit lane.
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 0.45, depth * 0.5 + 1.0)))
            .mul(&Mat4::scaling(Vec3::new(length, 0.9, depth))),
        rgb(0.55, 0.57, 0.61),
        S,
    );
    // Garage doors, one per pit box, facing the track.
    let bays = boxes.max(1);
    let span = length - 10.0;
    for bay in 0..bays {
        let x = -span * 0.5 + span * (bay as f32 + 0.5) / bays as f32;
        let door = if bay % 2 == 0 {
            rgb(0.08, 0.10, 0.16)
        } else {
            rgb(0.12, 0.13, 0.18)
        };
        mesh.push_box_transformed(
            &frame
                .mul(&Mat4::translation(Vec3::new(x, 2.6, 0.92)))
                .mul(&Mat4::scaling(Vec3::new(
                    span / bays as f32 - 1.4,
                    3.4,
                    0.22,
                ))),
            door,
            S,
        );
        let team_band = match bay % 5 {
            0 => rgb(0.86, 0.10, 0.09),
            1 => rgb(0.08, 0.28, 0.66),
            2 => rgb(0.95, 0.72, 0.10),
            3 => rgb(0.10, 0.55, 0.32),
            _ => rgb(0.36, 0.20, 0.62),
        };
        mesh.push_box_transformed(
            &frame
                .mul(&Mat4::translation(Vec3::new(x, 4.75, 0.9)))
                .mul(&Mat4::scaling(Vec3::new(
                    span / bays as f32 - 1.6,
                    0.55,
                    0.28,
                ))),
            team_band,
            S,
        );
    }
}

fn push_conifer(mesh: &mut Mesh, base: Vec3, height: f32, radius: f32, shade: f32) {
    let trunk = rgb(0.30, 0.21, 0.13);
    let mut trunk_mesh = Mesh::new();
    trunk_mesh.push_box(
        Vec3::new(0.0, height * 0.12, 0.0),
        Vec3::new(0.22, height * 0.12, 0.22),
        trunk,
        S,
    );
    mesh.append_transformed(&trunk_mesh, &Mat4::translation(base));
    let leaf = rgb(
        0.07 + 0.05 * shade,
        0.26 + 0.08 * shade,
        0.09 + 0.03 * shade,
    );
    let rings = [
        LoftRing::new(0.0, 0.0, 0.0, radius, radius).chamfer(0.95),
        LoftRing::new(height * 0.32, 0.0, 0.0, radius * 0.85, radius * 0.85).chamfer(0.95),
        LoftRing::new(height * 0.60, 0.0, 0.0, radius * 0.52, radius * 0.52).chamfer(0.95),
        LoftRing::new(height * 0.92, 0.0, 0.0, 0.03, 0.03).chamfer(0.9),
    ];
    let mut foliage = Mesh::new();
    foliage.push_loft(&rings, leaf, S);
    // Loft runs along +z; rotate so the tip points up, then lift onto the trunk.
    let model = Mat4::translation(base + Vec3::new(0.0, height * 0.22, 0.0))
        .mul(&Mat4::rotation_x(-std::f32::consts::FRAC_PI_2));
    mesh.append_transformed(&foliage, &model);
}

/// One tree placed clear of the track, ready to be built into the scenery mesh.
#[derive(Debug, Clone, Copy, PartialEq)]
struct TreePlacement {
    base: Vec3,
    height: f32,
    radius: f32,
    shade: f32,
}

/// Sink tree trunks slightly into the terrain so no gap can show at the base.
const TREE_BASE_SINK_M: f32 = 0.15;

fn push_trees(mesh: &mut Mesh, track: &TrackGeometry) {
    for tree in tree_placements(track) {
        push_conifer(mesh, tree.base, tree.height, tree.radius, tree.shade);
    }
}

/// Deterministic tree placements from park clusters and the park/street
/// scatter. Every tree is kept clear of the track, run-off, barriers and
/// buildings on its projected side, and sits on the rendered terrain height.
fn tree_placements(track: &TrackGeometry) -> Vec<TreePlacement> {
    let pack = track.pack();
    let length = track.length_m();
    let harbours = harbour_frames(track);
    let terrain_clearance = terrain_clearance_m(track, &harbours);
    let mut trees = Vec::new();

    // Park clusters around tree_cluster anchors. Each local offset is
    // projected onto the whole circuit because folded layouts can bring
    // another section close to the anchor.
    for (index, anchor) in pack.scenery_anchors.iter().enumerate() {
        if anchor.kind != SceneryKind::TreeCluster {
            continue;
        }
        let frame = anchor_frame(track, anchor.s_m, anchor.lateral_m);
        for i in 0..9usize {
            let h1 = hash01(index as u32 * 13 + i as u32, 11);
            let h2 = hash01(index as u32 * 13 + i as u32, 29);
            let h3 = hash01(index as u32 * 13 + i as u32, 47);
            let local = Vec3::new((h1 - 0.5) * 34.0, 0.0, 4.0 + h2 * 24.0);
            let world = frame.transform_point(local);
            let x = world.x as f64;
            let z = world.z as f64;
            let projected = track.project(x, z);
            let side = if projected.d >= 0.0 {
                Side::Left
            } else {
                Side::Right
            };
            if projected.d.abs() < tree_clearance_m(track, projected.s, side) {
                continue;
            }
            if harbours
                .iter()
                .any(|harbour| inside_harbour(harbour, world.x, world.z, 2.0))
            {
                continue;
            }
            let base_y = terrain_height(
                track,
                x,
                z,
                projected.s,
                projected.d,
                terrain_clearance,
                &harbours,
            ) - TREE_BASE_SINK_M;
            trees.push(TreePlacement {
                base: Vec3::new(world.x, base_y, world.z),
                height: 7.0 + h3 * 6.0,
                radius: 1.9 + h1 * 0.9,
                shade: h2,
            });
        }
    }

    // Parkland circuits get a dense tree scatter; packs with a harbour anchor
    // are treated as urban street circuits with fewer, lower-density trees.
    let urban = !harbours.is_empty();
    let candidates = if urban { 70u32 } else { 420u32 };
    let lateral_min = if urban { 18.0f32 } else { 26.0 };
    let lateral_span = if urban { 26.0f32 } else { 62.0 };
    let mut planted = 0usize;
    for i in 0..candidates {
        let s = hash01(i, 101) * length as f32;
        let side = if hash01(i, 202) > 0.5 { 1.0f32 } else { -1.0 };
        let lateral = lateral_min + hash01(i, 303) * lateral_span;
        let frame = track.frame(s as f64);
        let x = frame.x + frame.left_x * (side * lateral) as f64;
        let z = frame.z + frame.left_z * (side * lateral) as f64;
        let projected = track.project(x, z);
        let tree_side = if projected.d >= 0.0 {
            Side::Left
        } else {
            Side::Right
        };
        if projected.d.abs() < tree_clearance_m(track, projected.s, tree_side) {
            continue;
        }
        if harbours
            .iter()
            .any(|harbour| inside_harbour(harbour, x as f32, z as f32, 2.0))
        {
            continue;
        }
        let near_landmark = pack.scenery_anchors.iter().any(|anchor| {
            matches!(
                anchor.kind,
                SceneryKind::Landmark
                    | SceneryKind::Grandstand
                    | SceneryKind::PitBuilding
                    | SceneryKind::Harbour
            ) && (anchor.x - x).hypot(anchor.z - z) < 16.0
        });
        if near_landmark {
            continue;
        }
        let base_y = terrain_height(
            track,
            x,
            z,
            projected.s,
            projected.d,
            terrain_clearance,
            &harbours,
        ) - TREE_BASE_SINK_M;
        let height = 6.5 + hash01(i, 404) * 6.5;
        let radius = 1.7 + hash01(i, 505) * 1.0;
        trees.push(TreePlacement {
            base: Vec3::new(x as f32, base_y, z as f32),
            height,
            radius,
            shade: hash01(i, 606),
        });
        planted += 1;
    }
    if urban {
        debug_assert!(planted > 15, "expected street trees, planted {planted}");
    } else {
        debug_assert!(planted > 150, "expected a park of trees, planted {planted}");
    }
    trees
}

fn tree_clearance_m(track: &TrackGeometry, s_m: f64, side: Side) -> f64 {
    let length = track.length_m();
    let s = s_m.rem_euclid(length);
    let pack = track.pack();
    let (left, right) = track.width_at(s);
    let edge = if side == Side::Left { left } else { right };
    let mut clearance = 24.0f64.max(edge + 2.0);
    for barrier in pack.barriers.iter().filter(|barrier| {
        barrier.side == side && span_contains(barrier.start_s_m, barrier.end_s_m, s, length)
    }) {
        clearance = clearance.max(barrier.offset_m + 2.0);
    }
    for run_off in pack.run_off.iter().filter(|run_off| {
        run_off.side == side && span_contains(run_off.start_s_m, run_off.end_s_m, s, length)
    }) {
        clearance = clearance.max(edge + run_off.width_m + 2.0);
    }
    clearance
}

/// True when `s_m` lies in the station interval `start_s_m..=end_s_m`,
/// wrapping across the start/finish line when `end_s_m < start_s_m`.
fn span_contains(start_s_m: f64, end_s_m: f64, s_m: f64, length_m: f64) -> bool {
    if length_m <= 0.0 {
        return false;
    }
    if start_s_m <= end_s_m {
        s_m >= start_s_m && s_m <= end_s_m
    } else {
        s_m >= start_s_m || s_m <= end_s_m
    }
}

fn push_marshal_post(mesh: &mut Mesh, frame: &Mat4, index: usize) {
    let orange = rgb(0.96, 0.48, 0.08);
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 1.1, 0.0)))
            .mul(&Mat4::scaling(Vec3::new(2.4, 2.2, 2.0))),
        rgb(0.90, 0.90, 0.86),
        S,
    );
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 2.45, 0.0)))
            .mul(&Mat4::scaling(Vec3::new(3.0, 0.22, 2.6))),
        orange,
        S,
    );
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 1.6, -1.02)))
            .mul(&Mat4::scaling(Vec3::new(0.6, 0.9, 0.12))),
        orange,
        S,
    );
    // Flag pole with a yellow flag.
    let pole_colour = rgb(0.85, 0.86, 0.88);
    let pole = frame.transform_point(Vec3::new(1.7, 0.0, 0.6));
    mesh.push_beam(pole, pole + Vec3::new(0.0, 5.0, 0.0), 0.05, pole_colour, S);
    let flag = frame.transform_point(Vec3::new(1.85, 4.3, 0.6));
    mesh.push_box(flag, Vec3::new(0.5, 0.32, 0.03), rgb(0.98, 0.85, 0.10), S);
    let _ = index;
}

fn push_big_screen(mesh: &mut Mesh, frame: &Mat4) {
    let dark = rgb(0.10, 0.11, 0.13);
    for x in [-2.6f32, 2.6] {
        mesh.push_box_transformed(
            &frame
                .mul(&Mat4::translation(Vec3::new(x, 2.4, 0.0)))
                .mul(&Mat4::scaling(Vec3::new(0.32, 4.8, 0.32))),
            dark,
            S,
        );
    }
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 6.0, 0.0)))
            .mul(&Mat4::scaling(Vec3::new(8.4, 4.8, 0.45))),
        dark,
        S,
    );
    // Abstract race graphic on both faces: bright bands on a dark screen.
    for dir in [-1.0f32, 1.0] {
        let z = dir * 0.24;
        let outward = frame.transform_vector(Vec3::new(0.0, 0.0, dir));
        let panel = |x0: f32, x1: f32, y0: f32, y1: f32, colour: [f32; 3]| {
            (
                frame.transform_point(Vec3::new(x0, y0, z)),
                frame.transform_point(Vec3::new(x1, y0, z)),
                frame.transform_point(Vec3::new(x1, y1, z)),
                frame.transform_point(Vec3::new(x0, y1, z)),
                outward,
                colour,
            )
        };
        let bands = [
            panel(-3.7, 3.7, 4.0, 8.0, rgb(0.06, 0.16, 0.42)),
            panel(-3.5, 1.0, 5.6, 6.6, rgb(0.95, 0.22, 0.18)),
            panel(-3.5, 2.2, 6.9, 7.4, rgb(0.95, 0.85, 0.25)),
            panel(1.6, 3.5, 4.5, 5.3, rgb(0.25, 0.78, 0.92)),
            panel(-3.5, 3.4, 4.15, 4.45, rgb(0.85, 0.87, 0.90)),
        ];
        for (a, b, c, d, normal, colour) in bands {
            mesh.push_quad_facing(a, b, c, d, normal, colour, S);
        }
    }
}

fn push_tower(mesh: &mut Mesh, frame: &Mat4) {
    let concrete = rgb(0.82, 0.83, 0.85);
    let steel = rgb(0.90, 0.33, 0.10);
    let glass = rgb(0.10, 0.18, 0.30);
    let white = rgb(0.94, 0.94, 0.92);
    // The tower stands just behind the anchor point, away from the track.
    let base_z = 9.0f32;
    // Podium pavilion at ground level.
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 1.6, base_z)))
            .mul(&Mat4::scaling(Vec3::new(14.0, 3.2, 10.0))),
        concrete,
        S,
    );
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 3.4, base_z)))
            .mul(&Mat4::scaling(Vec3::new(15.0, 0.45, 11.0))),
        white,
        S,
    );
    // Tapered octagonal shaft, built along +z then rotated upright.
    let shaft_rings = [
        LoftRing::new(0.0, 0.0, 0.0, 3.6, 3.6).chamfer(0.92),
        LoftRing::new(18.0, 0.0, 0.0, 2.7, 2.7).chamfer(0.92),
        LoftRing::new(31.0, 0.0, 0.0, 2.1, 2.1).chamfer(0.92),
    ];
    let mut shaft = Mesh::new();
    shaft.push_loft(&shaft_rings, steel, S);
    let upright = frame
        .mul(&Mat4::translation(Vec3::new(0.0, 3.6, base_z)))
        .mul(&Mat4::rotation_x(-std::f32::consts::FRAC_PI_2));
    mesh.append_transformed(&shaft, &upright);
    // Glass observation deck with a wide white roof ring.
    let deck_rings = [
        LoftRing::new(0.0, 0.0, 0.0, 6.4, 6.4).chamfer(0.92),
        LoftRing::new(2.2, 0.0, 0.0, 9.2, 9.2).chamfer(0.92),
        LoftRing::new(4.4, 0.0, 0.0, 8.4, 8.4).chamfer(0.92),
    ];
    let mut deck = Mesh::new();
    deck.push_loft(&deck_rings, glass, S);
    let deck_model = frame
        .mul(&Mat4::translation(Vec3::new(0.0, 34.0, base_z)))
        .mul(&Mat4::rotation_x(-std::f32::consts::FRAC_PI_2));
    mesh.append_transformed(&deck, &deck_model);
    let roof_rings = [
        LoftRing::new(0.0, 0.0, 0.0, 9.6, 9.6).chamfer(0.92),
        LoftRing::new(0.7, 0.0, 0.0, 9.8, 9.8).chamfer(0.92),
    ];
    let mut roof = Mesh::new();
    roof.push_loft(&roof_rings, white, S);
    let roof_model = frame
        .mul(&Mat4::translation(Vec3::new(0.0, 38.4, base_z)))
        .mul(&Mat4::rotation_x(-std::f32::consts::FRAC_PI_2));
    mesh.append_transformed(&roof, &roof_model);
    // Spire with a red beacon at the top.
    let spire_base = frame.transform_point(Vec3::new(0.0, 39.1, base_z));
    let spire_top = frame.transform_point(Vec3::new(0.0, 52.0, base_z));
    mesh.push_beam(spire_base, spire_top, 0.30, steel, S);
    let beacon = frame.transform_point(Vec3::new(0.0, 52.4, base_z));
    mesh.push_box(beacon, Vec3::new(0.55, 0.55, 0.55), rgb(1.0, 0.10, 0.06), S);
}

fn push_boards(mesh: &mut Mesh, track: &TrackGeometry, pack: &TrackPack, length: f64) {
    let colours = [
        rgb(0.88, 0.12, 0.10),
        rgb(0.95, 0.78, 0.10),
        rgb(0.10, 0.30, 0.68),
        rgb(0.10, 0.58, 0.32),
        rgb(0.92, 0.92, 0.90),
        rgb(0.90, 0.45, 0.10),
    ];
    for (i, barrier) in pack.barriers.iter().enumerate() {
        let sign = side_sign(barrier.side);
        let span = if barrier.end_s_m >= barrier.start_s_m {
            barrier.end_s_m - barrier.start_s_m
        } else {
            barrier.end_s_m + length - barrier.start_s_m
        };
        let count = (span / 34.0).floor() as usize;
        for k in 0..count {
            let s = (barrier.start_s_m + 9.0 + k as f64 * 34.0).rem_euclid(length);
            // Keep the harbour side open so the basin, quay and yachts stay
            // visible over the barrier from the track.
            let blocks_harbour = pack.scenery_anchors.iter().any(|anchor| {
                anchor.kind == SceneryKind::Harbour && sign * anchor.lateral_m > 0.0 && {
                    let raw = (s - anchor.s_m).rem_euclid(length);
                    raw.min(length - raw) < 75.0
                }
            });
            if blocks_harbour {
                continue;
            }
            let frame = track.frame(s);
            let d = sign * (barrier.offset_m + 0.9);
            let forward = Vec3::new(frame.tangent_x as f32, 0.0, frame.tangent_z as f32);
            let left = Vec3::new(frame.left_x as f32, 0.0, frame.left_z as f32);
            let origin = surface_point(track, s, d, 1.15);
            // Board face toward the track, long side along the track.
            let model =
                Mat4::from_basis(forward * 3.4, Vec3::new(0.0, 1.0, 0.0), left * 0.16, origin);
            let colour = colours[(i * 3 + k) % colours.len()];
            mesh.push_box_transformed(&model, colour, S);
            // White stripe on the board, slightly toward the track.
            let stripe_origin = origin + left * (-sign as f32 * 0.10) + Vec3::new(0.0, 0.05, 0.0);
            let stripe = Mat4::from_basis(
                forward * 2.2,
                Vec3::new(0.0, 0.26, 0.0),
                left * 0.02,
                stripe_origin,
            );
            mesh.push_box_transformed(&stripe, rgb(0.96, 0.96, 0.94), S);
            let _ = hash01(i as u32, k as u32);
        }
    }
}

/// Station of the midpoint of a bridge span and the elevation of the road
/// that passes under it at the crossing, if the span crosses another part of
/// the circuit.
fn bridge_lower_crossing(track: &TrackGeometry, span: &FeatureSpan) -> Option<(f64, f64)> {
    let mid_s = 0.5 * (span.start_s_m + span.end_s_m);
    let mid = track.frame(mid_s);
    let mut best: Option<(f64, f64)> = None;
    for frame in track.samples().frames() {
        if frame.s_m >= span.start_s_m - 25.0 && frame.s_m <= span.end_s_m + 25.0 {
            continue;
        }
        let dist = (frame.x - mid.x).hypot(frame.z - mid.z);
        if best.is_none_or(|(best_dist, _)| dist < best_dist) {
            best = Some((dist, frame.s_m));
        }
    }
    best.filter(|(dist, _)| *dist < 15.0)
        .map(|(_, s_m)| (mid_s, elevation_at(track, s_m) as f64))
}

/// Stations along the upper road before the ground beside the bridge approach
/// starts blending back to the normal terrain, in metres from the crossing.
const BRIDGE_EMBANKMENT_START_M: f64 = 60.0;
/// Stations where the embankment blend reaches the normal terrain, in metres.
const BRIDGE_EMBANKMENT_END_M: f64 = 180.0;
/// Lateral distances from the upper road over which the embankment shoulder
/// drops from road level to the ground below, in metres.
const BRIDGE_SHOULDER_INNER_M: f64 = 6.0;
const BRIDGE_SHOULDER_OUTER_M: f64 = 16.0;

fn terrain_height(
    track: &TrackGeometry,
    x: f64,
    z: f64,
    s: f64,
    d: f64,
    clearance: f64,
    harbours: &[Mat4],
) -> f32 {
    for frame in harbours {
        if inside_harbour(frame, x as f32, z as f32, 1.5) {
            return HARBOUR_BED_Y;
        }
    }
    // Compact street circuits (packs with a harbour) get only gentle ground
    // undulation so no green hill rises where city blocks and quays sit.
    let urban = !harbours.is_empty();
    let rolling_scale = if urban { 0.4 } else { 1.0 };
    let hill_scale = if urban { 0.25 } else { 1.0 };
    let mut base = elevation_at(track, s) as f64;
    // Around a bridge: the ground under the span belongs to the road passing
    // below it, and beside the approach the embankment drops to that level so
    // the lower road stays clear.
    let length = track.length_m();
    for span in &track.pack().features.bridges {
        let Some((mid_s, lower_y)) = bridge_lower_crossing(track, span) else {
            continue;
        };
        if s >= span.start_s_m && s <= span.end_s_m {
            base = base.min(lower_y);
            continue;
        }
        let mut along = (s - mid_s).abs();
        if length > 0.0 {
            along = along.min(length - along);
        }
        let reach = 1.0 - smoothstep(BRIDGE_EMBANKMENT_START_M, BRIDGE_EMBANKMENT_END_M, along);
        if reach > 0.0 {
            let shoulder =
                1.0 - smoothstep(BRIDGE_SHOULDER_INNER_M, BRIDGE_SHOULDER_OUTER_M, d.abs());
            let embankment = lower_y + (base - lower_y).max(0.0) * shoulder;
            base += (embankment - base) * reach;
        }
    }
    let dist = d.abs();
    if dist < clearance {
        // Drop the skirt to the lowest road within one grid cell so a coarse
        // terrain cell never rises over a nearby hairpin or steep hill section.
        let radius2 = clearance * clearance;
        for frame in track.samples().frames() {
            let dx = x - frame.x;
            let dz = z - frame.z;
            if dx * dx + dz * dz <= radius2 {
                base = base.min(elevation_at(track, frame.s_m) as f64);
            }
        }
    }
    let rolling = ((x * 0.0041).sin() * 0.6
        + (z * 0.0037).cos() * 0.5
        + (x * 0.011 + z * 0.007).sin() * 0.25)
        * 3.2
        * rolling_scale
        * smoothstep(clearance, 150.0, dist);
    let hills = smoothstep(180.0, 1300.0, dist)
        * hill_scale
        * (14.0 + 10.0 * (x * 0.0019 + z * 0.0023).sin() + 6.0 * (x * 0.0041 - z * 0.0033).cos());
    let offset = -0.45 - 0.25 * smoothstep(0.0, 30.0, dist);
    (base + offset + rolling + hills) as f32
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn push_terrain(mesh: &mut Mesh, track: &TrackGeometry) {
    let harbours = harbour_frames(track);
    let frames = track.samples().frames();
    let (mut min_x, mut max_x) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut min_z, mut max_z) = (f64::INFINITY, f64::NEG_INFINITY);
    for frame in frames {
        min_x = min_x.min(frame.x);
        max_x = max_x.max(frame.x);
        min_z = min_z.min(frame.z);
        max_z = max_z.max(frame.z);
    }
    // Parkland circuits keep the rolling horizon; compact street circuits
    // (packs with a harbour) use a tighter, finer skirt so quays and
    // landmarks sit cleanly.
    let (margin, cells) = if harbours.is_empty() {
        (1400.0, 96usize)
    } else {
        (480.0, 192usize)
    };
    min_x -= margin;
    max_x += margin;
    min_z -= margin;
    max_z += margin;
    let step_x = (max_x - min_x) / cells as f64;
    let step_z = (max_z - min_z) / cells as f64;
    let clearance = terrain_clearance_m(track, &harbours);
    let side = cells + 1;
    let mut heights = vec![0.0f32; side * side];
    for iz in 0..side {
        for ix in 0..side {
            let x = min_x + ix as f64 * step_x;
            let z = min_z + iz as f64 * step_z;
            let point = track.project(x, z);
            heights[iz * side + ix] =
                terrain_height(track, x, z, point.s, point.d, clearance, &harbours);
        }
    }
    for iz in 0..cells {
        for ix in 0..cells {
            let x0 = (min_x + ix as f64 * step_x) as f32;
            let x1 = (min_x + (ix + 1) as f64 * step_x) as f32;
            let z0 = (min_z + iz as f64 * step_z) as f32;
            let z1 = (min_z + (iz + 1) as f64 * step_z) as f32;
            let h00 = heights[iz * side + ix];
            let h10 = heights[iz * side + ix + 1];
            let h11 = heights[(iz + 1) * side + ix + 1];
            let h01 = heights[(iz + 1) * side + ix];
            let shade = 0.86 + 0.28 * hash01(ix as u32 * 7 + 3, iz as u32 * 13 + 5);
            let colour = if harbours.is_empty() {
                rgb(0.115 * shade, 0.30 * shade, 0.085 * shade)
            } else {
                // Muted stone-and-garden ground for compact urban circuits.
                rgb(0.30 * shade, 0.33 * shade, 0.26 * shade)
            };
            mesh.push_quad_facing(
                Vec3::new(x0, h00, z0),
                Vec3::new(x0, h01, z1),
                Vec3::new(x1, h11, z1),
                Vec3::new(x1, h10, z0),
                UP_ONLY,
                colour,
                S,
            );
        }
    }
}

/// Clearance outside the centreline needed for terrain and trees at `s_m` on
/// `side`: past the local barrier and run-off, and never closer than 24 m so
/// the pit lane and run-off stay clear.
fn terrain_clearance_m(track: &TrackGeometry, harbours: &[Mat4]) -> f64 {
    let frames = track.samples().frames();
    let (mut min_x, mut max_x) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut min_z, mut max_z) = (f64::INFINITY, f64::NEG_INFINITY);
    for frame in frames {
        min_x = min_x.min(frame.x);
        max_x = max_x.max(frame.x);
        min_z = min_z.min(frame.z);
        max_z = max_z.max(frame.z);
    }
    let (margin, cells) = if harbours.is_empty() {
        (1400.0, 96usize)
    } else {
        (480.0, 192usize)
    };
    let step_x = (max_x - min_x + 2.0 * margin) / cells as f64;
    let step_z = (max_z - min_z + 2.0 * margin) / cells as f64;
    step_x.hypot(step_z) + 3.0
}

#[cfg(test)]
mod tests {
    use super::{
        BARRIER_MAX_STEP_M, HARBOUR_CAP_OVERHANG_M, HARBOUR_FAR_Z_M, HARBOUR_HALF_LENGTH_M,
        HARBOUR_NEAR_Z_M, HARBOUR_WALL_THICKNESS_M, HARBOUR_WATER_Y, LANDMARK_DEPTH_M,
        LANDMARK_PLAZA_DEPTH_M, LANDMARK_PLAZA_WIDTH_M, LANDMARK_PLAZA_Z_M,
        LANDMARK_PORTICO_DEPTH_M, LANDMARK_PORTICO_Z_M, LANDMARK_WIDTH_M, LANDMARK_Z_CENTRE_M,
        ROAD_SURFACE_LIFT_M, TREE_BASE_SINK_M, anchor_frame, bank_rise, barrier_plan_point,
        barrier_stations, build_scenery, car_ground_pose, elevation_at, harbour_frames, hash01,
        inside_harbour, station_list, subtract_span_openings, terrain_clearance_m, terrain_height,
        tree_clearance_m, tree_placements,
    };
    use crate::render::car::{CarVisual, WHEEL_POSITIONS, team_palette};
    use crate::render::math::Vec3;
    use engine::track::{
        BarrierKind, GRANDSTAND_ROOF_BACK_Z_M, GRANDSTAND_ROOF_FRONT_Z_M,
        GRANDSTAND_ROOF_HALF_WIDTH_M, GRANDSTAND_TRACK_CLEARANCE_M, SceneryKind, Side,
        TrackGeometry, TrackPack, grandstand_footprint,
    };

    fn shipped(circuit: &str) -> TrackGeometry {
        let path = format!(
            "{}/../../data/tracks/{circuit}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let pack = TrackPack::load(std::path::Path::new(&path)).expect("shipped pack loads");
        TrackGeometry::new(pack)
    }

    fn monza() -> TrackGeometry {
        shipped("monza")
    }

    fn monaco() -> TrackGeometry {
        shipped("monaco")
    }

    fn assert_scene_builds_within_budget(track: &TrackGeometry) {
        let mesh = build_scenery(track);
        let triangles = mesh.triangle_count();
        assert!(
            triangles > 20_000 && triangles < 140_000,
            "unexpected scenery triangle count {triangles} for {}",
            track.pack().circuit
        );
        assert!(
            mesh.vertices
                .iter()
                .all(|v| v.pos.iter().all(|c| c.is_finite()))
        );
        assert!(
            mesh.vertices
                .iter()
                .all(|v| v.normal.iter().all(|c| c.is_finite()))
        );
    }

    #[test]
    fn monza_scenery_builds_within_the_triangle_budget() {
        assert_scene_builds_within_budget(&monza());
    }

    #[test]
    fn start_gantry_lamps_use_their_own_slots_and_keep_the_housing_static() {
        use crate::render::mesh::{SLOT_START_LAMP_BASE, SLOT_STATIC, START_LAMP_COUNT};
        const LAMPS: usize = START_LAMP_COUNT as usize;
        assert_eq!((SLOT_START_LAMP_BASE, START_LAMP_COUNT), (11.0, 5));
        let first = SLOT_START_LAMP_BASE;
        let last = first + (START_LAMP_COUNT - 1) as f32;
        for circuit in ["monza", "suzuka", "buddh", "cota", "monaco"] {
            let mesh = build_scenery(&shipped(circuit));
            let mut lens_vertices = [0usize; LAMPS];
            let mut static_vertices = 0usize;
            for vertex in &mesh.vertices {
                if vertex.slot == SLOT_STATIC {
                    static_vertices += 1;
                    continue;
                }
                assert!(
                    (first..=last).contains(&vertex.slot),
                    "{circuit}: only start lamp lenses may leave the static slot, got {}",
                    vertex.slot
                );
                let index = (vertex.slot - first).round() as usize;
                lens_vertices[index] += 1;
                assert_eq!(
                    vertex.colour,
                    [1.0, 0.07, 0.04],
                    "{circuit}: lamp lenses keep their bright red vertex colour"
                );
            }
            assert!(static_vertices > 0, "{circuit}: static scenery missing");
            assert_eq!(
                lens_vertices, [8; LAMPS],
                "{circuit}: each lamp should have two quad lens faces in its own slot"
            );
        }
    }

    #[test]
    fn suzuka_scenery_with_the_overpass_builds_within_the_triangle_budget() {
        let track = shipped("suzuka");
        assert_scene_builds_within_budget(&track);
        // The bridge adds geometry compared with the same track without it.
        let mut without_bridge = track.clone();
        let mut pack = without_bridge.pack().clone();
        pack.features.bridges.clear();
        without_bridge = TrackGeometry::new(pack);
        let with = build_scenery(&track).triangle_count();
        let without = build_scenery(&without_bridge).triangle_count();
        assert!(
            with > without + 100,
            "the overpass bridge should add geometry (with {with}, without {without})"
        );
    }

    #[test]
    fn suzuka_scenery_follows_the_pack_elevation() {
        let track = shipped("suzuka");
        let low = elevation_at(&track, 780.0);
        let high = elevation_at(&track, 4190.0);
        assert!((low - 18.0).abs() < 0.05, "low point {low}");
        assert!((high - 58.4).abs() < 0.05, "high point {high}");
        let upper = elevation_at(&track, 4994.5);
        let lower = elevation_at(&track, 2614.5);
        assert!(
            upper - lower > 5.0,
            "overpass deck {upper:.2} m should clear the lower road {lower:.2} m"
        );
    }

    #[test]
    fn buddh_scenery_builds_generically_and_banks_turns_10_to_12() {
        let track = shipped("buddh");
        let mesh = build_scenery(&track);
        let triangles = mesh.triangle_count();
        assert!(
            triangles > 20_000 && triangles < 160_000,
            "unexpected Buddh scenery triangle count {triangles}"
        );
        assert!(
            mesh.vertices
                .iter()
                .all(|v| v.pos.iter().all(|c| c.is_finite()))
        );
        assert!(
            mesh.vertices
                .iter()
                .all(|v| v.normal.iter().all(|c| c.is_finite()))
        );
        // Flat on the main straight, banked through the Turn 10-12 complex.
        assert!(bank_rise(&track, 100.0, 7.0).abs() < 1e-6);
        let outside = bank_rise(&track, 3400.0, 8.0);
        let inside = bank_rise(&track, 3400.0, -8.0);
        assert!(outside > 0.7, "outside edge rise {outside}");
        assert!(inside < -0.7, "inside edge drop {inside}");
    }

    #[test]
    fn trees_stay_clear_of_every_track_and_sit_on_the_terrain() {
        for circuit in ["monza", "suzuka", "buddh", "cota", "monaco"] {
            let track = shipped(circuit);
            let trees = tree_placements(&track);
            assert!(!trees.is_empty(), "{circuit}: expected trees");
            let harbours = harbour_frames(&track);
            let clearance = terrain_clearance_m(&track, &harbours);
            for tree in &trees {
                let x = tree.base.x as f64;
                let z = tree.base.z as f64;
                let projected = track.project(x, z);
                let side = if projected.d >= 0.0 {
                    Side::Left
                } else {
                    Side::Right
                };
                let (left, right) = track.width_at(projected.s);
                let edge = if side == Side::Left { left } else { right };
                assert!(
                    projected.d.abs() >= edge + 2.0,
                    "{circuit}: tree at s={:.1}, d={:.2} is on the track or shoulder (edge {edge:.2})",
                    projected.s,
                    projected.d
                );
                assert!(
                    projected.d.abs() >= tree_clearance_m(&track, projected.s, side),
                    "{circuit}: tree at s={:.1}, d={:.2} violates clearance {:.2}",
                    projected.s,
                    projected.d,
                    tree_clearance_m(&track, projected.s, side)
                );
                let ground =
                    terrain_height(&track, x, z, projected.s, projected.d, clearance, &harbours);
                assert!(
                    (tree.base.y - (ground - TREE_BASE_SINK_M)).abs() < 1e-4,
                    "{circuit}: tree at s={:.1}, d={:.2} base {:.2} does not match terrain {ground:.2}",
                    projected.s,
                    projected.d,
                    tree.base.y
                );
            }
        }
    }

    #[test]
    fn cota_scenery_builds_generically_with_elevation_trees_and_a_tower() {
        let track = shipped("cota");
        let mesh = build_scenery(&track);
        let triangles = mesh.triangle_count();
        assert!(
            triangles > 20_000 && triangles < 140_000,
            "unexpected COTA scenery triangle count {triangles}"
        );
        assert!(
            mesh.vertices
                .iter()
                .all(|v| v.pos.iter().all(|c| c.is_finite()))
        );
        assert!(
            mesh.vertices
                .iter()
                .all(|v| v.normal.iter().all(|c| c.is_finite()))
        );
        // The observation tower is the tallest mesh feature on the circuit.
        let highest = mesh
            .vertices
            .iter()
            .map(|v| v.pos[1])
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            highest > 45.0 && highest < 80.0,
            "tower height should stand above the 40 m hill: {highest:.1}"
        );
        // Turn 1 is the highest point of the COTA elevation profile used by
        // the road ribbon, well above the Turn 12 low point.
        let crest = elevation_at(&track, 390.0);
        let low = elevation_at(&track, 3484.0);
        let start = elevation_at(&track, 0.0);
        assert!(crest > 39.5 && low < 0.5, "crest {crest}, low {low}");
        assert!(crest - start > 15.0, "Turn 1 climb from the start line");
    }

    #[test]
    fn monaco_scenery_includes_tunnel_harbour_and_landmarks_within_budget() {
        let track = monaco();
        let mesh = build_scenery(&track);
        let triangles = mesh.triangle_count();
        assert!(
            triangles > 20_000 && triangles < 300_000,
            "unexpected Monaco scenery triangle count {triangles}"
        );
        assert!(
            mesh.vertices
                .iter()
                .all(|v| v.pos.iter().all(|c| c.is_finite()))
        );
        assert!(
            mesh.vertices
                .iter()
                .all(|v| v.normal.iter().all(|c| c.is_finite()))
        );
        // Harbour water sits at the basin level below the road, and yacht
        // masts rise above it inside the basin.
        assert!(mesh.vertices.iter().any(|v| {
            (v.pos[1] - HARBOUR_WATER_Y).abs() < 0.01 && v.pos[0] > 0.0 && v.pos[2] > 20.0
        }));
        assert!(
            mesh.vertices.iter().any(|v| {
                v.pos[1] > 8.0
                    && v.pos[0] > 10.0
                    && v.pos[0] < 45.0
                    && v.pos[2] > 30.0
                    && v.pos[2] < 170.0
            }),
            "expected yacht masts in the harbour basin"
        );
        // Tunnel geometry rises above the car clearance height (roof and portal).
        let tunnel = &track.pack().features.tunnels[1];
        let roof = tunnel.clearance_m as f32 + 1.0;
        assert!(mesh.vertices.iter().any(|v| {
            let frame = track.frame(0.5 * (tunnel.start_s_m + tunnel.end_s_m));
            let dx = v.pos[0] - frame.x as f32;
            let dz = v.pos[2] - frame.z as f32;
            dx.hypot(dz) < 60.0
                && (v.pos[1]
                    - (elevation_at(&track, 0.5 * (tunnel.start_s_m + tunnel.end_s_m)) + roof))
                    .abs()
                    < 3.0
        }));
        // The harbour anchor really sits in water and off the track surface.
        let frames = harbour_frames(&track);
        assert_eq!(frames.len(), 1);
        let anchor = track
            .pack()
            .scenery_anchors
            .iter()
            .find(|anchor| anchor.kind == engine::track::SceneryKind::Harbour)
            .expect("harbour anchor");
        assert!(inside_harbour(
            &frames[0],
            anchor.x as f32,
            anchor.z as f32,
            0.0
        ));
    }

    #[test]
    fn elevation_follows_the_track_pack_profile_and_wraps() {
        let track = monza();
        let start = elevation_at(&track, 0.0);
        let top = elevation_at(&track, 1475.0);
        let low = elevation_at(&track, 4200.0);
        assert!((start - 4.0).abs() < 0.05, "start elevation {start}");
        assert!((top - 12.8).abs() < 0.1, "hilltop elevation {top}");
        assert!((low - 0.0).abs() < 0.1, "low point elevation {low}");
        let wrapped = elevation_at(&track, track.length_m() + 1475.0);
        assert!((wrapped - top).abs() < 0.05);
    }

    #[test]
    fn station_lists_cover_wrapping_intervals() {
        let list = station_list(5700.0, 100.0, 3.0, 5796.94);
        assert_eq!(list.first().copied(), Some(5700.0));
        assert_eq!(list.last().copied(), Some(100.0));
        assert!(list.contains(&0.0));
        assert!(list.iter().all(|&s| (0.0..=5796.94).contains(&s)));
        // Strictly increasing except for the single wrap back to 0.
        let wraps = list.windows(2).filter(|w| w[1] < w[0]).count();
        assert_eq!(wraps, 1);
        let ordinary = station_list(100.0, 250.0, 3.0, 5796.94);
        assert!(ordinary.windows(2).all(|w| w[1] > w[0]));
        assert_eq!(ordinary.last().copied(), Some(250.0));
    }

    #[test]
    fn deterministic_hash_stays_in_the_unit_interval() {
        for i in 0..100u32 {
            let h = hash01(i, i * 7 + 1);
            assert!((0.0..=1.0).contains(&h));
        }
    }

    #[test]
    fn adaptive_barrier_stations_keep_chords_within_tolerance_and_stay_coarse_on_straights() {
        for circuit in ["monza", "suzuka", "buddh", "cota", "monaco"] {
            let track = shipped(circuit);
            let length = track.length_m();
            for barrier in &track.pack().barriers {
                let offset = super::side_sign(barrier.side) * barrier.offset_m;
                let mut spans = vec![(barrier.start_s_m, barrier.end_s_m)];
                if barrier.kind == BarrierKind::PitWall {
                    for &opening in track.pit_wall_openings() {
                        spans = subtract_span_openings(&spans, opening);
                    }
                }
                for (start, end) in spans {
                    if end - start <= 1e-6 {
                        continue;
                    }
                    let stations = barrier_stations(&track, offset, start, end, length);
                    assert!(
                        stations.windows(2).all(|pair| pair[1] > pair[0]),
                        "{circuit} barrier `{}` stations are not increasing",
                        barrier.name
                    );
                    for pair in stations.windows(2) {
                        let (sa, sb) = (pair[0], pair[1]);
                        let (ax, az) = barrier_plan_point(&track, sa, offset);
                        let (bx, bz) = barrier_plan_point(&track, sb, offset);
                        let (dx, dz) = (bx - ax, bz - az);
                        let len = dx.hypot(dz);
                        for step in 1..12 {
                            let s = sa + (sb - sa) * step as f64 / 12.0;
                            let (mx, mz) = barrier_plan_point(&track, s, offset);
                            let deviation = if len > 1e-12 {
                                ((mx - ax) * dz - (mz - az) * dx).abs() / len
                            } else {
                                (mx - ax).hypot(mz - az)
                            };
                            assert!(
                                deviation <= 0.02,
                                "{circuit} barrier `{}` chord {sa:.2}–{sb:.2} m cuts {deviation:.4} m inside the true curve",
                                barrier.name
                            );
                        }
                    }
                }
            }
        }
        // Straights keep the coarse 3 m base step.
        let monza = monza();
        let straight = monza
            .pack()
            .barriers
            .iter()
            .find(|barrier| barrier.name == "main_straight_right")
            .expect("Monza main straight right barrier");
        let stations = barrier_stations(&monza, -straight.offset_m, 150.0, 550.0, monza.length_m());
        let gaps: Vec<f64> = stations.windows(2).map(|pair| pair[1] - pair[0]).collect();
        let widest = gaps.iter().copied().fold(0.0_f64, f64::max);
        assert!(
            widest > 2.9 && widest <= BARRIER_MAX_STEP_M + 1e-9,
            "straight barrier stations should stay coarse (3 m base): widest gap {widest:.3} m"
        );
        assert!(
            gaps.windows(2).all(|pair| (pair[0] - pair[1]).abs() < 1e-6),
            "straight barrier should not be subdivided: gaps {gaps:?}"
        );
    }

    fn wheel_contact_error(track: &TrackGeometry, visual: &CarVisual, near_s: f64) -> f32 {
        let model = visual.model();
        WHEEL_POSITIONS
            .iter()
            .map(|wheel| {
                let world = model.transform_point(Vec3::new(wheel.x, 0.0, wheel.z));
                let point = track.project_local_near(world.x as f64, world.z as f64, near_s);
                let road = elevation_at(track, point.s)
                    + bank_rise(track, point.s, point.d)
                    + ROAD_SURFACE_LIFT_M;
                (world.y - road).abs()
            })
            .fold(0.0_f32, f32::max)
    }

    fn visual_at(track: &TrackGeometry, s_m: f64, lateral_m: f64) -> (CarVisual, f32) {
        let frame = track.frame(s_m);
        let x = frame.x + frame.left_x * lateral_m;
        let z = frame.z + frame.left_z * lateral_m;
        let yaw = frame.tangent_z.atan2(frame.tangent_x);
        let (y, pitch_rad, roll_rad) = car_ground_pose(track, x, z, yaw, s_m);
        let visual = CarVisual {
            x: x as f32,
            y,
            z: z as f32,
            yaw: yaw as f32,
            steer_rad: 0.0,
            wheel_spin_rad: 0.0,
            front_flap_rad: 0.0,
            rear_flap_rad: 0.0,
            pitch_rad,
            roll_rad,
            palette: team_palette(0, true),
        };
        let error = wheel_contact_error(track, &visual, s_m);
        (visual, error)
    }

    #[test]
    fn flat_road_grounds_tyres_on_the_lifted_road_mesh() {
        let monza = monza();
        let mut pack = monza.pack().clone();
        for anchor in &mut pack.elevation_profile.anchors {
            anchor.y_m = 0.0;
        }
        for corner in &mut pack.corners {
            corner.bank_deg = None;
        }
        let flat = TrackGeometry::new(pack);
        let frame = flat.frame(300.0);
        let yaw = frame.tangent_z.atan2(frame.tangent_x);
        let (y, pitch, roll) = car_ground_pose(&flat, frame.x, frame.z, yaw, 300.0);
        assert!(
            (y - ROAD_SURFACE_LIFT_M).abs() < 1e-4,
            "flat car height should equal the road mesh lift {ROAD_SURFACE_LIFT_M}, got {y}"
        );
        assert!(pitch.abs() < 1e-4 && roll.abs() < 1e-4);
    }

    #[test]
    fn car_ground_pose_reports_uphill_pitch_and_banked_roll_signs() {
        let cota = shipped("cota");
        let length = cota.length_m();
        let slope_at = |s: f64| (elevation_at(&cota, s + 2.5) - elevation_at(&cota, s - 2.5)) / 5.0;
        let uphill = (0..(length as usize))
            .map(|i| i as f64)
            .max_by(|&a, &b| slope_at(a).total_cmp(&slope_at(b)))
            .expect("COTA has a station");
        let (climb, _) = visual_at(&cota, uphill, 0.0);
        assert!(
            climb.pitch_rad > 0.04,
            "uphill slope {:.3} should give a positive nose-up pitch, got {:.4} rad",
            slope_at(uphill),
            climb.pitch_rad
        );
        let downhill = (0..(length as usize))
            .map(|i| i as f64)
            .min_by(|&a, &b| slope_at(a).total_cmp(&slope_at(b)))
            .expect("COTA has a station");
        let (descent, _) = visual_at(&cota, downhill, 0.0);
        assert!(
            descent.pitch_rad < -0.04,
            "downhill slope {:.3} should give a negative nose-down pitch, got {:.4} rad",
            slope_at(downhill),
            descent.pitch_rad
        );

        let buddh = shipped("buddh");
        assert!(
            buddh.bank_deg_at(3400.0) > 5.0,
            "Buddh Turn 10-12 should be banked"
        );
        let (banked, _) = visual_at(&buddh, 3400.0, 0.0);
        assert!(
            banked.roll_rad > 0.08,
            "positive bank raises the left edge and gives positive roll, got {:.4} rad",
            banked.roll_rad
        );
        let model = banked.model();
        let left = model.transform_point(Vec3::new(-1.0, 0.0, 0.0));
        let right = model.transform_point(Vec3::new(1.0, 0.0, 0.0));
        assert!(
            left.y > right.y,
            "banked car should sit higher on the left than the right"
        );
    }

    #[test]
    fn four_wheel_plane_fit_keeps_tyres_on_the_road_at_steep_sections_and_crests() {
        for circuit in ["monza", "suzuka", "buddh", "cota", "monaco"] {
            let track = shipped(circuit);
            let length = track.length_m();
            let slope_at =
                |s: f64| (elevation_at(&track, s + 2.5) - elevation_at(&track, s - 2.5)) / 5.0;
            let mut steepest = (0.0_f32, 0.0_f64);
            let mut crest = (0.0_f32, 0.0_f64);
            let mut valley = (0.0_f32, 0.0_f64);
            for index in 0..(length as usize) {
                let s = index as f64;
                let here = slope_at(s).abs();
                if here > steepest.0 {
                    steepest = (here, s);
                }
                let before = slope_at(s - 1.0);
                let after = slope_at(s + 1.0);
                if before > 0.01 && after < -0.01 && before - after > crest.0 {
                    crest = (before - after, s);
                }
                if before < -0.01 && after > 0.01 && after - before > valley.0 {
                    valley = (after - before, s);
                }
            }
            let mut stations = vec![steepest.1];
            if circuit == "buddh" {
                stations.push(3400.0);
            }
            if crest.0 > 0.0 {
                stations.push(crest.1);
            }
            if valley.0 > 0.0 {
                stations.push(valley.1);
            }
            for s in stations {
                for lateral in [-1.2, 0.0, 1.2] {
                    let (_, error) = visual_at(&track, s, lateral);
                    assert!(
                        error <= 0.012,
                        "{circuit} s={s:.1} lateral {lateral}: wheel bottom off the road by {error:.4} m"
                    );
                }
            }
        }
    }

    #[test]
    fn drawn_pit_wall_stations_leave_openings_for_the_pit_lane_crossings() {
        for circuit in ["monza", "suzuka", "buddh", "cota", "monaco"] {
            let track = shipped(circuit);
            let length = track.length_m();
            let openings = track.pit_wall_openings();
            assert_eq!(openings.len(), 2, "{circuit}: two pit lane crossings");
            for barrier in &track.pack().barriers {
                if barrier.kind != BarrierKind::PitWall {
                    continue;
                }
                let offset = super::side_sign(barrier.side) * barrier.offset_m;
                let mut spans = vec![(barrier.start_s_m, barrier.end_s_m)];
                for &opening in openings {
                    spans = subtract_span_openings(&spans, opening);
                }
                let mut stations = Vec::new();
                for (start, end) in &spans {
                    stations.extend(barrier_stations(&track, offset, *start, *end, length));
                }
                for &(open_start, open_end) in openings {
                    if open_start < barrier.start_s_m || open_end > barrier.end_s_m {
                        continue;
                    }
                    assert!(
                        stations
                            .iter()
                            .all(|&s| s <= open_start + 1e-6 || s >= open_end - 1e-6),
                        "{circuit} barrier `{}`: drawn station inside opening {open_start:.2}–{open_end:.2} m",
                        barrier.name
                    );
                    assert!(
                        stations.iter().any(|&s| (s - open_start).abs() < 1e-6)
                            && stations.iter().any(|&s| (s - open_end).abs() < 1e-6),
                        "{circuit} barrier `{}`: wall edges should meet the opening {open_start:.2}–{open_end:.2} m",
                        barrier.name
                    );
                }
            }
        }
    }

    fn point_segment_distance(point: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
        let dx = b[0] - a[0];
        let dz = b[1] - a[1];
        let length_squared = dx * dx + dz * dz;
        let t = if length_squared > 0.0 {
            (((point[0] - a[0]) * dx + (point[1] - a[1]) * dz) / length_squared).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (point[0] - (a[0] + dx * t)).hypot(point[1] - (a[1] + dz * t))
    }

    /// Plan-view gap between a stand footprint boundary and the tarmac edges,
    /// valid for stands that clear the road without crossing or overlap.
    fn tarmac_clearance_m(track: &TrackGeometry, footprint: &[[f64; 2]; 4]) -> f64 {
        let frames = track.samples().frames();
        let count = frames.len();
        let length = track.length_m();
        let mut best = f64::INFINITY;
        for index in 0..count {
            let a = frames[index];
            let b = frames[(index + 1) % count];
            let (left_a, right_a) = track.width_at(a.s_m);
            let next_s = if index + 1 == count { length } else { b.s_m };
            let (left_b, right_b) = track.width_at(next_s);
            for (d_a, d_b) in [(left_a, left_b), (-right_a, -right_b)] {
                let p0 = [a.x + a.left_x * d_a, a.z + a.left_z * d_a];
                let p1 = [b.x + b.left_x * d_b, b.z + b.left_z * d_b];
                for corner in 0..4 {
                    let e0 = footprint[corner];
                    let e1 = footprint[(corner + 1) % 4];
                    best = best
                        .min(point_segment_distance(p0, e0, e1))
                        .min(point_segment_distance(p1, e0, e1))
                        .min(point_segment_distance(e0, p0, p1))
                        .min(point_segment_distance(e1, p0, p1));
                }
            }
        }
        best
    }

    #[test]
    fn grandstand_anchor_frames_match_the_footprint_and_clear_the_tarmac() {
        for circuit in ["monza", "suzuka", "buddh", "cota", "monaco"] {
            let track = shipped(circuit);
            let mut grandstands = 0usize;
            for anchor in &track.pack().scenery_anchors {
                if anchor.kind != SceneryKind::Grandstand {
                    continue;
                }
                grandstands += 1;
                let frame = anchor_frame(&track, anchor.s_m, anchor.lateral_m);
                let corners = grandstand_footprint(track.samples(), anchor.s_m, anchor.lateral_m);
                let local = [
                    (-GRANDSTAND_ROOF_HALF_WIDTH_M, GRANDSTAND_ROOF_FRONT_Z_M),
                    (GRANDSTAND_ROOF_HALF_WIDTH_M, GRANDSTAND_ROOF_FRONT_Z_M),
                    (GRANDSTAND_ROOF_HALF_WIDTH_M, GRANDSTAND_ROOF_BACK_Z_M),
                    (-GRANDSTAND_ROOF_HALF_WIDTH_M, GRANDSTAND_ROOF_BACK_Z_M),
                ];
                for (index, (x, z)) in local.into_iter().enumerate() {
                    let world = frame.transform_point(Vec3::new(x as f32, 0.0, z as f32));
                    let dx = f64::from(world.x) - corners[index][0];
                    let dz = f64::from(world.z) - corners[index][1];
                    assert!(
                        dx.hypot(dz) < 0.01,
                        "{circuit} `{}` corner {index} drifts between anchor_frame and the engine footprint by {dx:.4}, {dz:.4} m",
                        anchor.label
                    );
                }
                let clearance = tarmac_clearance_m(&track, &corners);
                assert!(
                    clearance >= GRANDSTAND_TRACK_CLEARANCE_M,
                    "{circuit} grandstand `{}` clears the tarmac by only {clearance:.2} m",
                    anchor.label
                );
            }
            assert!(grandstands > 0, "{circuit} has no grandstands");
        }
    }

    #[test]
    fn grandstand_fronts_face_their_own_track_section() {
        for circuit in ["monza", "suzuka", "buddh", "cota", "monaco"] {
            let track = shipped(circuit);
            let length = track.length_m();
            for anchor in &track.pack().scenery_anchors {
                if anchor.kind != SceneryKind::Grandstand {
                    continue;
                }
                let frame = anchor_frame(&track, anchor.s_m, anchor.lateral_m);
                let front =
                    frame.transform_point(Vec3::new(0.0, 0.0, GRANDSTAND_ROOF_FRONT_Z_M as f32));
                let back =
                    frame.transform_point(Vec3::new(0.0, 0.0, GRANDSTAND_ROOF_BACK_Z_M as f32));
                let arc_distance = |s: f64| {
                    let d = (s - anchor.s_m).abs().rem_euclid(length);
                    d.min(length - d)
                };
                let front_proj = track.project(front.x as f64, front.z as f64);
                assert!(
                    arc_distance(front_proj.s) <= 100.0,
                    "{circuit} grandstand `{}` front faces s={:.1}, not its own section s={:.1}",
                    anchor.label,
                    front_proj.s,
                    anchor.s_m
                );
                let own = track.frame(anchor.s_m);
                let to_track = Vec3::new(
                    (own.x - f64::from(front.x)) as f32,
                    0.0,
                    (own.z - f64::from(front.z)) as f32,
                )
                .normalized();
                let front_normal = Vec3::new(-frame.m[2][0], 0.0, -frame.m[2][2]).normalized();
                assert!(
                    front_normal.dot(to_track) > 0.9,
                    "{circuit} grandstand `{}` front normal does not point at its own track",
                    anchor.label
                );
                let back_proj = track.project(back.x as f64, back.z as f64);
                if arc_distance(back_proj.s) > 100.0 {
                    assert!(
                        back_proj.d.abs() >= front_proj.d.abs(),
                        "{circuit} grandstand `{}` back faces another track section s={:.1} at {:.1} m, closer than its own front at {:.1} m",
                        anchor.label,
                        back_proj.s,
                        back_proj.d.abs(),
                        front_proj.d.abs()
                    );
                }
            }
        }
    }

    #[test]
    fn landmark_footprints_stay_clear_of_the_track() {
        let plaza_near = LANDMARK_PLAZA_Z_M - 0.5 * LANDMARK_PLAZA_DEPTH_M;
        let plaza_far = LANDMARK_PLAZA_Z_M + 0.5 * LANDMARK_PLAZA_DEPTH_M;
        let plaza_half_width = 0.5 * LANDMARK_PLAZA_WIDTH_M;
        let building_half_width = 0.5 * (LANDMARK_WIDTH_M + 1.6);
        let building_near = LANDMARK_PORTICO_Z_M - 0.5 * LANDMARK_PORTICO_DEPTH_M;
        let building_far = LANDMARK_Z_CENTRE_M + 0.5 * (LANDMARK_DEPTH_M + 1.2);
        let local_footprints = [
            (
                "plaza",
                [
                    (-plaza_half_width, plaza_near),
                    (plaza_half_width, plaza_near),
                    (plaza_half_width, plaza_far),
                    (-plaza_half_width, plaza_far),
                ],
            ),
            (
                "building",
                [
                    (-building_half_width, building_near),
                    (building_half_width, building_near),
                    (building_half_width, building_far),
                    (-building_half_width, building_far),
                ],
            ),
        ];
        let mut landmarks = 0usize;
        for circuit in ["monza", "suzuka", "buddh", "cota", "monaco"] {
            let track = shipped(circuit);
            for anchor in &track.pack().scenery_anchors {
                if anchor.kind != SceneryKind::Landmark {
                    continue;
                }
                landmarks += 1;
                let frame = anchor_frame(&track, anchor.s_m, anchor.lateral_m);
                for (part, local) in local_footprints {
                    let mut corners = [[0.0_f64; 2]; 4];
                    for (corner, (x, z)) in corners.iter_mut().zip(local) {
                        let world = frame.transform_point(Vec3::new(x, 0.0, z));
                        corner[0] = f64::from(world.x);
                        corner[1] = f64::from(world.z);
                    }
                    let clearance = tarmac_clearance_m(&track, &corners);
                    assert!(
                        clearance >= 2.0,
                        "{circuit} landmark `{}` {part} clears the tarmac by only {clearance:.2} m",
                        anchor.label
                    );
                }
            }
        }
        assert_eq!(landmarks, 1, "expected the Monaco Casino Square landmark");
    }

    #[test]
    fn harbour_quay_walls_stay_clear_of_the_track() {
        let thickness = HARBOUR_WALL_THICKNESS_M;
        let overhang = HARBOUR_CAP_OVERHANG_M;
        let wall_length = HARBOUR_HALF_LENGTH_M * 2.0 + thickness;
        let cap_half_x = 0.5 * (wall_length + overhang);
        let cap_half_z = 0.5 * (thickness + overhang);
        let depth = HARBOUR_FAR_Z_M - HARBOUR_NEAR_Z_M;
        let mid_z = 0.5 * (HARBOUR_NEAR_Z_M + HARBOUR_FAR_Z_M);
        let side_half_z = 0.5 * (depth + thickness);
        let side_half_x = 0.5 * thickness;
        let footprints: [(&str, [f32; 4]); 4] = [
            (
                "near quay",
                [
                    -cap_half_x,
                    cap_half_x,
                    HARBOUR_NEAR_Z_M - cap_half_z,
                    HARBOUR_NEAR_Z_M + cap_half_z,
                ],
            ),
            (
                "far quay",
                [
                    -cap_half_x,
                    cap_half_x,
                    HARBOUR_FAR_Z_M - cap_half_z,
                    HARBOUR_FAR_Z_M + cap_half_z,
                ],
            ),
            (
                "west end wall",
                [
                    -HARBOUR_HALF_LENGTH_M - side_half_x,
                    -HARBOUR_HALF_LENGTH_M + side_half_x,
                    mid_z - side_half_z,
                    mid_z + side_half_z,
                ],
            ),
            (
                "east end wall",
                [
                    HARBOUR_HALF_LENGTH_M - side_half_x,
                    HARBOUR_HALF_LENGTH_M + side_half_x,
                    mid_z - side_half_z,
                    mid_z + side_half_z,
                ],
            ),
        ];
        let mut harbours = 0usize;
        for circuit in ["monza", "suzuka", "buddh", "cota", "monaco"] {
            let track = shipped(circuit);
            for anchor in &track.pack().scenery_anchors {
                if anchor.kind != SceneryKind::Harbour {
                    continue;
                }
                harbours += 1;
                let frame = anchor_frame(&track, anchor.s_m, anchor.lateral_m);
                for (part, [x0, x1, z0, z1]) in footprints {
                    let local = [(x0, z0), (x1, z0), (x1, z1), (x0, z1)];
                    let mut corners = [[0.0_f64; 2]; 4];
                    for (corner, (x, z)) in corners.iter_mut().zip(local) {
                        let world = frame.transform_point(Vec3::new(x, 0.0, z));
                        corner[0] = f64::from(world.x);
                        corner[1] = f64::from(world.z);
                    }
                    let clearance = tarmac_clearance_m(&track, &corners);
                    assert!(
                        clearance >= 2.0,
                        "{circuit} harbour `{}` {part} clears the tarmac by only {clearance:.2} m",
                        anchor.label
                    );
                }
            }
        }
        assert_eq!(harbours, 1, "expected the Monaco harbour basin");
    }
}
