//! Curated Monza metadata and pack assembly.
//!
//! Sourced from the reviewed OpenStreetMap draft: the closed centreline,
//! the start/finish point and the OSM provenance. Sourced from public 2026
//! Italian Grand Prix track-map reporting: the four Straight Mode zones
//! (start/finish, T3–4, T7–8, T10–11) and the Overtake Mode placement
//! (detection just before Turn 11, activation on the exit of Turn 11).
//!
//! Everything else is estimated: hand-authored for 130R from the centreline
//! shape and the published ~12.8 m elevation range, or computed by the tool
//! (track-limit boundary, racing line, speed profile). No official F1/FIA
//! maps, satellite imagery or TUM racetrack data were used.

use std::collections::BTreeMap;

use one30r_core::track::Barrier;
use one30r_core::track::BarrierKind;
use one30r_core::track::Centerline;
use one30r_core::track::CenterlineSamples;
use one30r_core::track::Corner;
use one30r_core::track::Direction;
use one30r_core::track::ElevationAnchor;
use one30r_core::track::ElevationProfile;
use one30r_core::track::FeatureSpan;
use one30r_core::track::Features;
use one30r_core::track::Geometry;
use one30r_core::track::GridSlot;
use one30r_core::track::Kerb;
use one30r_core::track::Overtake;
use one30r_core::track::PitBox;
use one30r_core::track::PitLane;
use one30r_core::track::Provenance;
use one30r_core::track::RunOff;
use one30r_core::track::RunOffSurface;
use one30r_core::track::SceneryAnchor;
use one30r_core::track::SceneryKind;
use one30r_core::track::Sector;
use one30r_core::track::Side;
use one30r_core::track::StartFinish;
use one30r_core::track::TRACK_PACK_FORMAT;
use one30r_core::track::TrackLimitBoundary;
use one30r_core::track::TrackPack;
use one30r_core::track::WidthAnchor;
use one30r_core::track::WidthProfile;
use one30r_core::track::Zone;

use crate::Draft;
use crate::racing_line;

/// Pits and grid sit on the left of the main straight.
const PIT_LANE_OFFSET_M: f64 = 11.5;
/// 2026 pit-lane speed limit, in km/h (80 km/h at Monza).
const PIT_SPEED_LIMIT_KMH: f64 = 80.0;
/// Distance from the start/finish line back to pole position, in metres.
const GRID_POLE_SETBACK_M: f64 = 12.0;
/// Distance between consecutive grid slots along the track, in metres.
const GRID_SLOT_SPACING_M: f64 = 8.0;
/// Lateral offset of each grid slot from the centreline, in metres.
const GRID_SLOT_LATERAL_M: f64 = 2.6;

/// Track half-widths (s, left, right) in metres. Estimated from the centreline
/// shape; narrower through Lesmo and the chicanes, wider on the straights.
const WIDTH_ANCHORS: &[(f64, f64, f64)] = &[
    (0.0, 7.5, 7.5),
    (590.0, 7.0, 7.0),
    (650.0, 6.0, 6.0),
    (705.0, 6.5, 6.5),
    (940.0, 7.5, 7.5),
    (1475.0, 7.0, 7.0),
    (1795.0, 6.0, 6.0),
    (1905.0, 6.0, 6.0),
    (2350.0, 5.5, 5.5),
    (2625.0, 5.5, 5.5),
    (3600.0, 6.5, 6.5),
    (3875.0, 6.5, 6.5),
    (4800.0, 7.0, 7.0),
    (5255.0, 7.5, 7.5),
];

/// Elevation anchors (s, y) in metres before the closing anchor at the lap
/// length. Hand-tuned to span the published ~12.8 m elevation change; not a
/// survey.
const ELEVATION_ANCHORS: &[(f64, f64)] = &[
    (0.0, 4.0),
    (590.0, 5.5),
    (940.0, 7.5),
    (1100.0, 10.5),
    (1475.0, 12.8),
    (1795.0, 12.2),
    (1905.0, 11.5),
    (2255.0, 9.0),
    (2625.0, 6.5),
    (2980.0, 4.5),
    (3600.0, 2.0),
    (3730.0, 1.2),
    (4200.0, 0.0),
    (4700.0, 0.6),
    (4930.0, 1.4),
    (5255.0, 2.5),
];

