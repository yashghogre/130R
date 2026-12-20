//! Curated Suzuka metadata and pack assembly.
//!
//! Sourced from the reviewed OpenStreetMap draft: the closed main-course
//! centreline (40 ways), the start/finish node and the OSM provenance. Sourced
//! from 2026 FIA / Formula 1 Japanese Grand Prix circuit data: the three
//! sector lengths (2.184 km, 2.526 km, 1.097 km), the two Straight Mode zones
//! (the start/finish straight from 100 m after Turn 18, and the T14–T15 back
//! straight from 70 m after Turn 14) and the Overtake Mode placement
//! (detection at Turn 17 exit, activation at the Turn 18 apex). The overpass
//! location comes from OpenStreetMap way 175231434 (`bridge=yes`, `layer=1`).
//!
//! Everything else is estimated: hand-authored for 130R from the centreline
//! shape and the published ~40.4 m elevation range, or computed by the tool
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

/// Pits and grid sit on the right of the main straight (negative lateral).
const PIT_LANE_OFFSET_M: f64 = 13.5;
/// 2026 pit-lane speed limit, in km/h (80 km/h at Suzuka).
const PIT_SPEED_LIMIT_KMH: f64 = 80.0;
/// Pit lane leaves the track near the end of Turn 18, in metres.
const PIT_ENTRY_M: f64 = 5593.0;
/// Pit lane rejoins the track before Turn 1, in metres.
const PIT_EXIT_M: f64 = 630.0;
/// Pit box 1 station on the main straight, in metres.
const PIT_BOX_1_M: f64 = 60.0;
/// Distance between consecutive pit boxes, in metres.
const PIT_BOX_SPACING_M: f64 = 11.5;
/// Pit lane lateral profile before the start/finish wrap: station, signed
/// lateral offset in metres. Estimated from OpenStreetMap way 120917578
/// (Pit Lane, ODbL 1.0): the lane diverges from the right edge of Turn 18,
/// runs about 13.5 m right of the centreline past the pits and rejoins before
/// Turn 1. The first anchor is the on-track entry point.
const PIT_LANE_BEFORE_WRAP: &[(f64, f64)] = &[
    (PIT_ENTRY_M, 0.0),
    (5610.0, -1.8),
    (5633.0, -4.5),
    (5685.0, -11.5),
    (5720.0, -13.3),
];

/// Pit lane lateral profile after the start/finish wrap: offset past the line
/// in metres, signed lateral offset in metres. The lane holds its offset until
/// about 416 m, then rejoins the track at the exit station.
const PIT_LANE_AFTER_WRAP: &[(f64, f64)] = &[
    (8.0, -13.5),
    (144.0, -14.2),
    (416.0, -14.8),
    (456.0, -13.6),
    (500.0, -10.7),
    (568.0, -5.8),
    (600.0, -3.7),
    (PIT_EXIT_M, -1.8),
];

/// Track half-widths (s, left, right) in metres. Estimated from the centreline
/// shape and the published 10–14 m track width: about 15 m on the main
/// straight, about 13 m through the Esses, 11 m through Degner and 12–14 m
/// through the hairpin, 200R, Spoon, the back straight and 130R.
const WIDTH_ANCHORS: &[(f64, f64, f64)] = &[
    (0.0, 7.5, 7.5),
    (630.0, 7.5, 7.5),
    (700.0, 7.5, 7.5),
    (900.0, 7.0, 7.0),
    (1010.0, 6.5, 6.5),
    (1130.0, 6.5, 6.5),
    (1450.0, 6.0, 6.0),
    (1730.0, 6.0, 6.0),
    (1850.0, 6.5, 6.5),
    (2230.0, 6.5, 6.5),
    (2330.0, 6.0, 6.0),
    (2380.0, 5.5, 5.5),
    (2550.0, 5.5, 5.5),
    (2650.0, 6.0, 6.0),
    (2900.0, 6.0, 6.0),
    (2988.0, 7.0, 7.0),
    (3060.0, 6.5, 6.5),
    (3720.0, 6.5, 6.5),
    (3824.0, 6.0, 6.0),
    (4050.0, 6.0, 6.0),
    (4190.0, 6.5, 6.5),
    (4300.0, 7.0, 7.0),
    (4966.0, 7.0, 7.0),
    (4975.0, 6.5, 6.5),
    (5015.0, 6.5, 6.5),
    (5022.0, 7.0, 7.0),
    (5130.0, 7.0, 7.0),
    (5410.0, 6.5, 6.5),
    (5470.0, 6.0, 6.0),
    (5560.0, 6.0, 6.0),
    (5650.0, 7.0, 7.0),
    (5760.0, 7.5, 7.5),
];

