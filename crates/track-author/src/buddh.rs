//! Curated Buddh International Circuit metadata and pack assembly.
//!
//! Sourced from the reviewed OpenStreetMap draft: the closed centreline
//! (relation 2532569, six track ways stitched with no authored geometry), the
//! start/finish node and the OSM provenance. Sourced from public circuit
//! descriptions: the two former DRS straights (the T3–T4 back straight and
//! the T16–T1 start/finish straight) and the banked T10–T12 sequence.
//!
//! Everything else is estimated: hand-authored for 130R from the centreline
//! shape and the published ~14 m elevation range, or computed by the tool
//! (track-limit boundary, racing line, speed profile). No official F1/FIA
//! maps, satellite imagery or TUM racetrack data were used.

use std::collections::BTreeMap;

use engine::track::Barrier;
use engine::track::BarrierKind;
use engine::track::Centerline;
use engine::track::CenterlineSamples;
use engine::track::Corner;
use engine::track::Direction;
use engine::track::ElevationAnchor;
use engine::track::ElevationProfile;
use engine::track::FeatureSpan;
use engine::track::Features;
use engine::track::Geometry;
use engine::track::GridSlot;
use engine::track::Kerb;
use engine::track::Overtake;
use engine::track::PitBox;
use engine::track::PitLane;
use engine::track::Provenance;
use engine::track::RunOff;
use engine::track::RunOffSurface;
use engine::track::SceneryAnchor;
use engine::track::SceneryKind;
use engine::track::Sector;
use engine::track::Side;
use engine::track::StartFinish;
use engine::track::TRACK_PACK_FORMAT;
use engine::track::TrackLimitBoundary;
use engine::track::TrackPack;
use engine::track::WidthAnchor;
use engine::track::WidthProfile;
use engine::track::Zone;

use crate::Draft;
use crate::racing_line;

/// Pits and grid sit on the left (infield) side of the main straight.
const PIT_LANE_OFFSET_M: f64 = 11.5;
/// 2026 pit-lane speed limit, in km/h (80 km/h).
const PIT_SPEED_LIMIT_KMH: f64 = 80.0;
/// Distance from the start/finish line back to pole position, in metres.
const GRID_POLE_SETBACK_M: f64 = 12.0;
/// Distance between consecutive grid slots along the track, in metres.
const GRID_SLOT_SPACING_M: f64 = 8.0;
/// Lateral offset of each grid slot from the centreline, in metres.
const GRID_SLOT_LATERAL_M: f64 = 2.6;
/// Estimated banking angle of the Turn 10–12 complex, in degrees (positive
/// raises the left, outer edge). Not a published or surveyed figure.
const BANKED_BANK_DEG: f64 = 7.0;

/// Track half-widths (s, left, right) in metres. Estimated from the centreline
/// shape; no official width figure was used.
const WIDTH_ANCHORS: &[(f64, f64, f64)] = &[
    (0.0, 7.5, 7.5),
    (250.0, 7.0, 7.0),
    (400.0, 7.0, 7.0),
    (640.0, 6.5, 6.5),
    (740.0, 7.5, 7.5),
    (1850.0, 7.5, 7.5),
    (2000.0, 6.5, 6.5),
    (2470.0, 6.5, 6.5),
    (2740.0, 6.0, 6.0),
    (3100.0, 7.0, 7.0),
    (3300.0, 8.0, 8.0),
    (3580.0, 7.5, 7.5),
    (4300.0, 6.5, 6.5),
    (4700.0, 6.5, 6.5),
    (4780.0, 7.5, 7.5),
];

/// Elevation anchors (s, y) in metres before the closing anchor at the lap
/// length. Hand-tuned to span the published ~14 m elevation range; not a
/// survey.
const ELEVATION_ANCHORS: &[(f64, f64)] = &[
    (0.0, 7.5),
    (260.0, 8.0),
    (460.0, 9.5),
    (640.0, 12.0),
    (700.0, 14.0),
    (1100.0, 7.0),
    (1450.0, 0.0),
    (1880.0, 3.5),
    (2020.0, 4.5),
    (2476.0, 6.0),
    (3000.0, 5.0),
    (3184.0, 5.0),
    (3400.0, 7.5),
    (3580.0, 8.5),
    (3828.0, 9.5),
    (4216.0, 9.0),
    (4628.0, 8.0),
    (4744.0, 7.5),
];