/// Published Monza elevation change, in metres.
const ELEVATION_PUBLISHED_RANGE_M: f64 = 12.8;
/// Estimated end of sector 1, before the Roggia braking zone, in metres.
const SECTOR_1_END_M: f64 = 1760.0;
/// Estimated end of sector 2, after Ascari, in metres.
const SECTOR_2_END_M: f64 = 3890.0;

/// Corner complexes: turn label, public corner name, entry/apex/exit stations
/// in metres. Estimated by hand from the centreline shape.
const CORNERS: &[(&str, &str, f64, f64, f64)] = &[
    ("T1-2", "Variante del Rettifilo", 595.0, 640.0, 700.0),
    ("T3", "Curva Grande", 965.0, 1100.0, 1480.0),
    ("T4-5", "Variante della Roggia", 1815.0, 1855.0, 1900.0),
    ("T6", "Lesmo 1", 2180.0, 2255.0, 2330.0),
    ("T7", "Lesmo 2", 2535.0, 2570.0, 2610.0),
    ("T8", "Serraglio", 2920.0, 2980.0, 3040.0),
    ("T9-10", "Variante Ascari", 3620.0, 3730.0, 3875.0),
    ("T11", "Curva Parabolica", 4800.0, 4930.0, 5250.0),
];

/// Straight Mode zones (name, start, end) in metres, in lap order by start.
/// The 2026 Italian GP track map designates four zones: T3–4, T7–8, T10–11
/// and the start/finish straight (which wraps past s = 0). Station boundaries
/// are estimated from the corner exits and braking points.
const STRAIGHT_MODE_ZONES: &[(&str, f64, f64)] = &[
    ("t3_t4", 1480.0, 1790.0),
    ("t7_t8", 2610.0, 3590.0),
    ("t10_t11", 3875.0, 4780.0),
    ("start_finish", 5250.0, 590.0),
];

/// Overtake detection point just before Turn 11 entry, in metres.
const OVERTAKE_DETECTION_M: f64 = 4740.0;
/// Overtake activation point on the exit of Turn 11, in metres.
const OVERTAKE_ACTIVATION_M: f64 = 5250.0;

/// Kerbs: corner label, start, end, side, width in metres. Estimated.
const KERBS: &[(&str, f64, f64, Side, f64)] = &[
    ("T1", 598.0, 640.0, Side::Right, 1.2),
    ("T1-2", 642.0, 688.0, Side::Left, 1.2),
    ("T2", 690.0, 712.0, Side::Right, 1.2),
    ("T3", 1100.0, 1460.0, Side::Right, 1.0),
    ("T4", 1812.0, 1852.0, Side::Left, 1.2),
    ("T5", 1858.0, 1902.0, Side::Right, 1.2),
    ("T6", 2200.0, 2320.0, Side::Right, 1.2),
    ("T7", 2545.0, 2605.0, Side::Right, 1.2),
    ("T9", 3622.0, 3668.0, Side::Left, 1.2),
    ("T10", 3695.0, 3800.0, Side::Right, 1.2),
    ("T10", 3812.0, 3868.0, Side::Left, 1.2),
    ("T11", 4850.0, 5215.0, Side::Right, 1.4),
    ("T11", 5222.0, 5250.0, Side::Left, 1.2),
];

