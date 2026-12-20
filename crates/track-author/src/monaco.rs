//! Curated Monaco metadata and pack assembly.
//!
//! Sourced from the reviewed OpenStreetMap draft: the closed centreline
//! (relation 148194, Portier gap closed by an 18.22 m straight chord and the
//! duplicate pit-exit way removed by `track-import`), the start/finish point,
//! the two OSM ways tagged `tunnel=yes` and the OSM provenance. Sourced from
//! 2026 Monaco Grand Prix reporting: Straight Mode is disabled for the whole
//! lap (no zones) and Overtake Mode is detected between Turns 16 and 17 and
//! activated between Turns 18 and 19 onto the start/finish straight.
//!
//! Everything else is estimated: hand-authored for 130R from the centreline
//! shape and the published ~42 m elevation range, or computed by the tool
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

/// Pits and grid sit on the left of the start/finish straight; the harbour
/// basin lies on the right.
const PIT_LANE_OFFSET_M: f64 = 12.0;
/// Pit-lane speed limit, in km/h (80 km/h in 2026).
const PIT_SPEED_LIMIT_KMH: f64 = 80.0;
/// Distance from the start/finish line back to pole position, in metres.
const GRID_POLE_SETBACK_M: f64 = 8.0;
/// Distance between consecutive grid slots along the track, in metres.
const GRID_SLOT_SPACING_M: f64 = 5.0;
/// Lateral offset of each grid slot from the centreline, in metres.
const GRID_SLOT_LATERAL_M: f64 = 2.0;

/// Track half-widths (s, left, right) in metres. Estimated: about 10 m total
/// width (FIA reference), within a 7–12 m range, narrower at the hairpin and
/// wider on the start/finish straight.
const WIDTH_ANCHORS: &[(f64, f64, f64)] = &[
    (0.0, 5.5, 5.5),
    (180.0, 5.2, 5.2),
    (240.0, 4.6, 4.6),
    (330.0, 4.2, 4.2),
    (495.0, 4.4, 4.4),
    (560.0, 4.5, 4.5),
    (640.0, 4.2, 4.2),
    (700.0, 3.9, 3.9),
    (860.0, 4.0, 4.0),
    (930.0, 4.0, 4.0),
    (1050.0, 3.7, 3.7),
    (1150.0, 3.7, 3.7),
    (1265.0, 3.5, 3.5),
    (1375.0, 3.6, 3.6),
    (1450.0, 3.7, 3.7),
    (1500.0, 3.9, 3.9),
    (1930.0, 3.9, 3.9),
    (2085.0, 4.2, 4.2),
    (2160.0, 4.2, 4.2),
    (2380.0, 4.3, 4.3),
    (2560.0, 4.0, 4.0),
    (2740.0, 3.9, 3.9),
    (2920.0, 4.0, 4.0),
    (3010.0, 4.3, 4.3),
    (3170.0, 5.2, 5.2),
];

/// Elevation anchors (s, y) in metres before the closing anchor at the lap
/// length. Hand-tuned to span the published ~42 m change: the start/finish is
/// at harbour level, the climb peaks at Casino Square and the tunnel descends
/// back towards the harbour. Not a survey.
const ELEVATION_ANCHORS: &[(f64, f64)] = &[
    (0.0, 0.0),
    (200.0, 2.5),
    (400.0, 12.0),
    (520.0, 19.0),
    (700.0, 30.0),
    (800.0, 37.0),
    (900.0, 42.0),
    (1000.0, 41.0),
    (1140.0, 36.0),
    (1270.0, 26.0),
    (1348.0, 22.0),
    (1440.0, 17.0),
    (1576.0, 13.5),
    (1930.0, 5.0),
    (2120.0, 2.5),
    (2380.0, 1.5),
    (2700.0, 2.0),
    (2920.0, 2.8),
    (3010.0, 2.2),
    (3170.0, 1.0),
];

