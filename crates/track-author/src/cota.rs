//! Curated Circuit of the Americas metadata and pack assembly.
//!
//! Sourced from the reviewed OpenStreetMap draft: the closed centreline of the
//! main loop (30 ways; short course, pit lane, karting and long-lap ways
//! excluded), the provisional start/finish point (kept and confirmed as the
//! middle of the main straight) and the OSM provenance. Sourced from the 2026
//! COTA track data: two Straight Mode zones (the T11–12 back straight and the
//! start/finish zone after Turn 20 into Turn 1) and the Overtake Mode placement
//! (detection out of Turn 20, activation on the start/finish line).
//!
//! Everything else is estimated: hand-authored for 130R from the centreline
//! shape and the published elevation range, or computed by the tool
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
use engine::track::TrackPack;
use engine::track::WidthAnchor;
use engine::track::WidthProfile;
use engine::track::Zone;

use crate::Draft;
use crate::common::{build_boundary, point_at, round_to, signed_area};
use crate::racing_line;

/// Pits and grid sit on the left of the main straight.
const PIT_LANE_OFFSET_M: f64 = 11.5;
/// 2026 pit-lane speed limit, in km/h (80 km/h at COTA).
const PIT_SPEED_LIMIT_KMH: f64 = 80.0;
/// Distance from the start/finish line back to pole position, in metres.
const GRID_POLE_SETBACK_M: f64 = 12.0;
/// Distance between consecutive grid slots along the track, in metres.
const GRID_SLOT_SPACING_M: f64 = 8.0;
/// Lateral offset of each grid slot from the centreline, in metres.
const GRID_SLOT_LATERAL_M: f64 = 2.6;

/// Track half-widths (s, left, right) in metres. Estimated from the centreline
/// shape: the full 15.9 m on the straights and 12.8 m through the tightest
/// parts of the Esses and stadium section.
const WIDTH_ANCHORS: &[(f64, f64, f64)] = &[
    (0.0, 7.95, 7.95),
    (520.0, 7.5, 7.5),
    (600.0, 7.0, 7.0),
    (700.0, 6.6, 6.6),
    (900.0, 6.5, 6.5),
    (1300.0, 6.4, 6.4),
    (1500.0, 6.5, 6.5),
    (1900.0, 6.5, 6.5),
    (2288.0, 6.5, 6.5),
    (2400.0, 7.5, 7.5),
    (3200.0, 7.95, 7.95),
    (3500.0, 7.0, 7.0),
    (3700.0, 6.5, 6.5),
    (4000.0, 6.4, 6.4),
    (4300.0, 6.6, 6.6),
    (4600.0, 6.5, 6.5),
    (4900.0, 6.8, 6.8),
    (5100.0, 7.5, 7.5),
    (5200.0, 7.95, 7.95),
];

/// Elevation anchors (s, y) in metres before the closing anchor at the lap
/// length. Hand-tuned to span the published 40 m range: the climb up the main
/// straight to the Turn 1 crest, the descent through the Esses to Turn 12 and
/// the gentle rise through the stadium section. Not a survey.
const ELEVATION_ANCHORS: &[(f64, f64)] = &[
    (0.0, 19.0),
    (60.0, 21.4),
    (180.0, 28.0),
    (300.0, 35.5),
    (390.0, 40.0),
    (440.0, 39.0),
    (520.0, 35.5),
    (580.0, 32.5),
    (700.0, 27.5),
    (864.0, 23.0),
    (968.0, 20.0),
    (1064.0, 17.5),
    (1284.0, 13.0),
    (1420.0, 10.0),
    (1596.0, 7.0),
    (1676.0, 6.0),
    (1884.0, 4.5),
    (2288.0, 2.0),
    (2500.0, 1.0),
    (3000.0, 0.5),
    (3484.0, 0.0),
    (3700.0, 0.6),
    (3992.0, 1.5),
    (4300.0, 2.8),
    (4600.0, 4.0),
    (4744.0, 5.0),
    (4900.0, 7.0),
    (5044.0, 9.5),
    (5250.0, 11.5),
];

/// Published COTA elevation change (about 31–40 m), in metres.
const ELEVATION_PUBLISHED_RANGE_M: f64 = 40.0;
/// Estimated end of sector 1, at Turn 11 entry, in metres.
const SECTOR_1_END_M: f64 = 2240.0;
/// Estimated end of sector 2, before the Turn 16 stadium section, in metres.
const SECTOR_2_END_M: f64 = 3900.0;

