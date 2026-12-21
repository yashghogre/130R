#![allow(
    clippy::unwrap_used,
    reason = "integration tests unwrap expected results"
)]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use track_import::fetch::{self, HttpReply};
use track_import::geo::{self, LatLon, Point};
use track_import::json::{self, Json};
use track_import::osm::{self, MemberKind, OsmPull, Relation, RelationMember, Way};
use track_import::pipeline::{self, CIRCUITS};

fn ll(lat: f64, lon: f64) -> LatLon {
    LatLon { lat, lon }
}

fn tags(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn way(id: u64, nodes: &[u64], coords: &[(f64, f64)], tag_pairs: &[(&str, &str)]) -> Way {
    Way {
        id,
        nodes: nodes.to_vec(),
        tags: tags(tag_pairs),
        geometry: coords.iter().map(|(lat, lon)| ll(*lat, *lon)).collect(),
    }
}

fn node_member(id: u64, role: &str, lat: f64, lon: f64) -> RelationMember {
    RelationMember {
        kind: MemberKind::Node,
        id,
        role: role.to_string(),
        geometry: Vec::new(),
        lat: Some(lat),
        lon: Some(lon),
    }
}

fn way_member(id: u64, role: &str, way: &Way) -> RelationMember {
    RelationMember {
        kind: MemberKind::Way,
        id,
        role: role.to_string(),
        geometry: way.geometry.clone(),
        lat: None,
        lon: None,
    }
}

fn pull_with(ways: Vec<Way>) -> OsmPull {
    OsmPull {
        osm_base: Some("2026-12-17T00:00:00Z".to_string()),
        ways,
        relations: Vec::new(),
    }
}

fn repo_path(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative)
}

fn json_at<'a>(value: &'a Json, path: &[&str]) -> &'a Json {
    let mut current = value;
    for key in path {
        current = current
            .get(key)
            .unwrap_or_else(|| panic!("missing JSON key {key:?} in path {path:?}"));
    }
    current
}

#[test]
fn monza_relation_stitches_members_and_splits_at_start_node() {
    // Square loop A-B-C-D-A with the start/finish node M in the middle of way 1.
    let a = (45.0000, 9.0000);
    let m = (45.0000, 9.0005);
    let b = (45.0000, 9.0010);
    let c = (45.0010, 9.0010);
    let d = (45.0010, 9.0000);

    let w1 = way(1, &[1, 5, 2], &[a, m, b], &[]);
    // Ways 2 and 3 are stored opposite to the direction of travel.
    let w2 = way(2, &[3, 2], &[c, b], &[]);
    let w3 = way(3, &[4, 3], &[d, c], &[]);
    let w4 = way(4, &[4, 1], &[d, a], &[]);
    let pit = way(9, &[1, 7, 2], &[a, (45.0000, 9.0002), b], &[]);

    // Members are out of travel order and the pit lane is a role member.
    let relation = Relation {
        id: osm::MONZA_RELATION_ID,
        tags: tags(&[("name", "Test Circuit")]),
        members: vec![
            node_member(5, "start", m.0, m.1),
            way_member(4, "", &w4),
            way_member(2, "", &w2),
            way_member(1, "", &w1),
            way_member(3, "", &w3),
            way_member(9, "pit_lane", &pit),
            node_member(5, "finish", m.0, m.1),
        ],
    };
    let pull = OsmPull {
        osm_base: None,
        ways: Vec::new(),
        relations: vec![relation],
    };

    let route = osm::select_monza(&pull).unwrap();
    let ids: Vec<u64> = route.used_ways.iter().map(|w| w.id).collect();
    assert_eq!(ids, vec![1, 2, 3, 4]);
    assert!(
        route.used_ways[0].split_at_start,
        "the way carrying the start/finish node should be flagged as split"
    );
    assert!(
        route.used_ways[1].reversed,
        "way 2 is stored opposite to the travel direction"
    );
    assert!(
        route.used_ways[2].reversed,
        "way 3 is stored opposite to the travel direction"
    );
    assert!(
        !route.used_ways[3].reversed,
        "way 4 runs in its stored direction"
    );
    assert_eq!(
        route.excluded_ways.len(),
        1,
        "only the pit lane is excluded"
    );
    assert_eq!(route.excluded_ways[0].id, 9);
    assert!(
        route.excluded_ways[0].reason.contains("pit_lane"),
        "the exclusion reason should name the pit_lane role"
    );
    assert!(route.gaps.is_empty(), "the test loop has no gaps");
    assert!(route.closure_gap_m < 1e-6, "the test loop closes exactly");
    assert!(
        (route.points[0].lat - m.0).abs() < 1e-9,
        "travel should start at the start/finish node latitude"
    );
    assert!(
        (route.points[0].lon - m.1).abs() < 1e-9,
        "travel should start at the start/finish node longitude"
    );
    // Travel starts at M and reaches B next, then C, D, A.
    assert!(
        (route.points[1].lon - b.1).abs() < 1e-9,
        "the way after the start node should reach B"
    );
    assert!(
        (route.points[2].lat - c.0).abs() < 1e-9,
        "way 2 should lead to C"
    );
    assert!(
        (route.points[4].lat - a.0).abs() < 1e-9,
        "the last vertex before closing should be A"
    );
    assert!(
        route.start_finish.source.contains("node 5"),
        "start/finish provenance should name the OSM node"
    );

    let pack = pipeline::build_pack(&CIRCUITS[0], &pull).unwrap();
    assert!(
        pack.validation.closed,
        "the resampled test loop should be closed"
    );
    assert!(
        pack.validation.spacing_ok,
        "4 m resampling should pass the spacing gate"
    );
    assert!(
        pack.points[0].x.abs() < 1e-9 && pack.points[0].z.abs() < 1e-9,
        "the start/finish point should sit at the projection origin"
    );
    // A ~350 m test square cannot match the real Monza length.
    assert!(
        !pack.validation.length_ok_1pct,
        "a tiny test square must fail the official-length gate"
    );
    assert_eq!(pack.route.excluded_ways[0].id, 9);
}

