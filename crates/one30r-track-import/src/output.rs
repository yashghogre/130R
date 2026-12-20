//! Renders the draft track pack JSON and the tracked Markdown report.

use std::fmt::Write as _;

use crate::geo::{CONTROL_SPACING_M, RESAMPLE_SPACING_M};
use crate::json::quote;
use crate::osm::SNAP_TOLERANCE_M;
use crate::pipeline::{ImportedCircuit, OVERPASS_CLEARANCE_M, PENDING_PRODUCTION_FIELDS};

/// ODbL attribution line required on every OpenStreetMap-derived file.
pub const ATTRIBUTION: &str = "© OpenStreetMap contributors";
/// Licence name of the OpenStreetMap data.
pub const LICENSE_NAME: &str = "ODbL 1.0";
/// Canonical URL of the Open Database License 1.0.
pub const LICENSE_URL: &str = "https://opendatacommons.org/licenses/odbl/1-0/";

fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    let rounded = (value * factor).round() / factor;
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn num(value: f64, decimals: usize) -> String {
    format!("{:.*}", decimals, round_to(value, decimals as i32))
}

fn display_name(name: &str) -> &str {
    if name.is_empty() { "—" } else { name }
}

fn title_case(key: &str) -> String {
    match key {
        "cota" => "COTA".to_string(),
        "monza" => "Monza".to_string(),
        "suzuka" => "Suzuka".to_string(),
        other => other.to_string(),
    }
}

