//! Circuit specs and the centreline pipeline: select → project → resample →
//! fit closed spline → resample → validate.

use std::collections::BTreeMap;

use crate::geo::{
    self, CONTROL_SPACING_M, Crossing, LENGTH_TARGET_PCT, LENGTH_TOLERANCE_PCT, LatLon,
    MAX_POINT_SPACING_M, MIN_POINT_SPACING_M, MONACO_CONTROL_SPACING_M, MONACO_RESAMPLE_SPACING_M,
    Point, Projection, RESAMPLE_SPACING_M, SPLINE_SUBSAMPLES,
};
use crate::osm::{self, OsmPull, Route, SNAP_TOLERANCE_M};

/// How close the first centreline point must be to the projection origin `(0, 0)`.
const ORIGIN_TOLERANCE_M: f64 = 1e-6;
/// Allowed relative difference between the tail-to-first gap and the nominal
/// point spacing for the loop to count as closed.
const TAIL_GAP_RELATIVE_TOLERANCE: f64 = 0.02;

/// Everything the importer needs to know about one circuit.
#[derive(Debug, Clone, Copy)]
pub struct CircuitSpec {
    /// Short key used in file names and reports: `monza`, `suzuka`, `cota`, `monaco` or `buddh`.
    pub key: &'static str,
    /// Human-readable circuit name.
    pub name: &'static str,
    /// Official lap length in metres from the spec (Monza 5.793 km, Suzuka 5.807 km, COTA 5.513 km, Monaco 3.337 km, Buddh 5.125 km).
    pub official_length_m: f64,
    /// File name of the cached Overpass response.
    pub cache_file: &'static str,
    /// Overpass QL query used for a fresh pull.
    pub overpass_query: &'static str,
    /// OpenStreetMap URL of the source relation or entry way.
    pub source_url: &'static str,
    /// OSM relation ID for relation-based circuits (Monza, Monaco, Buddh), `None` for way-list circuits.
    pub relation_id: Option<u64>,
    /// Control-point spacing in metres before the closed spline fit (10 m default, 5 m for Monaco).
    pub control_spacing_m: f64,
    /// Spacing in metres of the final closed centreline points (4 m default, 2.5 m for Monaco).
    pub resample_spacing_m: f64,
}

/// The five circuits imported by this tool, with their official lap lengths (spec).
pub const CIRCUITS: [CircuitSpec; 5] = [
    CircuitSpec {
        key: "monza",
        name: "Autodromo Nazionale di Monza",
        official_length_m: 5793.0,
        cache_file: "monza_rel.json",
        overpass_query: "[out:json][timeout:120];relation(284565);out body geom;",
        source_url: "https://www.openstreetmap.org/relation/284565",
        relation_id: Some(osm::MONZA_RELATION_ID),
        control_spacing_m: CONTROL_SPACING_M,
        resample_spacing_m: RESAMPLE_SPACING_M,
    },
    CircuitSpec {
        key: "suzuka",
        name: "Suzuka International Racing Course",
        official_length_m: 5807.0,
        cache_file: "suzuka_ways.json",
        overpass_query: "[out:json][timeout:120];way[\"highway\"=\"raceway\"](around:2500,34.8440,136.5325);out body geom;",
        source_url: "https://www.openstreetmap.org/way/183391665",
        relation_id: None,
        control_spacing_m: CONTROL_SPACING_M,
        resample_spacing_m: RESAMPLE_SPACING_M,
    },
    CircuitSpec {
        key: "cota",
        name: "Circuit of the Americas",
        official_length_m: 5513.0,
        cache_file: "cota_ways.json",
        overpass_query: "[out:json][timeout:120];way[\"highway\"=\"raceway\"](around:3000,30.1345,-97.6340);out body geom;",
        source_url: "https://www.openstreetmap.org/way/118258939",
        relation_id: None,
        control_spacing_m: CONTROL_SPACING_M,
        resample_spacing_m: RESAMPLE_SPACING_M,
    },
    CircuitSpec {
        key: "monaco",
        name: "Circuit de Monaco",
        official_length_m: 3337.0,
        cache_file: "monaco_rel.json",
        overpass_query: "[out:json][timeout:120];rel(148194);out body geom;way(r);out body geom;",
        source_url: "https://www.openstreetmap.org/relation/148194",
        relation_id: Some(osm::MONACO_RELATION_ID),
        control_spacing_m: MONACO_CONTROL_SPACING_M,
        resample_spacing_m: MONACO_RESAMPLE_SPACING_M,
    },
    CircuitSpec {
        key: "buddh",
        name: "Buddh International Circuit",
        official_length_m: 5125.0,
        cache_file: "buddh_rel.json",
        overpass_query: "[out:json][timeout:120];(rel(2532569);way[\"highway\"=\"raceway\"](around:3000,28.3500,77.5340););out body geom;",
        source_url: "https://www.openstreetmap.org/relation/2532569",
        relation_id: Some(osm::BUDDH_RELATION_ID),
        control_spacing_m: CONTROL_SPACING_M,
        resample_spacing_m: RESAMPLE_SPACING_M,
    },
];