/// Published Buddh elevation change, in metres.
const ELEVATION_PUBLISHED_RANGE_M: f64 = 14.0;
/// Estimated end of sector 1 at Turn 5 entry, in metres.
const SECTOR_1_END_M: f64 = 2476.0;
/// Estimated end of sector 2 at Turn 12 exit (end of the banked complex), in
/// metres.
const SECTOR_2_END_M: f64 = 3580.0;

/// Turn label, descriptive name, entry/apex/exit stations in metres and
/// optional signed banking angle.
type CornerSpec = (&'static str, &'static str, f64, f64, f64, Option<f64>);

/// Corner complexes. Stations are estimated by hand from the centreline shape;
/// the 16 turn numbers follow the public layout.
const CORNERS: &[CornerSpec] = &[
    ("T1", "Turn 1", 260.0, 304.0, 344.0, None),
    ("T2", "Turn 2", 360.0, 420.0, 570.0, None),
    ("T3", "Turn 3", 640.0, 688.0, 740.0, None),
    ("T4", "Turn 4", 1888.0, 1972.0, 2020.0, None),
    ("T5", "Turn 5", 2476.0, 2528.0, 2580.0, None),
    ("T6", "Turn 6", 2600.0, 2648.0, 2680.0, None),
    ("T7", "Turn 7", 2690.0, 2708.0, 2736.0, None),
    ("T8", "Turn 8", 2832.0, 2876.0, 2904.0, None),
    ("T9", "Turn 9", 2916.0, 2948.0, 2992.0, None),
    (
        "T10",
        "Turn 10 (banked)",
        3184.0,
        3260.0,
        3340.0,
        Some(BANKED_BANK_DEG),
    ),
    (
        "T11",
        "Turn 11 (banked)",
        3340.0,
        3420.0,
        3500.0,
        Some(BANKED_BANK_DEG),
    ),
    (
        "T12",
        "Turn 12 (banked)",
        3500.0,
        3540.0,
        3580.0,
        Some(BANKED_BANK_DEG),
    ),
    ("T13", "Turn 13", 3828.0, 3884.0, 3936.0, None),
    ("T14", "Turn 14", 3964.0, 3996.0, 4032.0, None),
    ("T15", "Turn 15", 4216.0, 4300.0, 4364.0, None),
    ("T16", "Turn 16", 4628.0, 4688.0, 4744.0, None),
];

/// Straight Mode zones (name, start, end) in metres, in lap order by start.
/// Buddh has no 2026 zones, so the two former DRS straights are used: the
/// long T3–T4 back straight and the wrapping T16–T1 start/finish straight.
const STRAIGHT_MODE_ZONES: &[(&str, f64, f64)] =
    &[("t3_t4", 740.0, 1888.0), ("start_finish", 4744.0, 260.0)];

/// Overtake detection/activation pairs on the two former DRS straights:
/// detection before Turn 3 with activation after Turn 3 on the back straight,
/// and detection after Turn 15 with activation after Turn 16 on the
/// start/finish straight. Exact stations are estimated.
const OVERTAKE_POINTS: &[(f64, f64)] = &[(600.0, 740.0), (4410.0, 4780.0)];