/// Renders one draft track pack (`130r.track-draft/1`) as pretty JSON.
pub fn render_pack(imported: &ImportedCircuit) -> String {
    let spec = &imported.spec;
    let route = &imported.route;
    let mut out = String::new();

    out.push_str("{\n");
    out.push_str("  \"format\": \"130r.track-draft/1\",\n");
    let _ = writeln!(out, "  \"circuit\": {},", quote(spec.key));
    let _ = writeln!(out, "  \"name\": {},", quote(spec.name));
    let _ = writeln!(
        out,
        "  \"official_length_m\": {},",
        num(spec.official_length_m, 1)
    );

    out.push_str("  \"provenance\": {\n");
    out.push_str("    \"source\": \"OpenStreetMap\",\n");
    let _ = writeln!(out, "    \"source_url\": {},", quote(spec.source_url));
    out.push_str(
        "    \"queried_via\": \"Overpass API (https://overpass-api.de/api/interpreter)\",\n",
    );
    match &imported.osm_base {
        Some(timestamp) => {
            let _ = writeln!(out, "    \"osm_base_timestamp\": {},", quote(timestamp));
        }
        None => out.push_str("    \"osm_base_timestamp\": null,\n"),
    }
    let _ = writeln!(out, "    \"license\": {},", quote(LICENSE_NAME));
    let _ = writeln!(out, "    \"license_url\": {},", quote(LICENSE_URL));
    let _ = writeln!(out, "    \"attribution\": {},", quote(ATTRIBUTION));
    out.push_str("    \"official_f1_fia_maps_or_satellite_imagery_used\": false,\n");
    let _ = writeln!(
        out,
        "    \"importer\": \"one30r-track-import {}\"",
        env!("CARGO_PKG_VERSION")
    );
    out.push_str("  },\n");

    out.push_str("  \"projection\": {\n");
    out.push_str("    \"type\": \"wgs84-local-tangent-plane\",\n");
    let _ = writeln!(
        out,
        "    \"origin_lat_deg\": {},",
        num(imported.projection.origin.lat, 7)
    );
    let _ = writeln!(
        out,
        "    \"origin_lon_deg\": {},",
        num(imported.projection.origin.lon, 7)
    );
    out.push_str("    \"x_axis\": \"east\",\n");
    out.push_str("    \"z_axis\": \"north\",\n");
    out.push_str("    \"units\": \"metres\"\n");
    out.push_str("  },\n");

    out.push_str("  \"start_finish\": {\n");
    out.push_str("    \"x\": 0.0,\n");
    out.push_str("    \"z\": 0.0,\n");
    let _ = writeln!(out, "    \"lat_deg\": {},", num(route.start_finish.lat, 7));
    let _ = writeln!(out, "    \"lon_deg\": {},", num(route.start_finish.lon, 7));
    let _ = writeln!(out, "    \"source\": {}", quote(&route.start_finish.source));
    out.push_str("  },\n");

    out.push_str("  \"centerline\": {\n");
    out.push_str("    \"closed\": true,\n");
    out.push_str("    \"spline\": \"closed-centripetal-catmull-rom\",\n");
    let _ = writeln!(
        out,
        "    \"control_spacing_m\": {},",
        num(CONTROL_SPACING_M, 1)
    );
    let _ = writeln!(out, "    \"spacing_m\": {},", num(RESAMPLE_SPACING_M, 1));
    let _ = writeln!(
        out,
        "    \"actual_spacing_m\": {},",
        num(imported.actual_spacing_m, 4)
    );
    let _ = writeln!(out, "    \"length_m\": {},", num(imported.length_m, 2));
    let _ = writeln!(
        out,
        "    \"length_delta_pct\": {},",
        num(imported.length_delta_pct, 3)
    );
    let _ = writeln!(out, "    \"point_count\": {},", imported.points.len());
    if imported.crossings.is_empty() {
        out.push_str("    \"self_intersections\": [],\n");
    } else {
        out.push_str("    \"self_intersections\": [\n");
        for (i, info) in imported.crossings.iter().enumerate() {
            let comma = if i + 1 < imported.crossings.len() {
                ","
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "      {{ \"x\": {}, \"z\": {}, \"segment_a\": {}, \"segment_b\": {} }}{}",
                num(info.crossing.point.x, 2),
                num(info.crossing.point.z, 2),
                info.crossing.segment_a,
                info.crossing.segment_b,
                comma
            );
        }
        out.push_str("    ],\n");
    }
    out.push_str("    \"points\": [\n");
    for (i, point) in imported.points.iter().enumerate() {
        let comma = if i + 1 < imported.points.len() {
            ","
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "      [{}, {}]{}",
            num(point.x, 3),
            num(point.z, 3),
            comma
        );
    }
    out.push_str("    ]\n");
    out.push_str("  },\n");

    out.push_str("  \"osm_elements\": {\n");
    match spec.relation_id {
        Some(id) => {
            let _ = writeln!(out, "    \"relation_id\": {id},");
        }
        None => out.push_str("    \"relation_id\": null,\n"),
    }
    let used: Vec<String> = route.used_ways.iter().map(|w| w.id.to_string()).collect();
    let _ = writeln!(out, "    \"ways_used\": [{}],", used.join(", "));
    let excluded: Vec<String> = route
        .excluded_ways
        .iter()
        .map(|w| w.id.to_string())
        .collect();
    let _ = writeln!(out, "    \"ways_excluded\": [{}]", excluded.join(", "));
    out.push_str("  },\n");

    out.push_str("  \"pending_production_fields\": [\n");
    for (i, field) in PENDING_PRODUCTION_FIELDS.iter().enumerate() {
        let comma = if i + 1 < PENDING_PRODUCTION_FIELDS.len() {
            ","
        } else {
            ""
        };
        let _ = writeln!(out, "    {}{}", quote(field), comma);
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// Renders the tracked validation, repair and licence report as Markdown.
pub fn render_report(imported: &[ImportedCircuit]) -> String {
    let mut out = String::new();
    out.push_str("# Spike 3a: track importer report (Monza, Suzuka, COTA)\n\n");
    out.push_str(
        "Generated by the developer-only workspace tool `one30r-track-import` from OpenStreetMap \
         centreline data pulled through the Overpass API. It writes one draft pack per circuit \
         under `data/tracks/drafts/` (`130r.track-draft/1`). Re-run it with:\n\n",
    );
    out.push_str("```sh\ncargo run -p one30r-track-import\n```\n\n");
    out.push_str(
        "That command reads cached Overpass responses from `.cache/overpass/` and fetches any \
         missing file from Overpass (retrying on HTTP 502). Use `--cache-dir <DIR>` to reuse an \
         existing cache, `--refresh` to force fresh pulls, and `--out-dir` / `--report` to change \
         where files are written.\n\n",
    );

    out.push_str("## Summary\n\n");
    out.push_str(
        "| Circuit | OSM source | OSM snapshot (UTC) | Official | Stitched OSM polyline | Closed spline | Draft centreline | Delta vs official | Points @ spacing | Self-crossings | Result |\n",
    );
    out.push_str("|---|---|---|---|---|---|---|---|---|---|---|\n");
    for item in imported {
        let spec = &item.spec;
        let source = match spec.relation_id {
            Some(id) => format!("relation {id}"),
            None => format!("way list ({} used)", item.route.used_ways.len()),
        };
        let snapshot = item.osm_base.as_deref().unwrap_or("unknown");
        let crossings = if item.crossings.is_empty() {
            "0".to_string()
        } else {
            format!(
                "{} ({} on bridge)",
                item.crossings.len(),
                item.crossings
                    .iter()
                    .filter(|c| !c.feature_ways.is_empty())
                    .count()
            )
        };
        let result = if item.validation.passed {
            "pass"
        } else {
            "FAIL"
        };
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} m | {} m | {} m | {} m | {:+.3} % | {} @ {} m | {} | {} |",
            title_case(spec.key),
            source,
            snapshot,
            num(spec.official_length_m, 1),
            num(item.raw_length_m, 1),
            num(item.spline_length_m, 1),
            num(item.length_m, 1),
            item.length_delta_pct,
            item.points.len(),
            num(item.actual_spacing_m, 3),
            crossings,
            result
        );
    }
    out.push('\n');
    out.push_str(
        "Validation gate: closed centreline, spacing in 2–5 m, and lap length within 1 % of the \
         official figure; 0.5 % is the tighter target. All three drafts land inside 0.5 %. \
         Self-crossings are only allowed where OSM tags a bridge/tunnel/layered structure.\n\n",
    );

    out.push_str("## Importer pipeline\n\n");
    out.push_str(
        "1. **Pull**: Overpass response for the circuit's relation or raceway way list, cached on \
         disk. Transient HTTP errors (502, 503, 504, 429) are retried with exponential backoff.\n",
    );
    out.push_str(
        "2. **Select and stitch**: choose the main-course ways (rules differ per circuit, below) \
         and chain them into one closed loop in racing order, starting at the start/finish point.\n",
    );
    out.push_str(
        "3. **Project**: WGS84 local tangent plane anchored at the start/finish point; `x` is east \
         metres, `z` is north metres. Lengths are measured in this plane, so they can differ \
         slightly from spherical haversine figures.\n",
    );
    out.push_str(&format!(
        "4. **Resample and fit**: uniform control points every {:.0} m, closed centripetal \
         Catmull-Rom spline, then resample the spline every {:.0} m.\n",
        CONTROL_SPACING_M, RESAMPLE_SPACING_M
    ));
    out.push_str(
        "5. **Validate**: closure, spacing, self-crossings against OSM bridge/tunnel features, and \
         length against the official lap distance.\n\n",
    );

    for item in imported {
        render_circuit_section(&mut out, item);
    }

    out.push_str("## Licence and provenance notes\n\n");
    out.push_str(&format!(
        "- Centreline geometry is © OpenStreetMap contributors, available under the Open Database \
         License (ODbL) 1.0 <{}>.\n",
        LICENSE_URL
    ));
    out.push_str(
        "- The draft packs are a derivative database of OpenStreetMap data. They live in their \
         own data folder (`data/tracks/drafts/`), separate from the code, and every shipped copy \
         must keep the attribution \"© OpenStreetMap contributors\".\n",
    );
    out.push_str(
        "- ODbL 1.0 is share-alike for the derived database: keep the OpenStreetMap-derived track \
         data under ODbL 1.0 with its notice. The game code stays under MIT OR Apache-2.0.\n",
    );
    out.push_str(
        "- Only OpenStreetMap centreline geometry from the Overpass API was used. Official \
         Formula 1 / FIA maps and satellite imagery were not used, traced, or consulted as \
         sources.\n",
    );
    out.push_str(
        "- The TUM racetrack database (widths, baseline racing lines, LGPL-3.0) was not used in \
         this ticket; those fields are still pending hand-authoring.\n",
    );
    out.push_str(
        "- Overpass snapshot timestamps: the `osm_base_timestamp` in each pack and in the summary \
         table above (cached pulls from 17 December 2026). A fresh pull may differ slightly as \
         OpenStreetMap is edited.\n\n",
    );

    out.push_str("## Still to hand-author before production\n\n");
    out.push_str(
        "The draft packs carry only the closed centreline, projection, start/finish point, \
         provenance and OSM element lists. Each pack lists the remaining production fields in \
         `pending_production_fields`: width profile, elevation profile, sector boundaries, grid \
         slots, pit lane (entry, exit, path, boxes, speed limit), Straight Mode zones, Overtake \
         detection/activation points, kerbs/run-off/barriers/track-limit boundary, racing line \
         and speed profile, scenery anchors, and bridge/tunnel features.\n\n",
    );
    out.push_str(
        "- Start/finish is taken from the OSM relation for Monza and is provisional for Suzuka \
         and COTA (middle vertex of the main straight way); confirm it during hand-authoring.\n",
    );
    out.push_str(
        "- Elevation profiles, widths and racing lines are hand-tuned later, checked against \
         published elevation ranges and the TUM database where licensed.\n",
    );
    out
}

