//! OpenStreetMap model and centreline selection for the three circuits.
//!
//! Each circuit needs a different repair before the way geometry can be
//! stitched into one closed loop:
//!
//! * Monza: relation 284565 already lists a clean loop. The start/finish node
//!   sits inside one member way, so that way is split there, and members are
//!   stitched by matching endpoints. The `pit_lane` member is excluded.
//! * COTA: a flat way list. Short course, pit lane, karting and long-lap ways
//!   are filtered out by tags and names, then the remaining ways are followed
//!   in OSM oneway direction from the main straight.
//! * Suzuka: no relation. Pit lanes, karting ways and separate layouts are
//!   filtered out, ways are split at junction nodes, and the closed route
//!   through the main straight with the most named/corner-numbered ways is
//!   chosen. This drops shortcut links and West Circuit links.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::geo::{self, LatLon, SAME_POINT_TOLERANCE_M};
use crate::json::Json;

/// OSM relation used as the Monza source.
pub const MONZA_RELATION_ID: u64 = 284_565;
/// OSM relation used as the Monaco source.
pub const MONACO_RELATION_ID: u64 = 148_194;
/// OSM circuit relation used as the Buddh source (not the sports-centre polygon 2261609).
pub const BUDDH_RELATION_ID: u64 = 2_532_569;
/// OSM way that carries the COTA main straight and therefore the provisional start/finish.
pub const COTA_MAIN_STRAIGHT_WAY: u64 = 118_258_939;
/// OSM way that carries the Suzuka main straight and therefore the provisional start/finish.
pub const SUZUKA_MAIN_STRAIGHT_WAY: u64 = 183_391_665;

/// Ways whose nearest endpoint is within this distance are treated as joined.
pub const SNAP_TOLERANCE_M: f64 = 2.0;

/// Consecutive stitched pieces closer than this are continuous (no gap recorded).
const CONTINUITY_TOLERANCE_M: f64 = 0.01;

/// Score added to a Suzuka candidate way that has a name or English name.
const SCORE_NAMED_WAY: i64 = 1;
/// Extra score added to a Suzuka candidate way carrying an OSM `raceway:corner_number`.
const SCORE_CORNER_NUMBERED_WAY: i64 = 3;

/// One OSM way with its node order, tags and geometry.
#[derive(Debug, Clone)]
pub struct Way {
    /// OSM way ID.
    pub id: u64,
    /// OSM node IDs in way order; parallel to `geometry`.
    pub nodes: Vec<u64>,
    /// OSM tags of the way.
    pub tags: BTreeMap<String, String>,
    /// Way vertices in latitude/longitude degrees.
    pub geometry: Vec<LatLon>,
}

/// Type of an OSM relation member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemberKind {
    /// A node member.
    Node,
    /// A way member.
    Way,
    /// A relation member.
    Relation,
    /// Any other member type reported by Overpass.
    Other(String),
}

/// One member of an OSM relation, with inline geometry when Overpass returned it.
#[derive(Debug, Clone)]
pub struct RelationMember {
    /// Member type.
    pub kind: MemberKind,
    /// OSM ID of the referenced element.
    pub id: u64,
    /// OSM role of the member, for example `start`, `finish` or `pit_lane`.
    pub role: String,
    /// Inline geometry for way members, in latitude/longitude degrees.
    pub geometry: Vec<LatLon>,
    /// Latitude in degrees for node members.
    pub lat: Option<f64>,
    /// Longitude in degrees for node members.
    pub lon: Option<f64>,
}

/// One OSM relation from an Overpass response.
#[derive(Debug, Clone)]
pub struct Relation {
    /// OSM relation ID.
    pub id: u64,
    /// OSM tags of the relation.
    pub tags: BTreeMap<String, String>,
    /// Ordered members of the relation.
    pub members: Vec<RelationMember>,
}

/// Parsed Overpass response: snapshot timestamp plus the ways and relations used here.
#[derive(Debug, Clone)]
pub struct OsmPull {
    /// `osm3s.timestamp_osm_base` from the Overpass response, when present.
    pub osm_base: Option<String>,
    /// Way elements in the pull.
    pub ways: Vec<Way>,
    /// Relation elements in the pull.
    pub relations: Vec<Relation>,
}

fn parse_latlon(value: &Json) -> Result<LatLon, String> {
    let lat = value
        .get("lat")
        .and_then(Json::as_f64)
        .ok_or("element is missing lat")?;
    let lon = value
        .get("lon")
        .and_then(Json::as_f64)
        .ok_or("element is missing lon")?;
    Ok(LatLon { lat, lon })
}

fn parse_tags(value: Option<&Json>) -> BTreeMap<String, String> {
    let mut tags = BTreeMap::new();
    if let Some(Json::Object(fields)) = value {
        for (key, val) in fields {
            if let Some(text) = val.as_str() {
                tags.insert(key.clone(), text.to_string());
            }
        }
    }
    tags
}

/// Parses an Overpass JSON response (`out body geom`) into ways and relations.
pub fn parse_osm(doc: &Json) -> Result<OsmPull, String> {
    let osm_base = doc
        .get("osm3s")
        .and_then(|o| o.get("timestamp_osm_base"))
        .and_then(Json::as_str)
        .map(str::to_string);
    let elements = doc
        .get("elements")
        .and_then(Json::as_array)
        .ok_or("Overpass response has no elements array")?;
    let mut ways = Vec::new();
    let mut relations = Vec::new();
    for element in elements {
        let kind = element.get("type").and_then(Json::as_str).unwrap_or("");
        let id = element
            .get("id")
            .and_then(Json::as_f64)
            .ok_or("OSM element has no numeric id")? as u64;
        match kind {
            "way" => {
                let nodes = element
                    .get("nodes")
                    .and_then(Json::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Json::as_f64)
                            .map(|n| n as u64)
                            .collect()
                    })
                    .unwrap_or_default();
                let geometry = element
                    .get("geometry")
                    .and_then(Json::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .map(parse_latlon)
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .transpose()?
                    .unwrap_or_default();
                ways.push(Way {
                    id,
                    nodes,
                    tags: parse_tags(element.get("tags")),
                    geometry,
                });
            }
            "relation" => {
                let mut members = Vec::new();
                if let Some(items) = element.get("members").and_then(Json::as_array) {
                    for member in items {
                        let member_kind = match member.get("type").and_then(Json::as_str) {
                            Some("node") => MemberKind::Node,
                            Some("way") => MemberKind::Way,
                            Some("relation") => MemberKind::Relation,
                            Some(other) => MemberKind::Other(other.to_string()),
                            None => MemberKind::Other(String::new()),
                        };
                        let geometry = member
                            .get("geometry")
                            .and_then(Json::as_array)
                            .map(|items| {
                                items
                                    .iter()
                                    .map(parse_latlon)
                                    .collect::<Result<Vec<_>, _>>()
                            })
                            .transpose()?
                            .unwrap_or_default();
                        members.push(RelationMember {
                            kind: member_kind,
                            id: member
                                .get("ref")
                                .and_then(Json::as_f64)
                                .ok_or("relation member has no ref")?
                                as u64,
                            role: member
                                .get("role")
                                .and_then(Json::as_str)
                                .unwrap_or("")
                                .to_string(),
                            geometry,
                            lat: member.get("lat").and_then(Json::as_f64),
                            lon: member.get("lon").and_then(Json::as_f64),
                        });
                    }
                }
                relations.push(Relation {
                    id,
                    tags: parse_tags(element.get("tags")),
                    members,
                });
            }
            _ => {}
        }
    }
    Ok(OsmPull {
        osm_base,
        ways,
        relations,
    })
}