/// Elevation anchors (s, y) in metres before the closing anchor at the lap
/// length. Hand-tuned to span the published ~40.4 m elevation change: the low
/// point sits between Turns 1 and 2 (about 0.78 km) and the high point just
/// out of Spoon (about 4.19 km), as published elevation profiles describe.
/// At the overpass (s = 4994.5 m over the Degner–hairpin section at
/// s = 2614.5 m) the back straight is about 7.5 m above the road below.
/// Not a survey.
const ELEVATION_ANCHORS: &[(f64, f64)] = &[
    (0.0, 39.0),
    (300.0, 33.0),
    (560.0, 27.0),
    (700.0, 23.5),
    (780.0, 18.0),
    (1000.0, 20.0),
    (1180.0, 22.5),
    (1290.0, 25.0),
    (1450.0, 28.0),
    (1660.0, 31.5),
    (1850.0, 34.0),
    (2200.0, 37.5),
    (2364.0, 40.0),
    (2525.0, 41.5),
    (2614.0, 42.5),
    (2850.0, 43.5),
    (2988.0, 44.5),
    (3400.0, 47.0),
    (3824.0, 51.0),
    (4045.0, 56.0),
    (4190.0, 58.4),
    (4500.0, 56.0),
    (4700.0, 53.0),
    (4994.0, 50.0),
    (5100.0, 48.5),
    (5200.0, 47.8),
    (5340.0, 45.5),
    (5420.0, 44.0),
    (5530.0, 42.0),
    (5660.0, 40.5),
    (5760.0, 39.6),
];

/// Published Suzuka elevation change, in metres.
const ELEVATION_PUBLISHED_RANGE_M: f64 = 40.4;
/// End of sector 1 in metres. 2026 FIA sector 1 is 2.184 km and finishes
/// about 110 m before Turn 8 (Degner 1).
const SECTOR_1_END_M: f64 = 2184.0;
/// End of sector 2 in metres. 2026 FIA sector 2 is 2.526 km and finishes
/// about 270 m before Turn 15 (130R); sector 3 is the remaining 1.097 km.
const SECTOR_2_END_M: f64 = 4710.0;

/// Corner complexes: turn label, public corner name, entry/apex/exit stations
/// in metres. Estimated by hand from the centreline shape and the OpenStreetMap
/// corner way boundaries.
const CORNERS: &[(&str, &str, f64, f64, f64)] = &[
    ("T1-2", "First Curve", 700.0, 900.0, 1010.0),
    ("T3", "S Curves", 1124.0, 1180.0, 1225.0),
    ("T4", "S Curves", 1240.0, 1290.0, 1360.0),
    ("T5", "S Curves", 1384.0, 1450.0, 1525.0),
    ("T6", "Gyaku Bank", 1540.0, 1650.0, 1730.0),
    ("T7", "Nippo Corner", 1764.0, 1960.0, 2200.0),
    ("T8", "Degner 1", 2328.0, 2364.0, 2408.0),
    ("T9", "Degner 2", 2480.0, 2524.0, 2570.0),
    ("T10", "Turn 10", 2800.0, 2848.0, 2892.0),
    ("T11", "Hairpin", 2928.0, 2988.0, 3052.0),
    ("T12", "200R", 3150.0, 3280.0, 3710.0),
    ("T13-14", "Spoon Curve", 3824.0, 4045.0, 4180.0),
    ("T15", "130R", 4996.0, 5045.0, 5110.0),
    ("T16", "Casio Triangle", 5410.0, 5449.0, 5486.0),
    ("T17", "Casio Triangle", 5493.0, 5517.0, 5560.0),
    ("T18", "Last Curve", 5565.0, 5620.0, 5760.0),
];