/// Published Monaco elevation change, in metres.
const ELEVATION_PUBLISHED_RANGE_M: f64 = 42.0;
/// Estimated end of sector 1, after Casino Square, in metres.
const SECTOR_1_END_M: f64 = 950.0;
/// Estimated end of sector 2, at the Nouvelle Chicane, in metres.
const SECTOR_2_END_M: f64 = 2100.0;

/// Corner complexes: turn label, public corner name, entry/apex/exit stations
/// in metres. Estimated by hand from the centreline shape.
const CORNERS: &[(&str, &str, f64, f64, f64)] = &[
    ("T1", "Sainte-Dévote", 190.0, 217.0, 245.0),
    ("T2", "Beau Rivage", 480.0, 505.0, 535.0),
    ("T3", "Massenet", 675.0, 765.0, 860.0),
    ("T4", "Casino Square", 865.0, 897.0, 940.0),
    ("T5", "Mirabeau Haute", 1105.0, 1135.0, 1210.0),
    ("T6", "Fairmont Hairpin", 1235.0, 1265.0, 1305.0),
    ("T7", "Mirabeau Bas", 1315.0, 1348.0, 1380.0),
    ("T8", "Portier", 1405.0, 1436.0, 1462.0),
    ("T9", "Tunnel", 1465.0, 1700.0, 1935.0),
    ("T10-11", "Nouvelle Chicane", 2075.0, 2100.0, 2160.0),
    ("T12", "Tabac", 2355.0, 2378.0, 2400.0),
    ("T13-14", "Swimming Pool", 2510.0, 2549.0, 2605.0),
    ("T15-16", "Swimming Pool", 2670.0, 2718.0, 2760.0),
    ("T17", "La Rascasse", 2880.0, 2921.0, 2960.0),
    ("T18-19", "Antony Noghès", 2960.0, 3006.0, 3160.0),
];

/// No Straight Mode zones: the 2026 Monaco Grand Prix runs with Active Aero
/// locked in Corner Mode for the whole lap.
const STRAIGHT_MODE_ZONES: &[(&str, f64, f64)] = &[];

/// Overtake detection between Turns 16 and 17, in metres.
const OVERTAKE_DETECTION_M: f64 = 2820.0;
/// Overtake activation between Turns 18 and 19, onto the start/finish straight.
const OVERTAKE_ACTIVATION_M: f64 = 3170.0;

/// Kerbs: corner label, start, end, side, width in metres. Estimated; street
/// circuit kerbs are short and narrow.
const KERBS: &[(&str, f64, f64, Side, f64)] = &[
    ("T1", 195.0, 232.0, Side::Right, 1.0),
    ("T1", 225.0, 245.0, Side::Left, 1.0),
    ("T2", 480.0, 525.0, Side::Left, 1.0),
    ("T3", 690.0, 790.0, Side::Left, 1.0),
    ("T4", 875.0, 930.0, Side::Right, 1.0),
    ("T4", 915.0, 935.0, Side::Left, 1.0),
    ("T5", 1110.0, 1160.0, Side::Right, 1.0),
    ("T5", 1160.0, 1190.0, Side::Left, 1.0),
    ("T6", 1240.0, 1295.0, Side::Left, 1.1),
    ("T6", 1285.0, 1315.0, Side::Right, 1.0),
    ("T7", 1325.0, 1365.0, Side::Right, 1.0),
    ("T8", 1410.0, 1450.0, Side::Right, 1.0),
    ("T8", 1440.0, 1460.0, Side::Left, 1.0),
    ("T10-11", 2085.0, 2115.0, Side::Right, 1.2),
    ("T10-11", 2115.0, 2130.0, Side::Left, 1.0),
    ("T10-11", 2130.0, 2150.0, Side::Right, 1.0),
    ("T12", 2360.0, 2398.0, Side::Left, 1.1),
    ("T13-14", 2510.0, 2555.0, Side::Left, 1.0),
    ("T13-14", 2550.0, 2595.0, Side::Right, 1.0),
    ("T15-16", 2685.0, 2722.0, Side::Right, 1.0),
    ("T15-16", 2722.0, 2750.0, Side::Left, 1.0),
    ("T17", 2890.0, 2945.0, Side::Right, 1.1),
    ("T17", 2940.0, 2960.0, Side::Left, 1.0),
    ("T18-19", 2960.0, 3035.0, Side::Right, 1.1),
    ("T18-19", 3025.0, 3050.0, Side::Left, 1.0),
];

