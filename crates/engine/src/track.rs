//! Production track pack: data model, loader and validator.
//!
//! A track pack is one JSON document (`130r.track-pack/1`) with provenance, a
//! closed centreline in local metres, and the metadata the simulation, rules,
//! AI and 3D view need. Every section states its source in
//! `provenance.field_sources`: OpenStreetMap data is ODbL 1.0, anything
//! hand-authored or derived is marked as estimated.
//!
//! Geometry conventions: `x` is east metres, `z` is north metres and `y` is
//! elevation up metres. A lateral offset `d` is positive to the left of the
//! direction of travel (left normal = `(-tangent_z, tangent_x)`) and negative
//! to the right. `s` is arc length in metres from the start/finish line
//! (`s = 0` at the first centreline point) and wraps at the lap length.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::Serialize;

/// Schema identifier written to and understood by this build.
pub const TRACK_PACK_FORMAT: &str = "130r.track-pack/1";
/// Hard lap-length tolerance against the official figure, in percent.
pub const LENGTH_TOLERANCE_PCT: f64 = 1.0;
/// Tighter design target for lap length, in percent.
pub const LENGTH_TARGET_PCT: f64 = 0.5;
/// Allowed centreline point spacing, in metres (spec: 2–5 m).
pub const MIN_SPACING_M: f64 = 2.0;
/// Allowed centreline point spacing, in metres (spec: 2–5 m).
pub const MAX_SPACING_M: f64 = 5.0;
/// Smallest allowed track half-width anchor value, in metres.
pub const MIN_HALF_WIDTH_M: f64 = 2.0;
/// Largest allowed track half-width anchor value, in metres.
pub const MAX_HALF_WIDTH_M: f64 = 25.0;
/// Number of grid slots every pack ships.
pub const GRID_SLOT_COUNT: usize = 20;
/// Number of pit boxes every pack ships.
pub const PIT_BOX_COUNT: usize = 20;
/// Number of timing sectors every pack ships.
pub const SECTOR_COUNT: usize = 3;
/// Allowed difference between the elevation profile range and the published
/// range, in metres.
pub const ELEVATION_RANGE_TOLERANCE_M: f64 = 0.5;
/// Minimum lateral clearance between a grid slot and the track edge, in metres.
pub const GRID_EDGE_MARGIN_M: f64 = 0.5;
/// Minimum clearance between the pit lane centre and the track edge, in metres.
pub const PIT_LANE_EDGE_MARGIN_M: f64 = 1.0;
/// Half-width of the drivable pit lane around its centre path, metres
/// (tuned to the shipped packs: lane centres sit 11.5-13.5 m from the
/// centreline and pit boxes are about 3 m long, so 4.0 m covers the box and
/// stays on the pit side of the track edge and pit wall).
pub const PIT_LANE_HALF_WIDTH_M: f64 = 4.0;
/// Lateral clearance from the pack racing line beyond which the lane path
/// counts as separated from the racing line for pit entry commitment, metres.
pub const PIT_ENTRY_CLEAR_M: f64 = 4.0;
/// Distance from the lane centre path within which a car on the track counts
/// as steering onto the pit entry path, metres.
pub const PIT_ENTRY_TOLERANCE_M: f64 = 1.5;
/// Lane station limit for the on-track pit entry commit, metres from entry.
pub const PIT_ENTRY_ZONE_M: f64 = 100.0;
/// Minimum clearance between a barrier and the track edge, in metres.
pub const BARRIER_EDGE_MARGIN_M: f64 = 0.25;
/// Distance from the pit lane centre path within which a point on a pit wall
/// counts as part of the opening where the lane crosses the wall, metres
/// (the widest car half-width, steered front wheels included, plus a margin).
pub const PIT_WALL_OPENING_HALF_WIDTH_M: f64 = 1.5;
/// Largest station step when sampling the offset curve for folded inside
/// barrier offsets and pit wall openings, metres.
const BARRIER_SPAN_SAMPLE_STEP_M: f64 = 0.25;
/// Minimum along-track stretch of a barrier offset curve (`dP/ds · T`) before
/// the validator rejects it as folded inside a corner.
const BARRIER_FOLD_MIN_STRETCH: f64 = 0.02;
/// Largest station step between consecutive simulation ticks when matching a
/// projection to the layer the car is already on, in metres.
const LAYER_CONTINUITY_MAX_STEP_M: f64 = 30.0;
/// How much farther than the nearest track point a same-layer projection may
/// be and still be preferred at a bridge or tunnel crossing, in metres.
const LAYER_CONTINUITY_MARGIN_M: f64 = 25.0;

impl fmt::Display for Side {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Anything that stops a track pack from loading.
#[derive(Debug)]
pub enum TrackError {
    Io { path: PathBuf, source: io::Error },
    Invalid { path: PathBuf, message: String },
}

impl fmt::Display for TrackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrackError::Io { path, source } => write!(
                f,
                "could not read the track pack at {}: {source}",
                path.display()
            ),
            TrackError::Invalid { path, message } => write!(
                f,
                "the track pack at {} is not valid: {message}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for TrackError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TrackError::Io { source, .. } => Some(source),
            TrackError::Invalid { .. } => None,
        }
    }
}

/// One shipped circuit (`130r.track-pack/1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackPack {
    pub format: String,
    pub circuit: String,
    pub name: String,
    pub official_length_m: f64,
    pub provenance: Provenance,
    pub geometry: Geometry,
    pub centerline: Centerline,
    pub start_finish: StartFinish,
    pub sectors: Vec<Sector>,
    pub corners: Vec<Corner>,
    pub width_profile: WidthProfile,
    pub elevation_profile: ElevationProfile,
    pub grid_slots: Vec<GridSlot>,
    pub pit_lane: PitLane,
    pub straight_mode_zones: Vec<Zone>,
    /// Overtake Mode detection/activation pairs, in ascending detection order.
    pub overtake: Vec<Overtake>,
    pub kerbs: Vec<Kerb>,
    pub run_off: Vec<RunOff>,
    pub barriers: Vec<Barrier>,
    pub track_limit_boundary: TrackLimitBoundary,
    pub racing_line: RacingLine,
    pub scenery_anchors: Vec<SceneryAnchor>,
    pub features: Features,
}

/// Provenance, licences and per-section source labels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Provenance {
    pub source: String,
    pub source_url: String,
    pub queried_via: String,
    pub osm_base_timestamp: String,
    pub license: String,
    pub license_url: String,
    pub attribution: String,
    pub official_f1_fia_maps_or_satellite_imagery_used: bool,
    pub tum_racetrack_database_used: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tum_license: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tum_attribution: Option<String>,
    pub importer: String,
    pub authoring_tool: String,
    pub draft: String,
    pub field_sources: BTreeMap<String, String>,
}

/// Direction the cars travel around the closed centreline seen from above.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[serde(rename = "clockwise")]
    Clockwise,
    #[serde(rename = "counter_clockwise")]
    CounterClockwise,
}

impl Direction {
    pub fn label(self) -> &'static str {
        match self {
            Direction::Clockwise => "clockwise",
            Direction::CounterClockwise => "counter-clockwise",
        }
    }
}

/// Coordinate frame and direction notes for the local metre grid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Geometry {
    pub units: String,
    pub x_axis: String,
    pub z_axis: String,
    pub y_axis: String,
    pub direction_of_travel: Direction,
    pub signed_area_m2: f64,
    pub origin_lat_deg: f64,
    pub origin_lon_deg: f64,
    pub lateral_convention: String,
    pub notes: Vec<String>,
}

/// Closed centreline resampled every 2–5 m; the closing segment from the last
/// point back to the first is implicit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Centerline {
    pub closed: bool,
    pub spline: String,
    pub length_m: f64,
    pub points: Vec<[f64; 2]>,
}

/// Start/finish line at `s = 0`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartFinish {
    pub s_m: f64,
    pub x: f64,
    pub z: f64,
    /// Direction of travel in degrees measured from `+x` (east) towards `+z`
    /// (north).
    pub heading_deg: f64,
}

/// One of the three timing sectors.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sector {
    pub sector: u8,
    pub start_s_m: f64,
    pub end_s_m: f64,
}

/// Named corner complex with entry, apex and exit stations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Corner {
    pub turns: String,
    pub name: String,
    pub entry_s_m: f64,
    pub apex_s_m: f64,
    pub exit_s_m: f64,
    /// Banking angle in degrees: positive raises the left (outer) edge of a
    /// right-hand banked corner and negative raises the right edge. Absent
    /// means a flat corner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_deg: Option<f64>,
}

/// Track half-widths at stations along the lap; linear between anchors and
/// wrapping from the last anchor back to the first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WidthProfile {
    pub source: String,
    pub anchors: Vec<WidthAnchor>,
}

/// Left and right track half-widths at one station.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WidthAnchor {
    pub s_m: f64,
    pub left_m: f64,
    pub right_m: f64,
}

/// Elevation anchors along the lap; the first and last anchors close the loop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElevationProfile {
    pub source: String,
    /// Published elevation change of the circuit, in metres.
    pub published_range_m: f64,
    pub anchors: Vec<ElevationAnchor>,
}

/// Elevation above the local reference plane at one station.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElevationAnchor {
    pub s_m: f64,
    pub y_m: f64,
}

/// One grid slot; slot 1 is pole position, closest to the start/finish line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GridSlot {
    pub slot: u8,
    pub s_m: f64,
    pub lateral_m: f64,
    pub x: f64,
    pub z: f64,
}

/// Pit lane geometry, speed limit and boxes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PitLane {
    /// Station where the pit lane leaves the track.
    pub entry_s_m: f64,
    /// Station where the pit lane rejoins the track. When this is smaller than
    /// `entry_s_m` the lane wraps past the start/finish line.
    pub exit_s_m: f64,
    pub speed_limit_kmh: f64,
    pub side: Side,
    /// Lateral offset of the pit lane centre from the centreline, on `side`.
    pub lane_offset_m: f64,
    pub path: Vec<[f64; 2]>,
    pub boxes: Vec<PitBox>,
}

/// One pit box on the pit lane centre.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PitBox {
    pub slot: u8,
    pub s_m: f64,
    pub x: f64,
    pub z: f64,
}

/// Projection of a world point onto the pit lane centre path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PitLanePoint {
    /// Arc length along the pit lane path from the entry, m.
    pub lane_s_m: f64,
    /// Signed lateral offset from the lane centre (positive left), m.
    pub lateral_m: f64,
    /// Straight-line distance from the point to the lane centre path, m.
    pub distance_m: f64,
}

/// Arc-length frames along the open pit lane path from entry to exit.
#[derive(Debug, Clone, PartialEq)]
pub struct PitLaneSamples {
    frames: Vec<Frame>,
    length_m: f64,
    box_lane_s_m: Vec<f64>,
}

impl PitLaneSamples {
    /// Samples frames along `pit.path`; box lane stations are projected onto
    /// the same path so a stop can be aimed at the box.
    pub fn new(pit: &PitLane) -> Self {
        let points = &pit.path;
        let count = points.len();
        if count == 0 {
            return Self {
                frames: Vec::new(),
                length_m: 0.0,
                box_lane_s_m: Vec::new(),
            };
        }
        let mut cumulative = Vec::with_capacity(count);
        let mut total = 0.0;
        for index in 0..count {
            cumulative.push(total);
            if index + 1 < count {
                let next = points[index + 1];
                total += (next[0] - points[index][0]).hypot(next[1] - points[index][1]);
            }
        }
        let mut frames = Vec::with_capacity(count);
        for index in 0..count {
            let previous = points[index.saturating_sub(1)];
            let next = points[(index + 1).min(count - 1)];
            let dx = next[0] - previous[0];
            let dz = next[1] - previous[1];
            let norm = dx.hypot(dz);
            let (tangent_x, tangent_z) = if norm > 0.0 {
                (dx / norm, dz / norm)
            } else {
                (1.0, 0.0)
            };
            frames.push(Frame {
                s_m: cumulative[index],
                x: points[index][0],
                z: points[index][1],
                tangent_x,
                tangent_z,
                left_x: -tangent_z,
                left_z: tangent_x,
            });
        }
        let mut samples = Self {
            frames,
            length_m: total,
            box_lane_s_m: Vec::new(),
        };
        samples.box_lane_s_m = pit
            .boxes
            .iter()
            .map(|slot| samples.project(slot.x, slot.z).lane_s_m)
            .collect();
        samples
    }

    pub fn frames(&self) -> &[Frame] {
        &self.frames
    }

    pub fn length_m(&self) -> f64 {
        self.length_m
    }

    /// Interpolated frame at arc length `s_m`, clamped to the lane's ends.
    pub fn at_s(&self, s_m: f64) -> Frame {
        let count = self.frames.len();
        if count == 0 {
            return Frame {
                s_m: 0.0,
                x: 0.0,
                z: 0.0,
                tangent_x: 1.0,
                tangent_z: 0.0,
                left_x: 0.0,
                left_z: 1.0,
            };
        }
        if count == 1 || self.length_m <= 0.0 {
            return self.frames[0];
        }
        let s = s_m.clamp(0.0, self.length_m);
        let next_index = self.frames.partition_point(|frame| frame.s_m <= s);
        if next_index == 0 {
            return self.frames[0];
        }
        let index = (next_index - 1).min(count - 1);
        let start = self.frames[index];
        let end = self.frames[(index + 1).min(count - 1)];
        let span = end.s_m - start.s_m;
        let t = if span > 0.0 {
            ((s - start.s_m) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let tangent_x = start.tangent_x + (end.tangent_x - start.tangent_x) * t;
        let tangent_z = start.tangent_z + (end.tangent_z - start.tangent_z) * t;
        let norm = tangent_x.hypot(tangent_z);
        let (tangent_x, tangent_z) = if norm > 0.0 {
            (tangent_x / norm, tangent_z / norm)
        } else {
            (start.tangent_x, start.tangent_z)
        };
        Frame {
            s_m: s,
            x: start.x + (end.x - start.x) * t,
            z: start.z + (end.z - start.z) * t,
            tangent_x,
            tangent_z,
            left_x: -tangent_z,
            left_z: tangent_x,
        }
    }

    /// Closest point on the open pit lane path to world `(x, z)`.
    pub fn project(&self, x: f64, z: f64) -> PitLanePoint {
        let count = self.frames.len();
        if count == 0 {
            return PitLanePoint {
                lane_s_m: 0.0,
                lateral_m: 0.0,
                distance_m: f64::INFINITY,
            };
        }
        if count == 1 {
            let frame = self.frames[0];
            let lateral = (x - frame.x) * frame.left_x + (z - frame.z) * frame.left_z;
            let distance = (x - frame.x).hypot(z - frame.z);
            return PitLanePoint {
                lane_s_m: frame.s_m,
                lateral_m: lateral,
                distance_m: distance,
            };
        }
        let mut best: Option<(f64, PitLanePoint)> = None;
        for index in 0..count - 1 {
            let a = self.frames[index];
            let b = self.frames[index + 1];
            let seg_x = b.x - a.x;
            let seg_z = b.z - a.z;
            let len2 = seg_x * seg_x + seg_z * seg_z;
            if len2 <= 0.0 {
                continue;
            }
            let len = len2.sqrt();
            let t = (((x - a.x) * seg_x + (z - a.z) * seg_z) / len2).clamp(0.0, 1.0);
            let px = a.x + seg_x * t;
            let pz = a.z + seg_z * t;
            let dx = x - px;
            let dz = z - pz;
            let dist2 = dx * dx + dz * dz;
            let left_x = -seg_z / len;
            let left_z = seg_x / len;
            let candidate = PitLanePoint {
                lane_s_m: a.s_m + len * t,
                lateral_m: dx * left_x + dz * left_z,
                distance_m: dist2.sqrt(),
            };
            if best.is_none_or(|(best_dist2, _)| dist2 < best_dist2) {
                best = Some((dist2, candidate));
            }
        }
        best.map_or(
            PitLanePoint {
                lane_s_m: 0.0,
                lateral_m: 0.0,
                distance_m: f64::INFINITY,
            },
            |(_, point)| point,
        )
    }

    /// Pit lane station of box `slot` (1-based), if it exists.
    pub fn box_lane_s_m(&self, slot: u8) -> Option<f64> {
        let index = usize::from(slot.checked_sub(1)?);
        self.box_lane_s_m.get(index).copied()
    }
}

/// Side of the track relative to the direction of travel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    #[serde(rename = "left")]
    Left,
    #[serde(rename = "right")]
    Right,
}

impl Side {
    pub fn label(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
        }
    }
}