/// Run-off areas: corner, start, end, side, surface, width in metres.
/// Estimated placement and widths.
const RUN_OFF: &[(&str, f64, f64, Side, RunOffSurface, f64)] = &[
    (
        "T1-2",
        700.0,
        760.0,
        Side::Right,
        RunOffSurface::Asphalt,
        22.0,
    ),
    (
        "T3",
        1260.0,
        1480.0,
        Side::Left,
        RunOffSurface::Asphalt,
        12.0,
    ),
    (
        "T4-5",
        1900.0,
        1945.0,
        Side::Left,
        RunOffSurface::Gravel,
        16.0,
    ),
    (
        "T6",
        2250.0,
        2350.0,
        Side::Left,
        RunOffSurface::Asphalt,
        14.0,
    ),
    (
        "T7",
        2555.0,
        2660.0,
        Side::Left,
        RunOffSurface::Gravel,
        12.0,
    ),
    (
        "T8",
        2980.0,
        3060.0,
        Side::Right,
        RunOffSurface::Asphalt,
        8.0,
    ),
    (
        "T9-10",
        3790.0,
        3900.0,
        Side::Left,
        RunOffSurface::Asphalt,
        14.0,
    ),
    (
        "T11",
        4980.0,
        5270.0,
        Side::Left,
        RunOffSurface::Asphalt,
        10.0,
    ),
];