#[test]
fn cota_filters_short_course_pit_karting_and_long_lap_ways() {
    let p0 = (45.0000, 9.0000);
    let p1 = (45.0000, 9.0005);
    let p2 = (45.0000, 9.0010);
    let p3 = (45.0010, 9.0010);
    let p4 = (45.0010, 9.0000);
    let motor = [
        ("highway", "raceway"),
        ("sport", "motor"),
        ("oneway", "yes"),
    ];

    let ways = vec![
        way(
            osm::COTA_MAIN_STRAIGHT_WAY,
            &[1, 2, 3],
            &[p0, p1, p2],
            &motor,
        ),
        way(11, &[3, 4], &[p2, p3], &motor),
        way(12, &[4, 5], &[p3, p4], &motor),
        way(13, &[5, 1], &[p4, p0], &motor),
        way(
            20,
            &[1, 6],
            &[p0, (45.0005, 9.0002)],
            &[
                ("highway", "raceway"),
                ("sport", "motor"),
                ("name", "Short Course 1"),
            ],
        ),
        way(
            21,
            &[5, 7],
            &[p4, (45.0005, 9.0001)],
            &[
                ("highway", "raceway"),
                ("sport", "motor"),
                ("name", "Pit Lane"),
            ],
        ),
        way(
            22,
            &[8, 9],
            &[(45.002, 9.002), (45.0021, 9.0021)],
            &[
                ("highway", "raceway"),
                ("sport", "karting"),
                ("name", "COTA Karting"),
            ],
        ),
        way(
            23,
            &[10, 11],
            &[(45.002, 9.003), (45.0021, 9.0031)],
            &[
                ("highway", "raceway"),
                ("sport", "motor"),
                ("name", "MotoGP Long Lap Penalty"),
            ],
        ),
        way(
            24,
            &[12, 13],
            &[(45.002, 9.004), (45.0021, 9.0041)],
            &[
                ("highway", "raceway"),
                ("sport", "motor"),
                ("name", "NASCAR Short Course"),
            ],
        ),
        way(
            25,
            &[14, 15],
            &[(45.002, 9.005), (45.0021, 9.0051)],
            &[
                ("highway", "raceway"),
                ("sport", "motor"),
                ("name", "COTA Short Track"),
            ],
        ),
    ];
    let pull = pull_with(ways);

    let route = osm::select_cota(&pull).unwrap();
    let ids: Vec<u64> = route.used_ways.iter().map(|w| w.id).collect();
    assert_eq!(ids, vec![osm::COTA_MAIN_STRAIGHT_WAY, 11, 12, 13]);
    let excluded: BTreeMap<u64, String> = route
        .excluded_ways
        .iter()
        .map(|w| (w.id, w.reason.clone()))
        .collect();
    assert_eq!(excluded.len(), 6);
    assert_eq!(excluded[&20], "short course layout");
    assert_eq!(excluded[&21], "pit lane");
    assert_eq!(excluded[&22], "karting layout (sport=karting)");
    assert_eq!(excluded[&23], "long-lap penalty loop");
    assert_eq!(excluded[&24], "short course layout");
    assert_eq!(excluded[&25], "short course layout");
    assert!(route.gaps.is_empty(), "the COTA test loop has no gaps");
    assert!(
        route.closure_gap_m < 1e-6,
        "the COTA test loop closes exactly"
    );
    // Start/finish is the middle vertex of the main straight way.
    assert!(
        (route.points[0].lat - p1.0).abs() < 1e-9,
        "travel should start at the middle vertex latitude"
    );
    assert!(
        (route.points[0].lon - p1.1).abs() < 1e-9,
        "travel should start at the middle vertex longitude"
    );
    assert!(
        route.start_finish.source.contains("provisional"),
        "COTA start/finish should be marked provisional"
    );
    // Travel runs from the middle vertex to the end of the main straight.
    assert!(
        (route.points[1].lat - p2.0).abs() < 1e-9,
        "the second point should be the end of the main straight latitude"
    );
    assert!(
        (route.points[1].lon - p2.1).abs() < 1e-9,
        "the second point should be the end of the main straight longitude"
    );

    let pack = pipeline::build_pack(&CIRCUITS[2], &pull).unwrap();
    assert!(
        pack.validation.closed,
        "the resampled COTA test loop should be closed"
    );
    assert!(
        pack.validation.spacing_ok,
        "4 m resampling should pass the spacing gate"
    );
    assert!(
        pack.points[0].x.abs() < 1e-9 && pack.points[0].z.abs() < 1e-9,
        "the start/finish point should sit at the projection origin"
    );
}