/// A station interval on the lap; `end_s_m < start_s_m` means it wraps across
/// the start/finish line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Zone {
    pub name: String,
    pub start_s_m: f64,
    pub end_s_m: f64,
}

/// Overtake Mode detection and activation stations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Overtake {
    pub detection_s_m: f64,
    pub detection_x: f64,
    pub detection_z: f64,
    pub activation_s_m: f64,
    pub activation_x: f64,
    pub activation_z: f64,
}

/// Lateral band over which kerb contact fades in before the kerb edge and out
/// past its outer edge, m (about one tyre width; tuned so kerb rumble starts
/// when a wheel clips the kerb).
const KERB_EDGE_OVERLAP_M: f64 = 0.25;

/// Kerb strip beside the track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kerb {
    pub corner: String,
    pub start_s_m: f64,
    pub end_s_m: f64,
    pub side: Side,
    pub width_m: f64,
}

/// Surface of a run-off area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOffSurface {
    #[serde(rename = "asphalt")]
    Asphalt,
    #[serde(rename = "gravel")]
    Gravel,
    #[serde(rename = "grass")]
    Grass,
}

/// Run-off area beyond the track edge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunOff {
    pub corner: String,
    pub start_s_m: f64,
    pub end_s_m: f64,
    pub side: Side,
    pub surface: RunOffSurface,
    pub width_m: f64,
}

/// Kind of barrier or wall.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarrierKind {
    #[serde(rename = "pit_wall")]
    PitWall,
    #[serde(rename = "concrete_wall")]
    ConcreteWall,
    #[serde(rename = "guardrail")]
    Guardrail,
    #[serde(rename = "tyre_barrier")]
    TyreBarrier,
}

/// Barrier contact information on one side of the centreline at a station.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BarrierContact {
    /// Barrier offset from the centreline, metres.
    pub offset_m: f64,
    /// Kind of barrier (a pit wall can be open at a pit lane crossing).
    pub kind: BarrierKind,
    /// True when a pit wall is absent here at an opening where the pit lane
    /// path crosses the wall line.
    pub open: bool,
}

/// Barrier segment; `offset_m` is measured from the centreline outward on
/// `side`. Barriers on each side cover the whole lap without gaps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Barrier {
    pub name: String,
    pub start_s_m: f64,
    pub end_s_m: f64,
    pub side: Side,
    pub offset_m: f64,
    pub kind: BarrierKind,
}

/// Track-limit boundary: the left and right track edges, one world point per
/// centreline point, derived from the centreline and the width profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackLimitBoundary {
    pub definition: String,
    pub left: Vec<[f64; 2]>,
    pub right: Vec<[f64; 2]>,
}

/// Racing line and target speed profile, one value per centreline point.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RacingLine {
    pub method: String,
    pub source: String,
    /// Clearance kept between the racing line and the track edge, in metres.
    pub lateral_margin_m: f64,
    pub offset_m: Vec<f64>,
    pub speed_kmh: Vec<f64>,
    pub speed_model: SpeedModel,
}

/// Assumed limits used to derive the speed profile (estimated, not measured).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeedModel {
    pub max_lateral_accel_mps2: f64,
    pub max_braking_decel_mps2: f64,
    pub max_accel_mps2: f64,
    pub top_speed_kmh: f64,
    pub estimated_lap_time_s: f64,
}

/// Kind of scenery anchor for the 3D view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SceneryKind {
    #[serde(rename = "grandstand")]
    Grandstand,
    #[serde(rename = "pit_building")]
    PitBuilding,
    #[serde(rename = "start_gantry")]
    StartGantry,
    #[serde(rename = "tree_cluster")]
    TreeCluster,
    #[serde(rename = "marshal_post")]
    MarshalPost,
    #[serde(rename = "big_screen")]
    BigScreen,
    #[serde(rename = "tower")]
    Tower,
    /// A harbour basin and quay beside the track (Monaco).
    #[serde(rename = "harbour")]
    Harbour,
    /// A landmark building or square (for example Casino Square at Monaco).
    #[serde(rename = "landmark")]
    Landmark,
}

/// Scenery object placed by station and signed lateral offset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneryAnchor {
    pub kind: SceneryKind,
    pub label: String,
    pub s_m: f64,
    pub lateral_m: f64,
    pub x: f64,
    pub z: f64,
}

/// Grandstand seating block width across the track, metres. Shared by the 3D
/// view mesh (`push_grandstand`) and the footprint validator.
pub const GRANDSTAND_WIDTH_M: f64 = 30.0;
/// Grandstand depth from the anchor line to the back wall, metres.
pub const GRANDSTAND_DEPTH_M: f64 = 13.0;
/// Cantilever roof half-width across the track, metres: the widest part of
/// the building (`GRANDSTAND_WIDTH_M + 2.0` m wide).
pub const GRANDSTAND_ROOF_HALF_WIDTH_M: f64 = 0.5 * (GRANDSTAND_WIDTH_M + 2.0);
/// Cantilever roof centre offset away from the anchor, metres.
pub const GRANDSTAND_ROOF_CENTRE_Z_M: f64 = 0.5 * GRANDSTAND_DEPTH_M + 0.5;
/// Cantilever roof depth away from the track, metres.
pub const GRANDSTAND_ROOF_DEPTH_M: f64 = GRANDSTAND_DEPTH_M + 2.5;
/// Nearest grandstand footprint edge: the roof front overhang toward the
/// track, metres from the anchor along +z (negative: 0.75 m toward the track).
pub const GRANDSTAND_ROOF_FRONT_Z_M: f64 =
    GRANDSTAND_ROOF_CENTRE_Z_M - 0.5 * GRANDSTAND_ROOF_DEPTH_M;
/// Farthest grandstand footprint edge: the roof back overhang away from the
/// track, metres from the anchor along +z (1.75 m past the back wall).
pub const GRANDSTAND_ROOF_BACK_Z_M: f64 =
    GRANDSTAND_ROOF_CENTRE_Z_M + 0.5 * GRANDSTAND_ROOF_DEPTH_M;
/// Minimum plan-view clearance between a grandstand footprint (walls and
/// cantilever roof overhang) and the tarmac edge, metres. Two metres keeps
/// every stand clear of the road and its kerbs; the tightest shipped stand
/// (Monaco Tabac) clears by 2.27 m with the roof overhang included.
pub const GRANDSTAND_TRACK_CLEARANCE_M: f64 = 2.0;

/// World `(x, z)` plan-view corners of a grandstand footprint at `s_m` and
/// signed `lateral_m`, metres, covering the walls and the cantilever roof
/// overhang. Uses the 3D view anchor frame: origin at the anchor, `+x` along
/// the track (flipped on the right side) and `+z` away from the track.
pub fn grandstand_footprint(
    samples: &CenterlineSamples,
    s_m: f64,
    lateral_m: f64,
) -> [[f64; 2]; 4] {
    let frame = samples.at_s(s_m);
    let sign = if lateral_m >= 0.0 { 1.0 } else { -1.0 };
    let origin = [
        frame.x + frame.left_x * lateral_m,
        frame.z + frame.left_z * lateral_m,
    ];
    let along = [frame.tangent_x * sign, frame.tangent_z * sign];
    let away = [frame.left_x * sign, frame.left_z * sign];
    let local = [
        [-GRANDSTAND_ROOF_HALF_WIDTH_M, GRANDSTAND_ROOF_FRONT_Z_M],
        [GRANDSTAND_ROOF_HALF_WIDTH_M, GRANDSTAND_ROOF_FRONT_Z_M],
        [GRANDSTAND_ROOF_HALF_WIDTH_M, GRANDSTAND_ROOF_BACK_Z_M],
        [-GRANDSTAND_ROOF_HALF_WIDTH_M, GRANDSTAND_ROOF_BACK_Z_M],
    ];
    let mut corners = [[0.0; 2]; 4];
    for (corner, [x, z]) in corners.iter_mut().zip(local) {
        corner[0] = origin[0] + along[0] * x + away[0] * z;
        corner[1] = origin[1] + along[1] * x + away[1] * z;
    }
    corners
}

/// Bridge and tunnel spans; Monza has none, Suzuka and Monaco use these.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Features {
    pub bridges: Vec<FeatureSpan>,
    pub tunnels: Vec<FeatureSpan>,
}

/// One bridge or tunnel on the lap.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeatureSpan {
    pub name: String,
    pub start_s_m: f64,
    pub end_s_m: f64,
    pub clearance_m: f64,
}

/// A point in track coordinates: arc length `s` and signed lateral offset `d`
/// (positive to the left of the direction of travel).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackPoint {
    pub s: f64,
    pub d: f64,
}

/// Geometry queries the simulation needs from any track (a production track
/// pack or the flat Spike 2 test track).
pub trait TrackModel {
    /// Lap length in metres.
    fn length_m(&self) -> f64;
    /// World position `(x, z)` and heading in radians at arc length `s`.
    fn centerline(&self, s_m: f64) -> (f64, f64, f64);
    /// Closest point on the centreline to world `(x, z)`.
    fn project(&self, x: f64, z: f64) -> TrackPoint;
    /// Closest point on the centreline to world `(x, z)`, preferring the
    /// layer the car is already on (`near_s`) where two parts of the circuit
    /// cross at a bridge or tunnel. Tracks without crossings can use the
    /// nearest point directly.
    fn project_near(&self, x: f64, z: f64, near_s: f64) -> TrackPoint {
        let _ = near_s;
        self.project(x, z)
    }
    /// Local projection around `near_s`, searching only the centreline near
    /// the layer the car is already on (no full-track search per call).
    fn project_local_near(&self, x: f64, z: f64, near_s: f64) -> TrackPoint {
        self.project_near(x, z, near_s)
    }
    /// True when lateral offset `d` is on the tarmac at `s`.
    fn is_on_track(&self, s_m: f64, d_m: f64) -> bool;
    /// True when `s` is inside a Straight Mode zone.
    fn in_straight_zone(&self, s_m: f64) -> bool;
    /// Racing-line target speed at `s_m`, km/h, or `None` for a track without
    /// a racing-line speed profile (such as the flat test track).
    fn racing_line_speed_kmh(&self, s_m: f64) -> Option<f64> {
        let _ = s_m;
        None
    }
    /// True when world `(x, z)` lies within the pit lane corridor, even while
    /// the lane still overlaps the track ribbon near entry and exit.
    fn in_pit_corridor(&self, x: f64, z: f64) -> bool {
        let _ = (x, z);
        false
    }
    /// Left and right half-widths of the tarmac at `s_m`, metres, or `None`
    /// for a track without a width profile (track limits then use the centre).
    fn tarmac_width(&self, s_m: f64) -> Option<(f64, f64)> {
        let _ = s_m;
        None
    }
    /// True when any part of the car body touches the track inside the
    /// track-limit boundary. The body is the three contact circles used for
    /// car-to-car contact (radius 1.0 m, centres 1.8 m ahead, at and 1.8 m
    /// behind the car centre), so a car counts as out of track only when no
    /// part of it touches the boundary or the tarmac inside it.
    fn car_touches_track(&self, x: f64, z: f64, yaw: f64, near_s: Option<f64>) -> bool {
        let (sin_yaw, cos_yaw) = yaw.sin_cos();
        for offset in [-TRACK_LIMIT_CAR_OFFSET_M, 0.0, TRACK_LIMIT_CAR_OFFSET_M] {
            let cx = x + cos_yaw * offset;
            let cz = z + sin_yaw * offset;
            let point = match near_s {
                Some(s) => self.project_near(cx, cz, s),
                None => self.project(cx, cz),
            };
            let Some((left, right)) = self.tarmac_width(point.s) else {
                if self.is_on_track(point.s, point.d) {
                    return true;
                }
                continue;
            };
            let gap = if point.d > left {
                point.d - left
            } else if point.d < -right {
                -right - point.d
            } else {
                0.0
            };
            if gap <= TRACK_LIMIT_CAR_RADIUS_M + 1e-9 {
                return true;
            }
        }
        false
    }
    /// Left and right barrier offsets from the centreline at `s_m`, metres,
    /// or `None` for a track without barriers.
    fn barrier_offsets(&self, s_m: f64) -> Option<(f64, f64)> {
        let _ = s_m;
        None
    }
    /// Barrier contact on one side at `s_m`, with the pit wall opening state.
    fn barrier_contact(&self, s_m: f64, side: Side) -> Option<BarrierContact> {
        let _ = (s_m, side);
        None
    }
    /// Smallest left and right barrier offsets touching the station window
    /// `s_m ± half_window_m`, for a cheap no-contact precheck.
    fn barrier_offsets_near(&self, s_m: f64, half_window_m: f64) -> Option<(f64, f64)> {
        let _ = half_window_m;
        self.barrier_offsets(s_m)
    }
}

/// Radius of each car-body circle used for track-limit contact, metres
/// (matches the car-to-car contact circles: a 2.0 m wide Spec car).
pub const TRACK_LIMIT_CAR_RADIUS_M: f64 = 1.0;
/// Offset of the front and rear car-body circle centres from the car centre, m.
pub const TRACK_LIMIT_CAR_OFFSET_M: f64 = 1.8;

/// A validated track pack with precomputed centreline frames and the queries
/// the simulation needs: projection, on-track test, Straight Mode zones and
/// sector lookup.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackGeometry {
    pack: TrackPack,
    samples: CenterlineSamples,
    pit_lane: PitLaneSamples,
    /// Station intervals (unwrapped within `[0, length]`) where the pit lane
    /// path crosses a pit wall within `PIT_WALL_OPENING_HALF_WIDTH_M` of it;
    /// the wall is omitted and its constraint skipped there.
    pit_wall_openings: Vec<(f64, f64)>,
    /// Lane station from which the lane path has separated from the pack
    /// racing line by `PIT_ENTRY_CLEAR_M`, m.
    pit_entry_commit_s_m: f64,
}

impl TrackGeometry {
    pub fn new(pack: TrackPack) -> Self {
        let samples = CenterlineSamples::new(&pack.centerline);
        let pit_lane = PitLaneSamples::new(&pack.pit_lane);
        let mut geometry = Self {
            pack,
            samples,
            pit_lane,
            pit_wall_openings: Vec::new(),
            pit_entry_commit_s_m: 0.0,
        };
        geometry.pit_wall_openings = geometry.compute_pit_wall_openings();
        geometry.pit_entry_commit_s_m = geometry.compute_pit_entry_commit_s();
        geometry
    }

    /// Pit wall openings (station intervals where the pit lane path crosses a
    /// pit wall), computed from the geometry of the path and the wall line.
    pub fn pit_wall_openings(&self) -> &[(f64, f64)] {
        &self.pit_wall_openings
    }

    /// True when `s_m` lies in an opening of the pit wall.
    pub fn in_pit_wall_opening(&self, s_m: f64) -> bool {
        let length = self.samples.length_m();
        if length <= 0.0 || self.pit_wall_openings.is_empty() {
            return false;
        }
        let s = s_m.rem_euclid(length);
        self.pit_wall_openings
            .iter()
            .any(|&(start, end)| s >= start - 1e-9 && s <= end + 1e-9)
    }