/// Corner complexes: turn label, public corner name, entry/apex/exit stations
/// in metres. Estimated by hand from the centreline shape; the turn numbers
/// follow the OpenStreetMap way names.
const CORNERS: &[(&str, &str, f64, f64, f64)] = &[
    ("T1", "Turn 1", 322.0, 360.0, 404.0),
    ("T2", "Turn 2", 520.0, 580.0, 690.0),
    ("T3", "Turn 3", 832.0, 864.0, 906.0),
    ("T4", "Turn 4", 918.0, 968.0, 1002.0),
    ("T5", "Turn 5", 1010.0, 1064.0, 1094.0),
    ("T6", "Turn 6", 1114.0, 1284.0, 1320.0),
    ("T7", "Turn 7", 1392.0, 1420.0, 1535.0),
    ("T8", "Turn 8", 1540.0, 1596.0, 1652.0),
    ("T9", "Turn 9", 1658.0, 1676.0, 1712.0),
    ("T10", "Turn 10", 1856.0, 1884.0, 1906.0),
    ("T11", "Turn 11", 2240.0, 2288.0, 2324.0),
    ("T12", "Turn 12", 3452.0, 3484.0, 3512.0),
    ("T13", "Turn 13", 3664.0, 3716.0, 3748.0),
    ("T14", "Turn 14", 3772.0, 3808.0, 3832.0),
    ("T15", "Turn 15", 3840.0, 3868.0, 3886.0),
    ("T16", "Turn 16", 3906.0, 3992.0, 4026.0),
    ("T17", "Turn 17", 4168.0, 4200.0, 4330.0),
    ("T18", "Turn 18", 4340.0, 4520.0, 4560.0),
    ("T19", "Turn 19", 4712.0, 4744.0, 4806.0),
    ("T20", "Turn 20", 5012.0, 5044.0, 5090.0),
];

/// Straight Mode zones (name, start, end) in metres, in lap order by start.
/// The 2026 COTA track data designates two zones: the T11–12 back straight
/// and the start/finish zone after Turn 20 into Turn 1 (which wraps past
/// s = 0). Station boundaries are estimated from the corner exits and braking
/// points.
const STRAIGHT_MODE_ZONES: &[(&str, f64, f64)] =
    &[("t11_t12", 2350.0, 3440.0), ("start_finish", 5200.0, 260.0)];

/// Overtake detection point out of Turn 20, in metres.
const OVERTAKE_DETECTION_M: f64 = 5160.0;
/// Overtake activation point on the start/finish line, in metres.
const OVERTAKE_ACTIVATION_M: f64 = 0.0;

/// Left-side kerbs: corner label, start, end, width in metres. Estimated.
const KERBS_LEFT: &[(&str, f64, f64, f64)] = &[
    ("T1", 336.0, 384.0, 1.2),
    ("T2", 600.0, 676.0, 1.2),
    ("T3", 846.0, 882.0, 1.2),
    ("T4", 980.0, 998.0, 1.0),
    ("T5", 1040.0, 1080.0, 1.2),
    ("T6", 1290.0, 1318.0, 1.1),
    ("T7", 1404.0, 1438.0, 1.3),
    ("T8", 1610.0, 1652.0, 1.1),
    ("T9", 1664.0, 1690.0, 1.2),
    ("T10", 1870.0, 1898.0, 1.2),
    ("T11", 2258.0, 2306.0, 1.4),
    ("T12", 3466.0, 3500.0, 1.4),
    ("T13", 3732.0, 3752.0, 1.1),
    ("T14", 3816.0, 3836.0, 1.0),
    ("T15", 3852.0, 3878.0, 1.0),
    ("T16", 3930.0, 4016.0, 1.4),
    ("T17", 4330.0, 4350.0, 1.0),
    ("T18", 4536.0, 4562.0, 1.1),
    ("T19", 4726.0, 4764.0, 1.2),
    ("T20", 5024.0, 5070.0, 1.3),
];