/// Straight Mode zones (name, start, end) in metres, in lap order by start.
/// The 2026 FIA / Formula 1 Japanese GP data designates two zones: the
/// start/finish straight (which wraps past s = 0; it starts once Turn 18 opens
/// out and ends at Turn 1) and the T14–T15 back straight from Spoon to 130R
/// (from 70 m after Turn 14 to the 130R braking point). Station boundaries are
/// estimated from the centreline shape.
const STRAIGHT_MODE_ZONES: &[(&str, f64, f64)] = &[
    ("t14_t15_back_straight", 4200.0, 4990.0),
    ("start_finish", 5730.0, 688.0),
];

/// Overtake detection at the exit of Turn 17, in metres.
const OVERTAKE_DETECTION_M: f64 = 5550.0;
/// Overtake activation at the apex of Turn 18, in metres.
const OVERTAKE_ACTIVATION_M: f64 = 5620.0;

/// Kerbs: corner label, start, end, side, width in metres. Estimated.
const KERBS: &[(&str, f64, f64, Side, f64)] = &[
    ("T2", 960.0, 1005.0, Side::Left, 1.2),
    ("T3", 1140.0, 1215.0, Side::Left, 1.2),
    ("T5", 1410.0, 1510.0, Side::Left, 1.2),
    ("T7", 1800.0, 1950.0, Side::Left, 1.4),
    ("T8", 2380.0, 2410.0, Side::Left, 1.2),
    ("T9", 2540.0, 2570.0, Side::Left, 1.2),
    ("T11", 2960.0, 3020.0, Side::Left, 1.4),
    ("T13-14", 3900.0, 4080.0, Side::Left, 1.4),
    ("T15", 5025.0, 5090.0, Side::Left, 1.4),
    ("T16", 5455.0, 5485.0, Side::Left, 1.2),
    ("T17", 5495.0, 5555.0, Side::Left, 1.4),
    ("T18", 5720.0, 5760.0, Side::Left, 1.2),
    ("T1", 720.0, 820.0, Side::Right, 1.2),
    ("T2", 880.0, 970.0, Side::Right, 1.2),
    ("T4", 1255.0, 1350.0, Side::Right, 1.2),
    ("T6", 1550.0, 1700.0, Side::Right, 1.2),
    ("T8", 2335.0, 2400.0, Side::Right, 1.2),
    ("T9", 2490.0, 2560.0, Side::Right, 1.2),
    ("T10", 2810.0, 2880.0, Side::Right, 1.2),
    ("T12", 3220.0, 3400.0, Side::Right, 1.2),
    ("T16", 5420.0, 5480.0, Side::Right, 1.4),
    ("T17", 5530.0, 5560.0, Side::Right, 1.2),
    ("T18", 5580.0, 5700.0, Side::Right, 1.2),
];

/// Run-off areas: corner, start, end, side, surface, width in metres.
/// Estimated placement and widths.
const RUN_OFF: &[(&str, f64, f64, Side, RunOffSurface, f64)] = &[
    (
        "T1-2",
        700.0,
        1010.0,
        Side::Left,
        RunOffSurface::Asphalt,
        16.0,
    ),
    (
        "T4",
        1245.0,
        1355.0,
        Side::Left,
        RunOffSurface::Asphalt,
        10.0,
    ),
    (
        "T6",
        1545.0,
        1720.0,
        Side::Left,
        RunOffSurface::Asphalt,
        10.0,
    ),
    (
        "T8",
        2330.0,
        2410.0,
        Side::Left,
        RunOffSurface::Gravel,
        10.0,
    ),
    (
        "T9",
        2480.0,
        2575.0,
        Side::Left,
        RunOffSurface::Gravel,
        12.0,
    ),
    (
        "T10",
        2800.0,
        2892.0,
        Side::Left,
        RunOffSurface::Asphalt,
        8.0,
    ),
    (
        "T12",
        3300.0,
        3710.0,
        Side::Left,
        RunOffSurface::Asphalt,
        10.0,
    ),
    (
        "T16",
        5415.0,
        5485.0,
        Side::Left,
        RunOffSurface::Asphalt,
        12.0,
    ),
    (
        "T18",
        5570.0,
        5700.0,
        Side::Left,
        RunOffSurface::Asphalt,
        10.0,
    ),
    (
        "T3",
        1130.0,
        1225.0,
        Side::Right,
        RunOffSurface::Gravel,
        8.0,
    ),
    (
        "T5",
        1390.0,
        1525.0,
        Side::Right,
        RunOffSurface::Gravel,
        8.0,
    ),
    (
        "T7",
        1900.0,
        2200.0,
        Side::Right,
        RunOffSurface::Gravel,
        8.0,
    ),
    (
        "T11",
        2925.0,
        3060.0,
        Side::Right,
        RunOffSurface::Gravel,
        16.0,
    ),
    (
        "T13-14",
        3830.0,
        4180.0,
        Side::Right,
        RunOffSurface::Asphalt,
        12.0,
    ),
    (
        "T15",
        5025.0,
        5130.0,
        Side::Right,
        RunOffSurface::Gravel,
        14.0,
    ),
    (
        "T17",
        5490.0,
        5560.0,
        Side::Right,
        RunOffSurface::Asphalt,
        8.0,
    ),
];

