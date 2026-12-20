//! Circuit specs and the centreline pipeline: select → project → resample →
//! fit closed spline → resample → validate.

use crate::geo::{
    self, CONTROL_SPACING_M, Crossing, LENGTH_TARGET_PCT, LENGTH_TOLERANCE_PCT, LatLon,
    MAX_POINT_SPACING_M, MIN_POINT_SPACING_M, Point, Projection, RESAMPLE_SPACING_M,
    SPLINE_SUBSAMPLES,
};
use crate::osm::{self, OsmPull, Route, SNAP_TOLERANCE_M};

#[derive(Debug, Clone, Copy)]
pub struct CircuitSpec {
    pub key: &'static str,
    pub name: &'static str,
    pub official_length_m: f64,
    pub cache_file: &'static str,
    pub overpass_query: &'static str,
    pub source_url: &'static str,
    pub relation_id: Option<u64>,
}

pub const CIRCUITS: [CircuitSpec; 3] = [
    CircuitSpec {
        key: "monza",
        name: "Autodromo Nazionale di Monza",
        official_length_m: 5793.0,
        cache_file: "monza_rel.json",
        overpass_query: "[out:json][timeout:120];relation(284565);out body geom;",
        source_url: "https://www.openstreetmap.org/relation/284565",
        relation_id: Some(osm::MONZA_RELATION_ID),
    },
    CircuitSpec {
        key: "suzuka",
        name: "Suzuka International Racing Course",
        official_length_m: 5807.0,
        cache_file: "suzuka_ways.json",
        overpass_query: "[out:json][timeout:120];way[\"highway\"=\"raceway\"](around:2500,34.8440,136.5325);out body geom;",
        source_url: "https://www.openstreetmap.org/way/183391665",
        relation_id: None,
    },
    CircuitSpec {
        key: "cota",
        name: "Circuit of the Americas",
        official_length_m: 5513.0,
        cache_file: "cota_ways.json",
        overpass_query: "[out:json][timeout:120];way[\"highway\"=\"raceway\"](around:3000,30.1345,-97.6340);out body geom;",
        source_url: "https://www.openstreetmap.org/way/118258939",
        relation_id: None,
    },
];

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

#[derive(Debug, Clone)]
pub struct FeatureWay {
    pub id: u64,
    /// Short summary of the structure tags, e.g. `bridge=yes, layer=1`.
    pub tags: String,
}

#[derive(Debug, Clone)]
pub struct CrossingInfo {
    pub crossing: Crossing,
    /// OSM bridge/tunnel/layered ways within the clearance distance.
    pub feature_ways: Vec<FeatureWay>,
    pub nearest_distance_m: f64,
}

#[derive(Debug, Clone)]
pub struct Validation {
    pub closed: bool,
    pub spacing_ok: bool,
    pub length_ok_1pct: bool,
    pub length_ok_0_5pct: bool,
    pub self_intersections_ok: bool,
    pub passed: bool,
}

#[derive(Debug, Clone)]
pub struct ImportedCircuit {
    pub spec: CircuitSpec,
    pub osm_base: Option<String>,
    pub route: Route,
    pub projection: Projection,
    pub raw_length_m: f64,
    pub spline_length_m: f64,
    pub points: Vec<Point>,
    pub length_m: f64,
    pub length_delta_pct: f64,
    pub actual_spacing_m: f64,
    pub tail_gap_m: f64,
    pub crossings: Vec<CrossingInfo>,
    pub validation: Validation,
}

fn is_layered_structure(tags: &std::collections::BTreeMap<String, String>) -> bool {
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

    let (control, _control_length) = geo::resample_closed(&raw, CONTROL_SPACING_M);
    if control.len() < 3 {
        return Err(format!("{}: not enough spline control points", spec.key));
    }
    let dense = geo::closed_centripetal_catmull_rom(&control, SPLINE_SUBSAMPLES);
    let spline_length_m = geo::closed_length(&dense);

    let (points, length_m) = geo::resample_closed(&dense, RESAMPLE_SPACING_M);
    if points.len() < 3 {
        return Err(format!(
            "{}: resampled centreline has too few points",
            spec.key
        ));
    }
    let actual_spacing_m = length_m / points.len() as f64;
    let length_delta_pct = geo::length_delta_pct(length_m, spec.official_length_m);
    let tail_gap_m = geo::distance(*points.last().unwrap(), points[0]);

    // Crossings are allowed only where OSM has a bridge/tunnel/layered way.
    let feature_lines: Vec<(u64, String, Vec<Point>)> = pull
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
            (
                way.id,
                tags,
                way.geometry
                    .iter()
                    .map(|p| projection.project(*p))
                    .collect(),
            )
        })
        .collect();
    let mut crossings = Vec::new();
    for crossing in geo::self_intersections(&points) {
        let mut feature_ways = Vec::new();
        let mut nearest_distance_m = f64::INFINITY;
        for (way_id, tags, line) in &feature_lines {
            let d = geo::distance_to_polyline(crossing.point, line);
            nearest_distance_m = nearest_distance_m.min(d);
            if d <= OVERPASS_CLEARANCE_M {
                feature_ways.push(FeatureWay {
                    id: *way_id,
                    tags: tags.clone(),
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

    let origin_ok = points[0].x.abs() < 1e-6 && points[0].z.abs() < 1e-6;
    let closed = origin_ok
        && route.closure_gap_m <= SNAP_TOLERANCE_M
        && (tail_gap_m - actual_spacing_m).abs() <= 0.02 * actual_spacing_m;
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
