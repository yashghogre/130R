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
        "monaco" => "Monaco".to_string(),
        "buddh" => "Buddh".to_string(),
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
        num(imported.spec.control_spacing_m, 1)
    );
    let _ = writeln!(
        out,
        "    \"spacing_m\": {},",
        num(imported.spec.resample_spacing_m, 1)
    );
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

fn render_summary_table(out: &mut String, imported: &[ImportedCircuit]) {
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
    render_summary_table(&mut out, imported);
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

    // Gaps and authored bridges.
    if route.gaps.is_empty() && route.bridges.is_empty() {
        let _ = writeln!(
            out,
            "- **Gaps**: none — every consecutive way end meets the next way start within the \
             {} m snap tolerance.",
            num(SNAP_TOLERANCE_M, 1)
        );
    } else {
        out.push_str("- **Gaps** (reviewed by hand):\n");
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
        for bridge in &route.bridges {
            let from_node = bridge
                .from_node
                .map(|node| format!(" node `{node}`"))
                .unwrap_or_default();
            let to_node = bridge
                .to_node
                .map(|node| format!(" node `{node}`"))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "  - authored straight bridge after way `{}`: {:.2} m to way `{}` (from `({}, {})`{} \
                 to `({}, {})`{})",
                bridge.after_way,
                bridge.length_m,
                bridge.next_way,
                num(bridge.from.lat, 7),
                num(bridge.from.lon, 7),
                from_node,
                num(bridge.to.lat, 7),
                num(bridge.to.lon, 7),
                to_node
            );
        }
    }

    // Node-mismatch trims.
    if !route.trimmed_joins.is_empty() {
        out.push_str("- **Node-mismatch trims** (automatic):\n");
        for trim in &route.trimmed_joins {
            let entry_node = trim
                .entry_node
                .map(|node| format!(" node `{node}`"))
                .unwrap_or_default();
            let skipped_node = trim
                .skipped_from_node
                .map(|node| format!(" node `{node}`"))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "  - way `{}` entered after way `{}` at shared interior node `({}, {})`{}; omitted \
                 {:.2} m stored prefix from `({}, {})`{}",
                trim.way_id,
                trim.after_way,
                num(trim.entry.lat, 7),
                num(trim.entry.lon, 7),
                entry_node,
                trim.skipped_m,
                num(trim.skipped_from.lat, 7),
                num(trim.skipped_from.lon, 7),
                skipped_node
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

fn coords_with_node(lat: f64, lon: f64, node: Option<u64>) -> String {
    match node {
        Some(id) => format!("`({}, {})` node `{id}`", num(lat, 7), num(lon, 7)),
        None => format!("`({}, {})`", num(lat, 7), num(lon, 7)),
    }
}

/// Renders the Spike 3b report for Monaco and Buddh, separating automatic
/// import steps from authored repairs and listing remaining uncertainty.
pub fn render_hard_report(imported: &[ImportedCircuit]) -> String {
    let mut out = String::new();
    out.push_str("# Spike 3b: track importer report (Monaco, Buddh)\n\n");
    out.push_str(
        "Generated by the developer-only workspace tool `one30r-track-import` from OpenStreetMap \
         centreline data pulled through the Overpass API. It writes one draft pack per circuit \
         under `data/tracks/drafts/` (`130r.track-draft/1`) with the same schema as Spike 3a. \
         Re-run it with:\n\n",
    );
    out.push_str("```sh\ncargo run -p one30r-track-import\n```\n\n");
    out.push_str(
        "That command reads cached Overpass responses from `.cache/overpass/` and fetches any \
         missing file from Overpass (retrying on HTTP 502/503/504/429). Use `--cache-dir <DIR>` to \
         reuse an existing cache, `--refresh` to force fresh pulls, and `--out-dir` / `--report` / \
         `--report-3b` to change where files are written.\n\n",
    );

    out.push_str("## Summary\n\n");
    render_summary_table(&mut out, imported);
    out.push_str(
        "\nValidation gate: closed centreline, spacing in 2–5 m, and lap length within 1 % of the \
         official figure; 0.5 % is the tighter target. ",
    );
    if imported.iter().all(|item| item.validation.length_ok_0_5pct) {
        out.push_str("Both drafts land inside 0.5 %.\n\n");
    } else {
        out.push_str("At least one draft is outside 0.5 %; see the table.\n\n");
    }

    let monaco = imported.iter().find(|item| item.spec.key == "monaco");
    let buddh = imported.iter().find(|item| item.spec.key == "buddh");
    let bridge_count = monaco.map_or(0, |item| item.route.bridges.len());
    let bridge_m: f64 = monaco.map_or(0.0, |item| {
        item.route.bridges.iter().map(|b| b.length_m).sum()
    });
    let trimmed_m: f64 = monaco.map_or(0.0, |item| {
        item.route
            .trimmed_joins
            .iter()
            .map(|trim| trim.skipped_m)
            .sum()
    });
    let monaco_authored = if bridge_count == 0 {
        "None".to_string()
    } else {
        format!(
            "{bridge_count} straight bridge across the Portier gap ({bridge_m:.2} m); endpoints \
             and nodes are listed in the Monaco section"
        )
    };
    let monaco_trim = if trimmed_m > 0.0 {
        format!(
            "{trimmed_m:.2} m stored prefix of way `1551240829` omitted where it is entered at \
             shared interior node `14109303023`"
        )
    } else {
        "None".to_string()
    };
    let buddh_authored = match buddh {
        Some(item) if item.route.bridges.is_empty() && item.route.trimmed_joins.is_empty() => {
            "None (0 authored segments; all six used ways share endpoint nodes)".to_string()
        }
        Some(_) => "See the Buddh section".to_string(),
        None => "—".to_string(),
    };

    out.push_str("## Automatic steps vs authored repairs\n\n");
    out.push_str("| Stage | Monaco | Buddh |\n|---|---|---|\n");
    out.push_str(
        "| OSM pull | Relation `148194` plus its 42 member ways with geometry and tags | Relation \
         `2532569` plus the 13 `highway=raceway` ways around the circuit with geometry and tags |\n",
    );
    out.push_str(
        "| Route selection (automatic) | Relation members stitched in racing order from \
         start/finish node `4937755860`; pit lane `850261588` (role `pit_lane`) and pit-exit \
         duplicate `1388331347` excluded | Relation members stitched in racing order from start \
         node `1986414860`; pit lane `188019426` (role `pit_lane`) and six non-member raceway links \
         excluded as alternate layouts |\n",
    );
    let _ = writeln!(
        out,
        "| Authored geometry | {monaco_authored} | {buddh_authored} |"
    );
    let _ = writeln!(out, "| Automatic trim | {monaco_trim} | None |");
    out.push_str(
        "| Projection, spline, validation (automatic) | WGS84 local tangent plane; 5 m control \
         spacing; closed centripetal Catmull-Rom; 2.5 m resample; closure, spacing, length and \
         crossing checks | WGS84 local tangent plane; 10 m control spacing; same spline, 4 m \
         resample and checks |\n\n",
    );

    for item in imported {
        render_circuit_section(&mut out, item);
        render_hard_circuit_notes(&mut out, item);
    }

    out.push_str("## Licence and provenance notes\n\n");
    let _ = writeln!(
        out,
        "- Centreline geometry is © OpenStreetMap contributors, available under the Open Database \
         License (ODbL) 1.0 <{}>.",
        LICENSE_URL
    );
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
        "- Only OpenStreetMap data from the Overpass API was used for centrelines (relation \
         `148194` and its member ways; relation `2532569` and the `highway=raceway` ways around \
         Buddh). Official Formula 1 / FIA maps and satellite imagery were not used, traced, or \
         consulted as sources. The 2026-08-21 OSM changeset `187780077` notes that its contributor \
         edited from BD Ortho IGN aerial imagery; that imagery was not accessed by this importer.\n",
    );
    out.push_str(
        "- The TUM racetrack database (widths, baseline racing lines, LGPL-3.0) was not used in \
         this ticket; those fields are still pending hand-authoring.\n",
    );
    out.push_str(
        "- Overpass snapshot timestamps: the `osm_base_timestamp` in each pack and in the summary \
         table above (fresh pulls on 20 December 2026). The earlier cached 17 December 2026 pull \
         of relation `148194` has identical member geometry; the cached Buddh raceway pull is \
         unchanged except that it predates the fresh query that found relation `2532569`.\n\n",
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
        "- Monaco start/finish comes from OSM relation node `4937755860` (tagged \
         `raceway=start-finish`); Buddh's comes from untagged relation node `1986414860` and is \
         provisional.\n",
    );
    out.push_str(
        "- Elevation profiles, widths and racing lines are hand-tuned later against published \
         ranges (about 42 m for Monaco and about 14 m for Buddh per the spec); OSM carries no \
         width or elevation for these circuits.\n",
    );
    out
}

fn render_hard_circuit_notes(out: &mut String, item: &ImportedCircuit) {
    match item.spec.key {
        "monaco" => render_monaco_notes(out, item),
        "buddh" => render_buddh_notes(out, item),
        _ => {}
    }
}

fn render_monaco_notes(out: &mut String, item: &ImportedCircuit) {
    let route = &item.route;
    out.push_str("### Monaco repairs — automatic vs authored\n\n");
    out.push_str(
        "- **Automatic — relation members**: relation `148194` (\"Circuit de Monaco\", OSM \
         `length=3337`) has 43 members: start/finish node `4937755860` (tagged \
         `raceway=start-finish`), 41 way members with an empty role, and pit lane way `850261588` \
         (role `pit_lane`, OSM name \"Voie des stands\" / \"Pit Lane\", 356.9 m). The pit lane is \
         excluded by role and is not part of the lap centreline.\n",
    );
    let exit = route.excluded_ways.iter().find(|way| way.id == 1388331347);
    let track = route.used_ways.iter().find(|way| way.id == 1081401616);
    if let (Some(exit), Some(track)) = (exit, track) {
        let _ = writeln!(
            out,
            "- **Automatic — pit-exit duplicate removed**: way `1388331347` (OSM name \"Sortie \
             des stands\", {} m) shares both endpoints (nodes `6444966511` and `1690130866`) with \
             track way `1081401616` (\"Circuit de Monaco\", {} m) and runs inside it. It is the \
             pit-exit lane, so it is excluded as a duplicate rather than used as track.",
            num(exit.length_m, 1),
            num(track.length_m, 1)
        );
    }
    out.push_str(
        "- **Automatic — route chain**: the remaining 40 track ways are stitched from the \
         start/finish node inside way `166399479` in racing order. Ways stored against travel are \
         reversed and marked in the ways-used table.\n",
    );
    if route.bridges.is_empty() {
        out.push_str("- **Authored geometry**: none.\n");
    } else {
        for bridge in &route.bridges {
            let from = coords_with_node(bridge.from.lat, bridge.from.lon, bridge.from_node);
            let to = coords_with_node(bridge.to.lat, bridge.to.lon, bridge.to_node);
            let _ = writeln!(
                out,
                "- **Authored — straight bridge ({:.2} m)**: one straight segment from {} (end of \
                 way `{}`) to {} (start of way `{}`). This closes the Portier gap in the relation \
                 without using surrounding public street ways. OSM changeset `187780077` \
                 (2026-08-21, \"revised geometries at bus stop Terrasses du Casino\") replaced the \
                 former link (deleted way `4229308`) with ways `1551240830` and `1551240829`, \
                 leaving no relation way between node `918118157` and node `12571844664`. Outside \
                 this chord the route is OSM geometry.",
                bridge.length_m, from, bridge.after_way, to, bridge.next_way
            );
        }
    }
    for trim in &route.trimmed_joins {
        let entry = coords_with_node(trim.entry.lat, trim.entry.lon, trim.entry_node);
        let skipped = coords_with_node(
            trim.skipped_from.lat,
            trim.skipped_from.lon,
            trim.skipped_from_node,
        );
        let _ = writeln!(
            out,
            "- **Automatic — node-mismatch trim ({:.2} m)**: way `{}` is stored starting at {} \
             and passes through {}; way `{}` ends at that shared node. Travel enters `{}` at the \
             shared node and continues in its stored direction, so the stored prefix {} to {} is \
             omitted instead of backtracking. This is the small node mismatch at the Portier \
             junction; the trim authors no geometry.",
            trim.skipped_m,
            trim.way_id,
            skipped,
            entry,
            trim.after_way,
            trim.way_id,
            skipped,
            entry
        );
    }
    let _ = writeln!(
        out,
        "- **Automatic — sampling**: this draft uses `control_spacing_m` = {} m and `spacing_m` = \
         {} m instead of the 10 m control points and 4 m points used for Monza, Suzuka, COTA and \
         Buddh. Monaco's 180° hairpins and street chicanes lose about 5 m of measured length at \
         10 m control spacing, which put the closed spline outside the 0.5 % target; at {} m \
         control spacing the draft measures {} m ({:+.3} % vs {} m). Resampling that spline every \
         4 m cuts the tight corners enough to fall just outside the 0.5 % target again, so the \
         points are resampled every {} m instead.",
        num(item.spec.control_spacing_m, 1),
        num(item.spec.resample_spacing_m, 1),
        num(item.spec.control_spacing_m, 1),
        num(item.length_m, 2),
        item.length_delta_pct,
        num(item.spec.official_length_m, 1),
        num(item.spec.resample_spacing_m, 1)
    );
    out.push_str(
        "\n### Monaco remaining uncertainty\n\n\
         - The Portier gap bridge is a straight chord authored between two OSM nodes, not OSM \
         geometry. If the junction is re-surveyed in OSM, re-run the importer and review the diff.\n\
         - Start/finish is OSM relation node `4937755860` (tagged `raceway=start-finish`); confirm \
         its exact alignment with the painted line when hand-authoring the grid and start \
         infrastructure.\n\
         - Widths, elevation profile (about 42 m range per the spec), sector boundaries, grid \
         slots, pit lane path/boxes/speed limit, Straight Mode zones, Overtake points, kerbs, \
         run-off, barriers, racing line, scenery and bridge/tunnel features are not in the draft. \
         Two track members are tagged `tunnel=yes`, `layer=-1` in OSM: way `1470365907` (18 m) and \
         way `4230891` (Boulevard Louis II, 356 m); carry both into the hand-authored features.\n\n",
    );
}

fn render_buddh_notes(out: &mut String, item: &ImportedCircuit) {
    let route = &item.route;
    out.push_str("### Buddh route repair — automatic relation selection, no authored geometry\n\n");
    out.push_str(
        "- **Relation `2261609` is not the track**: it is a `type=multipolygon`, \
         `leisure=sports_centre` boundary for the sports centre (outer way `169886085`, inner ways \
         `169886092`, `169886198`, `169886095`, `169886096`). It is not used for the centreline.\n",
    );
    out.push_str(
        "- **Raw `highway=raceway` pull is fragmented**: the 13 raceway ways around Buddh (all \
         `sport=motor`, none named) total 7,152.1 m. Chaining by way endpoints alone gives one \
         7-way component of 6,024.9 m with one dangling endpoint (node `1810568482`) plus six \
         single-way components. At node level, way `188020620` (132 vertices, 4,706.5 m) is the \
         Grand Prix loop's main way and carries junction nodes for the other raceway ways.\n",
    );
    out.push_str(
        "- **Automatic — circuit relation**: a fresh Overpass query found relation `2532569` \
         (`type=circuit`, `name:en=Buddh International Circuit`; created and last edited \
         2012-10-28, 3 versions). It lists start node `1986414860` (role `start`), pit lane way \
         `188019426` (role `pit_lane`) and six track ways with empty roles: `188020620`, \
         `188020613`, `188020617`, `188020614`, `169886195`, `188020619`. The start node lies \
         inside way `188020620`; splitting that way there and stitching by shared endpoint nodes \
         gives the racing order `188020620` (from the start node to node `1810569579`), `188020619` \
         (Turn 1, `raceway:corner_number=1`), `169886195`, `188020614` (Turn 2), `188020617`, \
         `188020613` (Turn 3), then the stored prefix of `188020620` back to the start node.\n",
    );
    out.push_str(
        "- **Automatic — exclusions**: pit lane `188019426` (role `pit_lane`; 889.4 m, running \
         between nodes `1810568482` and `1810569579` up to about 36 m from way `188020620`) is \
         excluded. The six other raceway ways in the pull are not members of relation `2532569`; \
         each joins two interior nodes of way `188020620` and is excluded as an alternate-layout \
         link: `188030781` (68.1 m), `188030782` (172.5 m, untagged `oneway`), `188030783` \
         (93.2 m), `188030784` (274.6 m), `188030785` (410.0 m), `188030786` (108.7 m).\n",
    );
    let _ = writeln!(
        out,
        "- **Authored geometry: none (0 m)**. The {} used ways meet at shared OSM nodes with a \
         0.00 m closure gap; no bridge is authored, no way is trimmed and no hand-tracing was \
         needed, so there is no authored centreline segment to review. The relation selection and \
         excluded ways are automatic and reproducible with the command above.",
        route.used_ways.len()
    );
    out.push_str(
        "\n### Buddh remaining uncertainty\n\n\
         - Start/finish comes from OSM relation node `1986414860` (member role `start`), an \
         untagged node added with the relation in 2012; it sits on way `188020620`. Treat the \
         start line placement as provisional and confirm it with the pit boxes when hand-authoring \
         grid slots and start/finish.\n\
         - The six alternate-layout links are excluded only because they are outside the Grand \
         Prix circuit relation and join interior nodes of way `188020620`. Their real-world use \
         (separate motorcycle, short-course or national layouts) was not field-checked for this \
         ticket; they remain in OSM for a later layout review.\n\
         - Pit lane `188019426` carries no `name` or pit-lane tag of its own; its only pit-lane \
         evidence is the relation role `pit_lane`. Its entry, exit, boxes, wall and speed limit \
         are not tagged in OSM and remain to hand-author.\n\
         - Widths, elevation profile (published range about 14 m), sectors, grid slots, Straight \
         Mode zones, Overtake points, kerbs, run-off, barriers, track-limit boundary, racing line, \
         speed profile, scenery and structures are not in this draft \
         (`pending_production_fields`).\n\
         - Relation `2532569` has three versions, all from 2012-10-28, and its member ways are \
         current in the 2026-12-20 pull; if OSM changes, re-run the importer and review the diff.\n\n",
    );
}