/// An OSM way that contributes to the stitched route.
#[derive(Debug, Clone)]
pub struct UsedWay {
    /// OSM way ID.
    pub id: u64,
    /// OSM `name`, falling back to `name:en`; empty when the pull carries no tags for the way.
    pub name: String,
    /// Full OSM way length (haversine), even when the way was split.
    pub length_m: f64,
    /// True when travel runs against the stored OSM way direction.
    pub reversed: bool,
    /// True when the start/finish point split this way into two pieces.
    pub split_at_start: bool,
}

/// An OSM way rejected for the draft route, with the reason shown in the report.
#[derive(Debug, Clone)]
pub struct ExcludedWay {
    /// OSM way ID.
    pub id: u64,
    /// OSM `name`, falling back to `name:en`; empty when unavailable.
    pub name: String,
    /// Full OSM way length (haversine).
    pub length_m: f64,
    /// Human-readable reason the way was left out.
    pub reason: String,
}

/// A gap left between two stitched ways after endpoint matching failed.
#[derive(Debug, Clone)]
pub struct Gap {
    /// Way before the gap, or `None` when the gap follows the first part.
    pub after_way: Option<u64>,
    /// Way that starts after the gap.
    pub next_way: u64,
    /// Size of the bridged gap in metres.
    pub gap_m: f64,
}

/// A junction node in the Suzuka candidate graph where ways branch.
#[derive(Debug, Clone)]
pub struct Junction {
    /// OSM node ID of the junction.
    pub node_id: u64,
    /// Latitude in degrees.
    pub lat: f64,
    /// Longitude in degrees.
    pub lon: f64,
    /// Every candidate way touching this junction.
    pub ways: Vec<u64>,
    /// Ways touching this junction that are part of the chosen route.
    pub chosen: Vec<u64>,
}

/// Start/finish point of the loop and where it came from.
#[derive(Debug, Clone)]
pub struct StartFinish {
    /// Latitude in degrees.
    pub lat: f64,
    /// Longitude in degrees.
    pub lon: f64,
    /// Provenance note: OSM relation node, or a provisional midpoint.
    pub source: String,
}

/// A straight connector authored to bridge a gap between two OSM ways.
#[derive(Debug, Clone)]
pub struct Bridge {
    /// Way that ends before the gap.
    pub after_way: u64,
    /// Way that resumes after the gap.
    pub next_way: u64,
    /// Last OSM point before the gap, where the straight connector starts.
    pub from: LatLon,
    /// First OSM point after the gap, where the straight connector ends.
    pub to: LatLon,
    /// Straight-line length of the connector in metres (haversine).
    pub length_m: f64,
    /// OSM node at `from`, when the pull carries way node IDs.
    pub from_node: Option<u64>,
    /// OSM node at `to`, when the pull carries way node IDs.
    pub to_node: Option<u64>,
}

/// A relation way entered at a shared interior node where its stored prefix is skipped.
#[derive(Debug, Clone)]
pub struct TrimmedJoin {
    /// Way that is entered part-way through its stored geometry.
    pub way_id: u64,
    /// Way used just before this one.
    pub after_way: u64,
    /// Shared interior node where travel enters the way.
    pub entry: LatLon,
    /// Stored first point of the way; the skipped prefix runs from here to `entry`.
    pub skipped_from: LatLon,
    /// Length of the skipped stored prefix in metres (haversine).
    pub skipped_m: f64,
    /// OSM node at `entry`, when the pull carries way node IDs.
    pub entry_node: Option<u64>,
    /// OSM node at `skipped_from`, when the pull carries way node IDs.
    pub skipped_from_node: Option<u64>,
}

/// Result of selecting and stitching one circuit's OSM ways.
#[derive(Debug, Clone)]
pub struct Route {
    /// Closed centreline in racing order, starting at the start/finish point.
    /// The first point is not repeated at the end.
    pub points: Vec<LatLon>,
    /// Ways used, in racing order.
    pub used_ways: Vec<UsedWay>,
    /// Ways excluded from the pull or the candidate component.
    pub excluded_ways: Vec<ExcludedWay>,
    /// Gaps that had to be bridged while stitching.
    pub gaps: Vec<Gap>,
    /// Straight connectors authored across relation gaps (Monaco Portier gap).
    pub bridges: Vec<Bridge>,
    /// Stored way prefixes skipped where a way is entered at a shared interior node.
    pub trimmed_joins: Vec<TrimmedJoin>,
    /// Distance in metres between the last stitched way end and the first way start.
    pub closure_gap_m: f64,
    /// Branch junctions found among candidate ways (Suzuka only).
    pub junctions: Vec<Junction>,
    /// Where the loop starts.
    pub start_finish: StartFinish,
}

/// Display name of a way: `name`, else `name:en`, else empty.
pub fn way_name(way: &Way) -> String {
    if let Some(name) = way.tags.get("name").filter(|n| !n.is_empty()) {
        return name.clone();
    }
    way.tags.get("name:en").cloned().unwrap_or_else(String::new)
}

/// Length of a way's geometry in metres (spherical haversine).
pub fn osm_way_length_m(way: &Way) -> f64 {
    way.geometry
        .windows(2)
        .map(|pair| geo::haversine_m(pair[0], pair[1]))
        .sum()
}

fn has_pit_name(way: &Way) -> bool {
    ["name", "name:en"].iter().any(|key| {
        way.tags
            .get(*key)
            .map(|name| name.to_lowercase().contains("pit"))
            .unwrap_or(false)
    })
}

fn pull_way(pull: &OsmPull, id: u64) -> Option<&Way> {
    pull.ways.iter().find(|way| way.id == id)
}

fn pull_way_name(pull: &OsmPull, id: u64) -> String {
    pull_way(pull, id).map(way_name).unwrap_or_default()
}

fn node_for_point(way: Option<&Way>, point: LatLon) -> Option<u64> {
    let way = way?;
    if way.nodes.len() != way.geometry.len() {
        return None;
    }
    let index = way
        .geometry
        .iter()
        .position(|candidate| geo::haversine_m(*candidate, point) <= SAME_POINT_TOLERANCE_M)?;
    way.nodes.get(index).copied()
}

fn path_length_m(points: &[LatLon]) -> f64 {
    points
        .windows(2)
        .map(|pair| geo::haversine_m(pair[0], pair[1]))
        .sum()
}

fn same_endpoints(a: &[LatLon], b: &[LatLon]) -> bool {
    let (Some(a_first), Some(a_last), Some(b_first), Some(b_last)) =
        (a.first(), a.last(), b.first(), b.last())
    else {
        return false;
    };
    let same_order = geo::haversine_m(*a_first, *b_first) <= SAME_POINT_TOLERANCE_M
        && geo::haversine_m(*a_last, *b_last) <= SAME_POINT_TOLERANCE_M;
    let reversed = geo::haversine_m(*a_first, *b_last) <= SAME_POINT_TOLERANCE_M
        && geo::haversine_m(*a_last, *b_first) <= SAME_POINT_TOLERANCE_M;
    same_order || reversed
}