/// Production track pack fields that are still hand-authored after the draft import.
pub const PENDING_PRODUCTION_FIELDS: [&str; 12] = [
    "width_profile",
    "elevation_profile",
    "sector_boundaries",
    "grid_slots",
    "pit_lane",
    "straight_mode_zones",
    "overtake_points",
    "kerbs_and_runoff",
    "barriers_and_track_limit_boundary",
    "racing_line_and_speed_profile",
    "scenery_anchors",
    "bridge_and_tunnel_features",
];

/// A self-crossing is allowed only when it sits on an OSM bridge, tunnel or
/// layered structure (the Suzuka overpass).
pub const OVERPASS_CLEARANCE_M: f64 = 25.0;

/// OSM way tagged as a bridge, tunnel or layered structure near a crossing.
#[derive(Debug, Clone)]
pub struct FeatureWay {
    /// OSM way ID.
    pub id: u64,
    /// Short summary of the structure tags, e.g. `bridge=yes, layer=1`.
    pub tags: String,
}

/// One self-crossing of the centreline and the OSM structure that explains it.
#[derive(Debug, Clone)]
pub struct CrossingInfo {
    /// Where and between which segments the centreline crosses itself.
    pub crossing: Crossing,
    /// OSM bridge/tunnel/layered ways within the clearance distance.
    pub feature_ways: Vec<FeatureWay>,
    /// Distance in metres from the crossing to the nearest layered OSM way.
    pub nearest_distance_m: f64,
}

/// Validation results for one draft pack.
#[derive(Debug, Clone)]
pub struct Validation {
    /// Loop is closed: start maps to the origin, stitched closure gap is small,
    /// and the tail-to-first gap matches the nominal spacing.
    pub closed: bool,
    /// Actual point spacing is within the spec range of 2–5 m.
    pub spacing_ok: bool,
    /// Length is within 1 % of the official figure (hard gate).
    pub length_ok_1pct: bool,
    /// Length is within 0.5 % of the official figure (tighter target).
    pub length_ok_0_5pct: bool,
    /// Every self-crossing is explained by an OSM bridge/tunnel feature.
    pub self_intersections_ok: bool,
    /// True when every hard gate passes.
    pub passed: bool,
}

/// One imported circuit: route, projected and resampled centreline, and validation.
#[derive(Debug, Clone)]
pub struct ImportedCircuit {
    /// Circuit specification used for this import.
    pub spec: CircuitSpec,
    /// OSM snapshot timestamp from the Overpass response.
    pub osm_base: Option<String>,
    /// Selected ways, exclusions, gaps and junctions.
    pub route: Route,
    /// Projection anchored at the start/finish point.
    pub projection: Projection,
    /// Length of the closed stitched OSM polyline in projected metres.
    pub raw_length_m: f64,
    /// Length of the dense closed spline in projected metres.
    pub spline_length_m: f64,
    /// Final draft centreline points in local metres, about 4 m apart.
    pub points: Vec<Point>,
    /// Final closed centreline length in metres.
    pub length_m: f64,
    /// Signed percentage difference between `length_m` and the official figure.
    pub length_delta_pct: f64,
    /// Actual average spacing of `points` in metres.
    pub actual_spacing_m: f64,
    /// Distance in metres from the last point back to the first point.
    pub tail_gap_m: f64,
    /// Self-crossings of the final centreline, with their OSM explanations.
    pub crossings: Vec<CrossingInfo>,
    /// Validation outcome.
    pub validation: Validation,
}

struct FeatureLine {
    id: u64,
    tags: String,
    points: Vec<Point>,
}

fn is_layered_structure(tags: &BTreeMap<String, String>) -> bool {
    tags.contains_key("bridge")
        || tags.contains_key("tunnel")
        || tags.contains_key("covered")
        || tags.contains_key("layer")
}