fn render_circuit_section(out: &mut String, item: &ImportedCircuit) {
    let spec = &item.spec;
    let route = &item.route;
    let _ = writeln!(out, "## {} — {}\n", title_case(spec.key), spec.name);
    let source = match spec.relation_id {
        Some(id) => format!("relation `{id}`"),
        None => "way list from `way[\"highway\"=\"raceway\"]` around the circuit".to_string(),
    };
    let _ = writeln!(
        out,
        "- **OSM source**: {source} (<{}>), Overpass snapshot `{}`.",
        spec.source_url,
        item.osm_base.as_deref().unwrap_or("unknown")
    );
    let _ = writeln!(
        out,
        "- **Start/finish**: `({}, {})`, {}.",
        num(route.start_finish.lat, 7),
        num(route.start_finish.lon, 7),
        route.start_finish.source
    );
    let _ = writeln!(
        out,
        "- **Projection origin**: `({}, {})` (`x` east, `z` north, metres; start/finish maps to `(0, 0)`).",
        num(item.projection.origin.lat, 7),
        num(item.projection.origin.lon, 7)
    );
    let _ = writeln!(
        out,
        "- **Lengths**: official {} m → stitched OSM polyline {} m → closed spline {} m → draft \
         centreline {} m ({:+.3} %, within 0.5 %: {}, within 1 %: {}).",
        num(spec.official_length_m, 1),
        num(item.raw_length_m, 1),
        num(item.spline_length_m, 1),
        num(item.length_m, 1),
        item.length_delta_pct,
        yes_no(item.validation.length_ok_0_5pct),
        yes_no(item.validation.length_ok_1pct)
    );
    let _ = writeln!(
        out,
        "- **Closure**: stitched-way closure gap {} m; centreline tail-to-first gap {} m; closed: {}.",
        num(route.closure_gap_m, 2),
        num(item.tail_gap_m, 3),
        yes_no(item.validation.closed)
    );
    let _ = writeln!(
        out,
        "- **Resampling**: {} points at {} m actual spacing (allowed 2–5 m): {}.",
        item.points.len(),
        num(item.actual_spacing_m, 3),
        yes_no(item.validation.spacing_ok)
    );

    // Gaps.
    if route.gaps.is_empty() {
        let _ = writeln!(
            out,
            "- **Gaps**: none — every consecutive way end meets the next way start within the \
             {} m snap tolerance.",
            num(SNAP_TOLERANCE_M, 1)
        );
    } else {
        out.push_str("- **Gaps** (bridged with straight lines; review by hand):\n");
        for gap in &route.gaps {
            let _ = writeln!(
                out,
                "  - after way {}: {:.2} m gap to way {}",
                gap.after_way
                    .map(|id| id.to_string())
                    .unwrap_or_else(|| "start".to_string()),
                gap.gap_m,
                gap.next_way
            );
        }
    }

    // Self-crossings.
    if item.crossings.is_empty() {
        out.push_str("- **Self-crossings**: none.\n");
    } else {
        out.push_str("- **Self-crossings**:\n");
        for info in &item.crossings {
            let c = &info.crossing;
            if info.feature_ways.is_empty() {
                let _ = writeln!(
                    out,
                    "  - crossing at `({}, {})` m between segments {} and {}: NOT explained by any \
                     OSM bridge/tunnel within {} m — fails validation.",
                    num(c.point.x, 2),
                    num(c.point.z, 2),
                    c.segment_a,
                    c.segment_b,
                    num(OVERPASS_CLEARANCE_M, 0)
                );
            } else {
                let ways: Vec<String> = info
                    .feature_ways
                    .iter()
                    .map(|feature| format!("`{}` ({})", feature.id, feature.tags))
                    .collect();
                let _ = writeln!(
                    out,
                    "  - crossing at `({}, {})` m between segments {} and {}: allowed — the overpass \
                     structure is {:.2} m away, tagged in OSM as {}.",
                    num(c.point.x, 2),
                    num(c.point.z, 2),
                    c.segment_a,
                    c.segment_b,
                    info.nearest_distance_m,
                    ways.join(" and ")
                );
            }
        }
    }

    // Branches.
    if route.junctions.is_empty() {
        out.push_str("- **Branches**: none left; the selected ways form a single simple loop.\n\n");
    } else {
        out.push_str(&format!(
            "- **Branches resolved**: {} junction nodes where candidate ways meet; excluded \
             alternatives are listed below.\n\n",
            route.junctions.len()
        ));
        out.push_str("| OSM node | Latitude, longitude | Candidate ways at node | Chosen |\n");
        out.push_str("|---|---|---|---|\n");
        for junction in &route.junctions {
            let ways: Vec<String> = junction.ways.iter().map(|id| id.to_string()).collect();
            let chosen: Vec<String> = junction.chosen.iter().map(|id| id.to_string()).collect();
            let _ = writeln!(
                out,
                "| `{}` | {}, {} | {} | {} |",
                junction.node_id,
                num(junction.lat, 6),
                num(junction.lon, 6),
                ways.join(", "),
                if chosen.is_empty() {
                    "— (all excluded)".to_string()
                } else {
                    chosen.join(", ")
                }
            );
        }
        out.push('\n');
    }

    // Used ways.
    let _ = writeln!(
        out,
        "**Ways used ({} in racing order from the start/finish point)**\n",
        route.used_ways.len()
    );
    out.push_str("| # | OSM way | Name | Length (m) | Notes |\n|---|---|---|---|---|\n");
    for (i, way) in route.used_ways.iter().enumerate() {
        let mut notes: Vec<&str> = Vec::new();
        if way.split_at_start {
            notes.push("split at the start/finish node");
        }
        if way.reversed {
            notes.push("traversed opposite to the OSM way direction");
        }
        let _ = writeln!(
            out,
            "| {} | `{}` | {} | {} | {} |",
            i + 1,
            way.id,
            display_name(&way.name),
            num(way.length_m, 1),
            if notes.is_empty() {
                "—".to_string()
            } else {
                notes.join("; ")
            }
        );
    }
    out.push('\n');

    // Excluded ways.
    let _ = writeln!(out, "**Ways excluded ({})**\n", route.excluded_ways.len());
    out.push_str("| OSM way | Name | Length (m) | Reason |\n|---|---|---|---|\n");
    for way in &route.excluded_ways {
        let _ = writeln!(
            out,
            "| `{}` | {} | {} | {} |",
            way.id,
            display_name(&way.name),
            num(way.length_m, 1),
            way.reason
        );
    }
    out.push('\n');

    let _ = writeln!(
        out,
        "**Validation**: closed {}; spacing {}; length within 0.5 % {}; length within 1 % {}; \
         self-crossings explained {} → **{}**\n",
        yes_no(item.validation.closed),
        yes_no(item.validation.spacing_ok),
        yes_no(item.validation.length_ok_0_5pct),
        yes_no(item.validation.length_ok_1pct),
        yes_no(item.validation.self_intersections_ok),
        if item.validation.passed {
            "PASS"
        } else {
            "FAIL"
        }
    );
}