/// Minimal run-off: small asphalt escape areas. Estimated placement and widths.
const RUN_OFF: &[(&str, f64, f64, Side, RunOffSurface, f64)] = &[
    ("T1", 190.0, 232.0, Side::Left, RunOffSurface::Asphalt, 3.0),
    (
        "T10-11",
        2070.0,
        2095.0,
        Side::Right,
        RunOffSurface::Asphalt,
        3.5,
    ),
    (
        "T13-16",
        2680.0,
        2710.0,
        Side::Left,
        RunOffSurface::Asphalt,
        3.0,
    ),
    (
        "T17",
        2940.0,
        2970.0,
        Side::Left,
        RunOffSurface::Asphalt,
        2.5,
    ),
];

/// Barrier section: name, start, end (NaN = lap length), left kind and base
/// clearance, right kind and base clearance. Offsets are computed from the
/// width profile plus the clearance so every wall clears the track edge and
/// any run-off on its side. Estimated; close street-circuit walls.
type BarrierSection = (
    &'static str,
    f64,
    f64,
    (BarrierKind, f64),
    (BarrierKind, f64),
);

const BARRIER_SECTIONS: &[BarrierSection] = &[
    (
        "start_finish",
        0.0,
        160.0,
        (BarrierKind::PitWall, 0.5),
        (BarrierKind::Guardrail, 0.6),
    ),
    (
        "sainte_devote",
        160.0,
        260.0,
        (BarrierKind::ConcreteWall, 0.8),
        (BarrierKind::TyreBarrier, 0.8),
    ),
    (
        "beau_rivage",
        260.0,
        495.0,
        (BarrierKind::ConcreteWall, 0.7),
        (BarrierKind::ConcreteWall, 0.7),
    ),
    (
        "ostende",
        495.0,
        640.0,
        (BarrierKind::ConcreteWall, 0.7),
        (BarrierKind::ConcreteWall, 0.7),
    ),
    (
        "casino_approach",
        640.0,
        860.0,
        (BarrierKind::ConcreteWall, 0.6),
        (BarrierKind::ConcreteWall, 0.6),
    ),
    (
        "casino_square",
        860.0,
        950.0,
        (BarrierKind::ConcreteWall, 0.7),
        (BarrierKind::TyreBarrier, 0.7),
    ),
    (
        "mirabeau_descent",
        950.0,
        1105.0,
        (BarrierKind::ConcreteWall, 0.6),
        (BarrierKind::ConcreteWall, 0.6),
    ),
    (
        "mirabeau_haute",
        1105.0,
        1220.0,
        (BarrierKind::ConcreteWall, 0.7),
        (BarrierKind::TyreBarrier, 0.7),
    ),
    (
        "grand_hotel_hairpin",
        1220.0,
        1310.0,
        (BarrierKind::TyreBarrier, 0.8),
        (BarrierKind::ConcreteWall, 0.8),
    ),
    (
        "mirabeau_bas",
        1310.0,
        1400.0,
        (BarrierKind::ConcreteWall, 0.7),
        (BarrierKind::TyreBarrier, 0.7),
    ),
    (
        "portier",
        1400.0,
        1470.0,
        (BarrierKind::ConcreteWall, 0.7),
        (BarrierKind::TyreBarrier, 0.7),
    ),
    (
        "tunnel_approach",
        1470.0,
        1576.0,
        (BarrierKind::ConcreteWall, 0.6),
        (BarrierKind::ConcreteWall, 0.6),
    ),
    (
        "tunnel",
        1576.0,
        1935.0,
        (BarrierKind::ConcreteWall, 0.5),
        (BarrierKind::ConcreteWall, 0.5),
    ),
    (
        "harbour_straight",
        1935.0,
        2070.0,
        (BarrierKind::ConcreteWall, 0.6),
        (BarrierKind::ConcreteWall, 0.6),
    ),
    (
        "nouvelle_chicane",
        2070.0,
        2095.0,
        (BarrierKind::ConcreteWall, 0.7),
        (BarrierKind::TyreBarrier, 0.7),
    ),
    (
        "nouvelle_chicane_exit",
        2095.0,
        2175.0,
        (BarrierKind::ConcreteWall, 0.7),
        (BarrierKind::TyreBarrier, 0.7),
    ),
    (
        "quai_des_etats_unis",
        2175.0,
        2360.0,
        (BarrierKind::ConcreteWall, 0.6),
        (BarrierKind::ConcreteWall, 0.6),
    ),
    (
        "tabac",
        2360.0,
        2440.0,
        (BarrierKind::TyreBarrier, 0.8),
        (BarrierKind::ConcreteWall, 0.7),
    ),
    (
        "pool_approach",
        2440.0,
        2510.0,
        (BarrierKind::ConcreteWall, 0.6),
        (BarrierKind::ConcreteWall, 0.6),
    ),
    (
        "swimming_pool",
        2510.0,
        2770.0,
        (BarrierKind::ConcreteWall, 0.8),
        (BarrierKind::TyreBarrier, 0.8),
    ),
    (
        "rascasse_approach",
        2770.0,
        2880.0,
        (BarrierKind::ConcreteWall, 0.6),
        (BarrierKind::ConcreteWall, 0.6),
    ),
    (
        "rascasse",
        2880.0,
        2960.0,
        (BarrierKind::TyreBarrier, 0.8),
        (BarrierKind::TyreBarrier, 0.7),
    ),
    (
        "noghes",
        2960.0,
        3170.0,
        (BarrierKind::ConcreteWall, 0.7),
        (BarrierKind::TyreBarrier, 0.7),
    ),
    (
        "pit_straight",
        3170.0,
        f64::NAN,
        (BarrierKind::PitWall, 0.5),
        (BarrierKind::Guardrail, 0.6),
    ),
];