/// Kerbs: corner label, start, end, side, width in metres. Estimated.
const KERBS: &[(&str, f64, f64, Side, f64)] = &[
    ("T1", 312.0, 342.0, Side::Left, 1.2),
    ("T2", 390.0, 520.0, Side::Left, 1.2),
    ("T3", 712.0, 736.0, Side::Left, 1.2),
    ("T4", 1988.0, 2018.0, Side::Left, 1.2),
    ("T5", 2480.0, 2555.0, Side::Left, 1.2),
    ("T6", 2602.0, 2676.0, Side::Left, 1.2),
    ("T8", 2880.0, 2902.0, Side::Left, 1.0),
    ("T13", 3840.0, 3895.0, Side::Left, 1.2),
    ("T16", 4650.0, 4730.0, Side::Left, 1.4),
    ("T1", 272.0, 340.0, Side::Right, 1.2),
    ("T2", 520.0, 566.0, Side::Right, 1.2),
    ("T3", 645.0, 710.0, Side::Right, 1.2),
    ("T4", 1895.0, 1985.0, Side::Right, 1.3),
    ("T5", 2530.0, 2578.0, Side::Right, 1.2),
    ("T6", 2612.0, 2672.0, Side::Right, 1.2),
    ("T7", 2692.0, 2734.0, Side::Right, 1.2),
    ("T8", 2836.0, 2898.0, Side::Right, 1.2),
    ("T9", 2928.0, 2988.0, Side::Right, 1.2),
    ("T10-12", 3200.0, 3560.0, Side::Right, 1.4),
    ("T13", 3838.0, 3930.0, Side::Right, 1.2),
    ("T14", 3972.0, 4026.0, Side::Right, 1.2),
    ("T15", 4226.0, 4356.0, Side::Right, 1.3),
    ("T16", 4640.0, 4734.0, Side::Right, 1.3),
];

/// Run-off areas: corner, start, end, side, surface, width in metres.
/// Estimated placement and widths.
const RUN_OFF: &[(&str, f64, f64, Side, RunOffSurface, f64)] = &[
    ("T1", 296.0, 380.0, Side::Left, RunOffSurface::Asphalt, 24.0),
    ("T3", 724.0, 790.0, Side::Left, RunOffSurface::Asphalt, 12.0),
    (
        "T4",
        1985.0,
        2075.0,
        Side::Left,
        RunOffSurface::Gravel,
        16.0,
    ),
    (
        "T7",
        2715.0,
        2775.0,
        Side::Left,
        RunOffSurface::Asphalt,
        14.0,
    ),
    (
        "T10-12",
        3220.0,
        3570.0,
        Side::Left,
        RunOffSurface::Asphalt,
        16.0,
    ),
    (
        "T14",
        3960.0,
        4040.0,
        Side::Left,
        RunOffSurface::Asphalt,
        12.0,
    ),
    (
        "T15",
        4250.0,
        4370.0,
        Side::Left,
        RunOffSurface::Asphalt,
        14.0,
    ),
    (
        "T2",
        420.0,
        590.0,
        Side::Right,
        RunOffSurface::Asphalt,
        20.0,
    ),
    (
        "T5",
        2500.0,
        2590.0,
        Side::Right,
        RunOffSurface::Gravel,
        14.0,
    ),
    (
        "T8",
        2940.0,
        3010.0,
        Side::Right,
        RunOffSurface::Asphalt,
        16.0,
    ),
    (
        "T13",
        3895.0,
        3960.0,
        Side::Right,
        RunOffSurface::Asphalt,
        14.0,
    ),
    (
        "T16",
        4690.0,
        4760.0,
        Side::Right,
        RunOffSurface::Asphalt,
        16.0,
    ),
];

