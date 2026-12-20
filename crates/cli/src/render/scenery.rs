//! Procedural circuit scenery generated from any track pack.
//!
//! Everything here is static geometry built once per session from the track
//! pack data: road ribbon with elevation, edge lines, kerbs, run-off, barriers,
//! pit lane and boxes, start gantry with five lamps, tunnels, harbour basins,
//! landmarks, grandstands, pit building, trees, marshal posts, big screens,
//! trackside boards and the terrain skirt.

use engine::track::{BarrierKind, RunOffSurface, SceneryKind, Side, TrackGeometry, TrackPack};

use super::math::{Mat4, Vec3};
use super::mesh::{LoftRing, Mesh, SLOT_STATIC};

/// Static scenery vertices use slot 0 (vertex colour).
const S: f32 = SLOT_STATIC;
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

/// World point at station `s`, signed lateral offset `d` (positive left) and
/// height `lift` above the track surface.
pub fn surface_point(track: &TrackGeometry, s_m: f64, d_m: f64, lift: f32) -> Vec3 {
    let frame = track.frame(s_m);
    Vec3::new(
        (frame.x + frame.left_x * d_m) as f32,
        elevation_at(track, s_m) + lift,
        (frame.z + frame.left_z * d_m) as f32,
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

/// Builds the complete static scenery mesh for any track pack.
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
    push_tunnels(&mut mesh, track, pack, length);
    push_harbours(&mut mesh, track, pack);
    push_anchors(&mut mesh, track, pack);
    push_trees(&mut mesh, track, pack);
    push_boards(&mut mesh, track, pack, length);
    push_terrain(&mut mesh, track);
    mesh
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

/// Basin half length along the quay, in metres.
const HARBOUR_HALF_LENGTH_M: f32 = 60.0;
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
        let thickness = 1.2f32;
        let length = HARBOUR_HALF_LENGTH_M * 2.0 + thickness;
        for z in [HARBOUR_NEAR_Z_M, HARBOUR_FAR_Z_M] {
            let model = basis
                .mul(&Mat4::translation(Vec3::new(0.0, wall_centre_y, z)))
                .mul(&Mat4::scaling(Vec3::new(length, wall_height, thickness)));
            mesh.push_box_transformed(&model, stone, S);
            let cap = basis
                .mul(&Mat4::translation(Vec3::new(0.0, wall_top + 0.06, z)))
                .mul(&Mat4::scaling(Vec3::new(
                    length + 0.3,
                    0.12,
                    thickness + 0.3,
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
            (-46.0f32, -4.5f32, 20.0f32, 14.0f32, 0.72f32),
            (-22.0f32, 3.0f32, 16.0f32, 12.0f32, 0.16f32),
            (2.0f32, -6.0f32, 22.0f32, 16.0f32, 0.10f32),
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
        let point = |frame: &engine::track::Frame, s: f64, d: f64, lift: f32| -> Vec3 {
            Vec3::new(
                (frame.x + frame.left_x * d) as f32,
                elevation_at(track, s) + lift,
                (frame.z + frame.left_z * d) as f32,
            )
        };
        let colour = if (i / 6) % 2 == 0 { road_a } else { road_b };
        let lift = 0.02;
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

fn push_barriers(mesh: &mut Mesh, track: &TrackGeometry, pack: &TrackPack, length: f64) {
    for (barrier_index, barrier) in pack.barriers.iter().enumerate() {
        let sign = side_sign(barrier.side);
        let (colour, height, thickness) = match barrier.kind {
            BarrierKind::PitWall => (rgb(0.88, 0.89, 0.91), 1.1, 0.22),
            BarrierKind::ConcreteWall => (rgb(0.70, 0.72, 0.76), 1.15, 0.30),
            BarrierKind::Guardrail => (rgb(0.58, 0.62, 0.68), 0.75, 0.10),
            BarrierKind::TyreBarrier => (rgb(0.72, 0.16, 0.12), 0.95, 0.75),
        };
        let stations = station_list(barrier.start_s_m, barrier.end_s_m, 3.0, length);
        for (index, pair) in stations.windows(2).enumerate() {
            let (sa, sb) = (pair[0], pair[1]);
            if sb <= sa {
                continue;
            }
            let d = sign * barrier.offset_m;
            let base_a = surface_point(track, sa, d, 0.0);
            let base_b = surface_point(track, sb, d, 0.0);
            let top_a = base_a + Vec3::new(0.0, height, 0.0);
            let top_b = base_b + Vec3::new(0.0, height, 0.0);
            let frame = track.frame(0.5 * (sa + sb));
            let left = Vec3::new(frame.left_x as f32, 0.0, frame.left_z as f32);
            let toward_track = left * (-sign as f32);
            let thickness_colour = match barrier.kind {
                BarrierKind::TyreBarrier => {
                    if (index + barrier_index) % 2 == 0 {
                        colour
                    } else {
                        rgb(0.86, 0.85, 0.82)
                    }
                }
                BarrierKind::Guardrail => {
                    if index % 2 == 0 {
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
    let housing = rgb(0.16, 0.17, 0.19);
    for i in 0..5 {
        let t = (i as f32 - 2.0) * 0.42;
        let lamp_center = center + left * t + Vec3::new(0.0, 5.65, 0.0) - forward * 0.12;
        mesh.push_box(lamp_center, Vec3::new(0.24, 0.34, 0.12), housing, S);
        // Two lens faces (toward approaching cars and behind) in bright red.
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
                S,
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
    let origin = surface_point(track, s_m, lateral_m, 0.0);
    Mat4::from_basis(along, Vec3::UP, away, origin)
}

fn push_anchors(mesh: &mut Mesh, track: &TrackGeometry, pack: &TrackPack) {
    for (index, anchor) in pack.scenery_anchors.iter().enumerate() {
        let frame = anchor_frame(track, anchor.s_m, anchor.lateral_m);
        match anchor.kind {
            SceneryKind::Grandstand => push_grandstand(mesh, &frame, index),
            SceneryKind::PitBuilding => push_pit_building(mesh, &frame, pack.pit_lane.boxes.len()),
            SceneryKind::StartGantry => {} // built separately across the track
            SceneryKind::TreeCluster => push_tree_cluster(mesh, &frame, index),
            SceneryKind::MarshalPost => push_marshal_post(mesh, &frame, index),
            SceneryKind::BigScreen => push_big_screen(mesh, &frame),
            SceneryKind::Harbour => {} // built with the harbour basins
            SceneryKind::Landmark => push_landmark(mesh, &frame, index),
        }
    }
}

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
    let width = 38.0f32;
    let depth = 16.0f32;
    let height = 15.0f32;
    let z_centre = 4.0 + depth * 0.5;
    let front_z = z_centre - depth * 0.5;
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
    box_at(mesh, 0.0, 0.05, -3.0, width + 12.0, 0.1, 16.0, stone);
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
    box_at(mesh, 0.0, 6.6, front_z - 1.1, 15.0, 0.7, 2.4, trim);
    box_at(mesh, 0.0, 7.5, front_z - 1.1, 11.5, 1.1, 1.8, cream);
    // Dark entrance doors behind the columns.
    box_at(mesh, 0.0, 2.3, front_z - 0.08, 4.6, 4.6, 0.2, window);
    // Corner pavilions flanking the central roof.
    for x in [-width * 0.34, width * 0.34] {
        box_at(mesh, x, height + 2.0, z_centre, 6.0, 4.0, 6.0, cream);
        box_at(mesh, x, height + 4.4, z_centre, 6.8, 0.9, 6.8, roof);
    }
}

fn push_grandstand(mesh: &mut Mesh, frame: &Mat4, index: usize) {
    let width = 30.0f32;
    let depth = 13.0f32;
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
            .mul(&Mat4::translation(Vec3::new(0.0, 9.2, depth * 0.5 + 0.5)))
            .mul(&Mat4::scaling(Vec3::new(width + 2.0, 0.35, depth + 2.5))),
        roof,
        S,
    );
    mesh.push_box_transformed(
        &frame
            .mul(&Mat4::translation(Vec3::new(0.0, 8.85, 0.9)))
            .mul(&Mat4::scaling(Vec3::new(width + 2.0, 0.45, 0.3))),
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

fn push_tree_cluster(mesh: &mut Mesh, frame: &Mat4, index: usize) {
    let count = 9usize;
    for i in 0..count {
        let h1 = hash01(index as u32 * 13 + i as u32, 11);
        let h2 = hash01(index as u32 * 13 + i as u32, 29);
        let h3 = hash01(index as u32 * 13 + i as u32, 47);
        let local = Vec3::new((h1 - 0.5) * 34.0, 0.0, 4.0 + h2 * 24.0);
        let base = frame.transform_point(local);
        push_conifer(mesh, base, 7.0 + h3 * 6.0, 1.9 + h1 * 0.9, h2);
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

fn terrain_height(track: &TrackGeometry, x: f64, z: f64, s: f64, d: f64, harbours: &[Mat4]) -> f32 {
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
    let base = elevation_at(track, s) as f64;
    let dist = d.abs();
    let rolling = ((x * 0.0041).sin() * 0.6
        + (z * 0.0037).cos() * 0.5
        + (x * 0.011 + z * 0.007).sin() * 0.25)
        * 3.2
        * rolling_scale
        * smoothstep(38.0, 150.0, dist);
    let hills = smoothstep(180.0, 1300.0, dist)
        * hill_scale
        * (14.0 + 10.0 * (x * 0.0019 + z * 0.0023).sin() + 6.0 * (x * 0.0041 - z * 0.0033).cos());
    let offset = -0.35 - 0.25 * smoothstep(0.0, 30.0, dist);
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
    // Large circuits keep the rolling parkland horizon; compact street
    // circuits use a tighter, finer skirt so quays and landmarks sit cleanly.
    let span = (max_x - min_x).max(max_z - min_z);
    let (margin, cells) = if span >= 2000.0 {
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
    let side = cells + 1;
    let mut heights = vec![0.0f32; side * side];
    for iz in 0..side {
        for ix in 0..side {
            let x = min_x + ix as f64 * step_x;
            let z = min_z + iz as f64 * step_z;
            let point = track.project(x, z);
            heights[iz * side + ix] = terrain_height(track, x, z, point.s, point.d, &harbours);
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

fn push_trees(mesh: &mut Mesh, track: &TrackGeometry, pack: &TrackPack) {
    let length = track.length_m() as f32;
    let harbours = harbour_frames(track);
    // Parkland circuits get a dense tree scatter; packs with a harbour anchor
    // are treated as urban street circuits with fewer, lower-density trees.
    let urban = !harbours.is_empty();
    let candidates = if urban { 70u32 } else { 420u32 };
    let lateral_min = if urban { 18.0f32 } else { 26.0 };
    let lateral_span = if urban { 26.0f32 } else { 62.0 };
    let reject_radius = if urban { 17.0f64 } else { 24.0 };
    // Deterministic scatter of park trees beyond the barriers, rejected when a
    // candidate sits on or near any part of the circuit, water or landmark.
    let mut planted = 0usize;
    for i in 0..candidates {
        let s = hash01(i, 101) * length;
        let side = if hash01(i, 202) > 0.5 { 1.0f32 } else { -1.0 };
        let lateral = lateral_min + hash01(i, 303) * lateral_span;
        let frame = track.frame(s as f64);
        let x = frame.x + frame.left_x * (side * lateral) as f64;
        let z = frame.z + frame.left_z * (side * lateral) as f64;
        let projected = track.project(x, z);
        if projected.d.abs() < reject_radius {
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
        let base = Vec3::new(x as f32, elevation_at(track, projected.s) - 0.3, z as f32);
        let height = 6.5 + hash01(i, 404) * 6.5;
        let radius = 1.7 + hash01(i, 505) * 1.0;
        push_conifer(mesh, base, height, radius, hash01(i, 606));
        planted += 1;
    }
    if urban {
        debug_assert!(planted > 15, "expected street trees, planted {planted}");
    } else {
        debug_assert!(planted > 150, "expected a park of trees, planted {planted}");
    }
}

#[cfg(test)]
mod tests {
    use super::{
        HARBOUR_WATER_Y, build_scenery, elevation_at, harbour_frames, hash01, inside_harbour,
        station_list,
    };
    use engine::track::{TrackGeometry, TrackPack};

    fn load(circuit: &str) -> TrackGeometry {
        let path = format!(
            "{}/../../data/tracks/{circuit}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let pack = TrackPack::load(std::path::Path::new(&path)).expect("pack loads");
        TrackGeometry::new(pack)
    }

    fn monza() -> TrackGeometry {
        load("monza")
    }

    fn monaco() -> TrackGeometry {
        load("monaco")
    }

    #[test]
    fn monza_scenery_builds_within_the_triangle_budget() {
        let track = monza();
        let mesh = build_scenery(&track);
        let triangles = mesh.triangle_count();
        assert!(
            triangles > 20_000 && triangles < 140_000,
            "unexpected scenery triangle count {triangles}"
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
}