    fn compute_pit_wall_openings(&self) -> Vec<(f64, f64)> {
        let mut openings = Vec::new();
        if self.pit_lane.length_m <= 0.0 || self.samples.frames().is_empty() {
            return openings;
        }
        for barrier in &self.pack.barriers {
            if barrier.kind != BarrierKind::PitWall {
                continue;
            }
            let start = barrier.start_s_m;
            let end = barrier.end_s_m;
            if !(start.is_finite() && end.is_finite()) || end <= start || start < 0.0 {
                continue;
            }
            let sign = match barrier.side {
                Side::Left => 1.0,
                Side::Right => -1.0,
            };
            let steps = ((end - start) / BARRIER_SPAN_SAMPLE_STEP_M).ceil().max(1.0) as usize;
            let mut current: Option<(f64, f64)> = None;
            for step in 0..=steps {
                let s = start + (end - start) * step as f64 / steps as f64;
                let frame = self.samples.at_s(s);
                let wx = frame.x + frame.left_x * sign * barrier.offset_m;
                let wz = frame.z + frame.left_z * sign * barrier.offset_m;
                let within =
                    self.pit_lane.project(wx, wz).distance_m <= PIT_WALL_OPENING_HALF_WIDTH_M;
                match (&mut current, within) {
                    (None, true) => current = Some((s, s)),
                    (Some((_, opening_end)), true) => *opening_end = s,
                    (Some(interval), false) => {
                        if interval.1 > interval.0 {
                            openings.push(*interval);
                        }
                        current = None;
                    }
                    (None, false) => {}
                }
            }
            if let Some(interval) = current
                && interval.1 > interval.0
            {
                openings.push(interval);
            }
        }
        // Keep the intervals independent of the barrier order in the pack.
        openings.sort_by(|a, b| a.0.total_cmp(&b.0));
        openings
    }

    fn barrier_spans_at(&self, s_m: f64) -> (Option<&Barrier>, Option<&Barrier>) {
        let length = self.samples.length_m();
        let s = if length > 0.0 {
            s_m.rem_euclid(length)
        } else {
            0.0
        };
        let mut left = None;
        let mut right = None;
        for barrier in &self.pack.barriers {
            if !station_in_span(barrier.start_s_m, barrier.end_s_m, s, length) {
                continue;
            }
            match barrier.side {
                Side::Left => left = Some(barrier),
                Side::Right => right = Some(barrier),
            }
        }
        (left, right)
    }

    /// Lane station from which a car steering onto the pit path is committed
    /// to the lane: the path is at least `PIT_ENTRY_CLEAR_M` from the pack
    /// racing line, so a car following the racing line is not mistaken for a
    /// pit-bound one. Zero when the lane separates from the racing line at
    /// the entry itself.
    pub fn pit_entry_commit_s_m(&self) -> f64 {
        self.pit_entry_commit_s_m
    }

    /// True when world `(x, z)` is steering onto the pit entry path while
    /// still on the track ribbon: within `PIT_ENTRY_TOLERANCE_M` of the lane
    /// path, at or past the entry commitment station and inside the entry
    /// zone. Leaving the track ribbon into the lane corridor also counts
    /// (see `Session`).
    pub fn in_pit_entry(&self, x: f64, z: f64) -> bool {
        if self.pit_lane.length_m <= 0.0 {
            return false;
        }
        let point = self.pit_lane.project(x, z);
        point.lane_s_m <= PIT_ENTRY_ZONE_M
            && point.lane_s_m >= self.pit_entry_commit_s_m
            && point.distance_m <= PIT_ENTRY_TOLERANCE_M
    }

    fn compute_pit_entry_commit_s(&self) -> f64 {
        let length = self.pit_lane.length_m;
        if length <= 0.0 {
            return 0.0;
        }
        let offsets = &self.pack.racing_line.offset_m;
        if offsets.len() != self.samples.frames().len() {
            return 0.0;
        }
        let mut commit = 0.0;
        for frame in self.pit_lane.frames() {
            if frame.s_m > length * 0.5 {
                break;
            }
            let point = self.project(frame.x, frame.z);
            let racing_offset = racing_line_offset_at(&self.pack, &self.samples, point.s);
            if (point.d - racing_offset).abs() <= PIT_ENTRY_CLEAR_M {
                commit = frame.s_m;
            }
        }
        commit
    }

    pub fn pack(&self) -> &TrackPack {
        &self.pack
    }

    pub fn samples(&self) -> &CenterlineSamples {
        &self.samples
    }

    pub fn pit_lane_samples(&self) -> &PitLaneSamples {
        &self.pit_lane
    }

    pub fn length_m(&self) -> f64 {
        self.samples.length_m()
    }

    /// Speed limit of this circuit's pit lane, km/h.
    pub fn pit_lane_speed_limit_kmh(&self) -> f64 {
        self.pack.pit_lane.speed_limit_kmh
    }

    /// Closest point on the pit lane path to world `(x, z)`.
    pub fn project_pit_lane(&self, x: f64, z: f64) -> PitLanePoint {
        self.pit_lane.project(x, z)
    }

    /// Interpolated frame along the pit lane path at `lane_s_m`.
    pub fn pit_lane_frame(&self, lane_s_m: f64) -> Frame {
        self.pit_lane.at_s(lane_s_m)
    }

    /// True when world `(x, z)` lies within `PIT_LANE_HALF_WIDTH_M` of the
    /// pit lane centre path.
    pub fn in_pit_corridor(&self, x: f64, z: f64) -> bool {
        if self.pit_lane.length_m <= 0.0 {
            return false;
        }
        self.pit_lane.project(x, z).distance_m <= PIT_LANE_HALF_WIDTH_M
    }

    /// Pit box for a 1-based slot on this circuit.
    pub fn pit_box(&self, slot: u8) -> Option<&PitBox> {
        self.pack
            .pit_lane
            .boxes
            .get(usize::from(slot.checked_sub(1)?))
    }

    /// Pit lane station of box `slot`, metres from the lane entry.
    pub fn pit_box_lane_s_m(&self, slot: u8) -> Option<f64> {
        self.pit_lane.box_lane_s_m(slot)
    }

    /// Left and right barrier offsets from the centreline at `s_m`, metres:
    /// the active barrier span at the exact station (piecewise constant, no
    /// centreline-frame lag); a side without a covering barrier falls back to
    /// the track edge plus `PIT_LANE_EDGE_MARGIN_M`.
    pub fn barrier_offsets(&self, s_m: f64) -> (f64, f64) {
        let (left, right) = self.barrier_spans_at(s_m);
        let (left_width, right_width) = self.width_at(s_m);
        (
            left.map_or(left_width + PIT_LANE_EDGE_MARGIN_M, |b| b.offset_m),
            right.map_or(right_width + PIT_LANE_EDGE_MARGIN_M, |b| b.offset_m),
        )
    }

    /// Barrier contact on `side` at `s_m`: the active barrier span at the
    /// exact station, with the opening state for a pit wall.
    pub fn barrier_contact(&self, s_m: f64, side: Side) -> BarrierContact {
        let length = self.samples.length_m();
        let s = if length > 0.0 {
            s_m.rem_euclid(length)
        } else {
            0.0
        };
        let barrier = match side {
            Side::Left => self.barrier_spans_at(s).0,
            Side::Right => self.barrier_spans_at(s).1,
        };
        match barrier {
            Some(barrier) => BarrierContact {
                offset_m: barrier.offset_m,
                kind: barrier.kind,
                open: barrier.kind == BarrierKind::PitWall && self.in_pit_wall_opening(s),
            },
            None => {
                let (left, right) = self.width_at(s);
                let width = match side {
                    Side::Left => left,
                    Side::Right => right,
                };
                BarrierContact {
                    offset_m: width + PIT_LANE_EDGE_MARGIN_M,
                    kind: BarrierKind::ConcreteWall,
                    open: false,
                }
            }
        }
    }

    /// Smallest left and right barrier offsets touching `s_m ± half_window_m`.
    pub fn barrier_offsets_near(&self, s_m: f64, half_window_m: f64) -> (f64, f64) {
        let length = self.samples.length_m();
        let fallback = self.barrier_offsets(s_m);
        if length <= 0.0 {
            return fallback;
        }
        let s = s_m.rem_euclid(length);
        let mut left: Option<f64> = None;
        let mut right: Option<f64> = None;
        for barrier in &self.pack.barriers {
            if !span_overlaps_window(barrier.start_s_m, barrier.end_s_m, s, half_window_m, length) {
                continue;
            }
            let slot = match barrier.side {
                Side::Left => &mut left,
                Side::Right => &mut right,
            };
            *slot = Some(slot.map_or(barrier.offset_m, |value: f64| value.min(barrier.offset_m)));
        }
        (left.unwrap_or(fallback.0), right.unwrap_or(fallback.1))
    }

    /// Local centreline projection around the layer at `near_s`: searches
    /// only the centreline segments near the previous station (about ±32 m)
    /// and falls back to the full projection when the point is far from that
    /// stretch. Deterministic and allocation-free.
    pub fn project_local_near(&self, x: f64, z: f64, near_s: f64) -> TrackPoint {
        let frames = self.samples.frames();
        let count = frames.len();
        let length = self.samples.length_m();
        if count < 2 || length <= 0.0 {
            return self.project_near(x, z, near_s);
        }
        let s_prev = near_s.rem_euclid(length);
        let start_index = frames.partition_point(|frame| frame.s_m <= s_prev);
        let base = if start_index == 0 { 0 } else { start_index - 1 };
        let window = 8usize;
        let mut best: Option<(f64, TrackPoint)> = None;
        for offset in 0..=(2 * window) {
            let index = (base + count + offset - window) % count;
            let a = frames[index];
            let b = frames[(index + 1) % count];
            let seg_x = b.x - a.x;
            let seg_z = b.z - a.z;
            let len2 = seg_x * seg_x + seg_z * seg_z;
            if len2 <= 0.0 {
                continue;
            }
            let len = len2.sqrt();
            let t = (((x - a.x) * seg_x + (z - a.z) * seg_z) / len2).clamp(0.0, 1.0);
            let px = a.x + seg_x * t;
            let pz = a.z + seg_z * t;
            let dx = x - px;
            let dz = z - pz;
            let dist2 = dx * dx + dz * dz;
            let left_x = -seg_z / len;
            let left_z = seg_x / len;
            let mut s = (a.s_m + len * t).rem_euclid(length);
            if s > length - 1e-3 {
                s = 0.0;
            }
            if best.is_none_or(|(best_dist2, _)| dist2 < best_dist2) {
                best = Some((
                    dist2,
                    TrackPoint {
                        s,
                        d: dx * left_x + dz * left_z,
                    },
                ));
            }
        }
        match best {
            Some((dist2, point)) if dist2 <= 100.0 => point,
            _ => self.project_near(x, z, near_s),
        }
    }

    pub fn frame(&self, s_m: f64) -> Frame {
        self.samples.at_s(s_m)
    }