fn is_pit_exit_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("stands") || lower.contains("sortie") || lower.contains("pit exit")
}

fn relation_start_member(relation: &Relation) -> Result<(&RelationMember, LatLon), String> {
    let member = relation
        .members
        .iter()
        .find(|member| {
            member.kind == MemberKind::Node && {
                let role = member.role.to_lowercase();
                role.contains("start") || role.contains("finish")
            }
        })
        .ok_or("relation has no start/finish node member")?;
    let lat = member.lat.ok_or("start/finish node member has no lat")?;
    let lon = member.lon.ok_or("start/finish node member has no lon")?;
    Ok((member, LatLon { lat, lon }))
}

/// One relation way member while a loop is being stitched.
struct RelationPart {
    way_id: u64,
    name: String,
    length_m: f64,
    points: Vec<LatLon>,
}

fn node_position(way: &Way, node: u64) -> Option<LatLon> {
    way.nodes
        .iter()
        .position(|n| *n == node)
        .and_then(|idx| way.geometry.get(idx).copied())
}

/// Distance in metres from the last point of a loop back to its first point.
fn closing_gap(points: &[LatLon]) -> Result<f64, String> {
    let first = points.first().ok_or("route has no points")?;
    let last = points.last().ok_or("route has no points")?;
    Ok(geo::haversine_m(*last, *first))
}

// ---------------------------------------------------------------------------
// Monza: ordered relation members with a start/finish node inside one way.
// ---------------------------------------------------------------------------

struct MonzaPart {
    way_id: u64,
    points: Vec<LatLon>,
}

/// Selects the Monza loop from relation 284565 by stitching members by endpoint.
///
/// The start/finish node lies inside the main straight member; that way is
/// split there and the loop is rotated so travel starts at the node.
pub fn select_monza(pull: &OsmPull) -> Result<Route, String> {
    let relation = pull
        .relations
        .iter()
        .find(|r| r.id == MONZA_RELATION_ID)
        .or_else(|| pull.relations.first())
        .ok_or("Overpass response has no relation element")?;

    let start_member = relation
        .members
        .iter()
        .find(|m| m.kind == MemberKind::Node && m.role == "start")
        .or_else(|| {
            relation
                .members
                .iter()
                .find(|m| m.kind == MemberKind::Node && m.role == "finish")
        })
        .ok_or("relation has no start/finish node member")?;
    let start = LatLon {
        lat: start_member
            .lat
            .ok_or("start/finish node member has no lat")?,
        lon: start_member
            .lon
            .ok_or("start/finish node member has no lon")?,
    };

    let mut excluded_ways = Vec::new();
    let mut track_members = Vec::new();
    for member in &relation.members {
        if member.kind != MemberKind::Way {
            continue;
        }
        let length_m: f64 = member
            .geometry
            .windows(2)
            .map(|pair| geo::haversine_m(pair[0], pair[1]))
            .sum();
        if member.role.to_lowercase().contains("pit") {
            excluded_ways.push(ExcludedWay {
                id: member.id,
                name: String::new(),
                length_m,
                reason: format!("OSM relation member role={} (pit lane)", member.role),
            });
        } else {
            track_members.push((member, length_m));
        }
    }
    if track_members.is_empty() {
        return Err("relation has no track way members".to_string());
    }

    // Locate the start/finish node on a member way. In the Monza relation it
    // lies inside the main straight, so that way is split into two parts.
    let mut split: Option<(usize, usize, f64)> = None;
    for (idx, (member, _)) in track_members.iter().enumerate() {
        for (vertex, point) in member.geometry.iter().enumerate() {
            let d = geo::haversine_m(start, *point);
            if split.is_none_or(|(_, _, best)| d < best) {
                split = Some((idx, vertex, d));
            }
        }
    }
    let Some((split_idx, split_vertex, split_distance)) = split else {
        return Err("relation track ways have no geometry vertices".to_string());
    };
    if split_distance > SNAP_TOLERANCE_M {
        return Err(format!(
            "start/finish node {} is {:.1} m from the nearest relation way vertex",
            start_member.id, split_distance
        ));
    }
    let Some((split_member, _)) = track_members.get(split_idx) else {
        return Err("internal error: split member index is out of range".to_string());
    };

    let mut parts: Vec<MonzaPart> = Vec::new();
    for (idx, (member, _)) in track_members.iter().enumerate() {
        let geometry = &member.geometry;
        if geometry.len() < 2 {
            return Err(format!("relation member way {} has no geometry", member.id));
        }
        if idx == split_idx && split_vertex > 0 {
            parts.push(MonzaPart {
                way_id: member.id,
                points: geometry[split_vertex..].to_vec(),
            });
        } else {
            parts.push(MonzaPart {
                way_id: member.id,
                points: geometry.clone(),
            });
        }
    }
    // The piece from the split way's first vertex back to the start point
    // closes the loop; append it last.
    if split_vertex > 0 {
        parts.push(MonzaPart {
            way_id: split_member.id,
            points: split_member.geometry[..=split_vertex].to_vec(),
        });
    }

    let Some(first_part) = parts.first() else {
        return Err("relation produced no stitched parts".to_string());
    };
    let mut chain: Vec<LatLon> = first_part.points.clone();
    let mut used_raw: Vec<(u64, bool)> = vec![(first_part.way_id, false)];
    let mut remaining: Vec<usize> = (1..parts.len()).collect();
    let mut gaps = Vec::new();
    while !remaining.is_empty() {
        let Some(&end) = chain.last() else {
            return Err("stitched chain is empty".to_string());
        };
        let mut best: Option<(usize, f64, bool)> = None;
        for (pos, &part_idx) in remaining.iter().enumerate() {
            let Some(part) = parts.get(part_idx) else {
                return Err("internal error: Monza part index is out of range".to_string());
            };
            let (Some(&first), Some(&last)) = (part.points.first(), part.points.last()) else {
                return Err(format!("relation member way {} has no points", part.way_id));
            };
            let to_first = geo::haversine_m(end, first);
            let to_last = geo::haversine_m(end, last);
            let (dist, flip) = if to_last < to_first {
                (to_last, true)
            } else {
                (to_first, false)
            };
            if best.is_none_or(|(_, best_dist, _)| dist < best_dist) {
                best = Some((pos, dist, flip));
            }
        }
        let Some((pos, dist, flip)) = best else {
            return Err("no remaining Monza relation part to stitch".to_string());
        };
        let part_idx = remaining.remove(pos);
        let part = &parts[part_idx];
        let after_way = used_raw.last().map(|entry| entry.0);
        if dist > SNAP_TOLERANCE_M {
            gaps.push(Gap {
                after_way,
                next_way: part.way_id,
                gap_m: dist,
            });
        }
        used_raw.push((part.way_id, flip));
        if flip {
            let mut iter = part.points.iter().rev();
            if dist <= SNAP_TOLERANCE_M {
                iter.next();
            }
            chain.extend(iter.copied());
        } else {
            let skip = usize::from(dist <= SNAP_TOLERANCE_M);
            chain.extend(part.points.iter().skip(skip).copied());
        }
    }

    let closure_gap_m = closing_gap(&chain)?;
    if closure_gap_m < SAME_POINT_TOLERANCE_M && chain.len() > 1 {
        chain.pop();
    }

    // The relation lists way 179968257 first, but the start/finish node sits
    // inside the main straight member (19842206). Rotate the loop so travel
    // starts at that node.
    let mut start_vertex = 0usize;
    let mut start_distance = f64::INFINITY;
    for (idx, point) in chain.iter().enumerate() {
        let d = geo::haversine_m(start, *point);
        if d < start_distance {
            start_distance = d;
            start_vertex = idx;
        }
    }
    if start_distance > SNAP_TOLERANCE_M {
        return Err(format!(
            "start/finish node {} is {:.1} m from the stitched loop",
            start_member.id, start_distance
        ));
    }
    chain.rotate_left(start_vertex);

    let mut used_ways: Vec<UsedWay> = Vec::new();
    for (way_id, reversed) in used_raw {
        if let Some(existing) = used_ways.iter_mut().find(|u| u.id == way_id) {
            existing.split_at_start = true;
            continue;
        }
        let (_, length_m) = track_members
            .iter()
            .find(|(member, _)| member.id == way_id)
            .map(|(member, length)| (*member, *length))
            .ok_or("internal error: used way not in relation members")?;
        used_ways.push(UsedWay {
            id: way_id,
            name: String::new(),
            length_m,
            reversed,
            split_at_start: false,
        });
    }
    if let Some(pos) = used_ways.iter().position(|u| u.id == split_member.id) {
        used_ways.rotate_left(pos);
    }

    Ok(Route {
        points: chain,
        used_ways,
        excluded_ways,
        gaps,
        bridges: Vec::new(),
        trimmed_joins: Vec::new(),
        closure_gap_m,
        junctions: Vec::new(),
        start_finish: StartFinish {
            lat: start.lat,
            lon: start.lon,
            source: format!(
                "OSM relation {} node {} (member role=start/finish)",
                relation.id, start_member.id
            ),
        },
    })
}