/// Right-side kerbs: corner label, start, end, width in metres. Estimated.
const KERBS_RIGHT: &[(&str, f64, f64, f64)] = &[
    ("T1", 380.0, 408.0, 1.2),
    ("T2", 552.0, 606.0, 1.2),
    ("T3", 876.0, 902.0, 1.0),
    ("T4", 950.0, 986.0, 1.2),
    ("T5", 1074.0, 1090.0, 1.0),
    ("T6", 1150.0, 1210.0, 1.2),
    ("T6", 1260.0, 1310.0, 1.2),
    ("T7", 1428.0, 1535.0, 1.2),
    ("T8", 1560.0, 1630.0, 1.2),
    ("T9", 1684.0, 1708.0, 1.0),
    ("T10", 1892.0, 1906.0, 1.0),
    ("T11", 2300.0, 2330.0, 1.3),
    ("T12", 3494.0, 3516.0, 1.3),
    ("T13", 3690.0, 3740.0, 1.2),
    ("T14", 3790.0, 3822.0, 1.1),
    ("T15", 3870.0, 3890.0, 1.0),
    ("T16", 4008.0, 4032.0, 1.3),
    ("T17", 4180.0, 4250.0, 1.3),
    ("T17", 4280.0, 4330.0, 1.2),
    ("T18", 4390.0, 4530.0, 1.3),
    ("T19", 4756.0, 4790.0, 1.2),
    ("T20", 5062.0, 5088.0, 1.3),
];

/// Left-side run-off: corner, start, end, surface, width in metres. Estimated.
const RUN_OFF_LEFT: &[(&str, f64, f64, RunOffSurface, f64)] = &[
    ("T2", 520.0, 700.0, RunOffSurface::Asphalt, 14.0),
    ("T4", 915.0, 1005.0, RunOffSurface::Asphalt, 8.0),
    ("T6", 1110.0, 1330.0, RunOffSurface::Asphalt, 10.0),
    ("T8", 1535.0, 1660.0, RunOffSurface::Asphalt, 10.0),
    ("T13", 3650.0, 3750.0, RunOffSurface::Asphalt, 10.0),
    ("T14", 3770.0, 3835.0, RunOffSurface::Asphalt, 6.0),
    ("T17-18", 4150.0, 4570.0, RunOffSurface::Asphalt, 16.0),
];

/// Right-side run-off: corner, start, end, surface, width in metres.
/// Estimated.
const RUN_OFF_RIGHT: &[(&str, f64, f64, RunOffSurface, f64)] = &[
    ("T1", 300.0, 420.0, RunOffSurface::Asphalt, 20.0),
    ("T3", 830.0, 910.0, RunOffSurface::Asphalt, 8.0),
    ("T5", 1010.0, 1100.0, RunOffSurface::Asphalt, 8.0),
    ("T7", 1390.0, 1540.0, RunOffSurface::Asphalt, 12.0),
    ("T9", 1655.0, 1715.0, RunOffSurface::Gravel, 10.0),
    ("T10", 1850.0, 1910.0, RunOffSurface::Asphalt, 8.0),
    ("T11", 2210.0, 2340.0, RunOffSurface::Asphalt, 14.0),
    ("T12", 3420.0, 3520.0, RunOffSurface::Asphalt, 15.0),
    ("T15", 3840.0, 3890.0, RunOffSurface::Gravel, 8.0),
    ("T16", 3890.0, 4030.0, RunOffSurface::Asphalt, 12.0),
    ("T19", 4700.0, 4810.0, RunOffSurface::Gravel, 12.0),
    ("T20", 4990.0, 5100.0, RunOffSurface::Asphalt, 14.0),
];