#[test]
fn suzuka_picks_main_loop_over_shortcuts_and_separate_layouts() {
    let p1 = (45.0000, 9.0000);
    let mid = (45.0000, 9.0005);
    let p2 = (45.0000, 9.0010);
    let j1 = (44.9998, 9.0012);
    let j2 = (44.9996, 9.0014);
    let j3 = (44.9994, 9.0012);
    let motor = [
        ("highway", "raceway"),
        ("sport", "motor"),
        ("oneway", "yes"),
    ];

    let main = way(
        osm::SUZUKA_MAIN_STRAIGHT_WAY,
        &[1, 6, 2],
        &[p1, mid, p2],
        &[
            ("highway", "raceway"),
            ("sport", "motor"),
            ("oneway", "yes"),
            ("name", "Main straight"),
        ],
    );
    let w101 = way(
        101,
        &[2, 7],
        &[p2, j1],
        &[
            ("highway", "raceway"),
            ("sport", "motor"),
            ("oneway", "yes"),
            ("name", "Turn 1"),
            ("raceway:corner_number", "1"),
        ],
    );
    // Junction j2 lies inside way 102.
    let w102 = way(
        102,
        &[7, 8, 9],
        &[j1, j2, j3],
        &[
            ("highway", "raceway"),
            ("sport", "motor"),
            ("oneway", "yes"),
            ("name", "Turn 2"),
            ("raceway:corner_number", "2"),
        ],
    );
    let w103 = way(
        103,
        &[9, 1],
        &[j3, p1],
        &[
            ("highway", "raceway"),
            ("sport", "motor"),
            ("oneway", "yes"),
            ("name", "Turn 3"),
            ("raceway:corner_number", "3"),
        ],
    );
    // Unnamed shortcuts that would make shorter loops.
    let w105 = way(105, &[7, 9], &[j1, j3], &motor);
    let w106 = way(106, &[8, 1], &[j2, p1], &motor);
    let pit = way(
        110,
        &[1, 10],
        &[p1, (45.0002, 9.0004)],
        &[
            ("highway", "raceway"),
            ("sport", "motor"),
            ("oneway", "yes"),
            ("name", "Pit Lane"),
        ],
    );
    let kart = way(
        111,
        &[11, 12],
        &[(45.003, 9.003), (45.0031, 9.0031)],
        &[("highway", "raceway"), ("sport", "karting")],
    );
    // Separate closed loop not connected to the main circuit.
    let south_a = (44.990, 9.010);
    let south_b = (44.990, 9.011);
    let south = way(
        112,
        &[20, 21, 22],
        &[south_a, south_b, (44.991, 9.010)],
        &[
            ("highway", "raceway"),
            ("sport", "motor"),
            ("name", "South Course"),
        ],
    );

    let pull = pull_with(vec![main, w101, w102, w103, w105, w106, pit, kart, south]);
    let route = osm::select_suzuka(&pull).unwrap();
    let ids: Vec<u64> = route.used_ways.iter().map(|w| w.id).collect();
    assert_eq!(ids, vec![osm::SUZUKA_MAIN_STRAIGHT_WAY, 101, 102, 103]);
    let excluded: BTreeMap<u64, String> = route
        .excluded_ways
        .iter()
        .map(|w| (w.id, w.reason.clone()))
        .collect();
    assert_eq!(
        excluded[&105],
        "alternative path or West Circuit link not on the main-course loop"
    );
    assert_eq!(
        excluded[&106],
        "alternative path or West Circuit link not on the main-course loop"
    );
    assert_eq!(excluded[&110], "pit lane");
    assert_eq!(excluded[&111], "karting layout (sport=karting)");
    assert_eq!(
        excluded[&112],
        "separate layout not connected to the main circuit"
    );
    assert!(route.gaps.is_empty(), "the Suzuka test loop has no gaps");
    assert!(
        route.closure_gap_m < 1e-6,
        "the Suzuka test loop closes exactly"
    );
    // Start/finish is the middle vertex of the main straight.
    assert!(
        (route.points[0].lat - mid.0).abs() < 1e-9,
        "travel should start at the middle vertex latitude"
    );
    assert!(
        (route.points[0].lon - mid.1).abs() < 1e-9,
        "travel should start at the middle vertex longitude"
    );

    // Branch nodes: node 1 (shortcut 106 rejoins the main straight), j1
    // (node 7), j2 (node 8, interior split of way 102), j3 (node 9).
    let branch_nodes: Vec<u64> = route.junctions.iter().map(|j| j.node_id).collect();
    assert_eq!(branch_nodes, vec![1, 7, 8, 9]);
    let node1 = route.junctions.iter().find(|j| j.node_id == 1).unwrap();
    assert_eq!(node1.ways, vec![103, 106, osm::SUZUKA_MAIN_STRAIGHT_WAY]);
    assert_eq!(node1.chosen, vec![103, osm::SUZUKA_MAIN_STRAIGHT_WAY]);
    let node7 = route.junctions.iter().find(|j| j.node_id == 7).unwrap();
    assert_eq!(node7.ways, vec![101, 102, 105]);
    assert_eq!(node7.chosen, vec![101, 102]);
    let node8 = route.junctions.iter().find(|j| j.node_id == 8).unwrap();
    assert_eq!(node8.ways, vec![102, 106]);
    assert_eq!(node8.chosen, vec![102]);

    let pack = pipeline::build_pack(&CIRCUITS[1], &pull).unwrap();
    assert!(
        pack.validation.closed,
        "the resampled Suzuka test loop should be closed"
    );
    assert!(
        pack.validation.spacing_ok,
        "4 m resampling should pass the spacing gate"
    );
    assert!(
        pack.points[0].x.abs() < 1e-9 && pack.points[0].z.abs() < 1e-9,
        "the start/finish point should sit at the projection origin"
    );
}