/// The Monaco tunnel and the short covered gallery after Portier, carried from
/// the two OSM ways tagged `tunnel=yes` (1470365907 and 4230891). Span
/// stations and clearances are estimated from the way lengths.
const TUNNELS: &[(&str, f64, f64, f64)] = &[
    ("portier_gallery", 1472.0, 1490.0, 4.8),
    ("monaco_tunnel", 1576.0, 1933.0, 5.5),
];

/// Scenery anchors for the 3D view: kind, label, station, signed lateral
/// offset in metres (+ left, − right). Estimated positions and kinds.
const SCENERY: &[(SceneryKind, &str, f64, f64)] = &[
    (SceneryKind::StartGantry, "start_finish_gantry", 0.0, 0.0),
    (SceneryKind::PitBuilding, "pit_building", 3300.0, 20.0),
    (SceneryKind::Harbour, "harbour_basin", 125.0, -27.0),
    (SceneryKind::Landmark, "casino_square", 897.0, -22.0),
    (
        SceneryKind::Grandstand,
        "sainte_devote_grandstand",
        215.0,
        18.0,
    ),
    (SceneryKind::Grandstand, "casino_grandstand", 930.0, -40.0),
    (
        SceneryKind::Grandstand,
        "harbour_chicane_grandstand",
        2120.0,
        20.0,
    ),
    (SceneryKind::Grandstand, "tabac_grandstand", 2380.0, 18.0),
    (SceneryKind::Grandstand, "piscine_grandstand", 2540.0, 24.0),
    (SceneryKind::Grandstand, "rascasse_grandstand", 2921.0, 20.0),
    (SceneryKind::BigScreen, "big_screen_t1", 260.0, -14.0),
    (SceneryKind::BigScreen, "big_screen_piscine", 2600.0, 16.0),
    (SceneryKind::TreeCluster, "casino_gardens", 800.0, -30.0),
    (SceneryKind::TreeCluster, "hairpin_pines", 1300.0, 24.0),
    (SceneryKind::MarshalPost, "marshal_t1", 200.0, -10.0),
    (SceneryKind::MarshalPost, "marshal_casino", 640.0, 10.0),
    (SceneryKind::MarshalPost, "marshal_mirabeau", 1140.0, -10.0),
    (SceneryKind::MarshalPost, "marshal_portier", 1450.0, 10.0),
    (
        SceneryKind::MarshalPost,
        "marshal_tunnel_exit",
        1960.0,
        10.0,
    ),
    (SceneryKind::MarshalPost, "marshal_tabac", 2390.0, -14.0),
    (SceneryKind::MarshalPost, "marshal_rascasse", 2925.0, -12.0),
    (SceneryKind::MarshalPost, "marshal_noghes", 3040.0, -12.0),
];