    /// Target speed of the track pack's racing-line speed profile at `s_m`,
    /// km/h, interpolated linearly between centreline points. `None` when the
    /// pack has no usable profile (one value per centreline point is required).
    pub fn racing_line_speed_kmh(&self, s_m: f64) -> Option<f64> {
        let speeds = &self.pack.racing_line.speed_kmh;
        let frames = self.samples.frames();
        let length = self.samples.length_m();
        if speeds.len() != frames.len() || frames.is_empty() || length <= 0.0 {
            return None;
        }
        let s = s_m.rem_euclid(length);
        let next_index = frames.partition_point(|frame| frame.s_m <= s);
        if next_index == 0 {
            return Some(speeds[0]);
        }
        let index = next_index - 1;
        let next = (index + 1) % frames.len();
        let start_s = frames[index].s_m;
        let end_s = if next == 0 {
            frames[next].s_m + length
        } else {
            frames[next].s_m
        };
        let span = end_s - start_s;
        let t = if span > 0.0 {
            ((s - start_s) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some(speeds[index] + (speeds[next] - speeds[index]) * t)
    }

    /// Left and right half-widths at `s_m`, metres.
    pub fn width_at(&self, s_m: f64) -> (f64, f64) {
        self.pack.width_profile.sample(s_m, self.samples.length_m())
    }

    /// Signed banking angle at `s_m` in degrees (positive raises the left
    /// edge). Flat corners contribute 0; banked corners fade in and out over
    /// up to 40 m at their entry and exit so the road surface joins smoothly.
    pub fn bank_deg_at(&self, s_m: f64) -> f64 {
        let length = self.samples.length_m();
        if length <= 0.0 {
            return 0.0;
        }
        let s = s_m.rem_euclid(length);
        let corners = &self.pack.corners;
        for (index, corner) in corners.iter().enumerate() {
            let Some(bank) = corner.bank_deg else {
                continue;
            };
            if s < corner.entry_s_m || s > corner.exit_s_m {
                continue;
            }
            // Adjacent banked corners (T10/T11/T12 at Buddh) form one banked
            // run, so the surface fades in and out only at the outer ends.
            let mut start = corner.entry_s_m;
            let mut end = corner.exit_s_m;
            let mut first = index;
            while first > 0 {
                let previous = &corners[first - 1];
                if previous.bank_deg.is_some() && (previous.exit_s_m - start).abs() <= 1.0 {
                    start = previous.entry_s_m;
                    first -= 1;
                } else {
                    break;
                }
            }
            let mut last = index;
            while last + 1 < corners.len() {
                let next = &corners[last + 1];
                if next.bank_deg.is_some() && (next.entry_s_m - end).abs() <= 1.0 {
                    end = next.exit_s_m;
                    last += 1;
                } else {
                    break;
                }
            }
            let span = end - start;
            if span <= 0.0 {
                continue;
            }
            let fade = 40.0f64.min(span * 0.2);
            let fade_in = ((s - start) / fade).clamp(0.0, 1.0);
            let fade_out = ((end - s) / fade).clamp(0.0, 1.0);
            let weight_in = fade_in * fade_in * (3.0 - 2.0 * fade_in);
            let weight_out = fade_out * fade_out * (3.0 - 2.0 * fade_out);
            return bank * weight_in.min(weight_out);
        }
        0.0
    }

    /// Projects world `(x, z)` onto the centreline: every segment is projected
    /// exactly and the nearest one gives `s` and `d`. At a figure-of-eight
    /// crossing the nearest segment is the road the point sits on; use
    /// [`TrackGeometry::project_near`] to keep a car on its layer.
    pub fn project(&self, x: f64, z: f64) -> TrackPoint {
        self.project_with_hint(x, z, None)
    }

    /// Projects world `(x, z)` onto the centreline, preferring the layer that
    /// contains `near_s` when two parts of the circuit cross at a bridge or
    /// tunnel. A car on the upper road of an overpass therefore keeps the
    /// upper station and a car on the lower road keeps the lower station.
    pub fn project_near(&self, x: f64, z: f64, near_s: f64) -> TrackPoint {
        self.project_with_hint(x, z, Some(near_s))
    }

    fn project_with_hint(&self, x: f64, z: f64, near_s: Option<f64>) -> TrackPoint {
        let frames = self.samples.frames();
        let count = frames.len();
        if count == 0 {
            return TrackPoint { s: 0.0, d: 0.0 };
        }
        if count == 1 {
            let f = frames[0];
            return TrackPoint {
                s: f.s_m,
                d: (x - f.x) * f.left_x + (z - f.z) * f.left_z,
            };
        }
        let length = self.samples.length_m();
        let mut best_any: Option<(f64, TrackPoint)> = None;
        let mut best_near: Option<(f64, TrackPoint)> = None;
        for index in 0..count {
            let a = frames[index];
            let b = frames[(index + 1) % count];
            let seg_x = b.x - a.x;
            let seg_z = b.z - a.z;
            let len2 = seg_x * seg_x + seg_z * seg_z;
            if len2 <= 0.0 {
                continue;
            }
            let len = len2.sqrt();
            let t = (((x - a.x) * seg_x + (z - a.z) * seg_z) / len2).clamp(0.0, 1.0);
            let px = a.x + seg_x * t;
            let pz = a.z + seg_z * t;
            let dx = x - px;
            let dz = z - pz;
            let dist2 = dx * dx + dz * dz;
            let left_x = -seg_z / len;
            let left_z = seg_x / len;
            let mut s = a.s_m + len * t;
            if length > 0.0 {
                s = s.rem_euclid(length);
                // Micro-drift at rest around the closing segment must land
                // on s = 0, not just behind the line, or it looks like a lap.
                if s > length - 1e-3 {
                    s = 0.0;
                }
            }
            let candidate = TrackPoint {
                s,
                d: dx * left_x + dz * left_z,
            };
            if best_any.is_none_or(|(best, _)| dist2 < best) {
                best_any = Some((dist2, candidate));
            }
            if let Some(prev_s) = near_s {
                let mut delta = (s - prev_s).abs();
                if length > 0.0 {
                    delta = delta.min(length - delta);
                }
                if delta <= LAYER_CONTINUITY_MAX_STEP_M
                    && best_near.is_none_or(|(best, _)| dist2 < best)
                {
                    best_near = Some((dist2, candidate));
                }
            }
        }
        let Some((any_dist2, any_point)) = best_any else {
            return TrackPoint {
                s: frames[0].s_m,
                d: 0.0,
            };
        };
        if let Some((near_dist2, near_point)) = best_near
            && near_dist2 <= any_dist2 + LAYER_CONTINUITY_MARGIN_M * LAYER_CONTINUITY_MARGIN_M
        {
            return near_point;
        }
        any_point
    }

    pub fn is_on_track(&self, s_m: f64, d_m: f64) -> bool {
        let (left, right) = self.width_at(s_m);
        d_m <= left && d_m >= -right
    }

    /// How far a car at station `s_m` and signed lateral offset `d_m` is on a
    /// kerb: 0.0 away from kerbs, 1.0 across the kerb strip. Fades in over the
    /// last `KERB_EDGE_OVERLAP_M` of tarmac before the kerb edge and out past
    /// the kerb's outer edge. Positive `d_m` is the left side.
    pub fn kerb_contact(&self, s_m: f64, d_m: f64) -> f64 {
        let length = self.samples.length_m();
        if length <= 0.0 {
            return 0.0;
        }
        let s = s_m.rem_euclid(length);
        let (left, right) = self.width_at(s);
        let (side, edge) = if d_m >= 0.0 {
            (Side::Left, left)
        } else {
            (Side::Right, right)
        };
        let offset = d_m.abs() - edge;
        let mut contact: f64 = 0.0;
        for kerb in &self.pack.kerbs {
            if kerb.side != side {
                continue;
            }
            let in_span = if kerb.start_s_m <= kerb.end_s_m {
                s >= kerb.start_s_m && s <= kerb.end_s_m
            } else {
                s >= kerb.start_s_m || s <= kerb.end_s_m
            };
            if !in_span {
                continue;
            }
            let enter = ((offset + KERB_EDGE_OVERLAP_M) / KERB_EDGE_OVERLAP_M).clamp(0.0, 1.0);
            let leave = ((kerb.width_m + KERB_EDGE_OVERLAP_M - offset) / KERB_EDGE_OVERLAP_M)
                .clamp(0.0, 1.0);
            contact = contact.max(enter.min(leave));
        }
        contact
    }

    /// True when `s_m` sits inside a Straight Mode zone. An empty zone list
    /// (Monaco) keeps Active Aero in Corner Mode for the whole lap.
    pub fn in_straight_zone(&self, s_m: f64) -> bool {
        let length = self.samples.length_m();
        if length <= 0.0 {
            return false;
        }
        let s = s_m.rem_euclid(length);
        self.pack.straight_mode_zones.iter().any(|zone| {
            if zone.start_s_m <= zone.end_s_m {
                s >= zone.start_s_m && s <= zone.end_s_m
            } else {
                s >= zone.start_s_m || s <= zone.end_s_m
            }
        })
    }

    /// Zero-based index of the timing sector containing `s_m`.
    pub fn sector_index(&self, s_m: f64) -> usize {
        let length = self.samples.length_m();
        let s = if length > 0.0 {
            s_m.rem_euclid(length)
        } else {
            0.0
        };
        self.pack
            .sectors
            .iter()
            .position(|sector| s < sector.end_s_m)
            .unwrap_or_else(|| self.pack.sectors.len().saturating_sub(1))
    }
}

impl TrackModel for TrackGeometry {
    fn length_m(&self) -> f64 {
        TrackGeometry::length_m(self)
    }

    fn centerline(&self, s_m: f64) -> (f64, f64, f64) {
        let frame = self.samples.at_s(s_m);
        (frame.x, frame.z, frame.tangent_z.atan2(frame.tangent_x))
    }

    fn project(&self, x: f64, z: f64) -> TrackPoint {
        TrackGeometry::project(self, x, z)
    }

    fn project_near(&self, x: f64, z: f64, near_s: f64) -> TrackPoint {
        TrackGeometry::project_near(self, x, z, near_s)
    }

    fn is_on_track(&self, s_m: f64, d_m: f64) -> bool {
        TrackGeometry::is_on_track(self, s_m, d_m)
    }

    fn tarmac_width(&self, s_m: f64) -> Option<(f64, f64)> {
        Some(TrackGeometry::width_at(self, s_m))
    }

    fn in_straight_zone(&self, s_m: f64) -> bool {
        TrackGeometry::in_straight_zone(self, s_m)
    }

    fn racing_line_speed_kmh(&self, s_m: f64) -> Option<f64> {
        TrackGeometry::racing_line_speed_kmh(self, s_m)
    }

    fn in_pit_corridor(&self, x: f64, z: f64) -> bool {
        TrackGeometry::in_pit_corridor(self, x, z)
    }

    fn barrier_offsets(&self, s_m: f64) -> Option<(f64, f64)> {
        Some(TrackGeometry::barrier_offsets(self, s_m))
    }

    fn barrier_contact(&self, s_m: f64, side: Side) -> Option<BarrierContact> {
        Some(TrackGeometry::barrier_contact(self, s_m, side))
    }

    fn barrier_offsets_near(&self, s_m: f64, half_window_m: f64) -> Option<(f64, f64)> {
        Some(TrackGeometry::barrier_offsets_near(
            self,
            s_m,
            half_window_m,
        ))
    }

    fn project_local_near(&self, x: f64, z: f64, near_s: f64) -> TrackPoint {
        TrackGeometry::project_local_near(self, x, z, near_s)
    }
}

/// Racing-line lateral offset at `s_m`, metres, interpolated between the
/// centreline frames.
fn racing_line_offset_at(pack: &TrackPack, samples: &CenterlineSamples, s_m: f64) -> f64 {
    let offsets = &pack.racing_line.offset_m;
    let frames = samples.frames();
    let length = samples.length_m();
    if offsets.len() != frames.len() || frames.is_empty() || length <= 0.0 {
        return 0.0;
    }
    let s = s_m.rem_euclid(length);
    let next_index = frames.partition_point(|frame| frame.s_m <= s);
    if next_index == 0 {
        return offsets[0];
    }
    let index = next_index - 1;
    let next = (index + 1) % frames.len();
    let start_s = frames[index].s_m;
    let end_s = if next == 0 {
        frames[next].s_m + length
    } else {
        frames[next].s_m
    };
    let span = end_s - start_s;
    let t = if span > 0.0 {
        ((s - start_s) / span).clamp(0.0, 1.0)
    } else {
        0.0
    };
    offsets[index] + (offsets[next] - offsets[index]) * t
}

/// True when `s_m` falls inside the station interval `start_s_m..=end_s_m`,
/// wrapping across the start/finish line when `end_s_m < start_s_m`.
fn station_in_span(start_s_m: f64, end_s_m: f64, s_m: f64, length_m: f64) -> bool {
    if length_m <= 0.0 {
        return false;
    }
    let s = s_m.rem_euclid(length_m);
    if start_s_m <= end_s_m {
        s >= start_s_m && s <= end_s_m
    } else {
        s >= start_s_m || s <= end_s_m
    }
}

/// True when the closed-lap interval `start_s_m..=end_s_m` overlaps the
/// station window `s_m ± half_window_m`.
fn span_overlaps_window(
    start_s_m: f64,
    end_s_m: f64,
    s_m: f64,
    half_window_m: f64,
    length_m: f64,
) -> bool {
    if length_m <= 0.0 {
        return false;
    }
    let window_start = s_m - half_window_m;
    let window_end = s_m + half_window_m;
    for shift in [-length_m, 0.0, length_m] {
        let start = start_s_m + shift;
        let end = end_s_m + shift;
        if start <= window_end && end >= window_start {
            return true;
        }
    }
    false
}

/// Arc-length frame at one centreline station.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub s_m: f64,
    pub x: f64,
    pub z: f64,
    pub tangent_x: f64,
    pub tangent_z: f64,
    pub left_x: f64,
    pub left_z: f64,
}

/// Arc-length parameterisation of a closed centreline. Point `i` sits at
/// cumulative distance `s_m`; the last point connects back to the first.
#[derive(Debug, Clone, PartialEq)]
pub struct CenterlineSamples {
    frames: Vec<Frame>,
    length_m: f64,
}

fn finite_pair(point: [f64; 2]) -> bool {
    point[0].is_finite() && point[1].is_finite()
}

/// Twice the signed area enclosed by the centreline in the `x-z` plane with
/// `x` east and `z` north; negative means clockwise.
fn signed_area_m2(points: &[[f64; 2]]) -> f64 {
    let count = points.len();
    let mut sum = 0.0;
    for (index, a) in points.iter().enumerate() {
        let b = points[(index + 1) % count];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    sum / 2.0
}

impl CenterlineSamples {
    /// Samples tangents by central difference and accumulates arc length.
    pub fn new(centerline: &Centerline) -> Self {
        let points = &centerline.points;
        let count = points.len();
        if count == 0 {
            return Self {
                frames: Vec::new(),
                length_m: 0.0,
            };
        }
        let mut cumulative = Vec::with_capacity(count);
        let mut total = 0.0;
        for index in 0..count {
            cumulative.push(total);
            let next = points[(index + 1) % count];
            total += (next[0] - points[index][0]).hypot(next[1] - points[index][1]);
        }
        let mut frames = Vec::with_capacity(count);
        for index in 0..count {
            let previous = points[(index + count - 1) % count];
            let next = points[(index + 1) % count];
            let dx = next[0] - previous[0];
            let dz = next[1] - previous[1];
            let norm = dx.hypot(dz);
            let (tangent_x, tangent_z) = if norm > 0.0 {
                (dx / norm, dz / norm)
            } else {
                (1.0, 0.0)
            };
            frames.push(Frame {
                s_m: cumulative[index],
                x: points[index][0],
                z: points[index][1],
                tangent_x,
                tangent_z,
                left_x: -tangent_z,
                left_z: tangent_x,
            });
        }
        Self {
            frames,
            length_m: total,
        }
    }

    pub fn frames(&self) -> &[Frame] {
        &self.frames
    }

    pub fn length_m(&self) -> f64 {
        self.length_m
    }

    /// Interpolated frame at arc length `s_m`; wraps into `[0, length)`.
    pub fn at_s(&self, s_m: f64) -> Frame {
        if self.frames.is_empty() {
            return Frame {
                s_m: 0.0,
                x: 0.0,
                z: 0.0,
                tangent_x: 1.0,
                tangent_z: 0.0,
                left_x: 0.0,
                left_z: 1.0,
            };
        }
        if self.length_m <= 0.0 {
            return self.frames[0];
        }
        let s = s_m.rem_euclid(self.length_m);
        let count = self.frames.len();
        let next_index = self.frames.partition_point(|frame| frame.s_m <= s);
        if next_index == 0 {
            return self.frames[0];
        }
        let index = next_index - 1;
        let next = (index + 1) % count;
        let start = self.frames[index];
        let end = self.frames[next];
        let end_s = if next == 0 {
            end.s_m + self.length_m
        } else {
            end.s_m
        };
        let span = end_s - start.s_m;
        let t = if span > 0.0 {
            ((s - start.s_m) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let tangent_x = start.tangent_x + (end.tangent_x - start.tangent_x) * t;
        let tangent_z = start.tangent_z + (end.tangent_z - start.tangent_z) * t;
        let norm = tangent_x.hypot(tangent_z);
        let (tangent_x, tangent_z) = if norm > 0.0 {
            (tangent_x / norm, tangent_z / norm)
        } else {
            (start.tangent_x, start.tangent_z)
        };
        Frame {
            s_m: s,
            x: start.x + (end.x - start.x) * t,
            z: start.z + (end.z - start.z) * t,
            tangent_x,
            tangent_z,
            left_x: -tangent_z,
            left_z: tangent_x,
        }
    }
}

impl WidthProfile {
    /// Left and right half-widths at `s_m`, interpolated linearly between
    /// anchors and wrapping from the last anchor back to the first.
    pub fn sample(&self, s_m: f64, length_m: f64) -> (f64, f64) {
        let count = self.anchors.len();
        if count == 0 || length_m <= 0.0 {
            return (0.0, 0.0);
        }
        let s = s_m.rem_euclid(length_m);
        let next_index = self.anchors.partition_point(|anchor| anchor.s_m <= s);
        let (start, end, start_shift, end_shift) = if next_index == 0 {
            (&self.anchors[count - 1], &self.anchors[0], -length_m, 0.0)
        } else if next_index == count {
            (&self.anchors[count - 1], &self.anchors[0], 0.0, length_m)
        } else {
            (
                &self.anchors[next_index - 1],
                &self.anchors[next_index],
                0.0,
                0.0,
            )
        };
        let start_s = start.s_m + start_shift;
        let end_s = end.s_m + end_shift;
        let span = end_s - start_s;
        let t = if span > 0.0 {
            ((s - start_s) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (
            start.left_m + (end.left_m - start.left_m) * t,
            start.right_m + (end.right_m - start.right_m) * t,
        )
    }
}

impl ElevationProfile {
    /// Highest minus lowest elevation anchor, in metres.
    pub fn range_m(&self) -> f64 {
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        for anchor in &self.anchors {
            low = low.min(anchor.y_m);
            high = high.max(anchor.y_m);
        }
        if low.is_finite() && high.is_finite() {
            high - low
        } else {
            0.0
        }
    }
}

impl TrackPack {
    /// Loads, parses and validates a track pack from `path`.
    pub fn load(path: &Path) -> Result<Self, TrackError> {
        let bytes = fs::read(path).map_err(|source| TrackError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse_json(path, &bytes)
    }

    /// Parses and validates a track pack from `json`, reporting errors against
    /// `label` (for example `"embedded monza.json"`).
    pub fn from_json(label: &str, json: &str) -> Result<Self, TrackError> {
        Self::parse_json(Path::new(label), json.as_bytes())
    }

    fn parse_json(label: &Path, bytes: &[u8]) -> Result<Self, TrackError> {
        let pack: TrackPack = serde_json::from_slice(bytes).map_err(|err| TrackError::Invalid {
            path: label.to_path_buf(),
            message: err.to_string(),
        })?;
        if let Err(problems) = pack.validate() {
            return Err(TrackError::Invalid {
                path: label.to_path_buf(),
                message: problems.join("; "),
            });
        }
        Ok(pack)
    }

    /// Checks every invariant and returns all problems found, or `Ok(())`.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut problems = Vec::new();
        self.validate_header_and_provenance(&mut problems);
        self.validate_geometry(&mut problems);
        let samples = self.validate_centerline(&mut problems);
        let Some(samples) = samples else {
            return if problems.is_empty() {
                Ok(())
            } else {
                Err(problems)
            };
        };
        let length_m = samples.length_m();
        self.validate_width_profile(length_m, &mut problems);
        self.validate_elevation_profile(length_m, &mut problems);
        self.validate_start_finish(&samples, &mut problems);
        self.validate_sectors(length_m, &mut problems);
        self.validate_corners(length_m, &mut problems);
        self.validate_grid_slots(&samples, &mut problems);
        self.validate_pit_lane(&samples, &mut problems);
        self.validate_straight_mode_zones(length_m, &mut problems);
        self.validate_overtake(&samples, &mut problems);
        self.validate_kerbs(length_m, &mut problems);
        self.validate_run_off(length_m, &mut problems);
        self.validate_barriers(&samples, &mut problems);
        self.validate_track_limit_boundary(&samples, &mut problems);
        self.validate_racing_line(&samples, &mut problems);
        self.validate_scenery(&samples, &mut problems);
        self.validate_features(length_m, &mut problems);
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems)
        }
    }

    fn validate_header_and_provenance(&self, problems: &mut Vec<String>) {
        if self.format != TRACK_PACK_FORMAT {
            problems.push(format!(
                "unsupported track pack format `{}`, expected `{TRACK_PACK_FORMAT}`",
                self.format
            ));
        }
        if self.circuit.trim().is_empty() {
            problems.push("missing metadata: circuit is empty".to_string());
        }
        if self.name.trim().is_empty() {
            problems.push("missing metadata: name is empty".to_string());
        }
        if !self.official_length_m.is_finite() || self.official_length_m <= 0.0 {
            problems.push(format!(
                "missing metadata: official_length_m {:.2} must be a positive length",
                self.official_length_m
            ));
        }
        let p = &self.provenance;
        if p.source.trim().is_empty()
            || p.source_url.trim().is_empty()
            || p.queried_via.trim().is_empty()
            || p.osm_base_timestamp.trim().is_empty()
            || p.importer.trim().is_empty()
            || p.authoring_tool.trim().is_empty()
            || p.draft.trim().is_empty()
        {
            problems.push(
                "missing metadata: provenance source, query, timestamp, importer, authoring_tool or draft is empty"
                    .to_string(),
            );
        }
        if p.license.trim().is_empty() || !p.license.contains("ODbL") {
            problems.push(format!(
                "provenance licence `{}` must name ODbL for OpenStreetMap data",
                p.license
            ));
        }
        if p.license_url.trim().is_empty() {
            problems.push("missing metadata: provenance license_url is empty".to_string());
        }
        if p.attribution.trim().is_empty() || !p.attribution.contains("OpenStreetMap") {
            problems.push(
                "provenance attribution is missing the OpenStreetMap credit (\"© OpenStreetMap contributors\")"
                    .to_string(),
            );
        }
        if p.official_f1_fia_maps_or_satellite_imagery_used {
            problems.push(
                "provenance says official F1/FIA maps or satellite imagery were used; they are not allowed"
                    .to_string(),
            );
        }
        if p.tum_racetrack_database_used {
            let license_ok = p
                .tum_license
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty());
            let attribution_ok = p
                .tum_attribution
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty());
            if !license_ok || !attribution_ok {
                problems.push(
                    "provenance uses the TUM racetrack database but is missing the LGPL-3.0 licence or attribution"
                        .to_string(),
                );
            }
        }
        if p.field_sources.is_empty() {
            problems.push("missing metadata: provenance.field_sources is empty".to_string());
        }
        for (key, value) in &p.field_sources {
            if value.trim().is_empty() {
                problems.push(format!("provenance.field_sources[{key}] is empty"));
            }
        }
    }

    fn validate_geometry(&self, problems: &mut Vec<String>) {
        let g = &self.geometry;
        if g.units != "metres" {
            problems.push(format!(
                "geometry.units is `{}`, expected `metres`",
                g.units
            ));
        }
        if g.x_axis != "east" {
            problems.push(format!(
                "geometry.x_axis is `{}`, expected `east`",
                g.x_axis
            ));
        }
        if g.z_axis != "north" {
            problems.push(format!(
                "geometry.z_axis is `{}`, expected `north`",
                g.z_axis
            ));
        }
        if g.y_axis != "up" {
            problems.push(format!("geometry.y_axis is `{}`, expected `up`", g.y_axis));
        }
        if g.lateral_convention.trim().is_empty() {
            problems.push("missing metadata: geometry.lateral_convention is empty".to_string());
        }
        if g.notes.is_empty() || g.notes.iter().any(|note| note.trim().is_empty()) {
            problems.push("missing metadata: geometry.notes is empty".to_string());
        }
        if !g.origin_lat_deg.is_finite() || !(-90.0..=90.0).contains(&g.origin_lat_deg) {
            problems.push(format!(
                "geometry.origin_lat_deg {:.4} is not a valid latitude",
                g.origin_lat_deg
            ));
        }
        if !g.origin_lon_deg.is_finite() || !(-180.0..=180.0).contains(&g.origin_lon_deg) {
            problems.push(format!(
                "geometry.origin_lon_deg {:.4} is not a valid longitude",
                g.origin_lon_deg
            ));
        }
    }

    fn validate_centerline(&self, problems: &mut Vec<String>) -> Option<CenterlineSamples> {
        let c = &self.centerline;
        let mut usable = true;
        if !c.closed {
            problems.push("centerline is not closed: `closed` is false".to_string());
            usable = false;
        }
        if c.spline.trim().is_empty() {
            problems.push("missing metadata: centerline.spline is empty".to_string());
        }
        let count = c.points.len();
        if count < 3 {
            problems.push(format!(
                "centerline needs at least 3 points to form a closed loop, found {count}"
            ));
            return None;
        }
        if !c.points.iter().all(|&point| finite_pair(point)) {
            problems.push("centerline contains a non-finite coordinate".to_string());
            return None;
        }
        for index in 0..count {
            let a = c.points[index];
            let b = c.points[(index + 1) % count];
            let spacing = (b[0] - a[0]).hypot(b[1] - a[1]);
            let allowed = (MIN_SPACING_M..=MAX_SPACING_M).contains(&spacing);
            if index + 1 == count {
                if !allowed {
                    problems.push(format!(
                        "centerline is not closed: the closing segment from the last point back to the first is {spacing:.2} m, outside the allowed {MIN_SPACING_M:.1}–{MAX_SPACING_M:.1} m spacing"
                    ));
                    usable = false;
                }
            } else if !allowed {
                problems.push(format!(
                    "centerline spacing between points {index} and {} is {spacing:.2} m, outside the allowed {MIN_SPACING_M:.1}–{MAX_SPACING_M:.1} m",
                    index + 1
                ));
                usable = false;
            }
        }
        if !usable {
            return None;
        }
        let samples = CenterlineSamples::new(c);
        let length_m = samples.length_m();
        if !c.length_m.is_finite() || (c.length_m - length_m).abs() > 0.1 {
            problems.push(format!(
                "centerline length_m {:.2} does not match the point geometry ({length_m:.2} m)",
                c.length_m
            ));
        }
        if self.official_length_m.is_finite() && self.official_length_m > 0.0 {
            let delta_pct = (length_m - self.official_length_m) / self.official_length_m * 100.0;
            if delta_pct.abs() > LENGTH_TOLERANCE_PCT {
                problems.push(format!(
                    "lap length {length_m:.2} m is {delta_pct:+.3} % from the official {:.1} m, outside tolerance (±{LENGTH_TOLERANCE_PCT:.1} %)",
                    self.official_length_m
                ));
            }
        }
        let area = signed_area_m2(&c.points);
        let actual_direction = if area < 0.0 {
            Direction::Clockwise
        } else {
            Direction::CounterClockwise
        };
        if self.geometry.direction_of_travel != actual_direction {
            problems.push(format!(
                "geometry.direction_of_travel is {} but the centerline winds {} in the x-z plane (x east, z north)",
                self.geometry.direction_of_travel.label(),
                actual_direction.label()
            ));
        }
        if !self.geometry.signed_area_m2.is_finite()
            || (self.geometry.signed_area_m2 - area).abs() > 1.0
        {
            problems.push(format!(
                "geometry.signed_area_m2 {:.1} does not match the centerline ({area:.1} m²)",
                self.geometry.signed_area_m2
            ));
        }
        self.validate_centerline_crossings(length_m, problems);
        Some(samples)
    }

    /// A closed centreline must not cross itself except where a bridge or
    /// tunnel span carries one of the crossing roads (a figure of eight such
    /// as Suzuka).
    fn validate_centerline_crossings(&self, length_m: f64, problems: &mut Vec<String>) {
        let points = &self.centerline.points;
        let count = points.len();
        if count < 4 {
            return;
        }
        let mut cumulative = Vec::with_capacity(count);
        let mut total = 0.0;
        for (index, a) in points.iter().enumerate() {
            cumulative.push(total);
            let b = points[(index + 1) % count];
            total += (b[0] - a[0]).hypot(b[1] - a[1]);
        }
        let covered_by_feature = |s_m: f64| {
            self.features
                .bridges
                .iter()
                .chain(self.features.tunnels.iter())
                .any(|span| s_m >= span.start_s_m - 0.05 && s_m <= span.end_s_m + 0.05)
        };
        let mut reported = 0usize;
        for i in 0..count {
            let a = points[i];
            let b = points[(i + 1) % count];
            let (a_min_x, a_max_x) = (a[0].min(b[0]), a[0].max(b[0]));
            let (a_min_z, a_max_z) = (a[1].min(b[1]), a[1].max(b[1]));
            let r_x = b[0] - a[0];
            let r_z = b[1] - a[1];
            let len_a = r_x.hypot(r_z);
            for j in (i + 2)..count {
                if i == 0 && j == count - 1 {
                    continue;
                }
                let c = points[j];
                let d = points[(j + 1) % count];
                if c[0].max(d[0]) < a_min_x
                    || c[0].min(d[0]) > a_max_x
                    || c[1].max(d[1]) < a_min_z
                    || c[1].min(d[1]) > a_max_z
                {
                    continue;
                }
                let s_x = d[0] - c[0];
                let s_z = d[1] - c[1];
                let denominator = r_x * s_z - r_z * s_x;
                if denominator.abs() < 1e-12 {
                    continue;
                }
                let q_x = c[0] - a[0];
                let q_z = c[1] - a[1];
                let t = (q_x * s_z - q_z * s_x) / denominator;
                let u = (q_x * r_z - q_z * r_x) / denominator;
                if !(1e-6..=1.0 - 1e-6).contains(&t) || !(1e-6..=1.0 - 1e-6).contains(&u) {
                    continue;
                }
                let station_i = (cumulative[i] + t * len_a).rem_euclid(length_m);
                let station_j = (cumulative[j] + u * s_x.hypot(s_z)).rem_euclid(length_m);
                if covered_by_feature(station_i) || covered_by_feature(station_j) {
                    continue;
                }
                reported += 1;
                if reported <= 5 {
                    let x = a[0] + r_x * t;
                    let z = a[1] + r_z * t;
                    problems.push(format!(
                        "centerline self-intersects at ({x:.2}, {z:.2}) m between s = {station_i:.1} m and s = {station_j:.1} m, where no bridge or tunnel span covers either road"
                    ));
                }
            }
        }
        if reported > 5 {
            problems.push(format!(
                "centerline has {reported} self-intersections without a covering bridge or tunnel"
            ));
        }
    }

    fn validate_width_profile(&self, length_m: f64, problems: &mut Vec<String>) {
        let profile = &self.width_profile;
        if profile.source.trim().is_empty() {
            problems.push("missing metadata: width_profile.source is empty".to_string());
        }
        if profile.anchors.is_empty() {
            problems.push("missing metadata: width_profile.anchors is empty".to_string());
            return;
        }
        if profile.anchors[0].s_m.abs() > 1e-6 {
            problems.push(format!(
                "width_profile must start at s = 0 m, found {:.2} m",
                profile.anchors[0].s_m
            ));
        }
        let mut previous_s = f64::NEG_INFINITY;
        for (index, anchor) in profile.anchors.iter().enumerate() {
            if !anchor.s_m.is_finite() || !anchor.left_m.is_finite() || !anchor.right_m.is_finite()
            {
                problems.push(format!(
                    "width_profile anchor {index} has a non-finite value"
                ));
                continue;
            }
            if anchor.s_m < 0.0 || anchor.s_m >= length_m {
                problems.push(format!(
                    "width_profile anchor {index} at s = {:.2} m is outside the lap [0, {length_m:.2})",
                    anchor.s_m
                ));
            }
            if anchor.s_m <= previous_s {
                problems.push(format!(
                    "width_profile anchors are not ordered: anchor {index} at s = {:.2} m follows s = {previous_s:.2} m",
                    anchor.s_m
                ));
            }
            previous_s = anchor.s_m;
            if !(MIN_HALF_WIDTH_M..=MAX_HALF_WIDTH_M).contains(&anchor.left_m) {
                problems.push(format!(
                    "width_profile anchor {index} left_m {:.2} is outside {MIN_HALF_WIDTH_M:.1}–{MAX_HALF_WIDTH_M:.1} m",
                    anchor.left_m
                ));
            }
            if !(MIN_HALF_WIDTH_M..=MAX_HALF_WIDTH_M).contains(&anchor.right_m) {
                problems.push(format!(
                    "width_profile anchor {index} right_m {:.2} is outside {MIN_HALF_WIDTH_M:.1}–{MAX_HALF_WIDTH_M:.1} m",
                    anchor.right_m
                ));
            }
        }
    }

    fn validate_elevation_profile(&self, length_m: f64, problems: &mut Vec<String>) {
        let profile = &self.elevation_profile;
        if profile.source.trim().is_empty() {
            problems.push("missing metadata: elevation_profile.source is empty".to_string());
        }
        if profile.anchors.len() < 2 {
            problems.push(
                "missing metadata: elevation_profile.anchors needs at least 2 anchors".to_string(),
            );
            return;
        }
        if !profile.published_range_m.is_finite() || profile.published_range_m <= 0.0 {
            problems.push(format!(
                "elevation_profile.published_range_m {:.2} must be a positive length",
                profile.published_range_m
            ));
        }
        if profile.anchors[0].s_m.abs() > 0.01 {
            problems.push(format!(
                "elevation_profile must start at s = 0 m, found {:.2} m",
                profile.anchors[0].s_m
            ));
        }
        let last = &profile.anchors[profile.anchors.len() - 1];
        if (last.s_m - length_m).abs() > 0.05 {
            problems.push(format!(
                "elevation_profile must end at the lap length {length_m:.2} m, found {:.2} m",
                last.s_m
            ));
        }
        let mut previous_s = f64::NEG_INFINITY;
        let mut finite_heights = true;
        for (index, anchor) in profile.anchors.iter().enumerate() {
            if !anchor.s_m.is_finite() || !anchor.y_m.is_finite() {
                problems.push(format!(
                    "elevation_profile anchor {index} has a non-finite value"
                ));
                finite_heights = false;
                continue;
            }
            if anchor.s_m <= previous_s {
                problems.push(format!(
                    "elevation_profile anchors are not ordered: anchor {index} at s = {:.2} m follows s = {previous_s:.2} m",
                    anchor.s_m
                ));
            }
            previous_s = anchor.s_m;
        }
        if !finite_heights {
            return;
        }
        let first = &profile.anchors[0];
        if (first.y_m - last.y_m).abs() > 0.01 {
            problems.push(format!(
                "elevation_profile is not closed: start y {:.2} m differs from end y {:.2} m",
                first.y_m, last.y_m
            ));
        }
        let range_m = profile.range_m();
        if profile.published_range_m.is_finite()
            && profile.published_range_m > 0.0
            && (range_m - profile.published_range_m).abs() > ELEVATION_RANGE_TOLERANCE_M
        {
            problems.push(format!(
                "elevation range {range_m:.2} m does not match the published range {:.2} m (tolerance ±{ELEVATION_RANGE_TOLERANCE_M:.1} m)",
                profile.published_range_m
            ));
        }
    }

    fn validate_start_finish(&self, samples: &CenterlineSamples, problems: &mut Vec<String>) {
        let start = &self.start_finish;
        if !start.s_m.is_finite() || start.s_m.abs() > 1e-6 {
            problems.push(format!(
                "start_finish.s_m {:.2} must be 0 (the first centreline point is the start/finish line)",
                start.s_m
            ));
        }
        let Some(first) = samples.frames().first() else {
            return;
        };
        if (start.x - first.x).abs() > 0.01 || (start.z - first.z).abs() > 0.01 {
            problems.push(format!(
                "start_finish ({:.2}, {:.2}) does not match the first centreline point ({:.2}, {:.2})",
                start.x, start.z, first.x, first.z
            ));
        }
        if !start.x.is_finite() || !start.z.is_finite() || !start.heading_deg.is_finite() {
            problems.push("start_finish has a non-finite value".to_string());
            return;
        }
        let expected_heading = first.tangent_z.atan2(first.tangent_x).to_degrees();
        let heading_diff =
            ((start.heading_deg - expected_heading + 180.0).rem_euclid(360.0) - 180.0).abs();
        if heading_diff > 0.5 {
            problems.push(format!(
                "start_finish.heading_deg {:.2} does not match the centreline direction {expected_heading:.2}°",
                start.heading_deg
            ));
        }
    }

    fn validate_sectors(&self, length_m: f64, problems: &mut Vec<String>) {
        if self.sectors.len() != SECTOR_COUNT {
            problems.push(format!(
                "missing metadata: sectors must contain {SECTOR_COUNT} sectors, found {}",
                self.sectors.len()
            ));
            return;
        }
        for (index, sector) in self.sectors.iter().enumerate() {
            if sector.sector as usize != index + 1 {
                problems.push(format!(
                    "sectors are not ordered: entry {} is numbered sector {}",
                    index + 1,
                    sector.sector
                ));
            }
            if !sector.start_s_m.is_finite()
                || !sector.end_s_m.is_finite()
                || sector.start_s_m < 0.0
                || sector.end_s_m > length_m + 0.01
                || sector.end_s_m <= sector.start_s_m
            {
                problems.push(format!(
                    "sector {} has an invalid interval {:.2}–{:.2} m (lap length {length_m:.2} m)",
                    sector.sector, sector.start_s_m, sector.end_s_m
                ));
            }
            if index == 0 && sector.start_s_m.abs() > 0.01 {
                problems.push(format!(
                    "sectors must start at s = 0 m, found {:.2} m",
                    sector.start_s_m
                ));
            }
            if index > 0 {
                let previous = &self.sectors[index - 1];
                if (sector.start_s_m - previous.end_s_m).abs() > 0.01 {
                    problems.push(format!(
                        "sectors are not contiguous: sector {} starts at {:.2} m but sector {} ends at {:.2} m",
                        sector.sector, sector.start_s_m, previous.sector, previous.end_s_m
                    ));
                }
            }
        }
        let last = &self.sectors[SECTOR_COUNT - 1];
        if (last.end_s_m - length_m).abs() > 0.01 {
            problems.push(format!(
                "sectors do not cover the lap: sector {} ends at {:.2} m, lap length is {length_m:.2} m",
                last.sector, last.end_s_m
            ));
        }
    }

    fn validate_corners(&self, length_m: f64, problems: &mut Vec<String>) {
        if self.corners.is_empty() {
            problems.push("missing metadata: corners is empty".to_string());
            return;
        }
        let mut previous_exit: Option<(String, f64)> = None;
        for corner in &self.corners {
            if corner.turns.trim().is_empty() || corner.name.trim().is_empty() {
                problems.push(format!(
                    "corner `{}` `{}` is missing its turn label or name",
                    corner.turns, corner.name
                ));
            }
            let valid = corner.entry_s_m.is_finite()
                && corner.apex_s_m.is_finite()
                && corner.exit_s_m.is_finite()
                && corner.entry_s_m >= 0.0
                && corner.entry_s_m < corner.apex_s_m
                && corner.apex_s_m < corner.exit_s_m
                && corner.exit_s_m <= length_m + 0.01;
            if !valid {
                problems.push(format!(
                    "corner {} ({}) needs 0 <= entry < apex < exit <= lap length {length_m:.2} m, found {:.1}/{:.1}/{:.1} m",
                    corner.turns, corner.name, corner.entry_s_m, corner.apex_s_m, corner.exit_s_m
                ));
                continue;
            }
            if let Some((previous_turns, previous_exit_s)) = &previous_exit
                && corner.entry_s_m < previous_exit_s - 0.01
            {
                problems.push(format!(
                    "corners are not ordered: {} starts at {:.1} m before {previous_turns} ends at {previous_exit_s:.1} m",
                    corner.turns, corner.entry_s_m
                ));
            }
            if let Some(bank) = corner.bank_deg
                && (!bank.is_finite() || !(-30.0..=30.0).contains(&bank))
            {
                problems.push(format!(
                    "corner {} ({}) bank_deg {bank:.1} is outside -30 to 30 degrees",
                    corner.turns, corner.name
                ));
            }
            previous_exit = Some((corner.turns.clone(), corner.exit_s_m));
        }
    }

    fn validate_grid_slots(&self, samples: &CenterlineSamples, problems: &mut Vec<String>) {
        if self.grid_slots.len() != GRID_SLOT_COUNT {
            problems.push(format!(
                "missing metadata: grid_slots must contain {GRID_SLOT_COUNT} slots, found {}",
                self.grid_slots.len()
            ));
        }
        let length_m = samples.length_m();
        let mut previous_s = f64::INFINITY;
        for (index, slot) in self.grid_slots.iter().enumerate() {
            if slot.slot as usize != index + 1 {
                problems.push(format!(
                    "grid slots are not ordered: expected slot {} at position {}, found slot {}",
                    index + 1,
                    index,
                    slot.slot
                ));
            }
            if !slot.s_m.is_finite()
                || !slot.lateral_m.is_finite()
                || !slot.x.is_finite()
                || !slot.z.is_finite()
            {
                problems.push(format!("grid slot {} has a non-finite value", slot.slot));
                continue;
            }
            if slot.s_m <= 0.0 || slot.s_m >= length_m {
                problems.push(format!(
                    "grid slot {} at s = {:.2} m is outside the lap",
                    slot.slot, slot.s_m
                ));
                continue;
            }
            if slot.s_m >= previous_s {
                problems.push(format!(
                    "grid slots are not ordered: slot {} at s = {:.2} m is not behind slot {} at s = {:.2} m",
                    slot.slot,
                    slot.s_m,
                    index,
                    previous_s
                ));
            }
            previous_s = slot.s_m;
            let (left_width, right_width) = self.width_profile.sample(slot.s_m, length_m);
            if slot.lateral_m > left_width - GRID_EDGE_MARGIN_M
                || slot.lateral_m < -(right_width - GRID_EDGE_MARGIN_M)
            {
                problems.push(format!(
                    "grid slot {} at lateral {:.2} m is outside the track width minus {GRID_EDGE_MARGIN_M:.1} m (left {left_width:.2} m, right {right_width:.2} m)",
                    slot.slot, slot.lateral_m
                ));
            }
            let frame = samples.at_s(slot.s_m);
            let expected_x = frame.x + frame.left_x * slot.lateral_m;
            let expected_z = frame.z + frame.left_z * slot.lateral_m;
            if (slot.x - expected_x).abs() > 0.05 || (slot.z - expected_z).abs() > 0.05 {
                problems.push(format!(
                    "grid slot {} at ({:.2}, {:.2}) does not match the centreline frame ({expected_x:.2}, {expected_z:.2})",
                    slot.slot, slot.x, slot.z
                ));
            }
        }
    }

    fn validate_pit_lane(&self, samples: &CenterlineSamples, problems: &mut Vec<String>) {
        let pit = &self.pit_lane;
        let length_m = samples.length_m();
        if !pit.speed_limit_kmh.is_finite()
            || pit.speed_limit_kmh <= 0.0
            || pit.speed_limit_kmh > 120.0
        {
            problems.push(format!(
                "pit_lane.speed_limit_kmh {:.1} is outside 1–120 km/h",
                pit.speed_limit_kmh
            ));
        }
        if !pit.lane_offset_m.is_finite() || pit.lane_offset_m <= 0.0 {
            problems.push(format!(
                "pit_lane.lane_offset_m {:.2} must be a positive offset on {:?}",
                pit.lane_offset_m, pit.side
            ));
        }
        if pit.path.len() < 8 {
            problems.push(format!(
                "missing metadata: pit_lane.path needs at least 8 points, found {}",
                pit.path.len()
            ));
        } else {
            let mut path_ok = true;
            for (index, point) in pit.path.iter().enumerate() {
                if !finite_pair(*point) {
                    problems.push(format!("pit_lane.path point {index} is not finite"));
                    path_ok = false;
                    break;
                }
                let next = (index + 1) % pit.path.len();
                let step = (pit.path[next][0] - point[0]).hypot(pit.path[next][1] - point[1]);
                if index + 1 < pit.path.len() && step > 40.0 {
                    problems.push(format!(
                        "pit_lane.path step {index} is {step:.2} m long (maximum 40 m for a 10 m station step)"
                    ));
                    path_ok = false;
                    break;
                }
            }
            if path_ok && pit.lane_offset_m.is_finite() && pit.lane_offset_m > 0.0 {
                let first = pit.path[0];
                let last = pit.path[pit.path.len() - 1];
                let (first_s, first_lateral) = nearest_lateral(samples, first);
                let (last_s, last_lateral) = nearest_lateral(samples, last);
                if first_lateral.abs()
                    > width_on_side(&self.width_profile, first_s, length_m, pit.side) + 0.5
                {
                    problems.push(format!(
                        "pit_lane.path must start on the track at entry, found lateral {first_lateral:.2} m at s = {first_s:.1} m"
                    ));
                }
                if last_lateral.abs()
                    > width_on_side(&self.width_profile, last_s, length_m, pit.side) + 0.5
                {
                    problems.push(format!(
                        "pit_lane.path must rejoin the track at exit, found lateral {last_lateral:.2} m at s = {last_s:.1} m"
                    ));
                }
                let mut max_signed = f64::NEG_INFINITY;
                for point in &pit.path {
                    let (_, lateral) = nearest_lateral(samples, *point);
                    let signed = match pit.side {
                        Side::Left => lateral,
                        Side::Right => -lateral,
                    };
                    max_signed = max_signed.max(signed);
                }
                if max_signed < pit.lane_offset_m - 1.0 {
                    problems.push(format!(
                        "pit_lane.path reaches only {max_signed:.2} m on the {} side, short of the pit lane offset {:.2} m",
                        pit.side, pit.lane_offset_m
                    ));
                }
                if max_signed > pit.lane_offset_m + 5.0 {
                    problems.push(format!(
                        "pit_lane.path strays to {max_signed:.2} m on the {} side, beyond the pit lane offset {:.2} m",
                        pit.side, pit.lane_offset_m
                    ));
                }
            }
        }
        if pit.boxes.len() != PIT_BOX_COUNT {
            problems.push(format!(
                "missing metadata: pit_lane.boxes must contain {PIT_BOX_COUNT} boxes, found {}",
                pit.boxes.len()
            ));
        }
        let entry_ok =
            pit.entry_s_m.is_finite() && pit.entry_s_m >= 0.0 && pit.entry_s_m < length_m;
        let exit_ok = pit.exit_s_m.is_finite() && pit.exit_s_m >= 0.0 && pit.exit_s_m < length_m;
        if !entry_ok || !exit_ok {
            problems.push(format!(
                "pit_lane entry_s_m {:.2} and exit_s_m {:.2} must both lie in [0, {length_m:.2})",
                pit.entry_s_m, pit.exit_s_m
            ));
            return;
        }
        if (pit.entry_s_m - pit.exit_s_m).abs() < 1e-6 {
            problems.push("pit_lane entry and exit are the same station".to_string());
            return;
        }
        let end_unwrapped = if pit.exit_s_m <= pit.entry_s_m {
            pit.exit_s_m + length_m
        } else {
            pit.exit_s_m
        };
        if pit.lane_offset_m.is_finite() && pit.lane_offset_m > 0.0 && entry_ok && exit_ok {
            let mut max_width = f64::NEG_INFINITY;
            let mut check_at = |s_m: f64| {
                max_width =
                    max_width.max(width_on_side(&self.width_profile, s_m, length_m, pit.side));
            };
            check_at(pit.entry_s_m);
            check_at(pit.exit_s_m);
            check_at(0.0);
            for anchor in &self.width_profile.anchors {
                let inside = if pit.exit_s_m <= pit.entry_s_m {
                    anchor.s_m >= pit.entry_s_m || anchor.s_m <= pit.exit_s_m
                } else {
                    anchor.s_m >= pit.entry_s_m && anchor.s_m <= pit.exit_s_m
                };
                if inside {
                    check_at(anchor.s_m);
                }
            }
            if max_width.is_finite() && pit.lane_offset_m < max_width + PIT_LANE_EDGE_MARGIN_M {
                problems.push(format!(
                    "pit_lane.lane_offset_m {:.2} m does not clear the {} track edge along the pit lane (half-width up to {max_width:.2} m; needs at least {:.2} m)",
                    pit.lane_offset_m,
                    pit.side,
                    max_width + PIT_LANE_EDGE_MARGIN_M
                ));
            }
        }
        let signed_lane = match pit.side {
            Side::Left => pit.lane_offset_m,
            Side::Right => -pit.lane_offset_m,
        };
        let mut previous = pit.entry_s_m;
        for (index, pit_box) in pit.boxes.iter().enumerate() {
            if pit_box.slot as usize != index + 1 {
                problems.push(format!(
                    "pit boxes are not ordered: expected box {} at position {}, found box {}",
                    index + 1,
                    index,
                    pit_box.slot
                ));
            }
            if !pit_box.s_m.is_finite() || !pit_box.x.is_finite() || !pit_box.z.is_finite() {
                problems.push(format!("pit box {} has a non-finite value", pit_box.slot));
                continue;
            }
            let unwrapped = if pit.exit_s_m <= pit.entry_s_m && pit_box.s_m < pit.exit_s_m {
                pit_box.s_m + length_m
            } else {
                pit_box.s_m
            };
            if unwrapped <= pit.entry_s_m || unwrapped >= end_unwrapped {
                problems.push(format!(
                    "pit box {} at s = {:.2} m is outside the pit lane span {:.2}–{:.2} m",
                    pit_box.slot, pit_box.s_m, pit.entry_s_m, end_unwrapped
                ));
                continue;
            }
            if unwrapped <= previous {
                problems.push(format!(
                    "pit boxes are not ordered: box {} at s = {:.2} m does not follow box start {previous:.2} m",
                    pit_box.slot, pit_box.s_m
                ));
            }
            previous = unwrapped;
            let frame = samples.at_s(pit_box.s_m);
            let expected_x = frame.x + frame.left_x * signed_lane;
            let expected_z = frame.z + frame.left_z * signed_lane;
            if (pit_box.x - expected_x).abs() > 0.05 || (pit_box.z - expected_z).abs() > 0.05 {
                problems.push(format!(
                    "pit box {} at ({:.2}, {:.2}) does not sit on the pit lane centre ({expected_x:.2}, {expected_z:.2})",
                    pit_box.slot, pit_box.x, pit_box.z
                ));
            }
        }
    }

    fn validate_straight_mode_zones(&self, length_m: f64, problems: &mut Vec<String>) {
        // An empty list is valid: circuits such as Monaco run with Straight
        // Mode disabled for the whole lap.
        let mut previous: Option<(&str, f64)> = None;
        for zone in &self.straight_mode_zones {
            if zone.name.trim().is_empty() {
                problems.push("straight_mode_zones contains a zone with no name".to_string());
            }
            let valid = zone.start_s_m.is_finite()
                && zone.end_s_m.is_finite()
                && zone.start_s_m >= 0.0
                && zone.start_s_m < length_m
                && zone.end_s_m >= 0.0
                && zone.end_s_m < length_m
                && zone.start_s_m != zone.end_s_m;
            if !valid {
                problems.push(format!(
                    "straight_mode_zones zone `{}` has an invalid interval {:.2}–{:.2} m (lap length {length_m:.2} m)",
                    zone.name, zone.start_s_m, zone.end_s_m
                ));
                continue;
            }
            if let Some((previous_name, previous_start)) = previous
                && zone.start_s_m < previous_start
            {
                problems.push(format!(
                    "straight_mode_zones are not ordered: `{}` (start {:.1} m) comes after `{previous_name}` (start {previous_start:.1} m) but starts earlier",
                    zone.name, zone.start_s_m
                ));
            }
            previous = Some((&zone.name, zone.start_s_m));
        }
        for (index, a) in self.straight_mode_zones.iter().enumerate() {
            for b in self.straight_mode_zones.iter().skip(index + 1) {
                if let Some((overlap_start, overlap_end)) = overlap_on_lap(a, b, length_m) {
                    problems.push(format!(
                        "straight_mode_zones overlap: `{}` and `{}` both cover s = {overlap_start:.1}–{overlap_end:.1} m",
                        a.name, b.name
                    ));
                }
            }
        }
    }

    fn validate_overtake(&self, samples: &CenterlineSamples, problems: &mut Vec<String>) {
        if self.overtake.is_empty() {
            problems.push("missing metadata: overtake is empty".to_string());
            return;
        }
        let length_m = samples.length_m();
        let valid = |s_m: f64, x: f64, z: f64| {
            s_m.is_finite() && x.is_finite() && z.is_finite() && s_m >= 0.0 && s_m < length_m
        };
        let mut previous_detection: Option<f64> = None;
        for overtake in &self.overtake {
            if let Some(previous) = previous_detection
                && overtake.detection_s_m.is_finite()
                && overtake.detection_s_m < previous
            {
                problems.push(format!(
                    "overtake points are not ordered: detection at {:.2} m follows detection at {previous:.2} m",
                    overtake.detection_s_m
                ));
            }
            previous_detection = Some(overtake.detection_s_m);
            if !valid(
                overtake.detection_s_m,
                overtake.detection_x,
                overtake.detection_z,
            ) {
                problems.push(format!(
                    "overtake detection point ({:.2}, {:.2}) at s = {:.2} m is invalid or outside the lap",
                    overtake.detection_x, overtake.detection_z, overtake.detection_s_m
                ));
            } else {
                let frame = samples.at_s(overtake.detection_s_m);
                if (overtake.detection_x - frame.x).abs() > 0.05
                    || (overtake.detection_z - frame.z).abs() > 0.05
                {
                    problems.push(format!(
                        "overtake detection point ({:.2}, {:.2}) does not match the centreline at s = {:.2} m",
                        overtake.detection_x, overtake.detection_z, overtake.detection_s_m
                    ));
                }
            }
            if !valid(
                overtake.activation_s_m,
                overtake.activation_x,
                overtake.activation_z,
            ) {
                problems.push(format!(
                    "overtake activation point ({:.2}, {:.2}) at s = {:.2} m is invalid or outside the lap",
                    overtake.activation_x, overtake.activation_z, overtake.activation_s_m
                ));
            } else {
                let frame = samples.at_s(overtake.activation_s_m);
                if (overtake.activation_x - frame.x).abs() > 0.05
                    || (overtake.activation_z - frame.z).abs() > 0.05
                {
                    problems.push(format!(
                        "overtake activation point ({:.2}, {:.2}) does not match the centreline at s = {:.2} m",
                        overtake.activation_x, overtake.activation_z, overtake.activation_s_m
                    ));
                }
            }
            if overtake.detection_s_m.is_finite()
                && overtake.activation_s_m.is_finite()
                && (overtake.detection_s_m - overtake.activation_s_m).abs() < 1e-6
            {
                problems.push(
                    "overtake detection and activation points are the same station".to_string(),
                );
            }
        }
    }

    fn validate_kerbs(&self, length_m: f64, problems: &mut Vec<String>) {
        if self.kerbs.is_empty() {
            problems.push("missing metadata: kerbs is empty".to_string());
            return;
        }
        for kerb in &self.kerbs {
            if kerb.corner.trim().is_empty() {
                problems.push("kerbs contains a kerb with no corner label".to_string());
            }
            if !kerb.width_m.is_finite() || !(0.3..=3.0).contains(&kerb.width_m) {
                problems.push(format!(
                    "kerb at `{}` has width {:.2} m, outside 0.3–3.0 m",
                    kerb.corner, kerb.width_m
                ));
            }
        }
        for side in [Side::Left, Side::Right] {
            let spans: Vec<(&str, f64, f64)> = self
                .kerbs
                .iter()
                .filter(|kerb| kerb.side == side)
                .map(|kerb| (kerb.corner.as_str(), kerb.start_s_m, kerb.end_s_m))
                .collect();
            validate_ordered_spans("kerbs", side, &spans, length_m, problems);
        }
    }

    fn validate_run_off(&self, length_m: f64, problems: &mut Vec<String>) {
        if self.run_off.is_empty() {
            problems.push("missing metadata: run_off is empty".to_string());
            return;
        }
        for area in &self.run_off {
            if area.corner.trim().is_empty() {
                problems.push("run_off contains an area with no corner label".to_string());
            }
            if !area.width_m.is_finite() || !(2.0..=80.0).contains(&area.width_m) {
                problems.push(format!(
                    "run-off at `{}` has width {:.2} m, outside 2–80 m",
                    area.corner, area.width_m
                ));
            }
        }
        for side in [Side::Left, Side::Right] {
            let spans: Vec<(&str, f64, f64)> = self
                .run_off
                .iter()
                .filter(|area| area.side == side)
                .map(|area| (area.corner.as_str(), area.start_s_m, area.end_s_m))
                .collect();
            validate_ordered_spans("run_off", side, &spans, length_m, problems);
        }
    }

    fn validate_barriers(&self, samples: &CenterlineSamples, problems: &mut Vec<String>) {
        if self.barriers.is_empty() {
            problems.push("missing metadata: barriers is empty".to_string());
            return;
        }
        let length_m = samples.length_m();
        for side in [Side::Left, Side::Right] {
            let side_label = side.label();
            let list: Vec<&Barrier> = self
                .barriers
                .iter()
                .filter(|barrier| barrier.side == side)
                .collect();
            if list.is_empty() {
                problems.push(format!(
                    "missing metadata: barriers on the {side_label} side are missing"
                ));
                continue;
            }
            for (index, barrier) in list.iter().enumerate() {
                if barrier.name.trim().is_empty() {
                    problems.push(format!(
                        "barriers on {side_label} contain an unnamed barrier"
                    ));
                }
                let valid = barrier.start_s_m.is_finite()
                    && barrier.end_s_m.is_finite()
                    && barrier.start_s_m >= 0.0
                    && barrier.end_s_m <= length_m + 0.01
                    && barrier.end_s_m > barrier.start_s_m;
                if !valid {
                    problems.push(format!(
                        "barrier `{}` on {side_label} has an invalid interval {:.2}–{:.2} m (lap length {length_m:.2} m)",
                        barrier.name, barrier.start_s_m, barrier.end_s_m
                    ));
                    continue;
                }
                if index == 0 {
                    if barrier.start_s_m.abs() > 0.01 {
                        problems.push(format!(
                            "barriers on {side_label} have a gap at the start: `{}` starts at {:.2} m instead of 0 m",
                            barrier.name, barrier.start_s_m
                        ));
                    }
                } else {
                    let previous = list[index - 1];
                    if barrier.start_s_m < previous.start_s_m - 0.01 {
                        problems.push(format!(
                            "barriers on {side_label} are not ordered: `{}` (start {:.2} m) comes after `{}` (start {:.2} m)",
                            barrier.name, barrier.start_s_m, previous.name, previous.start_s_m
                        ));
                    } else if barrier.start_s_m < previous.end_s_m - 0.01 {
                        problems.push(format!(
                            "barriers on {side_label} overlap: `{}` starts at {:.2} m before `{}` ends at {:.2} m",
                            barrier.name, barrier.start_s_m, previous.name, previous.end_s_m
                        ));
                    } else if barrier.start_s_m > previous.end_s_m + 0.01 {
                        problems.push(format!(
                            "barriers on {side_label} have a gap: `{}` starts at {:.2} m but `{}` ends at {:.2} m",
                            barrier.name, barrier.start_s_m, previous.name, previous.end_s_m
                        ));
                    }
                }
                if index + 1 == list.len() && (barrier.end_s_m - length_m).abs() > 0.01 {
                    problems.push(format!(
                        "barriers on {side_label} end at {:.2} m instead of the lap length {length_m:.2} m",
                        barrier.end_s_m
                    ));
                }
                if !barrier.offset_m.is_finite()
                    || barrier.offset_m <= 0.0
                    || barrier.offset_m > 100.0
                {
                    problems.push(format!(
                        "barrier `{}` on {side_label} has an invalid offset {:.2} m",
                        barrier.name, barrier.offset_m
                    ));
                } else {
                    let max_width = max_width_between(
                        &self.width_profile,
                        barrier.start_s_m,
                        barrier.end_s_m,
                        side,
                        length_m,
                    );
                    if barrier.offset_m < max_width + BARRIER_EDGE_MARGIN_M {
                        problems.push(format!(
                            "barrier `{}` on {side_label} at offset {:.2} m does not clear the track edge (half-width up to {max_width:.2} m; needs at least {:.2} m)",
                            barrier.name,
                            barrier.offset_m,
                            max_width + BARRIER_EDGE_MARGIN_M
                        ));
                    }
                    let (min_stretch, min_s) = barrier_offset_min_stretch(samples, barrier);
                    if min_stretch <= BARRIER_FOLD_MIN_STRETCH {
                        let radius = barrier.offset_m / (1.0 - min_stretch).max(1e-9);
                        problems.push(format!(
                            "barrier `{}` on {side_label} has a folded inside offset {:.2} m: it exceeds the local corner radius {:.2} m near s = {:.2} m (offset curve stretch {:.3})",
                            barrier.name, barrier.offset_m, radius, min_s, min_stretch
                        ));
                    }
                }
            }
        }
    }

    fn validate_track_limit_boundary(
        &self,
        samples: &CenterlineSamples,
        problems: &mut Vec<String>,
    ) {
        let boundary = &self.track_limit_boundary;
        if boundary.definition.trim().is_empty() {
            problems.push("missing metadata: track_limit_boundary.definition is empty".to_string());
        }
        let count = samples.frames().len();
        let length_m = samples.length_m();
        if boundary.left.len() != count || boundary.right.len() != count {
            problems.push(format!(
                "track_limit_boundary must have one left and one right point per centreline point ({count}), found {} left and {} right",
                boundary.left.len(),
                boundary.right.len()
            ));
            return;
        }
        let mut left_bad = 0;
        let mut left_first = String::new();
        let mut right_bad = 0;
        let mut right_first = String::new();
        for (index, frame) in samples.frames().iter().enumerate() {
            let (left_width, right_width) = self.width_profile.sample(frame.s_m, length_m);
            let expected_left = [
                frame.x + frame.left_x * left_width,
                frame.z + frame.left_z * left_width,
            ];
            let expected_right = [
                frame.x - frame.left_x * right_width,
                frame.z - frame.left_z * right_width,
            ];
            let left_point = boundary.left[index];
            let right_point = boundary.right[index];
            if !finite_pair(left_point)
                || (left_point[0] - expected_left[0]).abs() > 0.05
                || (left_point[1] - expected_left[1]).abs() > 0.05
            {
                left_bad += 1;
                if left_first.is_empty() {
                    left_first = format!(
                        "first at index {index}: found ({:.2}, {:.2}), expected ({:.2}, {:.2})",
                        left_point[0], left_point[1], expected_left[0], expected_left[1]
                    );
                }
            }
            if !finite_pair(right_point)
                || (right_point[0] - expected_right[0]).abs() > 0.05
                || (right_point[1] - expected_right[1]).abs() > 0.05
            {
                right_bad += 1;
                if right_first.is_empty() {
                    right_first = format!(
                        "first at index {index}: found ({:.2}, {:.2}), expected ({:.2}, {:.2})",
                        right_point[0], right_point[1], expected_right[0], expected_right[1]
                    );
                }
            }
        }
        if left_bad > 0 {
            problems.push(format!(
                "track_limit_boundary left side differs from the centreline offset by width_profile at {left_bad} points ({left_first})"
            ));
        }
        if right_bad > 0 {
            problems.push(format!(
                "track_limit_boundary right side differs from the centreline offset by width_profile at {right_bad} points ({right_first})"
            ));
        }
    }

    fn validate_racing_line(&self, samples: &CenterlineSamples, problems: &mut Vec<String>) {
        let line = &self.racing_line;
        let length_m = samples.length_m();
        if line.method.trim().is_empty() {
            problems.push("missing metadata: racing_line.method is empty".to_string());
        }
        if line.source.trim().is_empty() {
            problems.push("missing metadata: racing_line.source is empty".to_string());
        }
        let count = samples.frames().len();
        if !line.lateral_margin_m.is_finite() || !(0.1..=5.0).contains(&line.lateral_margin_m) {
            problems.push(format!(
                "racing_line.lateral_margin_m {:.2} is outside 0.1–5.0 m",
                line.lateral_margin_m
            ));
        }
        if line.offset_m.len() != count || line.speed_kmh.len() != count {
            problems.push(format!(
                "missing metadata: racing_line must have one offset and one speed per centreline point ({count}), found {} offsets and {} speeds",
                line.offset_m.len(),
                line.speed_kmh.len()
            ));
            return;
        }
        let mut outside_bad = 0;
        let mut outside_first = String::new();
        let mut speed_bad = 0;
        let mut speed_first = String::new();
        for (index, frame) in samples.frames().iter().enumerate() {
            let offset = line.offset_m[index];
            let (left_width, right_width) = self.width_profile.sample(frame.s_m, length_m);
            let max_left = left_width - line.lateral_margin_m;
            let max_right = -(right_width - line.lateral_margin_m);
            if !offset.is_finite() || offset > max_left + 0.01 || offset < max_right - 0.01 {
                outside_bad += 1;
                if outside_first.is_empty() {
                    outside_first = format!(
                        "first at index {index}: offset {offset:.2} m, allowed {max_right:.2}–{max_left:.2} m"
                    );
                }
            }
            let speed = line.speed_kmh[index];
            if !speed.is_finite() || speed <= 0.0 || speed > 400.0 {
                speed_bad += 1;
                if speed_first.is_empty() {
                    speed_first = format!("first at index {index}: {speed:.2} km/h");
                }
            }
        }
        if outside_bad > 0 {
            problems.push(format!(
                "racing_line.offset_m leaves the track width minus the {:.2} m margin at {outside_bad} points ({outside_first})",
                line.lateral_margin_m
            ));
        }
        if speed_bad > 0 {
            problems.push(format!(
                "racing_line.speed_kmh has {speed_bad} values outside 0–400 km/h ({speed_first})"
            ));
        }
        let model = &line.speed_model;
        let positives = [
            ("max_lateral_accel_mps2", model.max_lateral_accel_mps2),
            ("max_braking_decel_mps2", model.max_braking_decel_mps2),
            ("max_accel_mps2", model.max_accel_mps2),
            ("top_speed_kmh", model.top_speed_kmh),
            ("estimated_lap_time_s", model.estimated_lap_time_s),
        ];
        let mut model_ok = true;
        for (name, value) in positives {
            if !value.is_finite() || value <= 0.0 {
                problems.push(format!(
                    "racing_line.speed_model.{name} {value:.2} must be a positive number"
                ));
                model_ok = false;
            }
        }
        if outside_bad > 0 || speed_bad > 0 || !model_ok {
            return;
        }
        let mut lap_time = 0.0;
        let mut valid_lap_time = true;
        for (index, frame) in samples.frames().iter().enumerate() {
            let next_frame = &samples.frames()[(index + 1) % count];
            let next_offset = line.offset_m[(index + 1) % count];
            let ax = frame.x + frame.left_x * line.offset_m[index];
            let az = frame.z + frame.left_z * line.offset_m[index];
            let bx = next_frame.x + next_frame.left_x * next_offset;
            let bz = next_frame.z + next_frame.left_z * next_offset;
            let distance = (bx - ax).hypot(bz - az);
            let v0 = line.speed_kmh[index] / 3.6;
            let v1 = line.speed_kmh[(index + 1) % count] / 3.6;
            let average = (v0 + v1) / 2.0;
            if average <= 0.0 || !distance.is_finite() {
                valid_lap_time = false;
                break;
            }
            lap_time += distance / average;
        }
        if valid_lap_time && (lap_time - model.estimated_lap_time_s).abs() > 0.5 {
            problems.push(format!(
                "racing_line.speed_model.estimated_lap_time_s {:.2} s does not match the speed profile and line ({lap_time:.2} s)",
                model.estimated_lap_time_s
            ));
        }
    }

    fn validate_scenery(&self, samples: &CenterlineSamples, problems: &mut Vec<String>) {
        if self.scenery_anchors.is_empty() {
            problems.push("missing metadata: scenery_anchors is empty".to_string());
            return;
        }
        let length_m = samples.length_m();
        for anchor in &self.scenery_anchors {
            if anchor.label.trim().is_empty() {
                problems.push("scenery_anchors contains an anchor with no label".to_string());
            }
            let valid = anchor.s_m.is_finite()
                && anchor.lateral_m.is_finite()
                && anchor.x.is_finite()
                && anchor.z.is_finite()
                && anchor.s_m >= 0.0
                && anchor.s_m < length_m;
            if !valid {
                problems.push(format!(
                    "scenery anchor `{}` at s = {:.2} m, lateral {:.2} m is invalid or outside the lap",
                    anchor.label, anchor.s_m, anchor.lateral_m
                ));
                continue;
            }
            let frame = samples.at_s(anchor.s_m);
            let expected_x = frame.x + frame.left_x * anchor.lateral_m;
            let expected_z = frame.z + frame.left_z * anchor.lateral_m;
            if (anchor.x - expected_x).abs() > 0.1 || (anchor.z - expected_z).abs() > 0.1 {
                problems.push(format!(
                    "scenery anchor `{}` at ({:.2}, {:.2}) does not match the centreline frame ({expected_x:.2}, {expected_z:.2})",
                    anchor.label, anchor.x, anchor.z
                ));
            }
            if !matches!(anchor.kind, SceneryKind::StartGantry) {
                let (left_width, right_width) = self.width_profile.sample(anchor.s_m, length_m);
                let on_track = anchor.lateral_m <= left_width && anchor.lateral_m >= -right_width;
                if on_track {
                    problems.push(format!(
                        "scenery anchor `{}` at lateral {:.2} m sits on the track surface (left {left_width:.2} m, right {right_width:.2} m)",
                        anchor.label, anchor.lateral_m
                    ));
                }
            }
            if anchor.kind == SceneryKind::Grandstand {
                self.validate_grandstand_footprint(samples, anchor, problems);
            }
        }
    }

    /// Checks the full grandstand footprint (walls and cantilever roof
    /// overhang) against the road ribbon of every centreline segment: rejects
    /// overlap and any gap below [`GRANDSTAND_TRACK_CLEARANCE_M`]. The ribbon
    /// is the same strip the 3D view draws: per centreline frame, the left and
    /// right tarmac edges from `width_profile`, split into two triangles.
    fn validate_grandstand_footprint(
        &self,
        samples: &CenterlineSamples,
        anchor: &SceneryAnchor,
        problems: &mut Vec<String>,
    ) {
        let frames = samples.frames();
        let count = frames.len();
        if count == 0 {
            return;
        }
        let length_m = samples.length_m();
        let footprint = grandstand_footprint(samples, anchor.s_m, anchor.lateral_m);
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_z = f64::INFINITY;
        let mut max_z = f64::NEG_INFINITY;
        for [x, z] in footprint {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_z = min_z.min(z);
            max_z = max_z.max(z);
        }
        let clearance = GRANDSTAND_TRACK_CLEARANCE_M;
        let mut closest = f64::INFINITY;
        let mut overlap_range: Option<(f64, f64)> = None;
        let mut close_range: Option<(f64, f64)> = None;
        for index in 0..count {
            let a = frames[index];
            let b = frames[(index + 1) % count];
            let sa = a.s_m;
            let sb = if index + 1 == count {
                b.s_m + length_m
            } else {
                b.s_m
            };
            let (left_a, right_a) = self.width_profile.sample(sa, length_m);
            let (left_b, right_b) = self.width_profile.sample(sb, length_m);
            let left_a_corner = [a.x + a.left_x * left_a, a.z + a.left_z * left_a];
            let right_a_corner = [a.x - a.left_x * right_a, a.z - a.left_z * right_a];
            let left_b_corner = [b.x + b.left_x * left_b, b.z + b.left_z * left_b];
            let right_b_corner = [b.x - b.left_x * right_b, b.z - b.left_z * right_b];
            let triangles = [
                [left_a_corner, left_b_corner, right_b_corner],
                [left_a_corner, right_b_corner, right_a_corner],
            ];
            for triangle in &triangles {
                // Bounding-box gap: a separated box pair is at least this far
                // apart, so far segments cannot fail the clearance rule.
                let tri_min_x = triangle[0][0].min(triangle[1][0]).min(triangle[2][0]);
                let tri_max_x = triangle[0][0].max(triangle[1][0]).max(triangle[2][0]);
                let tri_min_z = triangle[0][1].min(triangle[1][1]).min(triangle[2][1]);
                let tri_max_z = triangle[0][1].max(triangle[1][1]).max(triangle[2][1]);
                let gap_x = (min_x - tri_max_x).max(tri_min_x - max_x);
                let gap_z = (min_z - tri_max_z).max(tri_min_z - max_z);
                if gap_x.max(gap_z) > clearance {
                    continue;
                }
                let distance = polygon_triangle_distance(&footprint, triangle);
                closest = closest.min(distance);
                if distance <= 1e-9 {
                    overlap_range = Some(match overlap_range {
                        Some((start, end)) => (start.min(sa), end.max(sb)),
                        None => (sa, sb),
                    });
                } else if distance < clearance {
                    close_range = Some(match close_range {
                        Some((start, end)) => (start.min(sa), end.max(sb)),
                        None => (sa, sb),
                    });
                }
            }
        }
        if let Some((start, end)) = overlap_range {
            problems.push(format!(
                "grandstand `{}` footprint overlaps the track ribbon over s = {start:.2}–{end:.2} m (needs {clearance:.1} m clearance from the tarmac edge)",
                anchor.label
            ));
        } else if let Some((start, end)) = close_range {
            problems.push(format!(
                "grandstand `{}` footprint comes within {closest:.2} m of the track ribbon near s = {start:.2}–{end:.2} m (needs {clearance:.1} m clearance from the tarmac edge)",
                anchor.label
            ));
        }
    }

    fn validate_features(&self, length_m: f64, problems: &mut Vec<String>) {
        for (region, spans) in [
            ("features.bridges", &self.features.bridges),
            ("features.tunnels", &self.features.tunnels),
        ] {
            let mut previous: Option<(&str, f64, f64)> = None;
            for span in spans {
                if span.name.trim().is_empty() {
                    problems.push(format!("{region} contains an unnamed feature"));
                }
                let valid = span.start_s_m.is_finite()
                    && span.end_s_m.is_finite()
                    && span.start_s_m >= 0.0
                    && span.end_s_m <= length_m + 0.01
                    && span.end_s_m > span.start_s_m;
                if !valid {
                    problems.push(format!(
                        "{region} `{}` has an invalid interval {:.2}–{:.2} m",
                        span.name, span.start_s_m, span.end_s_m
                    ));
                    continue;
                }
                if !span.clearance_m.is_finite() || span.clearance_m <= 0.0 {
                    problems.push(format!(
                        "{region} `{}` has an invalid clearance {:.2} m",
                        span.name, span.clearance_m
                    ));
                }
                if let Some((previous_name, previous_start, previous_end)) = previous {
                    if span.start_s_m < previous_start - 0.01 {
                        problems.push(format!(
                            "{region} are not ordered: `{}` (start {:.1} m) comes after `{previous_name}` (start {previous_start:.1} m)",
                            span.name, span.start_s_m
                        ));
                    } else if span.start_s_m < previous_end - 0.01 {
                        problems.push(format!(
                            "{region} overlap: `{}` starts at {:.1} m before `{previous_name}` ends at {:.1} m",
                            span.name, span.start_s_m, previous_end
                        ));
                    }
                }
                previous = Some((&span.name, span.start_s_m, span.end_s_m));
            }
        }
    }
}

fn overlap_on_lap(a: &Zone, b: &Zone, length_m: f64) -> Option<(f64, f64)> {
    let intervals_a = zone_intervals(a.start_s_m, a.end_s_m, length_m);
    let intervals_b = zone_intervals(b.start_s_m, b.end_s_m, length_m);
    for &(a_start, a_end) in &intervals_a {
        for &(b_start, b_end) in &intervals_b {
            let start = a_start.max(b_start);
            let end = a_end.min(b_end);
            if end - start > 1e-6 {
                return Some((start, end));
            }
        }
    }
    None
}

/// Plan-view distance from a convex quad to a triangle, metres: zero when they
/// overlap or touch, otherwise the closest edge-to-edge distance.
fn polygon_triangle_distance(quad: &[[f64; 2]; 4], triangle: &[[f64; 2]; 3]) -> f64 {
    if convex_polygons_overlap(quad, triangle) {
        return 0.0;
    }
    let mut best = f64::INFINITY;
    for corner in 0..quad.len() {
        let a = quad[corner];
        let b = quad[(corner + 1) % quad.len()];
        for side in 0..triangle.len() {
            let c = triangle[side];
            let d = triangle[(side + 1) % triangle.len()];
            best = best.min(segment_segment_distance(a, b, c, d));
        }
    }
    best
}

/// Separating-axis test for two convex plan-view polygons; touching counts as
/// overlapping.
fn convex_polygons_overlap(a: &[[f64; 2]], b: &[[f64; 2]]) -> bool {
    for polygon in [a, b] {
        let count = polygon.len();
        for index in 0..count {
            let p = polygon[index];
            let q = polygon[(index + 1) % count];
            let normal = [-(q[1] - p[1]), q[0] - p[0]];
            let mut a_min = f64::INFINITY;
            let mut a_max = f64::NEG_INFINITY;
            for point in a {
                let projection = point[0] * normal[0] + point[1] * normal[1];
                a_min = a_min.min(projection);
                a_max = a_max.max(projection);
            }
            let mut b_min = f64::INFINITY;
            let mut b_max = f64::NEG_INFINITY;
            for point in b {
                let projection = point[0] * normal[0] + point[1] * normal[1];
                b_min = b_min.min(projection);
                b_max = b_max.max(projection);
            }
            if a_max < b_min || b_max < a_min {
                return false;
            }
        }
    }
    true
}

fn cross_2d(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn on_segment_bounds(point: [f64; 2], a: [f64; 2], b: [f64; 2]) -> bool {
    let slack = 1e-9;
    point[0] >= a[0].min(b[0]) - slack
        && point[0] <= a[0].max(b[0]) + slack
        && point[1] >= a[1].min(b[1]) - slack
        && point[1] <= a[1].max(b[1]) + slack
}

fn segments_intersect(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let o1 = cross_2d(a, b, c);
    let o2 = cross_2d(a, b, d);
    let o3 = cross_2d(c, d, a);
    let o4 = cross_2d(c, d, b);
    if ((o1 > 0.0 && o2 < 0.0) || (o1 < 0.0 && o2 > 0.0))
        && ((o3 > 0.0 && o4 < 0.0) || (o3 < 0.0 && o4 > 0.0))
    {
        return true;
    }
    let slack = 1e-9;
    (o1.abs() <= slack && on_segment_bounds(c, a, b))
        || (o2.abs() <= slack && on_segment_bounds(d, a, b))
        || (o3.abs() <= slack && on_segment_bounds(a, c, d))
        || (o4.abs() <= slack && on_segment_bounds(b, c, d))
}

fn point_segment_distance(point: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dz = b[1] - a[1];
    let length_squared = dx * dx + dz * dz;
    if length_squared <= 0.0 {
        return (point[0] - a[0]).hypot(point[1] - a[1]);
    }
    let t = (((point[0] - a[0]) * dx + (point[1] - a[1]) * dz) / length_squared).clamp(0.0, 1.0);
    (point[0] - (a[0] + dx * t)).hypot(point[1] - (a[1] + dz * t))
}

fn segment_segment_distance(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> f64 {
    if segments_intersect(a, b, c, d) {
        return 0.0;
    }
    point_segment_distance(a, c, d)
        .min(point_segment_distance(b, c, d))
        .min(point_segment_distance(c, a, b))
        .min(point_segment_distance(d, a, b))
}

fn zone_intervals(start_s_m: f64, end_s_m: f64, length_m: f64) -> Vec<(f64, f64)> {
    if !(start_s_m.is_finite() && end_s_m.is_finite())
        || start_s_m < 0.0
        || start_s_m >= length_m
        || end_s_m < 0.0
        || end_s_m >= length_m
        || start_s_m == end_s_m
    {
        return Vec::new();
    }
    if end_s_m > start_s_m {
        vec![(start_s_m, end_s_m)]
    } else {
        vec![(start_s_m, length_m), (0.0, end_s_m)]
    }
}

fn validate_ordered_spans(
    region: &str,
    side: Side,
    spans: &[(&str, f64, f64)],
    length_m: f64,
    problems: &mut Vec<String>,
) {
    let mut previous: Option<(&str, f64, f64)> = None;
    for &(label, start, end) in spans {
        let valid = start.is_finite()
            && end.is_finite()
            && start >= 0.0
            && end <= length_m + 0.01
            && end > start;
        if !valid {
            problems.push(format!(
                "{region} on the {} side has an invalid interval `{label}` {start:.2}–{end:.2} m (lap length {length_m:.2} m)",
                side.label()
            ));
            continue;
        }
        if let Some((previous_label, previous_start, previous_end)) = previous {
            if start < previous_start - 0.01 {
                problems.push(format!(
                    "{region} on the {} side are not ordered: `{label}` (start {start:.2} m) comes after `{previous_label}` (start {previous_start:.2} m)",
                    side.label()
                ));
            } else if start < previous_end - 0.01 {
                problems.push(format!(
                    "{region} on the {} side overlap: `{label}` starts at {start:.2} m before `{previous_label}` ends at {previous_end:.2} m",
                    side.label()
                ));
            }
        }
        previous = Some((label, start, end));
    }
}

/// Minimum along-track stretch `dP/ds · T = 1 - d·k` of a barrier's offset
/// curve over its span, and the station where it occurs. `d` is the signed
/// lateral offset (left positive) and `k` the signed centreline curvature
/// (positive for a left turn). An inside offset that exceeds the local corner
/// radius makes the stretch reach zero and the parallel curve folds through
/// itself.
fn barrier_offset_min_stretch(samples: &CenterlineSamples, barrier: &Barrier) -> (f64, f64) {
    let length = samples.length_m();
    if length <= 0.0 {
        return (1.0, barrier.start_s_m);
    }
    let sign = match barrier.side {
        Side::Left => 1.0,
        Side::Right => -1.0,
    };
    let d = sign * barrier.offset_m;
    let start = barrier.start_s_m.max(0.0);
    let end = barrier.end_s_m.min(length);
    if end <= start {
        return (1.0, start);
    }
    let steps = ((end - start) / BARRIER_SPAN_SAMPLE_STEP_M).ceil().max(1.0) as usize;
    let ds = BARRIER_SPAN_SAMPLE_STEP_M;
    let mut min_stretch = f64::INFINITY;
    let mut min_s = start;
    for step in 0..=steps {
        let s = start + (end - start) * step as f64 / steps as f64;
        let before = samples.at_s(s - ds);
        let after = samples.at_s(s + ds);
        let h0 = before.tangent_z.atan2(before.tangent_x);
        let h1 = after.tangent_z.atan2(after.tangent_x);
        let mut delta = h1 - h0;
        while delta > std::f64::consts::PI {
            delta -= std::f64::consts::TAU;
        }
        while delta < -std::f64::consts::PI {
            delta += std::f64::consts::TAU;
        }
        let curvature = delta / (2.0 * ds);
        let stretch = 1.0 - d * curvature;
        if stretch < min_stretch {
            min_stretch = stretch;
            min_s = s;
        }
    }
    (min_stretch, min_s)
}

fn width_on_side(profile: &WidthProfile, s_m: f64, length_m: f64, side: Side) -> f64 {
    let (left, right) = profile.sample(s_m, length_m);
    match side {
        Side::Left => left,
        Side::Right => right,
    }
}

fn max_width_between(
    profile: &WidthProfile,
    start_s_m: f64,
    end_s_m: f64,
    side: Side,
    length_m: f64,
) -> f64 {
    let mut max_width = width_on_side(profile, start_s_m, length_m, side)
        .max(width_on_side(profile, end_s_m, length_m, side));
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

fn nearest_lateral(samples: &CenterlineSamples, point: [f64; 2]) -> (f64, f64) {
    let mut best_index = 0;
    let mut best_distance = f64::INFINITY;
    for (index, frame) in samples.frames().iter().enumerate() {
        let dx = point[0] - frame.x;
        let dz = point[1] - frame.z;
        let distance = dx * dx + dz * dz;
        if distance < best_distance {
            best_distance = distance;
            best_index = index;
        }
    }
    let frame = samples.frames()[best_index];
    let lateral = (point[0] - frame.x) * frame.left_x + (point[1] - frame.z) * frame.left_z;
    (frame.s_m, lateral)
}