#[test]
fn monaco_selector_removes_pit_exit_bridges_gap_and_trims_node_mismatch() {
    let a = (45.0000, 9.0000);
    let m = (45.0005, 9.0000);
    let b = (45.0010, 9.0000);
    let c = (45.0010, 9.0010);
    let c3 = (45.0010, 9.0008);
    let d = (45.0000, 9.0010);
    let x = (45.0000, 9.00094);
    let track_tags = [("highway", "raceway"), ("name", "Circuit de Monaco")];

    // Way 101 carries the start/finish node m in its middle. Way 103 starts
    // about 16 m short of way 102's end (the Portier gap). Way 104 is stored
    // with a short stub prefix x..d and is entered at the shared interior node d.
    let w1 = way(101, &[1, 5, 2], &[a, m, b], &track_tags);
    let w2 = way(102, &[2, 3], &[b, c], &track_tags);
    let w3 = way(103, &[6, 4], &[c3, d], &track_tags);
    let w4 = way(104, &[40, 4, 1], &[x, d, a], &track_tags);
    let pit = way(
        106,
        &[1, 7, 5],
        &[a, (45.0002, 9.0001), m],
        &[("highway", "raceway"), ("name", "Voie des stands")],
    );
    let pit_exit = way(
        105,
        &[1, 50, 2],
        &[a, (45.0005, 9.0003), b],
        &[("highway", "raceway"), ("name", "Sortie des stands")],
    );
    let relation = Relation {
        id: osm::MONACO_RELATION_ID,
        tags: tags(&[("name", "Circuit de Monaco")]),
        members: vec![
            node_member(4937755860, "start-finish", m.0, m.1),
            way_member(106, "pit_lane", &pit),
            way_member(103, "", &w3),
            way_member(101, "", &w1),
            way_member(105, "", &pit_exit),
            way_member(102, "", &w2),
            way_member(104, "", &w4),
        ],
    };
    let mut pull = pull_with(vec![w1, w2, w3, w4, pit, pit_exit]);
    pull.relations = vec![relation];

    let route = osm::select_monaco(&pull).unwrap();
    let used: Vec<u64> = route.used_ways.iter().map(|w| w.id).collect();
    assert_eq!(
        used,
        vec![101, 102, 103, 104],
        "racing order should start at the start/finish node"
    );
    assert!(
        route.used_ways[0].split_at_start,
        "way 101 carries the start/finish node"
    );
    assert!(
        route.used_ways.iter().skip(1).all(|w| !w.reversed),
        "ways stored in travel order should not be marked reversed"
    );

    let excluded: Vec<(u64, String)> = route
        .excluded_ways
        .iter()
        .map(|w| (w.id, w.reason.clone()))
        .collect();
    assert_eq!(
        excluded.len(),
        2,
        "pit lane and pit-exit duplicate are excluded"
    );
    assert!(
        excluded
            .iter()
            .any(|(id, reason)| *id == 106 && reason.contains("pit_lane")),
        "the role=pit_lane member should be excluded by role"
    );
    assert!(
        excluded.iter().any(|(id, reason)| *id == 105
            && reason.contains("Sortie des stands")
            && reason.contains("101")),
        "the named pit exit duplicating way 101 should be excluded"
    );

    assert_eq!(route.bridges.len(), 1, "one authored bridge across the gap");
    let bridge = &route.bridges[0];
    assert_eq!(
        (bridge.after_way, bridge.next_way),
        (102, 103),
        "bridge should connect way 102 to way 103"
    );
    assert!(geo::haversine_m(bridge.from, ll(c.0, c.1)) < 1e-6);
    assert!(geo::haversine_m(bridge.to, ll(c3.0, c3.1)) < 1e-6);
    assert!(
        (15.0..17.0).contains(&bridge.length_m),
        "unexpected bridge length {}",
        bridge.length_m
    );
    assert_eq!(bridge.from_node, Some(3));
    assert_eq!(bridge.to_node, Some(6));

    assert_eq!(route.trimmed_joins.len(), 1, "one node-mismatch trim");
    let trim = &route.trimmed_joins[0];
    assert_eq!((trim.way_id, trim.after_way), (104, 103));
    assert!(geo::haversine_m(trim.entry, ll(d.0, d.1)) < 1e-6);
    assert!(geo::haversine_m(trim.skipped_from, ll(x.0, x.1)) < 1e-6);
    assert!(
        (4.0..6.0).contains(&trim.skipped_m),
        "unexpected skipped prefix {}",
        trim.skipped_m
    );
    assert_eq!(trim.entry_node, Some(4));
    assert_eq!(trim.skipped_from_node, Some(40));
    assert!(route.closure_gap_m < 1e-6, "the stitched loop should close");
    assert!(
        geo::haversine_m(route.points[0], ll(m.0, m.1)) < 1e-9,
        "travel should start at the start/finish node"
    );

    let spec = CIRCUITS
        .iter()
        .find(|spec| spec.key == "monaco")
        .expect("monaco spec");
    let pack = pipeline::build_pack(spec, &pull).unwrap();
    assert!(
        pack.validation.closed,
        "the resampled Monaco test loop should be closed"
    );
    assert!(
        pack.validation.spacing_ok,
        "4 m resampling should pass the spacing gate"
    );
    assert!(
        !pack.validation.length_ok_1pct,
        "a tiny test loop must fail the official-length gate"
    );
    assert!(
        pack.points[0].x.abs() < 1e-9 && pack.points[0].z.abs() < 1e-9,
        "the start/finish point should sit at the projection origin"
    );
}