/// Left-side barriers covering the lap in order; the final segment ends at the
/// exact lap length. Offsets are estimated distances from the centreline.
const BARRIERS_LEFT: &[(&str, f64, f64, f64, BarrierKind)] = &[
    ("pit_wall_after_line", 0.0, 150.0, 8.6, BarrierKind::PitWall),
    (
        "t1_approach_left",
        150.0,
        322.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t1_left", 322.0, 410.0, 11.0, BarrierKind::Guardrail),
    ("t1_exit_left", 410.0, 520.0, 12.0, BarrierKind::Guardrail),
    ("t2_left", 520.0, 700.0, 23.5, BarrierKind::Guardrail),
    ("t3_left", 700.0, 910.0, 13.0, BarrierKind::Guardrail),
    ("t4_left", 910.0, 1010.0, 16.5, BarrierKind::Guardrail),
    ("t5_left", 1010.0, 1110.0, 12.0, BarrierKind::Guardrail),
    ("t6_left", 1110.0, 1340.0, 19.0, BarrierKind::Guardrail),
    ("t7_left", 1340.0, 1540.0, 12.0, BarrierKind::Guardrail),
    ("t8_left", 1540.0, 1660.0, 18.5, BarrierKind::Guardrail),
    ("t9_left", 1660.0, 1720.0, 12.0, BarrierKind::Guardrail),
    (
        "t9_straight_left",
        1720.0,
        1850.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t10_left", 1850.0, 1910.0, 12.0, BarrierKind::Guardrail),
    (
        "t10_back_left",
        1910.0,
        2200.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t11_left", 2200.0, 2330.0, 12.0, BarrierKind::Guardrail),
    (
        "back_straight_left",
        2330.0,
        3200.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    (
        "back_straight_late_left",
        3200.0,
        3420.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t12_left", 3420.0, 3520.0, 10.0, BarrierKind::Guardrail),
    (
        "t12_exit_left",
        3520.0,
        3650.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t13_left", 3650.0, 3750.0, 19.0, BarrierKind::Guardrail),
    ("t14_left", 3750.0, 3840.0, 15.0, BarrierKind::Guardrail),
    ("t15_left", 3840.0, 4160.0, 10.0, BarrierKind::Guardrail),
    ("stadium_left", 4160.0, 4570.0, 25.0, BarrierKind::Guardrail),
    ("t19_left", 4570.0, 4890.0, 12.0, BarrierKind::Guardrail),
    ("t20_left", 4890.0, 5090.0, 12.0, BarrierKind::Guardrail),
    (
        "main_straight_left",
        5090.0,
        5250.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    (
        "pit_wall_entry",
        5250.0,
        f64::NAN,
        8.6,
        BarrierKind::PitWall,
    ),
];

/// Right-side barriers covering the lap in order; the final segment ends at
/// the exact lap length. Offsets are estimated distances from the centreline.
const BARRIERS_RIGHT: &[(&str, f64, f64, f64, BarrierKind)] = &[
    (
        "main_straight_right",
        0.0,
        300.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t1_right", 300.0, 420.0, 30.0, BarrierKind::Guardrail),
    ("t1_exit_right", 420.0, 525.0, 12.0, BarrierKind::Guardrail),
    (
        "t2_inside_right",
        525.0,
        700.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    (
        "esses_early_right",
        700.0,
        830.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t3_right", 830.0, 910.0, 17.0, BarrierKind::Guardrail),
    ("t3_exit_right", 910.0, 1010.0, 12.0, BarrierKind::Guardrail),
    ("t5_right", 1010.0, 1100.0, 17.0, BarrierKind::Guardrail),
    (
        "t5_exit_right",
        1100.0,
        1390.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t7_right", 1390.0, 1540.0, 21.0, BarrierKind::Guardrail),
    (
        "t8_inside_right",
        1540.0,
        1655.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t9_right", 1655.0, 1715.0, 18.5, BarrierKind::Guardrail),
    (
        "t10_approach_right",
        1715.0,
        1850.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t10_right", 1850.0, 1910.0, 17.0, BarrierKind::Guardrail),
    (
        "t10_exit_right",
        1910.0,
        2210.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t11_right", 2210.0, 2340.0, 23.0, BarrierKind::Guardrail),
    (
        "back_straight_right",
        2340.0,
        3420.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t12_right", 3420.0, 3520.0, 25.0, BarrierKind::Guardrail),
    (
        "t12_t15_right",
        3520.0,
        3840.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t15_right", 3840.0, 3890.0, 17.0, BarrierKind::Guardrail),
    ("t16_right", 3890.0, 4030.0, 21.0, BarrierKind::Guardrail),
    (
        "stadium_exit_right",
        4030.0,
        4700.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t19_right", 4700.0, 4810.0, 21.0, BarrierKind::Guardrail),
    (
        "t19_exit_right",
        4810.0,
        4990.0,
        12.0,
        BarrierKind::Guardrail,
    ),
    ("t20_right", 4990.0, 5100.0, 23.5, BarrierKind::Guardrail),
    (
        "main_straight_exit_right",
        5100.0,
        f64::NAN,
        12.0,
        BarrierKind::Guardrail,
    ),
];

/// Scenery anchors for the 3D view: kind, label, station, signed lateral
/// offset in metres (+ left, − right). Estimated positions and kinds.
const SCENERY: &[(SceneryKind, &str, f64, f64)] = &[
    (SceneryKind::StartGantry, "start_finish_gantry", 0.0, 0.0),
    (SceneryKind::PitBuilding, "pit_building", 5400.0, 22.0),
    (SceneryKind::Grandstand, "main_grandstand_1", 5320.0, -26.0),
    (SceneryKind::Grandstand, "main_grandstand_2", 160.0, -26.0),
    (
        SceneryKind::Grandstand,
        "turn_1_hill_grandstand",
        385.0,
        -34.0,
    ),
    (SceneryKind::TreeCluster, "turn_1_hill_trees_1", 250.0, 26.0),
    (
        SceneryKind::TreeCluster,
        "turn_1_hill_trees_2",
        440.0,
        -44.0,
    ),
    (SceneryKind::Grandstand, "esses_grandstand_1", 1120.0, 26.0),
    (SceneryKind::Grandstand, "esses_grandstand_2", 1600.0, -26.0),
    (SceneryKind::TreeCluster, "esses_trees_1", 960.0, -27.0),
    (SceneryKind::TreeCluster, "esses_trees_2", 1250.0, 30.0),
    (SceneryKind::TreeCluster, "esses_trees_3", 1480.0, -32.0),
    (
        SceneryKind::Grandstand,
        "back_straight_grandstand",
        2700.0,
        24.0,
    ),
    (SceneryKind::TreeCluster, "t12_trees_1", 3560.0, -26.0),
    (SceneryKind::Tower, "observation_tower", 4130.0, 30.0),
    (
        SceneryKind::Grandstand,
        "stadium_grandstand_1",
        4360.0,
        36.0,
    ),
    (
        SceneryKind::Grandstand,
        "stadium_grandstand_2",
        4470.0,
        36.0,
    ),
    (SceneryKind::TreeCluster, "stadium_trees_1", 4640.0, 26.0),
    (SceneryKind::TreeCluster, "t19_trees_1", 4860.0, 26.0),
    (SceneryKind::MarshalPost, "marshal_t1", 318.0, -34.0),
    (SceneryKind::MarshalPost, "marshal_t6", 1300.0, 22.0),
    (SceneryKind::MarshalPost, "marshal_t11", 2220.0, 16.0),
    (SceneryKind::MarshalPost, "marshal_t12", 3440.0, 16.0),
    (SceneryKind::MarshalPost, "marshal_stadium", 4200.0, -16.0),
    (SceneryKind::MarshalPost, "marshal_t20", 5110.0, 16.0),
    (SceneryKind::BigScreen, "big_screen_turn_1", 465.0, -32.0),
    (
        SceneryKind::BigScreen,
        "big_screen_back_straight",
        2900.0,
        -16.0,
    ),
];

/// Per-section source labels; the pack states which values are sourced and
/// which are estimated.
const FIELD_SOURCES: &[(&str, &str)] = &[
    (
        "centerline",
        "OpenStreetMap way list from way 118258939 via Overpass API: main loop of 30 ways with short course, pit lane, karting and long-lap ways excluded; spline resampled by track-import (ODbL 1.0)",
    ),
    (
        "start_finish",
        "confirmed from the draft: middle vertex of OSM way 118258939 (main straight) kept as the start/finish line at (0, 0); heading derived from the centreline",
    ),
    (
        "sectors",
        "estimated: hand-placed timing boundaries; sector 1 ends at Turn 11 entry, sector 2 ends before the Turn 16 stadium section",
    ),
    (
        "corners",
        "estimated: entry/apex/exit stations placed by hand from the OpenStreetMap centreline shape; turn numbers follow the OSM way names",
    ),
    (
        "width_profile",
        "estimated: hand-authored track half-widths, about 15.9 m on the straights and 12.8 m in the tightest sections; the TUM racetrack database was not used",
    ),
    (
        "elevation_profile",
        "estimated: hand-tuned curve spanning the published 40 m range (about 31-40 m), cresting at Turn 1, descending through the Esses to Turn 12 and rising through the stadium section; not surveyed",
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
        "sourced placement from the 2026 COTA track data (T11-12 back straight and start/finish after Turn 20 into Turn 1); station boundaries estimated",
    ),
    (
        "overtake",
        "sourced placement from the 2026 COTA track data (detection out of Turn 20, activation on the start/finish line); exact stations estimated",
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
    (
        "features",
        "none: the COTA main loop has no bridge or tunnel (short course and long-lap ways excluded)",
    ),
];

/// Builds the production COTA pack from the draft centreline and the curated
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
        direction_of_travel: Direction::CounterClockwise,
        signed_area_m2: round_to(signed_area(&centerline.points), 1),
        origin_lat_deg: draft.projection.origin_lat_deg,
        origin_lon_deg: draft.projection.origin_lon_deg,
        lateral_convention: "d is signed lateral offset in metres: positive left of the travel direction, negative right; left normal = (-tangent_z, tangent_x)".to_string(),
        notes: vec![
            "Local tangent plane in metres: x is east, z is north, y is elevation up.".to_string(),
            "The centreline is closed and starts at the start/finish line at (0, 0); the closing segment from the last point back to the first is implicit.".to_string(),
            "s is arc length in metres from the start/finish line and wraps at the lap length.".to_string(),
            "Heading is measured in degrees from +x (east) towards +z (north).".to_string(),
            "COTA runs counter-clockwise seen from above: the signed area in the x-z plane is positive and left-hand corners dominate.".to_string(),
            "Short course, pit lane, karting and long-lap ways are excluded from the centreline.".to_string(),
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
            bank_deg: None,
        })
        .collect();

    let width_profile = WidthProfile {
        source:
            "estimated: hand-authored track half-widths, about 15.9 m on the straights and 12.8 m in the tightest sections; the TUM racetrack database was not used"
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
        source: "estimated: hand-tuned curve spanning the published 40 m range (about 31-40 m), cresting at Turn 1, descending through the Esses to Turn 12 and rising through the stadium section; not surveyed"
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

    let overtake = vec![Overtake {
        detection_s_m: OVERTAKE_DETECTION_M,
        detection_x,
        detection_z,
        activation_s_m: OVERTAKE_ACTIVATION_M,
        activation_x,
        activation_z,
    }];

    let kerbs = build_kerbs();
    let run_off = build_run_off();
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
        draft: "data/tracks/drafts/cota.json".to_string(),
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

fn build_kerbs() -> Vec<Kerb> {
    let mut kerbs = Vec::with_capacity(KERBS_LEFT.len() + KERBS_RIGHT.len());
    for &(corner, start_s_m, end_s_m, width_m) in KERBS_LEFT {
        kerbs.push(Kerb {
            corner: corner.to_string(),
            start_s_m,
            end_s_m,
            side: Side::Left,
            width_m,
        });
    }
    for &(corner, start_s_m, end_s_m, width_m) in KERBS_RIGHT {
        kerbs.push(Kerb {
            corner: corner.to_string(),
            start_s_m,
            end_s_m,
            side: Side::Right,
            width_m,
        });
    }
    kerbs
}

fn build_run_off() -> Vec<RunOff> {
    let mut areas = Vec::with_capacity(RUN_OFF_LEFT.len() + RUN_OFF_RIGHT.len());
    for &(corner, start_s_m, end_s_m, surface, width_m) in RUN_OFF_LEFT {
        areas.push(RunOff {
            corner: corner.to_string(),
            start_s_m,
            end_s_m,
            side: Side::Left,
            surface,
            width_m,
        });
    }
    for &(corner, start_s_m, end_s_m, surface, width_m) in RUN_OFF_RIGHT {
        areas.push(RunOff {
            corner: corner.to_string(),
            start_s_m,
            end_s_m,
            side: Side::Right,
            surface,
            width_m,
        });
    }
    areas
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

fn build_pit_lane(samples: &CenterlineSamples, length_m: f64) -> PitLane {
    let entry_s_m = 5250.0;
    let exit_s_m = 150.0;
    let on_track_lateral_m = 3.0;
    let ramp_in_end = 5350.0;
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
            let s_m = round_to(5310.0 + 9.8 * index as f64, 2);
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