// ---------------------------------------------------------------------------
// COTA: filter by tags and names, then follow oneway ways around the loop.
// ---------------------------------------------------------------------------

fn cota_exclusion_reason(way: &Way) -> Option<String> {
    let name = way
        .tags
        .get("name")
        .map(|n| n.to_lowercase())
        .unwrap_or_default();
    if way.tags.get("sport").map(String::as_str) == Some("karting") || name.contains("kart") {
        return Some("karting layout (sport=karting)".to_string());
    }
    if name.contains("pit") {
        return Some("pit lane".to_string());
    }
    if name.contains("short") || name.contains("nascar") {
        return Some("short course layout".to_string());
    }
    if name.contains("long lap") {
        return Some("long-lap penalty loop".to_string());
    }
    None
}

/// Selects the COTA loop: drops short course, pit lane, karting and long-lap
/// ways, then follows the remaining oneway ways from the main straight.
///
/// The provisional start/finish is the middle vertex of the main straight way.
pub fn select_cota(pull: &OsmPull) -> Result<Route, String> {
    let mut excluded_ways = Vec::new();
    let mut candidates: Vec<&Way> = Vec::new();
    for way in &pull.ways {
        if let Some(reason) = cota_exclusion_reason(way) {
            excluded_ways.push(ExcludedWay {
                id: way.id,
                name: way_name(way),
                length_m: osm_way_length_m(way),
                reason,
            });
        } else {
            candidates.push(way);
        }
    }

    let main_pos = candidates
        .iter()
        .position(|w| w.id == COTA_MAIN_STRAIGHT_WAY)
        .ok_or_else(|| {
            format!("COTA main straight way {COTA_MAIN_STRAIGHT_WAY} is not in the Overpass pull")
        })?;

    let mut by_start: HashMap<u64, usize> = HashMap::new();
    for (idx, way) in candidates.iter().enumerate() {
        if way.nodes.is_empty() || way.nodes.len() != way.geometry.len() {
            return Err(format!("way {} has no usable node geometry", way.id));
        }
        if let Some(previous) = by_start.insert(way.nodes[0], idx) {
            return Err(format!(
                "ways {} and {} both start at node {}",
                candidates[previous].id, way.id, way.nodes[0]
            ));
        }
    }

    let mut order: Vec<usize> = vec![main_pos];
    let mut current = main_pos;
    loop {
        let way = candidates[current];
        let end_node = way
            .nodes
            .last()
            .copied()
            .ok_or_else(|| format!("way {} has no nodes", way.id))?;
        let Some(&next) = by_start.get(&end_node) else {
            return Err(format!(
                "COTA loop is open: no candidate way starts at node {end_node} after way {}",
                way.id
            ));
        };
        if next == main_pos {
            break;
        }
        if order.contains(&next) {
            return Err(format!(
                "COTA trace revisits way {} before returning to the main straight",
                candidates[next].id
            ));
        }
        order.push(next);
        current = next;
    }

    for (idx, way) in candidates.iter().enumerate() {
        if !order.contains(&idx) {
            excluded_ways.push(ExcludedWay {
                id: way.id,
                name: way_name(way),
                length_m: osm_way_length_m(way),
                reason: "filtered way is not connected to the main loop".to_string(),
            });
        }
    }

    let mut chain: Vec<LatLon> = Vec::new();
    for &idx in &order {
        let way = candidates[idx];
        if chain.is_empty() {
            chain.extend_from_slice(&way.geometry);
        } else {
            let Some(rest) = way.geometry.get(1..) else {
                return Err(format!("way {} has no usable node geometry", way.id));
            };
            chain.extend_from_slice(rest);
        }
    }
    if chain.len() < 4 {
        return Err("COTA loop has too few points".to_string());
    }
    let closure_gap_m = closing_gap(&chain)?;

    // Provisional start/finish: midpoint vertex of the main straight way.
    let main_geometry = &candidates[main_pos].geometry;
    let mid_idx = main_geometry.len() / 2;
    let start = *chain
        .get(mid_idx)
        .ok_or("COTA main straight midpoint is outside the loop")?;
    let mut points = Vec::with_capacity(chain.len());
    points.extend_from_slice(&chain[mid_idx..]);
    points.extend_from_slice(&chain[..mid_idx]);
    if closing_gap(&points)? < SAME_POINT_TOLERANCE_M {
        points.pop();
    }

    let used_ways = order
        .iter()
        .map(|&idx| {
            let way = candidates[idx];
            UsedWay {
                id: way.id,
                name: way_name(way),
                length_m: osm_way_length_m(way),
                reversed: false,
                split_at_start: false,
            }
        })
        .collect();

    Ok(Route {
        points,
        used_ways,
        excluded_ways,
        gaps: Vec::new(),
        bridges: Vec::new(),
        trimmed_joins: Vec::new(),
        closure_gap_m,
        junctions: Vec::new(),
        start_finish: StartFinish {
            lat: start.lat,
            lon: start.lon,
            source: format!(
                "provisional: middle vertex of OSM way {COTA_MAIN_STRAIGHT_WAY} (main straight); confirm when hand-authoring"
            ),
        },
    })
}

// ---------------------------------------------------------------------------
// Suzuka: choose the closed main-course route through the main straight.
// ---------------------------------------------------------------------------

fn way_score(way: &Way) -> i64 {
    let mut score = 0;
    if !way_name(way).is_empty() {
        score += SCORE_NAMED_WAY;
    }
    if way.tags.contains_key("raceway:corner_number") {
        score += SCORE_CORNER_NUMBERED_WAY;
    }
    score
}