#[test]
fn buddh_selector_uses_circuit_relation_and_excludes_pit_and_alternate_links() {
    let a = (28.3500, 77.5300);
    let m = (28.3506, 77.5300);
    let mid = (28.3509, 77.5300);
    let b = (28.3512, 77.5300);
    let c = (28.3506, 77.5310);
    let d = (28.3500, 77.5310);
    let track_tags = [("highway", "raceway")];

    // Way 201 is the main loop way and carries the start node m in its middle.
    // Way 205 joins two interior nodes of way 201 and is an alternate layout link.
    let main = way(201, &[1, 5, 6, 2], &[a, m, mid, b], &track_tags);
    let w2 = way(202, &[2, 3], &[b, c], &track_tags);
    let w3 = way(203, &[3, 4], &[c, d], &track_tags);
    let w4 = way(204, &[4, 1], &[d, a], &track_tags);
    let pit = way(
        299,
        &[1, 7, 2],
        &[a, (28.3506, 77.5303), b],
        &[("highway", "raceway"), ("oneway", "yes")],
    );
    let link = way(205, &[5, 6], &[m, mid], &track_tags);
    let relation = Relation {
        id: osm::BUDDH_RELATION_ID,
        tags: tags(&[
            ("type", "circuit"),
            ("name:en", "Buddh International Circuit"),
        ]),
        members: vec![
            node_member(1986414860, "start", m.0, m.1),
            way_member(299, "pit_lane", &pit),
            way_member(203, "", &w3),
            way_member(201, "", &main),
            way_member(204, "", &w4),
            way_member(202, "", &w2),
        ],
    };
    let mut pull = pull_with(vec![main, w2, w3, w4, pit, link]);
    pull.relations = vec![relation];

    let route = osm::select_buddh(&pull).unwrap();
    let used: Vec<u64> = route.used_ways.iter().map(|w| w.id).collect();
    assert_eq!(used, vec![201, 202, 203, 204]);
    assert!(
        route.used_ways[0].split_at_start,
        "way 201 carries the start node"
    );
    assert!(
        route.bridges.is_empty(),
        "Buddh selection should need no authored bridge"
    );
    assert!(
        route.trimmed_joins.is_empty(),
        "Buddh selection has no trims"
    );
    assert!(route.gaps.is_empty(), "Buddh selection has no gaps");
    assert!(route.closure_gap_m < 1e-6, "the stitched loop should close");
    assert!(
        geo::haversine_m(route.points[0], ll(m.0, m.1)) < 1e-9,
        "travel should start at the relation start node"
    );
    assert!(
        route.start_finish.source.contains("1986414860"),
        "start/finish provenance should name the OSM start node"
    );

    let excluded: Vec<(u64, String)> = route
        .excluded_ways
        .iter()
        .map(|w| (w.id, w.reason.clone()))
        .collect();
    assert_eq!(
        excluded.len(),
        2,
        "pit lane and alternate link are excluded"
    );
    assert!(
        excluded
            .iter()
            .any(|(id, reason)| *id == 299 && reason.contains("pit_lane")),
        "the role=pit_lane member should be excluded by role"
    );
    assert!(
        excluded.iter().any(|(id, reason)| *id == 205
            && reason.contains("alternate layout link")
            && reason.contains("201")),
        "a non-member link between interior nodes of way 201 should be excluded"
    );

    let spec = CIRCUITS
        .iter()
        .find(|spec| spec.key == "buddh")
        .expect("buddh spec");
    let pack = pipeline::build_pack(spec, &pull).unwrap();
    assert!(
        pack.validation.closed,
        "the resampled Buddh test loop should be closed"
    );
    assert!(
        pack.validation.spacing_ok,
        "4 m resampling should pass the spacing gate"
    );
    assert!(
        !pack.validation.length_ok_1pct,
        "a tiny test loop must fail the official-length gate"
    );
    assert!(
        pack.points[0].x.abs() < 1e-9 && pack.points[0].z.abs() < 1e-9,
        "the start/finish point should sit at the projection origin"
    );

    // Without circuit relation 2532569 the selector refuses to invent a route.
    let mut missing = pull.clone();
    missing.relations = vec![Relation {
        id: 2_261_609,
        tags: tags(&[("type", "multipolygon"), ("leisure", "sports_centre")]),
        members: Vec::new(),
    }];
    let error = osm::select_buddh(&missing).unwrap_err();
    assert!(
        error.contains("2532569"),
        "missing circuit relation error should name 2532569: {error}"
    );
}

#[test]
fn projection_round_trips_and_matches_haversine() {
    let origin = ll(45.6189632, 9.2811729);
    let projection = geo::Projection::new(origin);
    let p = ll(45.6240, 9.2900);
    let projected = projection.project(p);
    let back = projection.unproject(projected);
    assert!(
        (back.lat - p.lat).abs() < 1e-9,
        "unproject should recover the latitude"
    );
    assert!(
        (back.lon - p.lon).abs() < 1e-9,
        "unproject should recover the longitude"
    );
    let planar = geo::distance(geo::Point { x: 0.0, z: 0.0 }, projected);
    let spherical = geo::haversine_m(origin, p);
    assert!(
        (planar - spherical).abs() / spherical < 0.005,
        "planar distance {planar} m should be within 0.5 % of haversine {spherical} m"
    );
    // Projection origin maps to (0, 0).
    let zero = projection.project(origin);
    assert_eq!(zero, Point { x: 0.0, z: 0.0 });
}