/// Left-side barriers covering the lap in order; the final segment ends at the
/// exact lap length. Offsets are estimated distances from the centreline.
const BARRIERS_LEFT: &[(&str, f64, f64, f64, BarrierKind)] = &[
    (
        "main_straight_left",
        0.0,
        560.0,
        10.0,
        BarrierKind::Guardrail,
    ),
    (
        "t1_approach_left",
        560.0,
        700.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    ("t1_t2_left", 700.0, 1010.0, 16.0, BarrierKind::ConcreteWall),
    ("t2_exit_left", 1010.0, 1130.0, 11.0, BarrierKind::Guardrail),
    (
        "s_curves_t3_left",
        1130.0,
        1240.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    (
        "s_curves_t4_left",
        1240.0,
        1360.0,
        14.0,
        BarrierKind::TyreBarrier,
    ),
    (
        "s_curves_t5_left",
        1360.0,
        1530.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    (
        "s_curves_t6_left",
        1530.0,
        1760.0,
        14.0,
        BarrierKind::TyreBarrier,
    ),
    (
        "t7_dunlop_left",
        1760.0,
        2230.0,
        13.0,
        BarrierKind::ConcreteWall,
    ),
    (
        "degner_approach_left",
        2230.0,
        2330.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    (
        "degner_1_left",
        2330.0,
        2410.0,
        15.0,
        BarrierKind::TyreBarrier,
    ),
    (
        "degner_link_left",
        2410.0,
        2480.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    (
        "degner_2_left",
        2480.0,
        2580.0,
        16.0,
        BarrierKind::TyreBarrier,
    ),
    (
        "underpass_left",
        2580.0,
        2800.0,
        11.0,
        BarrierKind::ConcreteWall,
    ),
    ("t10_left", 2800.0, 2900.0, 11.0, BarrierKind::Guardrail),
    (
        "hairpin_left",
        2900.0,
        3060.0,
        18.0,
        BarrierKind::ConcreteWall,
    ),
    (
        "hairpin_exit_left",
        3060.0,
        3160.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    (
        "t12_200r_left",
        3160.0,
        3720.0,
        13.0,
        BarrierKind::Guardrail,
    ),
    (
        "spoon_approach_left",
        3720.0,
        3820.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("spoon_left", 3820.0, 4190.0, 16.0, BarrierKind::TyreBarrier),
    (
        "back_straight_left",
        4190.0,
        4966.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    (
        "bridge_parapet_left",
        4966.0,
        5022.0,
        8.6,
        BarrierKind::ConcreteWall,
    ),
    (
        "t15_130r_left",
        5022.0,
        5130.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    (
        "chicane_approach_left",
        5130.0,
        5410.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t16_left", 5410.0, 5486.0, 13.0, BarrierKind::TyreBarrier),
    ("t16_t17_left", 5486.0, 5560.0, 10.0, BarrierKind::Guardrail),
    ("t18_left", 5560.0, 5760.0, 14.0, BarrierKind::TyreBarrier),
    (
        "main_straight_entry_left",
        5760.0,
        f64::NAN,
        10.0,
        BarrierKind::Guardrail,
    ),
];

/// Right-side barriers covering the lap in order; the final segment ends at
/// the exact lap length. Offsets are estimated distances from the centreline.
const BARRIERS_RIGHT: &[(&str, f64, f64, f64, BarrierKind)] = &[
    ("pit_wall_after_line", 0.0, 630.0, 9.0, BarrierKind::PitWall),
    ("pit_exit_right", 630.0, 690.0, 10.5, BarrierKind::Guardrail),
    ("t1_t2_right", 690.0, 1010.0, 14.0, BarrierKind::TyreBarrier),
    (
        "t2_exit_right",
        1010.0,
        1130.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    (
        "s_curves_t3_right",
        1130.0,
        1240.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    (
        "s_curves_t4_right",
        1240.0,
        1360.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    (
        "s_curves_t5_right",
        1360.0,
        1530.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    (
        "s_curves_t6_right",
        1530.0,
        1760.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    (
        "t7_dunlop_right",
        1760.0,
        2230.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    (
        "degner_approach_right",
        2230.0,
        2330.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    (
        "degner_1_right",
        2330.0,
        2410.0,
        10.0,
        BarrierKind::Guardrail,
    ),
    (
        "degner_link_right",
        2410.0,
        2480.0,
        10.0,
        BarrierKind::Guardrail,
    ),
    (
        "degner_2_right",
        2480.0,
        2580.0,
        10.0,
        BarrierKind::Guardrail,
    ),
    (
        "underpass_right",
        2580.0,
        2800.0,
        10.0,
        BarrierKind::Guardrail,
    ),
    ("t10_right", 2800.0, 2900.0, 10.0, BarrierKind::Guardrail),
    (
        "hairpin_right",
        2900.0,
        3060.0,
        15.0,
        BarrierKind::TyreBarrier,
    ),
    (
        "hairpin_exit_right",
        3060.0,
        3160.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    (
        "t12_200r_right",
        3160.0,
        3720.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    (
        "spoon_approach_right",
        3720.0,
        3820.0,
        11.0,
        BarrierKind::Guardrail,
    ),
    ("spoon_right", 3820.0, 4190.0, 12.0, BarrierKind::Guardrail),
    (
        "back_straight_right",
        4190.0,
        4966.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    (
        "bridge_parapet_right",
        4966.0,
        5022.0,
        8.6,
        BarrierKind::ConcreteWall,
    ),
    (
        "t15_130r_right",
        5022.0,
        5130.0,
        15.0,
        BarrierKind::TyreBarrier,
    ),
    (
        "chicane_approach_right",
        5130.0,
        5410.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t16_right", 5410.0, 5486.0, 13.0, BarrierKind::TyreBarrier),
    (
        "t16_t17_right",
        5486.0,
        5560.0,
        10.0,
        BarrierKind::Guardrail,
    ),
    (
        "pit_wall_before_line",
        5560.0,
        f64::NAN,
        9.0,
        BarrierKind::PitWall,
    ),
];

/// Scenery anchors for the 3D view: kind, label, station, signed lateral
/// offset in metres (+ left, − right). Estimated positions and kinds, sited
/// from the general layout of the OpenStreetMap stands and pit building.
const SCENERY: &[(SceneryKind, &str, f64, f64)] = &[
    (SceneryKind::StartGantry, "start_finish_gantry", 0.0, 0.0),
    (SceneryKind::PitBuilding, "pit_building", 170.0, -24.0),
    (SceneryKind::Grandstand, "main_grandstand_v2", 156.0, 30.0),
    (SceneryKind::Grandstand, "main_grandstand_v1", 268.0, 24.0),
    (SceneryKind::Grandstand, "main_grandstand_vip", 296.0, 38.0),
    (SceneryKind::Grandstand, "main_grandstand_a1", 492.0, 24.0),
    (
        SceneryKind::Grandstand,
        "final_corner_grandstand_q1",
        5617.0,
        30.0,
    ),
    (
        SceneryKind::Grandstand,
        "final_corner_grandstand_q2",
        5590.0,
        42.0,
    ),
    (
        SceneryKind::Grandstand,
        "final_corner_grandstand_r",
        5697.0,
        36.0,
    ),
    (
        SceneryKind::Grandstand,
        "final_corner_grandstand_s",
        5773.0,
        36.0,
    ),
    (SceneryKind::Grandstand, "s_curves_grandstand", 1420.0, 28.0),
    (SceneryKind::TreeCluster, "s_curves_park_1", 1190.0, -30.0),
    (SceneryKind::TreeCluster, "s_curves_park_2", 1690.0, -32.0),
    (SceneryKind::TreeCluster, "infield_park_1", 2100.0, -34.0),
    (SceneryKind::Grandstand, "degner_grandstand", 2450.0, 26.0),
    (SceneryKind::TreeCluster, "hairpin_park_1", 3230.0, 34.0),
    (SceneryKind::Grandstand, "hairpin_grandstand", 2990.0, -30.0),
    (SceneryKind::BigScreen, "big_screen_hairpin", 3060.0, -26.0),
    (SceneryKind::TreeCluster, "infield_park_2", 3520.0, 34.0),
    (SceneryKind::TreeCluster, "spoon_park_1", 3730.0, -34.0),
    (SceneryKind::Grandstand, "spoon_grandstand", 4030.0, 30.0),
    (
        SceneryKind::Grandstand,
        "crossover_grandstand",
        4860.0,
        -28.0,
    ),
    (SceneryKind::TreeCluster, "crossover_park_1", 5030.0, -34.0),
    (SceneryKind::Grandstand, "130r_grandstand", 5060.0, -30.0),
    (SceneryKind::BigScreen, "big_screen_130r", 5160.0, 24.0),
    (SceneryKind::TreeCluster, "chicane_park_1", 5360.0, 32.0),
    (SceneryKind::Grandstand, "chicane_grandstand", 5470.0, 28.0),
    (SceneryKind::MarshalPost, "marshal_t1", 700.0, -18.0),
    (SceneryKind::MarshalPost, "marshal_t7", 1900.0, 18.0),
    (SceneryKind::MarshalPost, "marshal_degner", 2350.0, -18.0),
    (SceneryKind::MarshalPost, "marshal_hairpin", 2925.0, 22.0),
    (SceneryKind::MarshalPost, "marshal_spoon", 4180.0, 20.0),
    (SceneryKind::MarshalPost, "marshal_crossover", 4950.0, 18.0),
    (SceneryKind::MarshalPost, "marshal_130r", 5045.0, 16.0),
    (SceneryKind::MarshalPost, "marshal_chicane", 5420.0, -18.0),
    (SceneryKind::MarshalPost, "marshal_t12", 3250.0, -18.0),
];

/// Per-section source labels; the pack states which values are sourced and
/// which are estimated.
const FIELD_SOURCES: &[(&str, &str)] = &[
    (
        "centerline",
        "OpenStreetMap main-course way list (40 ways) via Overpass API, spline resampled by track-import (ODbL 1.0)",
    ),
    (
        "start_finish",
        "OpenStreetMap way 183391665 node 311839292 (middle node of the main-straight way); confirmed against 2026 FIA circuit data sector lengths (2.184 km, 2.526 km, 1.097 km), which place the line within about 50 m of this node",
    ),
    (
        "sectors",
        "sourced lengths from 2026 FIA Japanese Grand Prix circuit data (sector 1 2.184 km ending about 110 m before Turn 8, sector 2 2.526 km ending about 270 m before Turn 15, sector 3 1.097 km); boundaries placed at 2184 m and 4710 m on the centreline (estimated within a few tens of metres)",
    ),
    (
        "corners",
        "estimated: entry/apex/exit stations placed by hand from the OpenStreetMap centreline shape and corner way boundaries; corner names are public circuit names",
    ),
    (
        "width_profile",
        "estimated: hand-authored track half-widths (10-15 m total width); the TUM racetrack database was not used",
    ),
    (
        "elevation_profile",
        "estimated: hand-tuned curve spanning the published ~40.4 m elevation change (low point between Turns 1 and 2, high point just out of Spoon); not surveyed",
    ),
    (
        "grid_slots",
        "estimated: 20 staggered grid slots on the main straight before the start/finish line",
    ),
    (
        "pit_lane",
        "estimated from OpenStreetMap way 120917578 (Pit Lane, ODbL 1.0): right-hand side, entry near the end of Turn 18, exit before Turn 1, 20 boxes on the main straight; 80 km/h limit follows the 2026 pit-lane rule",
    ),
    (
        "straight_mode_zones",
        "sourced placement from 2026 FIA / Formula 1 Japanese Grand Prix circuit data: two zones, the start/finish straight (from 100 m after Turn 18) and the T14-T15 back straight from Spoon to 130R (from 70 m after Turn 14); station boundaries estimated",
    ),
    (
        "overtake",
        "sourced placement from 2026 FIA / Formula 1 Japanese Grand Prix circuit data (detection at the exit of Turn 17, activation at the apex of Turn 18); exact stations estimated",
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
        "estimated: hand-placed scenery anchors for the 3D view, sited from the OpenStreetMap stand and pit-building layout",
    ),
    (
        "features",
        "sourced location: OpenStreetMap way 175231434 (bridge=yes, layer=1) carries the back straight over the Degner-hairpin section; deck boundaries and 5.0 m clearance estimated",
    ),
];

/// The overpass where the back straight (s about 4994.5 m) crosses about
/// 7.5 m above the section between Degner 2 and the hairpin (s about
/// 2614.5 m). Deck boundaries and clearance are estimated around the OSM
/// bridge way.
const BRIDGES: &[(&str, f64, f64, f64)] = &[("crossover_overpass", 4966.0, 5022.0, 5.0)];

const META: PackMeta = PackMeta {
    draft_path: "data/tracks/drafts/suzuka.json",
    direction: Direction::Clockwise,
    geometry_notes: &[
        "Suzuka is a figure of eight: the signed area in the x-z plane is negative (clockwise overall), with the back straight crossing over the Degner-hairpin section on a bridge at about (-689, -164) m.",
    ],
    sector_1_end_m: SECTOR_1_END_M,
    sector_2_end_m: SECTOR_2_END_M,
    corners: CORNERS,
    width_source: "estimated: hand-authored track half-widths (10-15 m total width); the TUM racetrack database was not used",
    width_anchors: WIDTH_ANCHORS,
    elevation_source: "estimated: hand-tuned curve spanning the published ~40.4 m elevation change (low point between Turns 1 and 2, high point just out of Spoon); not surveyed",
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
    bridges: BRIDGES,
    tunnels: &[],
};

/// Builds the production Suzuka pack from the draft centreline and the curated
/// metadata in this module.
pub fn build(draft: &Draft) -> TrackPack {
    pack::build(draft, &META, build_pit_lane)
}

fn pit_lane_lateral(u: f64, length_m: f64) -> f64 {
    let mut anchors: Vec<(f64, f64)> = PIT_LANE_BEFORE_WRAP.to_vec();
    anchors.extend(
        PIT_LANE_AFTER_WRAP
            .iter()
            .map(|&(offset, lateral)| (length_m + offset, lateral)),
    );
    let mut previous = anchors[0];
    for &next in &anchors[1..] {
        if u <= next.0 {
            let span = next.0 - previous.0;
            let t = if span > 0.0 {
                ((u - previous.0) / span).clamp(0.0, 1.0)
            } else {
                0.0
            };
            return previous.1 + (next.1 - previous.1) * t;
        }
        previous = next;
    }
    previous.1
}

fn build_pit_lane(samples: &CenterlineSamples, length_m: f64) -> PitLane {
    let end_unwrapped = length_m + PIT_EXIT_M;
    let span = end_unwrapped - PIT_ENTRY_M;
    let steps = (span / 8.0).ceil() as usize;
    let mut path = Vec::with_capacity(steps + 1);
    for step in 0..=steps {
        let u = PIT_ENTRY_M + span * step as f64 / steps as f64;
        path.push(point_at(
            samples,
            u.rem_euclid(length_m),
            pit_lane_lateral(u, length_m),
        ));
    }
    let boxes: Vec<PitBox> = (0..20)
        .map(|index| {
            let s_m = round_to(PIT_BOX_1_M + PIT_BOX_SPACING_M * index as f64, 2);
            let [x, z] = point_at(samples, s_m, -PIT_LANE_OFFSET_M);
            PitBox {
                slot: (index + 1) as u8,
                s_m,
                x,
                z,
            }
        })
        .collect();
    PitLane {
        entry_s_m: PIT_ENTRY_M,
        exit_s_m: PIT_EXIT_M,
        speed_limit_kmh: PIT_SPEED_LIMIT_KMH,
        side: Side::Right,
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