/// Left-side barriers covering the lap in order; `NaN` ends at the exact lap
/// length. Offsets are estimated distances from the centreline.
const BARRIERS_LEFT: &[(&str, f64, f64, f64, BarrierKind)] = &[
    ("pit_wall_after_line", 0.0, 200.0, 8.6, BarrierKind::PitWall),
    (
        "main_straight_left",
        200.0,
        260.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    ("t1_left", 260.0, 380.0, 12.5, BarrierKind::ConcreteWall),
    ("t2_left", 380.0, 600.0, 11.0, BarrierKind::Guardrail),
    ("t3_left", 600.0, 760.0, 11.5, BarrierKind::Guardrail),
    (
        "back_straight_left",
        760.0,
        1850.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    ("t4_left", 1850.0, 2040.0, 11.5, BarrierKind::Guardrail),
    ("t5_t7_left", 2040.0, 3000.0, 10.5, BarrierKind::Guardrail),
    ("t8_t9_left", 3000.0, 3184.0, 11.0, BarrierKind::Guardrail),
    (
        "banked_left",
        3184.0,
        3600.0,
        12.5,
        BarrierKind::ConcreteWall,
    ),
    ("t13_left", 3600.0, 4300.0, 11.0, BarrierKind::Guardrail),
    ("t15_left", 4300.0, 4700.0, 10.5, BarrierKind::Guardrail),
    ("t16_left", 4700.0, 4780.0, 10.0, BarrierKind::Guardrail),
    (
        "pit_wall_before_line",
        4780.0,
        f64::NAN,
        8.6,
        BarrierKind::PitWall,
    ),
];

/// Right-side barriers covering the lap in order; `NaN` ends at the exact lap
/// length. Offsets are estimated distances from the centreline.
const BARRIERS_RIGHT: &[(&str, f64, f64, f64, BarrierKind)] = &[
    (
        "main_straight_right",
        0.0,
        260.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    ("t1_right", 260.0, 380.0, 11.5, BarrierKind::Guardrail),
    ("t2_right", 380.0, 600.0, 11.0, BarrierKind::Guardrail),
    ("t3_right", 600.0, 760.0, 11.5, BarrierKind::Guardrail),
    (
        "back_straight_right",
        760.0,
        1850.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    ("t4_right", 1850.0, 2040.0, 11.5, BarrierKind::Guardrail),
    ("t5_t7_right", 2040.0, 3000.0, 10.5, BarrierKind::Guardrail),
    ("t8_t9_right", 3000.0, 3184.0, 11.0, BarrierKind::Guardrail),
    (
        "banked_right",
        3184.0,
        3600.0,
        12.5,
        BarrierKind::ConcreteWall,
    ),
    ("t13_right", 3600.0, 4300.0, 11.0, BarrierKind::Guardrail),
    ("t15_right", 4300.0, 4700.0, 10.5, BarrierKind::Guardrail),
    ("t16_right", 4700.0, f64::NAN, 11.0, BarrierKind::Guardrail),
];

/// Scenery anchors for the 3D view: kind, label, station, signed lateral
/// offset in metres (+ left, − right). Estimated positions and kinds.
const SCENERY: &[(SceneryKind, &str, f64, f64)] = &[
    (SceneryKind::StartGantry, "start_finish_gantry", 0.0, 0.0),
    (SceneryKind::PitBuilding, "pit_building", 4940.0, 20.0),
    (SceneryKind::Grandstand, "main_grandstand_1", 5010.0, -26.0),
    (SceneryKind::Grandstand, "main_grandstand_2", 140.0, -26.0),
    (
        SceneryKind::Grandstand,
        "pit_straight_grandstand",
        4820.0,
        -26.0,
    ),
    (SceneryKind::Grandstand, "t1_grandstand", 305.0, 24.0),
    (SceneryKind::Grandstand, "t2_grandstand", 470.0, -28.0),
    (SceneryKind::Grandstand, "t3_grandstand", 700.0, -28.0),
    (
        SceneryKind::Grandstand,
        "back_straight_grandstand",
        1080.0,
        -28.0,
    ),
    (
        SceneryKind::TreeCluster,
        "back_straight_park_1",
        900.0,
        32.0,
    ),
    (
        SceneryKind::TreeCluster,
        "back_straight_park_2",
        1320.0,
        -34.0,
    ),
    (
        SceneryKind::TreeCluster,
        "back_straight_park_3",
        1600.0,
        34.0,
    ),
    (SceneryKind::TreeCluster, "t4_park", 1840.0, -32.0),
    (SceneryKind::Grandstand, "t4_grandstand", 1950.0, 30.0),
    (SceneryKind::TreeCluster, "t5_park_1", 2540.0, -32.0),
    (SceneryKind::TreeCluster, "t6_park_1", 2690.0, 30.0),
    (SceneryKind::Grandstand, "t8_grandstand", 2950.0, -28.0),
    (
        SceneryKind::Grandstand,
        "banked_grandstand_1",
        3300.0,
        -30.0,
    ),
    (SceneryKind::Grandstand, "banked_grandstand_2", 3470.0, 32.0),
    (SceneryKind::TreeCluster, "t13_park", 3820.0, 34.0),
    (SceneryKind::Grandstand, "t13_grandstand", 3880.0, -28.0),
    (SceneryKind::TreeCluster, "t14_park", 4090.0, 34.0),
    (SceneryKind::Grandstand, "t15_grandstand", 4300.0, 28.0),
    (SceneryKind::TreeCluster, "t16_park", 4560.0, -32.0),
    (SceneryKind::Grandstand, "t16_grandstand", 4680.0, -28.0),
    (SceneryKind::MarshalPost, "marshal_t1", 250.0, -14.0),
    (SceneryKind::MarshalPost, "marshal_t3", 690.0, -15.0),
    (SceneryKind::MarshalPost, "marshal_t4", 1975.0, -15.0),
    (SceneryKind::MarshalPost, "marshal_t5", 2520.0, -16.0),
    (SceneryKind::MarshalPost, "marshal_t10", 3250.0, -18.0),
    (SceneryKind::MarshalPost, "marshal_t13", 3880.0, 16.0),
    (SceneryKind::MarshalPost, "marshal_t15", 4300.0, -16.0),
    (SceneryKind::MarshalPost, "marshal_t16", 4680.0, 16.0),
    (SceneryKind::BigScreen, "big_screen_t1", 240.0, 24.0),
    (SceneryKind::BigScreen, "big_screen_t4", 1900.0, 26.0),
    (SceneryKind::BigScreen, "big_screen_t10", 3600.0, 24.0),
    (SceneryKind::BigScreen, "big_screen_t16", 4750.0, -24.0),
];

/// Per-section source labels; the pack states which values are sourced and
/// which are estimated.
const FIELD_SOURCES: &[(&str, &str)] = &[
    (
        "centerline",
        "OpenStreetMap relation 2532569 via Overpass API, six track ways stitched automatically by track-import with no authored geometry (ODbL 1.0)",
    ),
    (
        "start_finish",
        "OpenStreetMap relation 2532569 node 1986414860 (member role=start); the untagged node is provisional in OSM and is confirmed for 130R because the 20 grid slots, pit entry/exit, pit lane and pit boxes fit on the main straight around it",
    ),
    (
        "sectors",
        "estimated: hand-placed timing boundaries; sector 1 ends at Turn 5 entry, sector 2 ends at Turn 12 exit",
    ),
    (
        "corners",
        "estimated: entry/apex/exit stations placed by hand from the OpenStreetMap centreline shape; turn numbers follow the public 16-turn layout with descriptive names",
    ),
    (
        "banking",
        "estimated: Turn 10-12 banking angle set to 7.0 degrees by hand from public descriptions of a banked curve; not a published or surveyed figure",
    ),
    (
        "width_profile",
        "estimated: hand-authored track half-widths; no official width figure was available and the TUM racetrack database was not used",
    ),
    (
        "elevation_profile",
        "estimated: hand-tuned curve spanning the published ~14 m elevation range; not surveyed",
    ),
    (
        "grid_slots",
        "estimated: 20 staggered grid slots on the main straight before the start/finish line",
    ),
    (
        "pit_lane",
        "estimated: hand-authored pit entry, exit, lane path and 20 boxes on the left of the main straight; 80 km/h limit follows the 2026 pit-lane rule",
    ),
    (
        "straight_mode_zones",
        "sourced placement from the circuit's former DRS straights (T3-T4 back straight and T16-T1 start/finish straight); Buddh has no 2026 Straight Mode zones, station boundaries estimated",
    ),
    (
        "overtake",
        "sourced placement from the circuit's former DRS straights: detection before T3 with activation after T3 on the back straight, and detection after T15 with activation after T16 on the start/finish straight; exact stations estimated",
    ),
    (
        "kerbs",
        "estimated: hand-authored kerb placement and widths",
    ),
    (
        "run_off",
        "estimated: hand-authored run-off surfaces, placement and widths",
    ),
    (
        "barriers",
        "estimated: lap-covering barrier offsets and kinds",
    ),
    (
        "track_limit_boundary",
        "derived: centreline offset by width_profile; width values estimated",
    ),
    (
        "racing_line",
        "estimated: computed by track-author as a minimum-curvature elastic band within the track width minus 0.6 m",
    ),
    (
        "racing_line_speed_profile",
        "estimated: computed from the racing line curvature with assumed acceleration limits; not telemetry",
    ),
    (
        "scenery_anchors",
        "estimated: hand-placed scenery anchors for the 3D view",
    ),
    ("features", "none: the Buddh layout has no bridge or tunnel"),
];

fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    let rounded = (value * factor).round() / factor;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// World point at station `s_m` and signed lateral offset `lateral_m`.
fn point_at(samples: &CenterlineSamples, s_m: f64, lateral_m: f64) -> [f64; 2] {
    let frame = samples.at_s(s_m);
    [
        round_to(frame.x + frame.left_x * lateral_m, 3),
        round_to(frame.z + frame.left_z * lateral_m, 3),
    ]
}

/// Builds the production Buddh pack from the draft centreline and the curated
/// metadata in this module.
pub fn build(draft: &Draft) -> TrackPack {
    let mut centerline = Centerline {
        closed: draft.centerline.closed,
        spline: draft.centerline.spline.clone(),
        length_m: 0.0,
        points: draft.centerline.points.clone(),
    };
    let initial_samples = CenterlineSamples::new(&centerline);
    let length_m = initial_samples.length_m();
    let stored_length_m = round_to(length_m, 2);
    centerline.length_m = stored_length_m;
    let samples = CenterlineSamples::new(&centerline);

    let geometry = Geometry {
        units: "metres".to_string(),
        x_axis: "east".to_string(),
        z_axis: "north".to_string(),
        y_axis: "up".to_string(),
        direction_of_travel: Direction::Clockwise,
        signed_area_m2: round_to(signed_area(&centerline.points), 1),
        origin_lat_deg: draft.projection.origin_lat_deg,
        origin_lon_deg: draft.projection.origin_lon_deg,
        lateral_convention: "d is signed lateral offset in metres: positive left of the travel direction, negative right; left normal = (-tangent_z, tangent_x)".to_string(),
        notes: vec![
            "Local tangent plane in metres: x is east, z is north, y is elevation up.".to_string(),
            "The centreline is closed and starts at the provisional start/finish line at (0, 0); the closing segment from the last point back to the first is implicit.".to_string(),
            "s is arc length in metres from the start/finish line and wraps at the lap length.".to_string(),
            "Heading is measured in degrees from +x (east) towards +z (north).".to_string(),
            "Buddh runs clockwise seen from above: the signed area in the x-z plane is negative and right-hand corners dominate.".to_string(),
            "Turns 10-12 form a banked right-hand complex; their positive bank_deg raises the left (outer) edge of the road.".to_string(),
        ],
    };

    let first_frame = samples.frames()[0];
    let start_finish = StartFinish {
        s_m: 0.0,
        x: round_to(draft.start_finish.x, 3),
        z: round_to(draft.start_finish.z, 3),
        heading_deg: round_to(
            first_frame
                .tangent_z
                .atan2(first_frame.tangent_x)
                .to_degrees(),
            2,
        ),
    };

    let sectors = vec![
        Sector {
            sector: 1,
            start_s_m: 0.0,
            end_s_m: SECTOR_1_END_M,
        },
        Sector {
            sector: 2,
            start_s_m: SECTOR_1_END_M,
            end_s_m: SECTOR_2_END_M,
        },
        Sector {
            sector: 3,
            start_s_m: SECTOR_2_END_M,
            end_s_m: stored_length_m,
        },
    ];

    let corners: Vec<Corner> = CORNERS
        .iter()
        .map(
            |&(turns, name, entry_s_m, apex_s_m, exit_s_m, bank_deg)| Corner {
                turns: turns.to_string(),
                name: name.to_string(),
                entry_s_m,
                apex_s_m,
                exit_s_m,
                bank_deg,
            },
        )
        .collect();

    let width_profile = WidthProfile {
        source:
            "estimated: hand-authored track half-widths; no official width figure was available and the TUM racetrack database was not used"
                .to_string(),
        anchors: WIDTH_ANCHORS
            .iter()
            .map(|&(s_m, left_m, right_m)| WidthAnchor {
                s_m,
                left_m,
                right_m,
            })
            .collect(),
    };

    let mut elevation_anchors: Vec<ElevationAnchor> = ELEVATION_ANCHORS
        .iter()
        .map(|&(s_m, y_m)| ElevationAnchor { s_m, y_m })
        .collect();
    elevation_anchors.push(ElevationAnchor {
        s_m: stored_length_m,
        y_m: ELEVATION_ANCHORS[0].1,
    });
    let elevation_profile = ElevationProfile {
        source:
            "estimated: hand-tuned curve spanning the published ~14 m elevation range; not surveyed"
                .to_string(),
        published_range_m: ELEVATION_PUBLISHED_RANGE_M,
        anchors: elevation_anchors,
    };

    let grid_slots: Vec<GridSlot> = (0..20)
        .map(|index| {
            let s_m = round_to(
                length_m - GRID_POLE_SETBACK_M - GRID_SLOT_SPACING_M * index as f64,
                2,
            );
            let lateral_m = if index % 2 == 0 {
                -GRID_SLOT_LATERAL_M
            } else {
                GRID_SLOT_LATERAL_M
            };
            let [x, z] = point_at(&samples, s_m, lateral_m);
            GridSlot {
                slot: (index + 1) as u8,
                s_m,
                lateral_m,
                x,
                z,
            }
        })
        .collect();

    let pit_lane = build_pit_lane(&samples, length_m);

    let straight_mode_zones: Vec<Zone> = STRAIGHT_MODE_ZONES
        .iter()
        .map(|&(name, start_s_m, end_s_m)| Zone {
            name: name.to_string(),
            start_s_m,
            end_s_m,
        })
        .collect();

    let overtake: Vec<Overtake> = OVERTAKE_POINTS
        .iter()
        .map(|&(detection_s_m, activation_s_m)| {
            let [detection_x, detection_z] = point_at(&samples, detection_s_m, 0.0);
            let [activation_x, activation_z] = point_at(&samples, activation_s_m, 0.0);
            Overtake {
                detection_s_m,
                detection_x,
                detection_z,
                activation_s_m,
                activation_x,
                activation_z,
            }
        })
        .collect();

    let kerbs: Vec<Kerb> = KERBS
        .iter()
        .map(|&(corner, start_s_m, end_s_m, side, width_m)| Kerb {
            corner: corner.to_string(),
            start_s_m,
            end_s_m,
            side,
            width_m,
        })
        .collect();

    let run_off: Vec<RunOff> = RUN_OFF
        .iter()
        .map(
            |&(corner, start_s_m, end_s_m, side, surface, width_m)| RunOff {
                corner: corner.to_string(),
                start_s_m,
                end_s_m,
                side,
                surface,
                width_m,
            },
        )
        .collect();

    let barriers = build_barriers(stored_length_m);

    let track_limit_boundary = build_boundary(&samples, &width_profile);

    let racing_line = racing_line::compute(&centerline, &samples, &width_profile);

    let scenery_anchors: Vec<SceneryAnchor> = SCENERY
        .iter()
        .map(|&(kind, label, s_m, lateral_m)| {
            let [x, z] = point_at(&samples, s_m, lateral_m);
            SceneryAnchor {
                kind,
                label: label.to_string(),
                s_m,
                lateral_m,
                x,
                z,
            }
        })
        .collect();

    let field_sources: BTreeMap<String, String> = FIELD_SOURCES
        .iter()
        .map(|&(key, value)| (key.to_string(), value.to_string()))
        .collect();

    let provenance = Provenance {
        source: draft.provenance.source.clone(),
        source_url: draft.provenance.source_url.clone(),
        queried_via: draft.provenance.queried_via.clone(),
        osm_base_timestamp: draft.provenance.osm_base_timestamp.clone(),
        license: draft.provenance.license.clone(),
        license_url: draft.provenance.license_url.clone(),
        attribution: draft.provenance.attribution.clone(),
        official_f1_fia_maps_or_satellite_imagery_used: draft
            .provenance
            .official_f1_fia_maps_or_satellite_imagery_used,
        tum_racetrack_database_used: false,
        tum_license: None,
        tum_attribution: None,
        importer: draft.provenance.importer.clone(),
        authoring_tool: format!("track-author {}", env!("CARGO_PKG_VERSION")),
        draft: "data/tracks/drafts/buddh.json".to_string(),
        field_sources,
    };

    TrackPack {
        format: TRACK_PACK_FORMAT.to_string(),
        circuit: draft.circuit.clone(),
        name: draft.name.clone(),
        official_length_m: draft.official_length_m,
        provenance,
        geometry,
        centerline,
        start_finish,
        sectors,
        corners,
        width_profile,
        elevation_profile,
        grid_slots,
        pit_lane,
        straight_mode_zones,
        overtake,
        kerbs,
        run_off,
        barriers,
        track_limit_boundary,
        racing_line,
        scenery_anchors,
        features: Features {
            bridges: Vec::<FeatureSpan>::new(),
            tunnels: Vec::<FeatureSpan>::new(),
        },
    }
}

fn signed_area(points: &[[f64; 2]]) -> f64 {
    let count = points.len();
    let mut sum = 0.0;
    for (index, a) in points.iter().enumerate() {
        let b = points[(index + 1) % count];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    sum / 2.0
}

fn build_pit_lane(samples: &CenterlineSamples, length_m: f64) -> PitLane {
    let entry_s_m = 4760.0;
    let exit_s_m = 190.0;
    let on_track_lateral_m = 3.0;
    let ramp_in_end = 4850.0;
    let ramp_out_start = length_m + 40.0;
    let end_unwrapped = length_m + exit_s_m;
    let span = end_unwrapped - entry_s_m;
    let steps = (span / 10.0).ceil() as usize;
    let mut path = Vec::with_capacity(steps + 1);
    for step in 0..=steps {
        let u = entry_s_m + span * step as f64 / steps as f64;
        let lateral = if u <= ramp_in_end {
            let t = (u - entry_s_m) / (ramp_in_end - entry_s_m);
            on_track_lateral_m + (PIT_LANE_OFFSET_M - on_track_lateral_m) * t
        } else if u <= ramp_out_start {
            PIT_LANE_OFFSET_M
        } else {
            let t = (u - ramp_out_start) / (end_unwrapped - ramp_out_start);
            PIT_LANE_OFFSET_M + (on_track_lateral_m - PIT_LANE_OFFSET_M) * t
        };
        path.push(point_at(samples, u.rem_euclid(length_m), lateral));
    }
    let boxes: Vec<PitBox> = (0..20)
        .map(|index| {
            let s_m = round_to(4830.0 + 11.5 * index as f64, 2);
            let [x, z] = point_at(samples, s_m, PIT_LANE_OFFSET_M);
            PitBox {
                slot: (index + 1) as u8,
                s_m,
                x,
                z,
            }
        })
        .collect();
    PitLane {
        entry_s_m,
        exit_s_m,
        speed_limit_kmh: PIT_SPEED_LIMIT_KMH,
        side: Side::Left,
        lane_offset_m: PIT_LANE_OFFSET_M,
        path,
        boxes,
    }
}

fn build_barriers(length_m: f64) -> Vec<Barrier> {
    let mut barriers = Vec::with_capacity(BARRIERS_LEFT.len() + BARRIERS_RIGHT.len());
    for &(name, start_s_m, end_s_m, offset_m, kind) in BARRIERS_LEFT {
        let end_s_m = if end_s_m.is_nan() { length_m } else { end_s_m };
        barriers.push(Barrier {
            name: name.to_string(),
            start_s_m,
            end_s_m,
            side: Side::Left,
            offset_m,
            kind,
        });
    }
    for &(name, start_s_m, end_s_m, offset_m, kind) in BARRIERS_RIGHT {
        let end_s_m = if end_s_m.is_nan() { length_m } else { end_s_m };
        barriers.push(Barrier {
            name: name.to_string(),
            start_s_m,
            end_s_m,
            side: Side::Right,
            offset_m,
            kind,
        });
    }
    barriers
}

fn build_boundary(samples: &CenterlineSamples, width_profile: &WidthProfile) -> TrackLimitBoundary {
    let length_m = samples.length_m();
    let mut left = Vec::with_capacity(samples.frames().len());
    let mut right = Vec::with_capacity(samples.frames().len());
    for frame in samples.frames() {
        let (left_width, right_width) = width_profile.sample(frame.s_m, length_m);
        left.push([
            round_to(frame.x + frame.left_x * left_width, 3),
            round_to(frame.z + frame.left_z * left_width, 3),
        ]);
        right.push([
            round_to(frame.x - frame.left_x * right_width, 3),
            round_to(frame.z - frame.left_z * right_width, 3),
        ]);
    }
    TrackLimitBoundary {
        definition: "left and right track edges: centreline offset by width_profile (left positive, right negative), one point per centreline point".to_string(),
        left,
        right,
    }
}