#[test]
fn resample_closed_square_keeps_length_and_even_spacing() {
    let square = vec![
        Point { x: 0.0, z: 0.0 },
        Point { x: 100.0, z: 0.0 },
        Point { x: 100.0, z: 100.0 },
        Point { x: 0.0, z: 100.0 },
    ];
    let (points, length) = geo::resample_closed(&square, 4.0);
    assert_eq!(
        points.len(),
        100,
        "a 400 m square at 4 m spacing has 100 points"
    );
    assert!(
        (length - 400.0).abs() < 1e-9,
        "resampling should preserve the 400 m perimeter, got {length}"
    );
    assert_eq!(
        points[0], square[0],
        "resampling starts at the first input point"
    );
    for i in 0..points.len() {
        let d = geo::distance(points[i], points[(i + 1) % points.len()]);
        assert!((d - 4.0).abs() < 1e-9, "segment {i} is {d}");
    }
    assert!(
        (geo::closed_length(&points) - 400.0).abs() < 1e-9,
        "the resampled closed square should still measure 400 m"
    );
}

#[test]
fn closed_spline_passes_through_control_points_and_closes() {
    let control: Vec<Point> = (0..24)
        .map(|i| {
            let angle = i as f64 / 24.0 * std::f64::consts::TAU;
            Point {
                x: 100.0 * angle.cos(),
                z: 100.0 * angle.sin(),
            }
        })
        .collect();
    let dense = geo::closed_centripetal_catmull_rom(&control, 24);
    assert_eq!(
        dense.len(),
        control.len() * 24,
        "24 samples per control segment"
    );
    assert!(
        geo::distance(dense[0], control[0]) < 1e-9,
        "the spline should start at the first control point"
    );
    let circumference = geo::closed_length(&dense);
    let expected = std::f64::consts::TAU * 100.0;
    assert!(
        (circumference - expected).abs() / expected < 0.01,
        "spline circumference {circumference} m should be within 1 % of {expected} m"
    );
    let tail = geo::distance(*dense.last().unwrap(), dense[0]);
    assert!(tail < 30.0, "spline tail gap unexpectedly large: {tail}");
}

#[test]
fn self_intersection_finds_bow_tie_and_ignores_square() {
    let square = vec![
        Point { x: 0.0, z: 0.0 },
        Point { x: 10.0, z: 0.0 },
        Point { x: 10.0, z: 10.0 },
        Point { x: 0.0, z: 10.0 },
    ];
    assert!(
        geo::self_intersections(&square).is_empty(),
        "a square has no self-crossings"
    );

    let bow_tie = vec![
        Point { x: 0.0, z: 0.0 },
        Point { x: 10.0, z: 10.0 },
        Point { x: 10.0, z: 0.0 },
        Point { x: 0.0, z: 10.0 },
    ];
    let crossings = geo::self_intersections(&bow_tie);
    assert_eq!(crossings.len(), 1, "a bow tie crosses once");
    assert!(
        (crossings[0].point.x - 5.0).abs() < 1e-9,
        "the crossing x should be 5 m"
    );
    assert!(
        (crossings[0].point.z - 5.0).abs() < 1e-9,
        "the crossing z should be 5 m"
    );
}

#[test]
fn length_validation_respects_half_and_one_percent_bands() {
    let official = 5793.0;
    assert!(
        geo::length_within_pct(5793.0 * 1.0049, official, 0.5),
        "+0.49 % should pass the 0.5 % target"
    );
    assert!(
        !geo::length_within_pct(5793.0 * 1.006, official, 0.5),
        "+0.6 % should fail the 0.5 % target"
    );
    assert!(
        geo::length_within_pct(5793.0 * 1.006, official, 1.0),
        "+0.6 % should pass the 1 % gate"
    );
    assert!(
        !geo::length_within_pct(5793.0 * 1.011, official, 1.0),
        "+1.1 % should fail the 1 % gate"
    );
    assert!(
        geo::length_within_pct(5793.0 * 0.992, official, 1.0),
        "-0.8 % should pass the 1 % gate"
    );
    assert!(
        geo::length_delta_pct(5793.0 * 1.01, official) > 0.0,
        "a longer measurement should give a positive delta"
    );
}

#[test]
fn overpass_fetch_retries_on_502_then_succeeds() {
    let mut calls = 0;
    let mut sleeps = Vec::new();
    let body = fetch::fetch_with_retry(
        || {
            calls += 1;
            Ok(match calls {
                1 => HttpReply {
                    status: 502,
                    body: "bad gateway".to_string(),
                },
                2 => HttpReply {
                    status: 502,
                    body: "bad gateway".to_string(),
                },
                _ => HttpReply {
                    status: 200,
                    body: "{\"elements\":[]}".to_string(),
                },
            })
        },
        |seconds| sleeps.push(seconds),
    )
    .unwrap();
    assert_eq!(body, "{\"elements\":[]}");
    assert_eq!(calls, 3);
    assert_eq!(sleeps, vec![1, 2]);
}