struct SplitEdge {
    way: usize,
    n0: u64,
    n1: u64,
    a: usize,
    b: usize,
    length_m: f64,
}

struct LoopSearch<'a> {
    edges: &'a [SplitEdge],
    ways: &'a [&'a Way],
    adjacency: &'a HashMap<u64, Vec<usize>>,
    goal: u64,
    used: Vec<bool>,
    path: Vec<usize>,
    best: Option<(i64, f64, Vec<usize>)>,
}

impl LoopSearch<'_> {
    fn run(&mut self, node: u64, score: i64, length: f64) {
        if node == self.goal {
            let better = match &self.best {
                None => true,
                Some((best_score, best_length, _)) => (score, length) > (*best_score, *best_length),
            };
            if better {
                self.best = Some((score, length, self.path.clone()));
            }
            return;
        }
        let Some(incident) = self.adjacency.get(&node) else {
            return;
        };
        for &edge_idx in incident {
            if self.used[edge_idx] {
                continue;
            }
            let edge = &self.edges[edge_idx];
            let oneway = self.ways[edge.way]
                .tags
                .get("oneway")
                .map(|value| value == "yes")
                .unwrap_or(false);
            let next = if edge.n0 == node {
                edge.n1
            } else if !oneway {
                edge.n0
            } else {
                continue;
            };
            self.used[edge_idx] = true;
            self.path.push(edge_idx);
            self.run(
                next,
                score + way_score(self.ways[edge.way]),
                length + edge.length_m,
            );
            self.path.pop();
            self.used[edge_idx] = false;
        }
    }
}

/// Selects the Suzuka main-course loop from the raw raceway way list.
///
/// Karting ways and pit lanes are dropped by tags and names, ways are split at
/// junction nodes, and the closed route through the main straight with the
/// highest score (named and corner-numbered ways) wins. Shortcut links, West
/// Circuit links and separate layouts end up in `excluded_ways`.
/// The provisional start/finish is the middle vertex of the main straight way.
pub fn select_suzuka(pull: &OsmPull) -> Result<Route, String> {
    let mut excluded_ways = Vec::new();
    let mut candidates: Vec<&Way> = Vec::new();
    for way in &pull.ways {
        let karting_name = way_name(way).to_lowercase().contains("kart");
        if way.tags.get("sport").map(String::as_str) == Some("karting") || karting_name {
            excluded_ways.push(ExcludedWay {
                id: way.id,
                name: way_name(way),
                length_m: osm_way_length_m(way),
                reason: "karting layout (sport=karting)".to_string(),
            });
        } else if has_pit_name(way) {
            excluded_ways.push(ExcludedWay {
                id: way.id,
                name: way_name(way),
                length_m: osm_way_length_m(way),
                reason: "pit lane".to_string(),
            });
        } else if way.nodes.is_empty() || way.nodes.len() != way.geometry.len() {
            return Err(format!("way {} has no usable node geometry", way.id));
        } else {
            candidates.push(way);
        }
    }

    let main_idx = candidates
        .iter()
        .position(|w| w.id == SUZUKA_MAIN_STRAIGHT_WAY)
        .ok_or_else(|| {
            format!(
                "Suzuka main straight way {SUZUKA_MAIN_STRAIGHT_WAY} is not in the Overpass pull"
            )
        })?;

    let mut node_to_ways: HashMap<u64, Vec<usize>> = HashMap::new();
    for (idx, way) in candidates.iter().enumerate() {
        for &node in &way.nodes {
            let list = node_to_ways.entry(node).or_default();
            if !list.contains(&idx) {
                list.push(idx);
            }
        }
    }

    // Keep only the connected component that contains the main straight.
    let mut in_component = vec![false; candidates.len()];
    in_component[main_idx] = true;
    let mut stack = vec![main_idx];
    while let Some(idx) = stack.pop() {
        for &node in &candidates[idx].nodes {
            if let Some(list) = node_to_ways.get(&node) {
                for &other in list {
                    if !in_component[other] {
                        in_component[other] = true;
                        stack.push(other);
                    }
                }
            }
        }
    }
    let mut comp: Vec<&Way> = Vec::new();
    let mut comp_of_candidate: Vec<Option<usize>> = vec![None; candidates.len()];
    for (idx, way) in candidates.iter().enumerate() {
        if in_component[idx] {
            comp_of_candidate[idx] = Some(comp.len());
            comp.push(way);
        } else {
            excluded_ways.push(ExcludedWay {
                id: way.id,
                name: way_name(way),
                length_m: osm_way_length_m(way),
                reason: "separate layout not connected to the main circuit".to_string(),
            });
        }
    }
    let main_comp = comp_of_candidate[main_idx].ok_or("main straight missing from component")?;

    // Node incidence inside the component.
    let mut comp_nodes: HashMap<u64, Vec<usize>> = HashMap::new();
    for (idx, way) in comp.iter().enumerate() {
        for &node in &way.nodes {
            let list = comp_nodes.entry(node).or_default();
            if !list.contains(&idx) {
                list.push(idx);
            }
        }
    }
    let junctions: HashSet<u64> = comp_nodes
        .iter()
        .filter(|(_, ways)| ways.len() > 1)
        .map(|(node, _)| *node)
        .collect();

    // Split ways at junction nodes.
    let mut edges: Vec<SplitEdge> = Vec::new();
    for (way_idx, way) in comp.iter().enumerate() {
        let last = way.nodes.len() - 1;
        let mut cuts: Vec<usize> = vec![0];
        cuts.extend((1..last).filter(|&i| junctions.contains(&way.nodes[i])));
        cuts.push(last);
        for pair in cuts.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let length_m = (a..b)
                .map(|k| geo::haversine_m(way.geometry[k], way.geometry[k + 1]))
                .sum();
            edges.push(SplitEdge {
                way: way_idx,
                n0: way.nodes[a],
                n1: way.nodes[b],
                a,
                b,
                length_m,
            });
        }
    }

    let mut adjacency: HashMap<u64, Vec<usize>> = HashMap::new();
    for (idx, edge) in edges.iter().enumerate() {
        adjacency.entry(edge.n0).or_default().push(idx);
        adjacency.entry(edge.n1).or_default().push(idx);
    }

    let main_edges: Vec<usize> = edges
        .iter()
        .enumerate()
        .filter(|(_, edge)| edge.way == main_comp)
        .map(|(idx, _)| idx)
        .collect();
    if main_edges.len() != 1 {
        return Err(format!(
            "expected the main straight to be one unsplit edge, found {}",
            main_edges.len()
        ));
    }
    let Some(&main_edge_idx) = main_edges.first() else {
        return Err("expected the main straight to be one unsplit edge, found none".to_string());
    };
    let (main_start, main_end) = (edges[main_edge_idx].n0, edges[main_edge_idx].n1);

    let mut used = vec![false; edges.len()];
    used[main_edge_idx] = true;
    let mut search = LoopSearch {
        edges: &edges,
        ways: &comp,
        adjacency: &adjacency,
        goal: main_start,
        used,
        path: Vec::new(),
        best: None,
    };
    search.run(
        main_end,
        way_score(comp[main_comp]),
        edges[main_edge_idx].length_m,
    );
    let Some((_, _, best_path)) = search.best else {
        return Err("no closed route through the Suzuka main straight was found".to_string());
    };

    // Walk the chosen edges in travel order.
    let mut pieces: Vec<(usize, bool)> = vec![(main_edge_idx, true)];
    let mut cursor = main_end;
    for &edge_idx in &best_path {
        let Some(edge) = edges.get(edge_idx) else {
            return Err("internal error: selected edge index is out of range".to_string());
        };
        let forward = edge.n0 == cursor;
        cursor = if forward { edge.n1 } else { edge.n0 };
        pieces.push((edge_idx, forward));
    }
    if cursor != main_start {
        return Err("internal error: selected Suzuka route does not close".to_string());
    }

    let mut chain: Vec<LatLon> = Vec::new();
    let mut used_ways: Vec<UsedWay> = Vec::new();
    let mut gaps = Vec::new();
    let mut chosen_way_ids: HashSet<u64> = HashSet::new();
    for (edge_idx, forward) in &pieces {
        let Some(edge) = edges.get(*edge_idx) else {
            return Err("internal error: selected edge index is out of range".to_string());
        };
        let Some(way) = comp.get(edge.way) else {
            return Err("internal error: edge way index is out of range".to_string());
        };
        let Some(slice) = way.geometry.get(edge.a..=edge.b) else {
            return Err(format!("way {} has an invalid split range", way.id));
        };
        let mut segment = slice.to_vec();
        if !forward {
            segment.reverse();
        }
        if chain.is_empty() {
            chain = segment;
        } else {
            let Some(&chain_end) = chain.last() else {
                return Err("Suzuka chain is empty".to_string());
            };
            let (Some(&segment_start), Some(rest)) = (segment.first(), segment.get(1..)) else {
                return Err(format!("way {} produced an empty segment", way.id));
            };
            let gap = geo::haversine_m(chain_end, segment_start);
            if gap > CONTINUITY_TOLERANCE_M {
                gaps.push(Gap {
                    after_way: used_ways.last().map(|w| w.id),
                    next_way: way.id,
                    gap_m: gap,
                });
            }
            chain.extend_from_slice(rest);
        }
        if !chosen_way_ids.contains(&way.id) {
            chosen_way_ids.insert(way.id);
            used_ways.push(UsedWay {
                id: way.id,
                name: way_name(way),
                length_m: osm_way_length_m(way),
                reversed: !forward,
                split_at_start: false,
            });
        } else if !forward && let Some(entry) = used_ways.iter_mut().find(|w| w.id == way.id) {
            entry.reversed = true;
        }
    }
    let closure_gap_m = closing_gap(&chain)?;
    if closure_gap_m < SAME_POINT_TOLERANCE_M && chain.len() > 1 {
        chain.pop();
    }

    // Provisional start/finish: midpoint vertex of the main straight way.
    let Some(main_way) = comp.get(main_comp) else {
        return Err("internal error: main straight missing from component".to_string());
    };
    let mid_idx = main_way.geometry.len() / 2;
    let Some(&start) = chain.get(mid_idx) else {
        return Err("Suzuka main straight midpoint is outside the loop".to_string());
    };
    let mut points = Vec::with_capacity(chain.len());
    points.extend_from_slice(&chain[mid_idx..]);
    points.extend_from_slice(&chain[..mid_idx]);
    if closing_gap(&points)? < SAME_POINT_TOLERANCE_M {
        points.pop();
    }

    for way in &comp {
        if !chosen_way_ids.contains(&way.id) {
            excluded_ways.push(ExcludedWay {
                id: way.id,
                name: way_name(way),
                length_m: osm_way_length_m(way),
                reason: "alternative path or West Circuit link not on the main-course loop"
                    .to_string(),
            });
        }
    }

    // Branch points: nodes where the split graph has three or more edges.
    let mut edge_degree: HashMap<u64, usize> = HashMap::new();
    for edge in &edges {
        *edge_degree.entry(edge.n0).or_default() += 1;
        *edge_degree.entry(edge.n1).or_default() += 1;
    }
    let mut branch_nodes: Vec<u64> = edge_degree
        .iter()
        .filter(|(_, degree)| **degree >= 3)
        .map(|(node, _)| *node)
        .collect();
    branch_nodes.sort_unstable();
    let mut branch_points = Vec::new();
    for node in branch_nodes {
        let Some(touching) = comp_nodes.get(&node) else {
            continue;
        };
        let mut ways: Vec<u64> = touching.iter().map(|&i| comp[i].id).collect();
        ways.sort_unstable();
        let mut chosen: Vec<u64> = ways
            .iter()
            .copied()
            .filter(|id| chosen_way_ids.contains(id))
            .collect();
        chosen.sort_unstable();
        let mut position: Option<LatLon> = None;
        for &idx in touching {
            if let Some(found) = node_position(comp[idx], node) {
                position = Some(found);
                break;
            }
        }
        if let Some(pos) = position {
            branch_points.push(Junction {
                node_id: node,
                lat: pos.lat,
                lon: pos.lon,
                ways,
                chosen,
            });
        }
    }

    Ok(Route {
        points,
        used_ways,
        excluded_ways,
        gaps,
        bridges: Vec::new(),
        trimmed_joins: Vec::new(),
        closure_gap_m,
        junctions: branch_points,
        start_finish: StartFinish {
            lat: start.lat,
            lon: start.lon,
            source: format!(
                "provisional: middle vertex of OSM way {SUZUKA_MAIN_STRAIGHT_WAY} (main straight); confirm when hand-authoring"
            ),
        },
    })
}