/// Per-section source labels; the pack states which values are sourced and
/// which are estimated.
const FIELD_SOURCES: &[(&str, &str)] = &[
    (
        "centerline",
        "OpenStreetMap relation 148194 via Overpass API (ODbL 1.0), 42 member ways stitched by track-import; duplicate pit-exit way 1388331347 removed; Portier gap closed with an 18.22 m authored straight chord between nodes 918118157 and 12571844664; 5.40 m node-mismatch prefix of way 1551240829 trimmed; spline resampled every 2.5 m",
    ),
    (
        "start_finish",
        "OpenStreetMap relation 148194 node 4937755860 (member role=start-finish)",
    ),
    (
        "sectors",
        "estimated: hand-placed timing boundaries; sector 1 ends after Casino Square, sector 2 ends at the Nouvelle Chicane",
    ),
    (
        "corners",
        "estimated: entry/apex/exit stations placed by hand from the OpenStreetMap centreline shape; corner names are public circuit names",
    ),
    (
        "width_profile",
        "estimated: hand-authored narrow street-circuit half-widths around the FIA 10 m reference width (7-12 m range); the TUM racetrack database was not used",
    ),
    (
        "elevation_profile",
        "estimated: hand-tuned curve spanning the published ~42 m elevation change; not surveyed",
    ),
    (
        "grid_slots",
        "estimated: 20 staggered grid slots on the start/finish straight before the line",
    ),
    (
        "pit_lane",
        "estimated: hand-authored pit entry, exit, lane path and 20 boxes; the 80 km/h limit follows the 2026 pit-lane rule",
    ),
    (
        "straight_mode_zones",
        "sourced: 2026 Monaco Grand Prix reporting says Straight Mode is disabled for the whole lap, so the zone list is empty",
    ),
    (
        "overtake",
        "sourced placement from 2026 Monaco Grand Prix reporting (detection between Turns 16 and 17, activation between Turns 18 and 19 onto the start/finish straight); exact stations estimated",
    ),
    (
        "kerbs",
        "estimated: hand-authored kerb placement and widths",
    ),
    (
        "run_off",
        "estimated: hand-authored minimal asphalt run-off placement and widths",
    ),
    (
        "barriers",
        "estimated: close lap-covering barrier offsets and kinds",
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
        "estimated: computed from the racing line curvature with assumed acceleration limits and a 290 km/h top speed; not telemetry",
    ),
    (
        "scenery_anchors",
        "estimated: hand-placed scenery anchors for the 3D view (harbour, Casino Square, landmarks, grandstands)",
    ),
    (
        "features",
        "sourced tunnel ways from OpenStreetMap relation 148194 (ways 1470365907 and 4230891 tagged tunnel=yes, layer=-1); span stations and clearances estimated",
    ),
];

