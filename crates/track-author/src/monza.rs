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

use engine::track::BarrierKind;
use engine::track::CenterlineSamples;
use engine::track::Direction;
use engine::track::PitBox;
use engine::track::PitLane;
use engine::track::RunOffSurface;
use engine::track::SceneryKind;
use engine::track::Side;
use engine::track::TrackPack;

use crate::Draft;
use crate::pack;
use crate::pack::PackMeta;
use crate::pack::point_at;

/// Pits and grid sit on the left of the main straight.
const PIT_LANE_OFFSET_M: f64 = 11.5;
/// 2026 pit-lane speed limit, in km/h (80 km/h at Monza).
const PIT_SPEED_LIMIT_KMH: f64 = 80.0;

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
        "OpenStreetMap relation 284565 via Overpass API, spline resampled by track-import (ODbL 1.0)",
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
    ("features", "none: the Monza layout has no bridge or tunnel"),
];

const META: PackMeta = PackMeta {
    draft_path: "data/tracks/drafts/monza.json",
    direction: Direction::Clockwise,
    geometry_notes: &[
        "Monza runs clockwise seen from above: the signed area in the x-z plane is negative and right-hand corners dominate.",
    ],
    sector_1_end_m: SECTOR_1_END_M,
    sector_2_end_m: SECTOR_2_END_M,
    corners: CORNERS,
    width_source: "estimated: hand-authored track half-widths; the TUM racetrack database was not used",
    width_anchors: WIDTH_ANCHORS,
    elevation_source: "estimated: hand-tuned curve spanning the published ~12.8 m elevation change; not surveyed",
    elevation_published_range_m: ELEVATION_PUBLISHED_RANGE_M,
    elevation_anchors: ELEVATION_ANCHORS,
    zones: STRAIGHT_MODE_ZONES,
    overtake_detection_m: OVERTAKE_DETECTION_M,
    overtake_activation_m: OVERTAKE_ACTIVATION_M,
    kerbs: KERBS,
    run_off: RUN_OFF,
    barriers_left: BARRIERS_LEFT,
    barriers_right: BARRIERS_RIGHT,
    scenery: SCENERY,
    field_sources: FIELD_SOURCES,
    bridges: &[],
    tunnels: &[],
};

/// Builds the production Monza pack from the draft centreline and the curated
/// metadata in this module.
pub fn build(draft: &Draft) -> TrackPack {
    pack::build(draft, &META, build_pit_lane)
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

fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    let rounded = (value * factor).round() / factor;
    if rounded == 0.0 { 0.0 } else { rounded }
}