/// Runs the whole import for one circuit from an already parsed Overpass pull.
pub fn build_pack(spec: &CircuitSpec, pull: &OsmPull) -> Result<ImportedCircuit, String> {
    let route = match spec.key {
        "monza" => osm::select_monza(pull)?,
        "suzuka" => osm::select_suzuka(pull)?,
        "cota" => osm::select_cota(pull)?,
        "monaco" => osm::select_monaco(pull)?,
        "buddh" => osm::select_buddh(pull)?,
        other => return Err(format!("unknown circuit key {other:?}")),
    };
    if route.points.len() < 3 {
        return Err(format!("{}: route has too few points", spec.key));
    }

    let origin = LatLon {
        lat: route.start_finish.lat,
        lon: route.start_finish.lon,
    };
    let projection = Projection::new(origin);

    let raw: Vec<Point> = route
        .points
        .iter()
        .map(|p| projection.project(*p))
        .collect();
    let raw_length_m = geo::closed_length(&raw);

    let (control, _control_length) = geo::resample_closed(&raw, spec.control_spacing_m);
    if control.len() < 3 {
        return Err(format!("{}: not enough spline control points", spec.key));
    }
    let dense = geo::closed_centripetal_catmull_rom(&control, SPLINE_SUBSAMPLES);
    let spline_length_m = geo::closed_length(&dense);

    let (points, length_m) = geo::resample_closed(&dense, spec.resample_spacing_m);
    if points.len() < 3 {
        return Err(format!(
            "{}: resampled centreline has too few points",
            spec.key
        ));
    }
    let (Some(&first_point), Some(&last_point)) = (points.first(), points.last()) else {
        return Err(format!("{}: resampled centreline is empty", spec.key));
    };
    let actual_spacing_m = length_m / points.len() as f64;
    let length_delta_pct = geo::length_delta_pct(length_m, spec.official_length_m);
    let tail_gap_m = geo::distance(last_point, first_point);

    // Crossings are allowed only where OSM has a bridge/tunnel/layered way.
    let feature_lines: Vec<FeatureLine> = pull
        .ways
        .iter()
        .filter(|way| is_layered_structure(&way.tags))
        .filter(|way| way.geometry.len() >= 2)
        .map(|way| {
            let tags = ["bridge", "tunnel", "covered", "layer"]
                .iter()
                .filter_map(|key| way.tags.get(*key).map(|value| format!("{key}={value}")))
                .collect::<Vec<_>>()
                .join(", ");
            let points = way
                .geometry
                .iter()
                .map(|p| projection.project(*p))
                .collect();
            FeatureLine {
                id: way.id,
                tags,
                points,
            }
        })
        .collect();
    let mut crossings = Vec::new();
    for crossing in geo::self_intersections(&points) {
        let mut feature_ways = Vec::new();
        let mut nearest_distance_m = f64::INFINITY;
        for line in &feature_lines {
            let d = geo::distance_to_polyline(crossing.point, &line.points);
            nearest_distance_m = nearest_distance_m.min(d);
            if d <= OVERPASS_CLEARANCE_M {
                feature_ways.push(FeatureWay {
                    id: line.id,
                    tags: line.tags.clone(),
                });
            }
        }
        feature_ways.sort_by_key(|feature| feature.id);
        crossings.push(CrossingInfo {
            crossing,
            feature_ways,
            nearest_distance_m,
        });
    }

    let origin_ok =
        first_point.x.abs() < ORIGIN_TOLERANCE_M && first_point.z.abs() < ORIGIN_TOLERANCE_M;
    let closed = origin_ok
        && route.closure_gap_m <= SNAP_TOLERANCE_M
        && (tail_gap_m - actual_spacing_m).abs() <= TAIL_GAP_RELATIVE_TOLERANCE * actual_spacing_m;
    let spacing_ok = (MIN_POINT_SPACING_M..=MAX_POINT_SPACING_M).contains(&actual_spacing_m);
    let length_ok_1pct =
        geo::length_within_pct(length_m, spec.official_length_m, LENGTH_TOLERANCE_PCT);
    let length_ok_0_5pct =
        geo::length_within_pct(length_m, spec.official_length_m, LENGTH_TARGET_PCT);
    let self_intersections_ok = crossings.iter().all(|c| !c.feature_ways.is_empty());
    let validation = Validation {
        closed,
        spacing_ok,
        length_ok_1pct,
        length_ok_0_5pct,
        self_intersections_ok,
        passed: closed && spacing_ok && length_ok_1pct && self_intersections_ok,
    };

    Ok(ImportedCircuit {
        spec: *spec,
        osm_base: pull.osm_base.clone(),
        route,
        projection,
        raw_length_m,
        spline_length_m,
        points,
        length_m,
        length_delta_pct,
        actual_spacing_m,
        tail_gap_m,
        crossings,
        validation,
    })
}