#[test]
fn overpass_fetch_does_not_retry_client_errors_and_gives_up_after_attempts() {
    let mut calls = 0;
    let mut sleeps = Vec::new();
    let error = fetch::fetch_with_retry(
        || {
            calls += 1;
            Ok(HttpReply {
                status: 400,
                body: "bad query".to_string(),
            })
        },
        |seconds| sleeps.push(seconds),
    )
    .unwrap_err();
    assert!(
        error.contains("400"),
        "the error should report HTTP 400: {error}"
    );
    assert_eq!(calls, 1, "HTTP 400 is not retried");
    assert!(sleeps.is_empty(), "no backoff should happen for HTTP 400");

    let mut calls = 0;
    let mut sleeps = Vec::new();
    let error = fetch::fetch_with_retry(
        || {
            calls += 1;
            Ok(HttpReply {
                status: 502,
                body: "bad gateway".to_string(),
            })
        },
        |seconds| sleeps.push(seconds),
    )
    .unwrap_err();
    assert_eq!(
        calls,
        fetch::FETCH_ATTEMPTS,
        "retries stop at FETCH_ATTEMPTS"
    );
    assert_eq!(sleeps, vec![1, 2, 4], "backoff doubles each retry");
    assert!(
        error.contains("502"),
        "the final error should mention HTTP 502: {error}"
    );

    // Transport errors are retried too.
    let mut calls = 0;
    let body = fetch::fetch_with_retry(
        || {
            calls += 1;
            if calls == 1 {
                Err("connection refused".to_string())
            } else {
                Ok(HttpReply {
                    status: 200,
                    body: "ok".to_string(),
                })
            }
        },
        |_| {},
    )
    .unwrap();
    assert_eq!(body, "ok");
}

#[test]
fn committed_draft_packs_validate_and_declare_provenance() {
    let expected_used = [
        ("monza", 20usize),
        ("suzuka", 40usize),
        ("cota", 30usize),
        ("monaco", 40usize),
        ("buddh", 6usize),
    ];
    for spec in &CIRCUITS {
        let path = repo_path(&format!("data/tracks/drafts/{}.json", spec.key));
        let text = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
        let doc = json::parse(&text).unwrap_or_else(|error| panic!("{}: {error}", spec.key));

        assert_eq!(
            json_at(&doc, &["format"]).as_str(),
            Some("130r.track-draft/1")
        );
        assert_eq!(json_at(&doc, &["circuit"]).as_str(), Some(spec.key));
        assert_eq!(
            json_at(&doc, &["official_length_m"]).as_f64(),
            Some(spec.official_length_m)
        );

        let provenance = json_at(&doc, &["provenance"]);
        assert_eq!(
            provenance.get("source").and_then(Json::as_str),
            Some("OpenStreetMap")
        );
        assert_eq!(
            provenance.get("license").and_then(Json::as_str),
            Some("ODbL 1.0")
        );
        assert_eq!(
            provenance.get("attribution").and_then(Json::as_str),
            Some("© OpenStreetMap contributors")
        );
        assert_eq!(
            provenance.get("official_f1_fia_maps_or_satellite_imagery_used"),
            Some(&Json::Bool(false))
        );
        assert!(
            provenance
                .get("osm_base_timestamp")
                .and_then(Json::as_str)
                .map(|s| s.ends_with('Z'))
                .unwrap_or(false),
            "{}: osm_base_timestamp should be a UTC timestamp",
            spec.key
        );

        assert_eq!(
            json_at(&doc, &["projection", "type"]).as_str(),
            Some("wgs84-local-tangent-plane")
        );
        assert_eq!(json_at(&doc, &["centerline", "closed"]), &Json::Bool(true));
        assert_eq!(
            json_at(&doc, &["centerline", "spline"]).as_str(),
            Some("closed-centripetal-catmull-rom")
        );

        let raw_points = json_at(&doc, &["centerline", "points"]).as_array().unwrap();
        let points: Vec<Point> = raw_points
            .iter()
            .map(|pair| {
                let pair = pair.as_array().unwrap();
                Point {
                    x: pair[0].as_f64().unwrap(),
                    z: pair[1].as_f64().unwrap(),
                }
            })
            .collect();
        assert_eq!(
            json_at(&doc, &["centerline", "point_count"])
                .as_f64()
                .unwrap() as usize,
            points.len()
        );
        let expected_len = expected_used
            .iter()
            .find(|(k, _)| *k == spec.key)
            .unwrap()
            .1;
        assert_eq!(
            json_at(&doc, &["osm_elements", "ways_used"])
                .as_array()
                .unwrap()
                .len(),
            expected_len
        );
        assert!(
            !json_at(&doc, &["osm_elements", "ways_excluded"])
                .as_array()
                .unwrap()
                .is_empty(),
            "{}: at least one way should be listed as excluded",
            spec.key
        );
        if spec.key == "monza" {
            assert_eq!(
                json_at(&doc, &["osm_elements", "relation_id"]).as_f64(),
                Some(284565.0)
            );
        }
        let expected_relation = match spec.key {
            "monza" => Some(284_565.0),
            "monaco" => Some(148_194.0),
            "buddh" => Some(2_532_569.0),
            _ => None,
        };
        match expected_relation {
            Some(id) => assert_eq!(
                json_at(&doc, &["osm_elements", "relation_id"]).as_f64(),
                Some(id),
                "{}: relation_id should be {id}",
                spec.key
            ),
            None => assert_eq!(
                json_at(&doc, &["osm_elements", "relation_id"]),
                &Json::Null,
                "{}: a way-list circuit should have no relation_id",
                spec.key
            ),
        }
        let expected_spacing = if spec.key == "monaco" {
            (5.0, 2.5)
        } else {
            (10.0, 4.0)
        };
        assert_eq!(
            json_at(&doc, &["centerline", "control_spacing_m"]).as_f64(),
            Some(expected_spacing.0),
            "{}: unexpected control_spacing_m",
            spec.key
        );
        assert_eq!(
            json_at(&doc, &["centerline", "spacing_m"]).as_f64(),
            Some(expected_spacing.1),
            "{}: unexpected spacing_m",
            spec.key
        );
        let excluded_ids: Vec<f64> = json_at(&doc, &["osm_elements", "ways_excluded"])
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Json::as_f64)
            .collect();
        let start_finish_source = json_at(&doc, &["start_finish", "source"])
            .as_str()
            .unwrap_or("");
        match spec.key {
            "monaco" => {
                assert!(
                    excluded_ids.contains(&850261588.0),
                    "Monaco pit lane excluded"
                );
                assert!(
                    excluded_ids.contains(&1388331347.0),
                    "Monaco pit-exit duplicate excluded"
                );
                assert!(
                    start_finish_source.contains("4937755860"),
                    "Monaco start/finish should name relation node 4937755860"
                );
            }
            "buddh" => {
                assert!(
                    excluded_ids.contains(&188019426.0),
                    "Buddh pit lane excluded"
                );
                for excluded in [
                    188030781.0,
                    188030782.0,
                    188030783.0,
                    188030784.0,
                    188030785.0,
                    188030786.0,
                ] {
                    assert!(
                        excluded_ids.contains(&excluded),
                        "Buddh alternate link {excluded} should be excluded"
                    );
                }
                assert!(
                    start_finish_source.contains("1986414860"),
                    "Buddh start/finish should name relation node 1986414860"
                );
            }
            _ => {}
        }
        let pending = json_at(&doc, &["pending_production_fields"])
            .as_array()
            .unwrap();
        assert!(
            pending
                .iter()
                .any(|field| field.as_str() == Some("elevation_profile")),
            "{}: elevation_profile should be listed as pending",
            spec.key
        );

        // Geometry checks recomputed from the committed points.
        let length = geo::closed_length(&points);
        let stored_length = json_at(&doc, &["centerline", "length_m"]).as_f64().unwrap();
        // Points are stored with millimetre precision, so allow 0.05 % for
        // re-measuring the committed rounding.
        assert!(
            (length - stored_length).abs() <= 0.0005 * stored_length,
            "{}: {length} vs {stored_length}",
            spec.key
        );
        let spacing = length / points.len() as f64;
        assert!(
            (geo::MIN_POINT_SPACING_M..=geo::MAX_POINT_SPACING_M).contains(&spacing),
            "{}: spacing {spacing}",
            spec.key
        );
        assert!(
            points[0].x.abs() < 1e-9 && points[0].z.abs() < 1e-9,
            "{}: the first point should be the projection origin",
            spec.key
        );
        let delta = geo::length_delta_pct(length, spec.official_length_m);
        assert!(
            delta.abs() <= 0.5,
            "{}: length {length} m is {delta:+.3}% from official",
            spec.key
        );
        let crossings = geo::self_intersections(&points);
        let stored_crossings = json_at(&doc, &["centerline", "self_intersections"])
            .as_array()
            .unwrap()
            .len();
        assert_eq!(crossings.len(), stored_crossings, "{}", spec.key);
        if spec.key == "suzuka" {
            assert_eq!(
                crossings.len(),
                1,
                "the Suzuka overpass should be the only crossing"
            );
        } else {
            assert!(
                crossings.is_empty(),
                "{} should have no self-crossings",
                spec.key
            );
        }
    }
}