// ---------------------------------------------------------------------------
// Monaco: relation 148194 with a pit-exit duplicate, a gap after the 2026
// Portier junction revision, and a way entered at a shared interior node.
// ---------------------------------------------------------------------------

/// Selects the Monaco loop from relation 148194.
///
/// The relation lists 41 track way members, one pit lane (role `pit_lane`) and
/// the pit-exit way 1388331347 ("Sortie des stands"), which shares both
/// endpoints with track way 1081401616 and is excluded. The remaining ways are
/// chained in racing order from the start/finish node inside way 166399479.
/// Across the 18 m Portier gap left by the 2026-08-21 junction revision, one
/// straight bridge is authored and recorded in `Route::bridges`. Where way
/// 1551240829 is entered at its shared interior node, the stored prefix before
/// that node is skipped and recorded in `Route::trimmed_joins`.
pub fn select_monaco(pull: &OsmPull) -> Result<Route, String> {
    let relation = pull
        .relations
        .iter()
        .find(|r| r.id == MONACO_RELATION_ID)
        .ok_or_else(|| format!("OSM relation {MONACO_RELATION_ID} is not in the Overpass pull"))?;
    let (start_member, start) = relation_start_member(relation)?;

    let mut excluded_ways = Vec::new();
    let mut raw_track: Vec<RelationPart> = Vec::new();
    for member in &relation.members {
        if member.kind != MemberKind::Way {
            continue;
        }
        if member.geometry.len() < 2 {
            return Err(format!("relation member way {} has no geometry", member.id));
        }
        let length_m = path_length_m(&member.geometry);
        let name = pull_way_name(pull, member.id);
        if member.role.to_lowercase().contains("pit") {
            excluded_ways.push(ExcludedWay {
                id: member.id,
                name,
                length_m,
                reason: format!("OSM relation member role={} (pit lane)", member.role),
            });
        } else {
            raw_track.push(RelationPart {
                way_id: member.id,
                name,
                length_m,
                points: member.geometry.clone(),
            });
        }
    }
    if raw_track.is_empty() {
        return Err("relation has no track way members".to_string());
    }

    // The pit exit is tagged "Sortie des stands" and repeats both endpoints of
    // the track way it runs beside. If way tags are absent, the shorter of two
    // endpoint-identical members is dropped instead.
    let mut excluded_ids: HashSet<u64> = excluded_ways.iter().map(|way| way.id).collect();
    for part in &raw_track {
        if excluded_ids.contains(&part.way_id) || !is_pit_exit_name(&part.name) {
            continue;
        }
        let twin = raw_track
            .iter()
            .find(|other| {
                other.way_id != part.way_id && same_endpoints(&part.points, &other.points)
            })
            .map(|other| other.way_id);
        let reason = match twin {
            Some(other_id) => format!(
                "pit exit (OSM way name {:?}); duplicates track way {other_id} with the same endpoints",
                part.name
            ),
            None => format!("pit exit (OSM way name {:?})", part.name),
        };
        excluded_ways.push(ExcludedWay {
            id: part.way_id,
            name: part.name.clone(),
            length_m: part.length_m,
            reason,
        });
        excluded_ids.insert(part.way_id);
    }
    for (index, first) in raw_track.iter().enumerate() {
        if excluded_ids.contains(&first.way_id) {
            continue;
        }
        for second in raw_track.iter().skip(index + 1) {
            if excluded_ids.contains(&second.way_id)
                || !same_endpoints(&first.points, &second.points)
            {
                continue;
            }
            let (kept, dropped) = if first.length_m >= second.length_m {
                (first, second)
            } else {
                (second, first)
            };
            excluded_ways.push(ExcludedWay {
                id: dropped.way_id,
                name: dropped.name.clone(),
                length_m: dropped.length_m,
                reason: format!(
                    "shorter duplicate of track way {} with the same endpoints",
                    kept.way_id
                ),
            });
            excluded_ids.insert(dropped.way_id);
        }
    }
    let mut tracks: Vec<RelationPart> = raw_track
        .into_iter()
        .filter(|part| !excluded_ids.contains(&part.way_id))
        .collect();

    // Locate the start/finish node on a track way; it lies inside way 166399479.
    let mut split: Option<(usize, usize, f64)> = None;
    for (index, part) in tracks.iter().enumerate() {
        for (vertex, point) in part.points.iter().enumerate() {
            let distance = geo::haversine_m(start, *point);
            if split.is_none_or(|(_, _, best)| distance < best) {
                split = Some((index, vertex, distance));
            }
        }
    }
    let Some((start_index, split_vertex, split_distance)) = split else {
        return Err("relation track ways have no geometry vertices".to_string());
    };
    if split_distance > SNAP_TOLERANCE_M {
        return Err(format!(
            "start/finish node {} is {:.1} m from the nearest relation way vertex",
            start_member.id, split_distance
        ));
    }
    let start_part = tracks.remove(start_index);
    let mut chain: Vec<LatLon> = start_part.points[split_vertex..].to_vec();
    let mut used_ways = vec![UsedWay {
        id: start_part.way_id,
        name: start_part.name.clone(),
        length_m: start_part.length_m,
        reversed: false,
        split_at_start: true,
    }];
    let mut bridges = Vec::new();
    let mut trimmed_joins = Vec::new();
    let mut last_way_id = start_part.way_id;

    while !tracks.is_empty() {
        let Some(&end) = chain.last() else {
            return Err("stitched chain is empty".to_string());
        };
        // Nearest vertex of any unused relation way: endpoints join normally,
        // shared interior nodes enter part-way, and anything farther is a gap.
        let mut best: Option<(f64, usize, usize)> = None;
        for (part_index, part) in tracks.iter().enumerate() {
            for (vertex, point) in part.points.iter().enumerate() {
                let distance = geo::haversine_m(end, *point);
                if best.is_none_or(|(best_distance, _, _)| distance < best_distance) {
                    best = Some((distance, part_index, vertex));
                }
            }
        }
        let Some((distance, part_index, vertex)) = best else {
            return Err("no remaining Monaco relation way to stitch".to_string());
        };
        let part = tracks.remove(part_index);
        let Some(&entry) = part.points.get(vertex) else {
            return Err(format!("relation way {} has no entry vertex", part.way_id));
        };
        let way_lookup = pull_way(pull, part.way_id);
        let previous_lookup = pull_way(pull, last_way_id);
        let interior = vertex > 0 && vertex + 1 < part.points.len();
        if distance > SNAP_TOLERANCE_M {
            bridges.push(Bridge {
                after_way: last_way_id,
                next_way: part.way_id,
                from: end,
                to: entry,
                length_m: distance,
                from_node: node_for_point(previous_lookup, end),
                to_node: node_for_point(way_lookup, entry),
            });
        }
        let piece: Vec<LatLon> = if interior {
            // Continue along the stored direction from the shared node and
            // omit the stored prefix that would backtrack to the junction.
            trimmed_joins.push(TrimmedJoin {
                way_id: part.way_id,
                after_way: last_way_id,
                entry,
                skipped_from: part.points[0],
                skipped_m: path_length_m(&part.points[..=vertex]),
                entry_node: node_for_point(way_lookup, entry),
                skipped_from_node: node_for_point(way_lookup, part.points[0]),
            });
            part.points[vertex..].to_vec()
        } else if vertex == 0 {
            part.points.clone()
        } else {
            part.points.iter().rev().copied().collect()
        };
        let reversed = !interior && vertex != 0;
        let skip_first = chain
            .last()
            .is_some_and(|&last| geo::haversine_m(last, piece[0]) <= SNAP_TOLERANCE_M);
        chain.extend(piece.iter().skip(usize::from(skip_first)).copied());
        used_ways.push(UsedWay {
            id: part.way_id,
            name: part.name,
            length_m: part.length_m,
            reversed,
            split_at_start: false,
        });
        last_way_id = part.way_id;
    }

    // Close the loop with the split way's stored prefix up to the start node.
    if split_vertex > 0 {
        let tail = &start_part.points[..=split_vertex];
        if let (Some(&last), Some(&first)) = (chain.last(), tail.first())
            && geo::haversine_m(last, first) <= SNAP_TOLERANCE_M
        {
            chain.extend(tail.iter().skip(1).copied());
        } else {
            chain.extend(tail.iter().copied());
        }
    }
    let closure_gap_m = closing_gap(&chain)?;
    if closure_gap_m < SAME_POINT_TOLERANCE_M && chain.len() > 1 {
        chain.pop();
    }

    Ok(Route {
        points: chain,
        used_ways,
        excluded_ways,
        gaps: Vec::new(),
        bridges,
        trimmed_joins,
        closure_gap_m,
        junctions: Vec::new(),
        start_finish: StartFinish {
            lat: start.lat,
            lon: start.lon,
            source: format!(
                "OSM relation {} node {} (member role={})",
                relation.id, start_member.id, start_member.role
            ),
        },
    })
}