/// Left-side barriers covering the lap in order; the final segment ends at the
/// exact lap length. Offsets are estimated distances from the centreline.
const BARRIERS_LEFT: &[(&str, f64, f64, f64, BarrierKind)] = &[
    ("pit_wall_after_line", 0.0, 140.0, 8.4, BarrierKind::PitWall),
    (
        "main_straight_left",
        140.0,
        590.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    (
        "rettifilo_left",
        590.0,
        720.0,
        16.0,
        BarrierKind::ConcreteWall,
    ),
    (
        "curva_grande_approach_left",
        720.0,
        940.0,
        14.0,
        BarrierKind::Guardrail,
    ),
    (
        "curva_grande_left",
        940.0,
        1480.0,
        22.0,
        BarrierKind::Guardrail,
    ),
    (
        "t3_t4_straight_left",
        1480.0,
        1790.0,
        14.0,
        BarrierKind::Guardrail,
    ),
    ("roggia_left", 1790.0, 1930.0, 22.0, BarrierKind::Guardrail),
    (
        "lesmo_approach_left",
        1930.0,
        2180.0,
        14.0,
        BarrierKind::Guardrail,
    ),
    ("lesmo_1_left", 2180.0, 2350.0, 22.0, BarrierKind::Guardrail),
    (
        "lesmo_link_left",
        2350.0,
        2540.0,
        14.0,
        BarrierKind::Guardrail,
    ),
    ("lesmo_2_left", 2540.0, 2660.0, 20.0, BarrierKind::Guardrail),
    (
        "serraglio_left",
        2660.0,
        3590.0,
        14.0,
        BarrierKind::Guardrail,
    ),
    ("ascari_left", 3590.0, 3900.0, 22.0, BarrierKind::Guardrail),
    (
        "back_straight_left",
        3900.0,
        4790.0,
        14.0,
        BarrierKind::Guardrail,
    ),
    (
        "parabolica_left",
        4790.0,
        5270.0,
        20.0,
        BarrierKind::Guardrail,
    ),
    (
        "main_straight_entry_left",
        5270.0,
        5330.0,
        14.0,
        BarrierKind::Guardrail,
    ),
    (
        "pit_wall_before_line",
        5330.0,
        f64::NAN,
        8.4,
        BarrierKind::PitWall,
    ),
];

/// Right-side barriers covering the lap in order; the final segment ends at
/// the exact lap length. Offsets are estimated distances from the centreline.
const BARRIERS_RIGHT: &[(&str, f64, f64, f64, BarrierKind)] = &[
    (
        "main_straight_right",
        0.0,
        590.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    (
        "rettifilo_right",
        590.0,
        720.0,
        16.0,
        BarrierKind::ConcreteWall,
    ),
    (
        "curva_grande_approach_right",
        720.0,
        940.0,
        14.0,
        BarrierKind::Guardrail,
    ),
    (
        "curva_grande_right",
        940.0,
        1480.0,
        14.0,
        BarrierKind::Guardrail,
    ),
    (
        "t3_t4_straight_right",
        1480.0,
        1790.0,
        14.0,
        BarrierKind::Guardrail,
    ),
    ("roggia_right", 1790.0, 1930.0, 16.0, BarrierKind::Guardrail),
    (
        "lesmo_approach_right",
        1930.0,
        2180.0,
        14.0,
        BarrierKind::Guardrail,
    ),
    (
        "lesmo_1_right",
        2180.0,
        2350.0,
        16.0,
        BarrierKind::Guardrail,
    ),
    (
        "lesmo_link_right",
        2350.0,
        2540.0,
        14.0,
        BarrierKind::Guardrail,
    ),
    (
        "lesmo_2_right",
        2540.0,
        2660.0,
        16.0,
        BarrierKind::Guardrail,
    ),
    (
        "serraglio_right",
        2660.0,
        3590.0,
        14.0,
        BarrierKind::Guardrail,
    ),
    ("ascari_right", 3590.0, 3900.0, 18.0, BarrierKind::Guardrail),
    (
        "back_straight_right",
        3900.0,
        4790.0,
        14.0,
        BarrierKind::Guardrail,
    ),
    (
        "parabolica_right",
        4790.0,
        5270.0,
        16.0,
        BarrierKind::Guardrail,
    ),
    (
        "main_straight_exit_right",
        5270.0,
        f64::NAN,
        12.0,
        BarrierKind::Guardrail,
    ),
];

/// Scenery anchors for the 3D view: kind, label, station, signed lateral
/// offset in metres (+ left, − right). Estimated positions and kinds.
const SCENERY: &[(SceneryKind, &str, f64, f64)] = &[
    (SceneryKind::Grandstand, "main_grandstand_1", 230.0, -26.0),
    (SceneryKind::Grandstand, "main_grandstand_2", 420.0, -26.0),
    (SceneryKind::PitBuilding, "pit_building", 5570.0, 20.0),
    (SceneryKind::StartGantry, "start_finish_gantry", 0.0, 0.0),
    (SceneryKind::Grandstand, "rettifilo_grandstand", 620.0, 24.0),
    (
        SceneryKind::Grandstand,
        "curva_grande_grandstand",
        1150.0,
        34.0,
    ),
    (
        SceneryKind::TreeCluster,
        "curva_grande_park_1",
        900.0,
        -32.0,
    ),
    (
        SceneryKind::TreeCluster,
        "curva_grande_park_2",
        1320.0,
        36.0,
    ),
    (SceneryKind::Grandstand, "roggia_grandstand", 1850.0, -22.0),
    (SceneryKind::Grandstand, "lesmo_grandstand", 2270.0, 30.0),
    (SceneryKind::TreeCluster, "lesmo_park_1", 2480.0, -30.0),
    (SceneryKind::TreeCluster, "lesmo_park_2", 2780.0, 34.0),
    (SceneryKind::TreeCluster, "serraglio_park_1", 3180.0, -30.0),
    (SceneryKind::Grandstand, "ascari_grandstand", 3740.0, 34.0),
    (SceneryKind::TreeCluster, "ascari_park_1", 4180.0, 35.0),
    (
        SceneryKind::TreeCluster,
        "back_straight_park_1",
        4450.0,
        -30.0,
    ),
    (
        SceneryKind::Grandstand,
        "parabolica_grandstand",
        4980.0,
        38.0,
    ),
    (SceneryKind::TreeCluster, "parabolica_park_1", 4750.0, -32.0),
    (SceneryKind::MarshalPost, "marshal_t1", 600.0, -14.0),
    (SceneryKind::MarshalPost, "marshal_roggia", 1810.0, 18.0),
    (SceneryKind::MarshalPost, "marshal_lesmo", 2550.0, -14.0),
    (SceneryKind::MarshalPost, "marshal_ascari", 3610.0, 18.0),
    (
        SceneryKind::MarshalPost,
        "marshal_parabolica",
        4810.0,
        -16.0,
    ),
    (SceneryKind::BigScreen, "big_screen_t1", 730.0, 22.0),
    (SceneryKind::BigScreen, "big_screen_ascari", 3910.0, -22.0),
];

/// Per-section source labels; the pack states which values are sourced and
/// which are estimated.
const FIELD_SOURCES: &[(&str, &str)] = &[
    (
        "centerline",
        "OpenStreetMap relation 284565 via Overpass API, spline resampled by one30r-track-import (ODbL 1.0)",
    ),
    (
        "start_finish",
        "OpenStreetMap relation 284565 node 1828499259 (member role=start/finish)",
    ),
    (
        "sectors",
        "estimated: hand-placed timing boundaries; sector 1 ends before Roggia, sector 2 ends after Ascari",
    ),
    (
        "corners",
        "estimated: entry/apex/exit stations placed by hand from the OpenStreetMap centreline shape; corner names are public circuit names",
    ),
    (
        "width_profile",
        "estimated: hand-authored track half-widths; the TUM racetrack database was not used",
    ),
    (
        "elevation_profile",
        "estimated: hand-tuned curve spanning the published ~12.8 m elevation change; not surveyed",
    ),
    (
        "grid_slots",
        "estimated: 20 staggered grid slots on the main straight before the start/finish line",
    ),
    (
        "pit_lane",
        "estimated: hand-authored pit entry, exit, lane path and 20 boxes; 80 km/h limit follows the 2026 pit-lane rule",
    ),
    (
        "straight_mode_zones",
        "sourced placement from 2026 Italian Grand Prix track-map reporting (start/finish, T3-4, T7-8, T10-11); station boundaries estimated",
    ),
    (
        "overtake",
        "sourced placement from 2026 Italian Grand Prix track-map reporting (detection before Turn 11, activation on Turn 11 exit); exact stations estimated",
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
        "estimated: computed by one30r-track-author as a minimum-curvature elastic band within the track width minus 0.6 m",
    ),
    (
        "racing_line_speed_profile",
        "estimated: computed from the racing line curvature with assumed acceleration limits; not telemetry",
    ),
    (
        "scenery_anchors",
        "estimated: hand-placed scenery anchors for the 3D view",
    ),
    ("features", "none: the Monza layout has no bridge or tunnel"),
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

/// Builds the production Monza pack from the draft centreline and the curated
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
            "The centreline is closed and starts at the start/finish line at (0, 0); the closing segment from the last point back to the first is implicit.".to_string(),
            "s is arc length in metres from the start/finish line and wraps at the lap length.".to_string(),
            "Heading is measured in degrees from +x (east) towards +z (north).".to_string(),
            "Monza runs clockwise seen from above: the signed area in the x-z plane is negative and right-hand corners dominate.".to_string(),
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
        .map(|&(turns, name, entry_s_m, apex_s_m, exit_s_m)| Corner {
            turns: turns.to_string(),
            name: name.to_string(),
            entry_s_m,
            apex_s_m,
            exit_s_m,
        })
        .collect();

    let width_profile = WidthProfile {
        source:
            "estimated: hand-authored track half-widths; the TUM racetrack database was not used"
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
        source: "estimated: hand-tuned curve spanning the published ~12.8 m elevation change; not surveyed"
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
    let [detection_x, detection_z] = point_at(&samples, OVERTAKE_DETECTION_M, 0.0);
    let [activation_x, activation_z] = point_at(&samples, OVERTAKE_ACTIVATION_M, 0.0);

    let straight_mode_zones: Vec<Zone> = STRAIGHT_MODE_ZONES
        .iter()
        .map(|&(name, start_s_m, end_s_m)| Zone {
            name: name.to_string(),
            start_s_m,
            end_s_m,
        })
        .collect();

    let overtake = Overtake {
        detection_s_m: OVERTAKE_DETECTION_M,
        detection_x,
        detection_z,
        activation_s_m: OVERTAKE_ACTIVATION_M,
        activation_x,
        activation_z,
    };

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
        authoring_tool: format!("one30r-track-author {}", env!("CARGO_PKG_VERSION")),
        draft: "data/tracks/drafts/monza.json".to_string(),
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
    let entry_s_m = 5330.0;
    let exit_s_m = 120.0;
    let on_track_lateral_m = 3.0;
    let ramp_in_end = 5450.0;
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
            let s_m = round_to(5480.0 + 11.5 * index as f64, 2);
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