#[test]
fn fixture_report_lists_elements_and_licence_notes() {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/03a-track-import-report.md");
    let report = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    for needle in [
        "OpenStreetMap",
        "ODbL 1.0",
        "© OpenStreetMap contributors",
        "Official Formula 1 / FIA maps and satellite imagery were not used",
        "relation `284565`",
        "`38168747`",   // Monza pit lane excluded
        "`514845765`",  // COTA Short Course 2 excluded
        "`741114682`",  // COTA Karting excluded
        "`1382286273`", // COTA MotoGP long lap excluded
        "`120917578`",  // Suzuka pit lane excluded
        "`153525062`",  // Suzuka South Course excluded
        "## Monza",
        "## Suzuka",
        "## COTA",
    ] {
        assert!(report.contains(needle), "report is missing {needle:?}");
    }
}

#[test]
fn fixture_report_3b_lists_repairs_and_licence_notes() {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/03b-track-import-report.md");
    let report = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    for needle in [
        "OpenStreetMap",
        "ODbL 1.0",
        "© OpenStreetMap contributors",
        "Official Formula 1 / FIA maps and satellite imagery were not used",
        "Automatic steps vs authored repairs",
        "relation `148194`",
        "relation `2532569`",
        "`2261609`", // sports-centre polygon, not the track
        // Monaco: pit lane, pit-exit duplicate, authored bridge and node-mismatch trim.
        "`850261588`",
        "`1388331347`",
        "Sortie des stands",
        "`1081401616`",
        "`918118157`",
        "`12571844664`",
        "`14109303023`",
        "`14109303022`",
        "Authored — straight bridge",
        "node-mismatch trim",
        // Buddh: pit lane, six alternate links and relation start node.
        "`188019426`",
        "`188030781`",
        "`188030782`",
        "`188030783`",
        "`188030784`",
        "`188030785`",
        "`188030786`",
        "`1986414860`",
        "Authored geometry: none (0 m)",
        "## Monaco",
        "## Buddh",
    ] {
        assert!(report.contains(needle), "03b report is missing {needle:?}");
    }
}