// ---------------------------------------------------------------------------
// Buddh: circuit relation 2532569 selects the Grand Prix loop out of the
// fragmented raw raceway ways. Relation 2261609 is the sports-centre polygon.
// ---------------------------------------------------------------------------

/// Selects the Buddh Grand Prix loop from OSM circuit relation 2532569.
///
/// Relation 2261609 is a sports-centre multipolygon, not the track. Relation
/// 2532569 lists start node 1986414860 (inside way 188020620), pit lane way
/// 188019426 (role `pit_lane`, parallel to the main straight) and six track
/// ways. The six other raceway ways in the pull each join two interior nodes
/// of way 188020620 and are alternate-layout links, not members of the
/// circuit relation, so they are excluded. All six used ways share endpoint
/// nodes: no gap is bridged and no geometry is authored.
pub fn select_buddh(pull: &OsmPull) -> Result<Route, String> {
    let relation = pull
        .relations
        .iter()
        .find(|r| r.id == BUDDH_RELATION_ID)
        .ok_or_else(|| format!("OSM relation {BUDDH_RELATION_ID} is not in the Overpass pull"))?;
    let (start_member, start) = relation_start_member(relation)?;

    let mut excluded_ways = Vec::new();
    let mut tracks: Vec<RelationPart> = Vec::new();
    let mut member_way_ids: HashSet<u64> = HashSet::new();
    for member in &relation.members {
        if member.kind != MemberKind::Way {
            continue;
        }
        member_way_ids.insert(member.id);
        if member.geometry.len() < 2 {
            return Err(format!("relation member way {} has no geometry", member.id));
        }
        let length_m = path_length_m(&member.geometry);
        let name = pull_way_name(pull, member.id);
        if member.role.to_lowercase().contains("pit") {
            excluded_ways.push(ExcludedWay {
                id: member.id,
                name,
                length_m,
                reason: format!("OSM relation member role={} (pit lane)", member.role),
            });
        } else {
            tracks.push(RelationPart {
                way_id: member.id,
                name,
                length_m,
                points: member.geometry.clone(),
            });
        }
    }
    if tracks.is_empty() {
        return Err("relation has no track way members".to_string());
    }

    // Raceway ways outside the circuit relation are alternate layouts.
    let main_loop = tracks
        .iter()
        .max_by(|a, b| a.length_m.total_cmp(&b.length_m));
    let main_loop_id = main_loop.map(|part| part.way_id);
    let main_loop_nodes: Vec<u64> = main_loop_id
        .and_then(|id| pull_way(pull, id))
        .map(|way| way.nodes.clone())
        .unwrap_or_default();
    let mut extra: Vec<&Way> = pull
        .ways
        .iter()
        .filter(|way| !member_way_ids.contains(&way.id))
        .collect();
    extra.sort_by_key(|way| way.id);
    for way in extra {
        let link_on_main_loop = match (way.nodes.first(), way.nodes.last()) {
            (Some(first), Some(last)) => {
                let first_pos = main_loop_nodes.iter().position(|node| node == first);
                let last_pos = main_loop_nodes.iter().position(|node| node == last);
                matches!(
                    (first_pos, last_pos),
                    (Some(a), Some(b))
                        if a > 0
                            && b > 0
                            && a + 1 < main_loop_nodes.len()
                            && b + 1 < main_loop_nodes.len()
                )
            }
            _ => false,
        };
        let reason = if link_on_main_loop {
            format!(
                "alternate layout link between interior nodes of OSM way {} (not in circuit relation {BUDDH_RELATION_ID})",
                main_loop_id.unwrap_or_default()
            )
        } else {
            format!("not in OSM circuit relation {BUDDH_RELATION_ID} (extra raceway way)")
        };
        excluded_ways.push(ExcludedWay {
            id: way.id,
            name: way_name(way),
            length_m: osm_way_length_m(way),
            reason,
        });
    }

    // Locate the start node on a track way; it lies inside way 188020620.
    let mut split: Option<(usize, usize, f64)> = None;
    for (index, part) in tracks.iter().enumerate() {
        for (vertex, point) in part.points.iter().enumerate() {
            let distance = geo::haversine_m(start, *point);
            if split.is_none_or(|(_, _, best)| distance < best) {
                split = Some((index, vertex, distance));
            }
        }
    }
    let Some((start_index, split_vertex, split_distance)) = split else {
        return Err("relation track ways have no geometry vertices".to_string());
    };
    if split_distance > SNAP_TOLERANCE_M {
        return Err(format!(
            "start/finish node {} is {:.1} m from the nearest relation way vertex",
            start_member.id, split_distance
        ));
    }
    let start_part = tracks.remove(start_index);
    let mut chain: Vec<LatLon> = start_part.points[split_vertex..].to_vec();
    let mut used_ways = vec![UsedWay {
        id: start_part.way_id,
        name: start_part.name.clone(),
        length_m: start_part.length_m,
        reversed: false,
        split_at_start: true,
    }];

    while !tracks.is_empty() {
        let Some(&end) = chain.last() else {
            return Err("stitched chain is empty".to_string());
        };
        let mut best: Option<(usize, f64, bool)> = None;
        for (index, part) in tracks.iter().enumerate() {
            let (Some(&first), Some(&last)) = (part.points.first(), part.points.last()) else {
                return Err(format!("relation way {} has no points", part.way_id));
            };
            let to_first = geo::haversine_m(end, first);
            let to_last = geo::haversine_m(end, last);
            let (distance, flip) = if to_last < to_first {
                (to_last, true)
            } else {
                (to_first, false)
            };
            if best.is_none_or(|(_, best_distance, _)| distance < best_distance) {
                best = Some((index, distance, flip));
            }
        }
        let Some((index, distance, flip)) = best else {
            return Err("no remaining Buddh relation way to stitch".to_string());
        };
        let part = tracks.remove(index);
        if distance > SNAP_TOLERANCE_M {
            return Err(format!(
                "Buddh loop is open: {:.1} m gap before way {}",
                distance, part.way_id
            ));
        }
        let piece: Vec<LatLon> = if flip {
            part.points.iter().rev().copied().collect()
        } else {
            part.points.clone()
        };
        chain.extend(piece.iter().skip(1).copied());
        used_ways.push(UsedWay {
            id: part.way_id,
            name: part.name,
            length_m: part.length_m,
            reversed: flip,
            split_at_start: false,
        });
    }

    // Close the loop with the split way's stored prefix up to the start node.
    if split_vertex > 0 {
        let tail = &start_part.points[..=split_vertex];
        if let (Some(&last), Some(&first)) = (chain.last(), tail.first())
            && geo::haversine_m(last, first) <= SNAP_TOLERANCE_M
        {
            chain.extend(tail.iter().skip(1).copied());
        } else {
            chain.extend(tail.iter().copied());
        }
    }
    let closure_gap_m = closing_gap(&chain)?;
    if closure_gap_m < SAME_POINT_TOLERANCE_M && chain.len() > 1 {
        chain.pop();
    }

    Ok(Route {
        points: chain,
        used_ways,
        excluded_ways,
        gaps: Vec::new(),
        bridges: Vec::new(),
        trimmed_joins: Vec::new(),
        closure_gap_m,
        junctions: Vec::new(),
        start_finish: StartFinish {
            lat: start.lat,
            lon: start.lon,
            source: format!(
                "OSM relation {} node {} (member role={}); start node is untagged, treat as provisional",
                relation.id, start_member.id, start_member.role
            ),
        },
    })
}