/// Builds the production Monaco pack from the draft centreline and the curated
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
            "Monaco runs clockwise seen from above: the signed area in the x-z plane is negative and right-hand corners dominate.".to_string(),
            "Centreline from OpenStreetMap relation 148194; the Portier gap is a hand-authored 18.22 m straight chord, not OSM geometry.".to_string(),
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
            "estimated: hand-authored narrow street-circuit half-widths around the FIA 10 m reference width (7-12 m range); the TUM racetrack database was not used"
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
        source: "estimated: hand-tuned curve spanning the published ~42 m elevation change; not surveyed"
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

    let barriers = build_barriers(&width_profile, stored_length_m);

    let track_limit_boundary = build_boundary(&samples, &width_profile);

    // Monaco's longest straight is the tunnel run, so the speed model caps
    // below the Monza top gear speed.
    let racing_line =
        racing_line::compute_with_top_speed(&centerline, &samples, &width_profile, 290.0);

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

    let tunnels: Vec<FeatureSpan> = TUNNELS
        .iter()
        .map(|&(name, start_s_m, end_s_m, clearance_m)| FeatureSpan {
            name: name.to_string(),
            start_s_m,
            end_s_m,
            clearance_m,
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
        draft: "data/tracks/drafts/monaco.json".to_string(),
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
            tunnels,
        },
    }
}

/// Maximum half-width on `side` between `start_s_m` and `end_s_m` (inclusive),
/// matching the validator's barrier clearance rule.
fn max_width_between(
    profile: &WidthProfile,
    start_s_m: f64,
    end_s_m: f64,
    side: Side,
    length_m: f64,
) -> f64 {
    let width_at = |s_m: f64| {
        let (left, right) = profile.sample(s_m, length_m);
        match side {
            Side::Left => left,
            Side::Right => right,
        }
    };
    let mut max_width = width_at(start_s_m).max(width_at(end_s_m));
    for anchor in &profile.anchors {
        if anchor.s_m >= start_s_m && anchor.s_m <= end_s_m {
            let width = match side {
                Side::Left => anchor.left_m,
                Side::Right => anchor.right_m,
            };
            max_width = max_width.max(width);
        }
    }
    max_width
}

fn build_barriers(width_profile: &WidthProfile, length_m: f64) -> Vec<Barrier> {
    let mut barriers = Vec::with_capacity(BARRIER_SECTIONS.len() * 2);
    for side in [Side::Left, Side::Right] {
        let side_label = side.label();
        for &(name, start_s_m, raw_end_s_m, left, right) in BARRIER_SECTIONS {
            let end_s_m = if raw_end_s_m.is_nan() {
                length_m
            } else {
                raw_end_s_m
            };
            let (kind, base_clearance) = match side {
                Side::Left => left,
                Side::Right => right,
            };
            let mut clearance = base_clearance;
            for &(_, run_start, run_end, run_side, _, run_width) in RUN_OFF {
                if run_side == side && run_start < end_s_m && run_end > start_s_m {
                    clearance = clearance.max(run_width + 0.4);
                }
            }
            let max_width = max_width_between(width_profile, start_s_m, end_s_m, side, length_m);
            let offset_m = round_to(max_width + clearance, 2);
            barriers.push(Barrier {
                name: format!("{name}_{side_label}"),
                start_s_m,
                end_s_m,
                side,
                offset_m,
                kind,
            });
        }
    }
    barriers
}

fn build_pit_lane(samples: &CenterlineSamples, length_m: f64) -> PitLane {
    let entry_s_m = 3175.0;
    let exit_s_m = 165.0;
    let on_track_lateral_m = 3.0;
    let ramp_in_end = 3260.0;
    let ramp_out_start = length_m + 100.0;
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
            let s_m = round_to((3230.0 + 7.5 * index as f64).rem_euclid(length_m), 2);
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
