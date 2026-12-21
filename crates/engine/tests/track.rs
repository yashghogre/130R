//! Seam 1: production track packs through the public loader, model and
//! validator, with temporary files for mutated packs and no terminal involved.

#![allow(
    clippy::unwrap_used,
    reason = "integration tests unwrap expected results"
)]

use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use engine::track::BarrierKind;
use engine::track::CenterlineSamples;
use engine::track::Direction;
use engine::track::FeatureSpan;
use engine::track::GRANDSTAND_DEPTH_M;
use engine::track::GRANDSTAND_ROOF_BACK_Z_M;
use engine::track::GRANDSTAND_ROOF_CENTRE_Z_M;
use engine::track::GRANDSTAND_ROOF_DEPTH_M;
use engine::track::GRANDSTAND_ROOF_FRONT_Z_M;
use engine::track::GRANDSTAND_ROOF_HALF_WIDTH_M;
use engine::track::GRANDSTAND_TRACK_CLEARANCE_M;
use engine::track::GRANDSTAND_WIDTH_M;
use engine::track::GRID_SLOT_COUNT;
use engine::track::LENGTH_TARGET_PCT;
use engine::track::LENGTH_TOLERANCE_PCT;
use engine::track::PIT_BOX_COUNT;
use engine::track::SECTOR_COUNT;
use engine::track::SceneryKind;
use engine::track::Side;
use engine::track::TRACK_PACK_FORMAT;
use engine::track::TrackError;
use engine::track::TrackPack;
use engine::track::Zone;
use engine::track::grandstand_footprint;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let number = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "engine-track-{}-{label}-{number}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp track dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn shipped_tracks_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/tracks")
}

fn shipped_pack_paths() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(shipped_tracks_dir())
        .expect("read the shipped track directory")
        .map(|entry| entry.expect("track directory entry").path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    paths
}

fn monza_path() -> PathBuf {
    shipped_tracks_dir().join("monza.json")
}

fn suzuka_path() -> PathBuf {
    shipped_tracks_dir().join("suzuka.json")
}

fn monaco_path() -> PathBuf {
    shipped_tracks_dir().join("monaco.json")
}

fn load_monza() -> TrackPack {
    TrackPack::load(&monza_path()).expect("the shipped Monza pack loads and validates")
}

fn cota_path() -> PathBuf {
    shipped_tracks_dir().join("cota.json")
}

fn load_cota() -> TrackPack {
    TrackPack::load(&cota_path()).expect("the shipped COTA pack loads and validates")
}

fn load_suzuka() -> TrackPack {
    TrackPack::load(&suzuka_path()).expect("the shipped Suzuka pack loads and validates")
}

fn load_monaco() -> TrackPack {
    TrackPack::load(&monaco_path()).expect("the shipped Monaco pack loads and validates")
}

fn joint(problems: &[String]) -> String {
    problems.join(" | ")
}

#[test]
fn every_shipped_track_pack_passes_validation() {
    let paths = shipped_pack_paths();
    assert!(
        !paths.is_empty(),
        "expected at least data/tracks/monza.json to be shipped"
    );
    let names: Vec<String> = paths
        .iter()
        .map(|path| {
            path.file_name()
                .expect("pack file name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    for expected in [
        "monza.json",
        "suzuka.json",
        "buddh.json",
        "cota.json",
        "monaco.json",
    ] {
        assert!(
            names.iter().any(|name| name == expected),
            "missing shipped track pack {expected}: {names:?}"
        );
    }

    for path in &paths {
        let pack = TrackPack::load(path)
            .unwrap_or_else(|err| panic!("{} failed validation: {err}", path.display()));
        assert_eq!(pack.validate(), Ok(()), "{}", path.display());
        assert_eq!(pack.format, TRACK_PACK_FORMAT);
        let delta_pct = (pack.centerline.length_m - pack.official_length_m).abs()
            / pack.official_length_m
            * 100.0;
        assert!(
            delta_pct <= LENGTH_TOLERANCE_PCT,
            "{} lap length delta {delta_pct:.3} % exceeds ±{LENGTH_TOLERANCE_PCT} %",
            path.display()
        );
    }
}

#[test]
fn monza_lap_length_sits_within_the_tighter_half_percent_target() {
    let pack = load_monza();

    assert_eq!(pack.circuit, "monza");
    assert_eq!(pack.name, "Autodromo Nazionale di Monza");
    assert_eq!(pack.format, "130r.track-pack/1");
    assert_eq!(pack.official_length_m, 5793.0);

    let delta_pct =
        (pack.centerline.length_m - pack.official_length_m).abs() / pack.official_length_m * 100.0;
    assert!(
        delta_pct <= LENGTH_TARGET_PCT,
        "Monza is {delta_pct:.3} % from the official 5.793 km; target is within {LENGTH_TARGET_PCT} %"
    );
    assert!(pack.centerline.closed);
    assert!(pack.centerline.points.len() > 1000);
    let samples = CenterlineSamples::new(&pack.centerline);
    for frame in samples.frames() {
        let next = samples.at_s(frame.s_m + 4.0);
        let gap = (next.x - frame.x).hypot(next.z - frame.z);
        assert!(
            (2.5..=5.0).contains(&gap),
            "centreline spacing near s = {} m is {gap:.2} m",
            frame.s_m
        );
    }
}

#[test]
fn suzuka_lap_length_sits_within_the_tighter_half_percent_target() {
    let pack = load_suzuka();

    assert_eq!(pack.circuit, "suzuka");
    assert_eq!(pack.name, "Suzuka International Racing Course");
    assert_eq!(pack.format, "130r.track-pack/1");
    assert_eq!(pack.official_length_m, 5807.0);

    let delta_pct =
        (pack.centerline.length_m - pack.official_length_m).abs() / pack.official_length_m * 100.0;
    assert!(
        delta_pct <= LENGTH_TARGET_PCT,
        "Suzuka is {delta_pct:.3} % from the official 5.807 km; target is within {LENGTH_TARGET_PCT} %"
    );
    assert!(pack.centerline.closed);
    assert!(pack.centerline.points.len() > 1000);
    assert_eq!(pack.centerline.points[0], [0.0, 0.0]);
    let samples = CenterlineSamples::new(&pack.centerline);
    for frame in samples.frames() {
        let next = samples.at_s(frame.s_m + 4.0);
        let gap = (next.x - frame.x).hypot(next.z - frame.z);
        assert!(
            (2.5..=5.0).contains(&gap),
            "centreline spacing near s = {} m is {gap:.2} m",
            frame.s_m
        );
    }
    assert_eq!(pack.geometry.direction_of_travel, Direction::Clockwise);
    assert!(pack.geometry.signed_area_m2 < 0.0);
    assert!((pack.geometry.origin_lat_deg - 34.8454501).abs() < 1e-6);
    assert!((pack.geometry.origin_lon_deg - 136.5381516).abs() < 1e-6);
}

#[test]
fn suzuka_figure_of_eight_crossing_is_allowed_only_with_the_overpass_bridge() {
    let pack = load_suzuka();
    assert_eq!(pack.features.tunnels.len(), 0);
    assert_eq!(pack.features.bridges.len(), 1);
    let bridge = &pack.features.bridges[0];
    assert!(bridge.name.contains("overpass"), "{}", bridge.name);
    assert_eq!(bridge.start_s_m, 4966.0);
    assert_eq!(bridge.end_s_m, 5022.0);
    assert!((bridge.clearance_m - 5.0).abs() < 0.01);

    // The crossing sits between the back straight just before 130R and the
    // section between Degner 2 and the hairpin.
    let samples = CenterlineSamples::new(&pack.centerline);
    let upper = samples.at_s(4994.5);
    let lower = samples.at_s(2614.5);
    let crossing_gap = (upper.x - lower.x).hypot(upper.z - lower.z);
    assert!(
        crossing_gap < 2.0,
        "expected the two centreline stations to cross, found gap {crossing_gap:.2} m"
    );
    assert!(
        upper.s_m >= bridge.start_s_m && upper.s_m <= bridge.end_s_m,
        "the bridge span must cover the upper road at the crossing"
    );

    // The same centreline without a bridge or tunnel span is rejected.
    let mut broken = load_suzuka();
    broken.features.bridges.clear();
    let problems = joint(&broken.validate().unwrap_err());
    assert!(
        problems.contains("self-intersects") && problems.contains("no bridge or tunnel"),
        "{problems}"
    );
    // A tunnel span covering either road explains the crossing too.
    let mut with_tunnel = load_suzuka();
    with_tunnel.features.bridges.clear();
    with_tunnel.features.tunnels.push(FeatureSpan {
        name: "underpass".to_string(),
        start_s_m: 2600.0,
        end_s_m: 2630.0,
        clearance_m: 5.0,
    });
    assert_eq!(with_tunnel.validate(), Ok(()));

    // Overpass height: the back straight clears the road below it.
    let elevation_at = |s_m: f64| -> f64 {
        let anchors = &pack.elevation_profile.anchors;
        for pair in anchors.windows(2) {
            if s_m >= pair[0].s_m && s_m <= pair[1].s_m {
                let span = pair[1].s_m - pair[0].s_m;
                let t = if span > 0.0 {
                    (s_m - pair[0].s_m) / span
                } else {
                    0.0
                };
                return pair[0].y_m + (pair[1].y_m - pair[0].y_m) * t;
            }
        }
        anchors[0].y_m
    };
    let upper_y = elevation_at(4994.5);
    let lower_y = elevation_at(2614.5);
    assert!(
        upper_y - lower_y >= bridge.clearance_m + 1.0,
        "back straight at {upper_y:.2} m should clear the lower road at {lower_y:.2} m by more than the {:.1} m clearance",
        bridge.clearance_m
    );
}

#[test]
fn suzuka_overpass_projection_stays_on_each_layer() {
    use engine::track::TrackModel;

    let pack = load_suzuka();
    let track = engine::track::TrackGeometry::new(pack);
    let cases = [
        (2614.5_f64, "lower road under the bridge"),
        (4994.5_f64, "upper road on the bridge"),
    ];
    for (station, label) in cases {
        for step in -14..=14 {
            for lateral in [-5.0, -2.5, 0.0, 2.5, 5.0] {
                let s_m = station + step as f64;
                let frame = track.frame(s_m);
                let x = frame.x + frame.left_x * lateral;
                let z = frame.z + frame.left_z * lateral;
                let near = track.project_near(x, z, station + step as f64 - 0.5);
                let mut station_error = (near.s - s_m).abs();
                let length = track.length_m();
                station_error = station_error.min(length - station_error);
                assert!(
                    station_error < 3.0,
                    "{label}: lateral {lateral} m at s = {s_m:.1} m projected to s = {:.1} m",
                    near.s
                );
                assert!(
                    (near.d - lateral).abs() < 0.15,
                    "{label}: lateral {lateral} m at s = {s_m:.1} m projected to d = {:.2} m",
                    near.d
                );
                assert!(
                    track.is_on_track(near.s, near.d),
                    "{label}: must stay on track"
                );
            }
        }
        // On the centreline the plain nearest-point projection already picks
        // the road the point sits on.
        let frame = track.frame(station);
        let plain = track.project(frame.x, frame.z);
        let mut station_error = (plain.s - station).abs();
        let length = track.length_m();
        station_error = station_error.min(length - station_error);
        assert!(
            station_error < 1.0,
            "{label}: plain projection returned s = {:.1} m",
            plain.s
        );
        // The trait's default forwarding is overridden by TrackGeometry.
        let via_trait = TrackModel::project_near(&track, frame.x, frame.z, station);
        assert!((via_trait.s - plain.s).abs() < 1.0);
    }
}

#[test]
fn suzuka_metadata_covers_every_feature_the_game_needs() {
    let pack = load_suzuka();
    let length_m = pack.centerline.length_m;

    // Width profile and track-limit boundary.
    assert!(pack.width_profile.anchors.len() >= 20);
    assert_eq!(
        pack.track_limit_boundary.left.len(),
        pack.centerline.points.len()
    );
    assert_eq!(
        pack.track_limit_boundary.right.len(),
        pack.centerline.points.len()
    );
    let mut widths_vary = false;
    let first_width = pack.width_profile.anchors[0].left_m;
    for anchor in &pack.width_profile.anchors {
        assert!(anchor.left_m > 0.0 && anchor.right_m > 0.0);
        widths_vary |= (anchor.left_m - first_width).abs() > 0.1;
    }
    assert!(widths_vary, "the width profile should vary around the lap");

    // Elevation profile: published change about 40.4 m, closed loop, lowest
    // between Turns 1 and 2 and highest just out of Spoon.
    let elevation = &pack.elevation_profile;
    assert!((elevation.published_range_m - 40.4).abs() < 0.05);
    assert!((elevation.range_m() - 40.4).abs() < 0.05);
    assert_eq!(elevation.anchors[0].s_m, 0.0);
    let last = &elevation.anchors[elevation.anchors.len() - 1];
    assert!((last.s_m - length_m).abs() < 0.01);
    assert!((last.y_m - elevation.anchors[0].y_m).abs() < 0.01);
    let lowest = elevation
        .anchors
        .iter()
        .min_by(|a, b| a.y_m.total_cmp(&b.y_m))
        .unwrap();
    let highest = elevation
        .anchors
        .iter()
        .max_by(|a, b| a.y_m.total_cmp(&b.y_m))
        .unwrap();
    assert!((lowest.s_m - 780.0).abs() < 1.0);
    assert!((highest.s_m - 4190.0).abs() < 1.0);

    // Three sectors that tile the lap: 2.184 km, 2.526 km and 1.097 km.
    assert_eq!(pack.sectors.len(), SECTOR_COUNT);
    assert_eq!(pack.sectors[0].start_s_m, 0.0);
    assert_eq!(pack.sectors[0].end_s_m, 2184.0);
    assert_eq!(pack.sectors[1].end_s_m, 4710.0);
    assert!((pack.sectors[2].end_s_m - length_m).abs() < 0.01);

    // Named corners covering all eighteen turns.
    let labels: Vec<&str> = pack
        .corners
        .iter()
        .map(|corner| corner.turns.as_str())
        .collect();
    for expected in [
        "T1-2", "T3", "T4", "T5", "T6", "T7", "T8", "T9", "T10", "T11", "T12", "T13-14", "T15",
        "T16", "T17", "T18",
    ] {
        assert!(
            labels.contains(&expected),
            "missing corner {expected}: {labels:?}"
        );
    }
    let corner_name = |turns: &str| {
        pack.corners
            .iter()
            .find(|corner| corner.turns == turns)
            .map(|corner| corner.name.as_str())
    };
    assert_eq!(corner_name("T1-2"), Some("First Curve"));
    assert_eq!(corner_name("T8"), Some("Degner 1"));
    assert_eq!(corner_name("T9"), Some("Degner 2"));
    assert_eq!(corner_name("T11"), Some("Hairpin"));
    assert_eq!(corner_name("T13-14"), Some("Spoon Curve"));
    assert_eq!(corner_name("T15"), Some("130R"));
    assert_eq!(corner_name("T16"), Some("Casio Triangle"));
    assert_eq!(corner_name("T18"), Some("Last Curve"));

    // 20 grid slots before the start/finish line, alternating sides.
    assert_eq!(pack.grid_slots.len(), GRID_SLOT_COUNT);
    assert_eq!(pack.grid_slots.len(), 20);
    for (index, slot) in pack.grid_slots.iter().enumerate() {
        assert_eq!(slot.slot as usize, index + 1);
        assert!(
            slot.s_m > 5600.0 && slot.s_m < length_m,
            "slot {} is off the main straight",
            slot.slot
        );
        if index > 0 {
            assert!(slot.s_m < pack.grid_slots[index - 1].s_m);
            assert!(slot.lateral_m * pack.grid_slots[index - 1].lateral_m < 0.0);
        }
    }

    // Pit lane: right-hand side, entry near the end of Turn 18, exit before
    // Turn 1, 20 boxes on the main straight and the 80 km/h limit.
    let pit = &pack.pit_lane;
    assert_eq!(pit.speed_limit_kmh, 80.0);
    assert_eq!(pit.side, Side::Right);
    assert_eq!(pit.boxes.len(), PIT_BOX_COUNT);
    assert_eq!(pit.boxes.len(), 20);
    assert!(pit.entry_s_m > length_m - 300.0 && pit.entry_s_m < length_m);
    assert!(pit.exit_s_m > 500.0 && pit.exit_s_m < 700.0);
    assert!(pit.lane_offset_m > 7.5);
    assert!(pit.path.len() >= 20);
    for (index, pit_box) in pit.boxes.iter().enumerate() {
        assert_eq!(pit_box.slot as usize, index + 1);
        assert!(pit_box.s_m > 0.0 && pit_box.s_m < pit.exit_s_m);
        if index > 0 {
            assert!(pit_box.s_m > pit.boxes[index - 1].s_m);
        }
    }

    // Kerbs, run-off and barriers.
    assert!(pack.kerbs.len() >= 12);
    assert!(pack.kerbs.iter().any(|kerb| kerb.side == Side::Left));
    assert!(pack.kerbs.iter().any(|kerb| kerb.side == Side::Right));
    assert!(pack.run_off.len() >= 8);
    assert!(
        pack.run_off
            .iter()
            .any(|area| area.surface == engine::track::RunOffSurface::Gravel)
    );
    assert!(
        pack.run_off
            .iter()
            .any(|area| area.surface == engine::track::RunOffSurface::Asphalt)
    );
    for side in [Side::Left, Side::Right] {
        let mut covered_to = 0.0;
        let mut count = 0;
        for barrier in pack.barriers.iter().filter(|barrier| barrier.side == side) {
            assert!((barrier.start_s_m - covered_to).abs() < 0.01);
            assert!(barrier.end_s_m > barrier.start_s_m);
            covered_to = barrier.end_s_m;
            count += 1;
        }
        assert!(count >= 10, "{side:?} should have a full set of barriers");
        assert!((covered_to - length_m).abs() < 0.01);
        assert!(
            pack.barriers
                .iter()
                .any(|barrier| barrier.side == side && barrier.kind == BarrierKind::Guardrail)
        );
    }
    assert!(
        pack.barriers
            .iter()
            .any(|barrier| barrier.kind == BarrierKind::PitWall && barrier.side == Side::Right)
    );

    // Scenery anchors for the 3D view, including the signature sections.
    assert!(pack.scenery_anchors.len() >= 24);
    for kind in [
        SceneryKind::Grandstand,
        SceneryKind::PitBuilding,
        SceneryKind::StartGantry,
        SceneryKind::TreeCluster,
        SceneryKind::MarshalPost,
        SceneryKind::BigScreen,
    ] {
        assert!(
            pack.scenery_anchors
                .iter()
                .any(|anchor| anchor.kind == kind),
            "missing scenery kind {kind:?}"
        );
    }
    let labels: Vec<&str> = pack
        .scenery_anchors
        .iter()
        .map(|anchor| anchor.label.as_str())
        .collect();
    for needle in [
        "s_curves",
        "degner",
        "hairpin",
        "spoon",
        "crossover",
        "130r",
        "chicane",
    ] {
        assert!(
            labels.iter().any(|label| label.contains(needle)),
            "missing scenery anchor for {needle}: {labels:?}"
        );
    }
}

#[test]
fn suzuka_has_two_straight_mode_zones_and_overtake_around_turn_17() {
    let pack = load_suzuka();
    let length_m = pack.centerline.length_m;

    let zones = &pack.straight_mode_zones;
    assert_eq!(zones.len(), 2);
    let names: Vec<&str> = zones.iter().map(|zone| zone.name.as_str()).collect();
    assert_eq!(names, ["t14_t15_back_straight", "start_finish"]);
    let zone = |name: &str| {
        zones
            .iter()
            .find(|zone| zone.name == name)
            .unwrap_or_else(|| panic!("missing Straight Mode zone {name}"))
    };
    let corner = |turns: &str| {
        pack.corners
            .iter()
            .find(|corner| corner.turns == turns)
            .unwrap_or_else(|| panic!("missing corner {turns}"))
    };
    let spoon = corner("T13-14");
    let t15 = corner("T15");
    let back_straight = zone("t14_t15_back_straight");
    assert!(back_straight.start_s_m < back_straight.end_s_m);
    assert!(
        back_straight.start_s_m >= spoon.exit_s_m,
        "the T14-T15 zone starts after Spoon exits"
    );
    assert!(
        back_straight.end_s_m <= t15.entry_s_m + 1.0,
        "the T14-T15 zone ends at the 130R braking point"
    );
    assert!(back_straight.end_s_m - back_straight.start_s_m > 600.0);

    let start_finish = zone("start_finish");
    assert!(
        start_finish.start_s_m > start_finish.end_s_m,
        "the start/finish zone must wrap past the start/finish line"
    );
    let t1 = corner("T1-2");
    let t18 = corner("T18");
    assert!(start_finish.start_s_m >= t18.entry_s_m);
    assert!(start_finish.end_s_m <= t1.entry_s_m + 1.0);
    assert!(start_finish.end_s_m >= t1.entry_s_m - 20.0);

    // Overtake detection at the exit of Turn 17, activation at the Turn 18
    // apex (2026 Japanese Grand Prix circuit data).
    let t17 = corner("T17");
    let overtake = pack
        .overtake
        .first()
        .expect("Suzuka has one Overtake Mode pair");
    assert!(
        overtake.detection_s_m >= t17.entry_s_m && overtake.detection_s_m <= t17.exit_s_m,
        "detection {} m should sit at the exit of Turn 17 ({:.1}-{:.1} m)",
        overtake.detection_s_m,
        t17.entry_s_m,
        t17.exit_s_m
    );
    assert!(
        overtake.activation_s_m >= t18.entry_s_m && overtake.activation_s_m <= t18.exit_s_m,
        "activation {} m should sit at the Turn 18 apex",
        overtake.activation_s_m
    );
    assert!(overtake.activation_s_m > overtake.detection_s_m);
    assert!(overtake.activation_s_m < length_m);
}

#[test]
fn suzuka_racing_line_and_speed_profile_are_usable_by_the_ai() {
    let pack = load_suzuka();
    let line = &pack.racing_line;
    let count = pack.centerline.points.len();
    let length_m = pack.centerline.length_m;
    let samples = CenterlineSamples::new(&pack.centerline);

    assert!(!line.method.is_empty());
    assert!(line.source.starts_with("estimated"));
    assert_eq!(line.offset_m.len(), count);
    assert_eq!(line.speed_kmh.len(), count);

    let mut widest_left = f64::NEG_INFINITY;
    let mut widest_right = f64::INFINITY;
    for (index, frame) in samples.frames().iter().enumerate() {
        let (left_width, right_width) = pack.width_profile.sample(frame.s_m, length_m);
        let offset = line.offset_m[index];
        assert!(
            offset <= left_width - line.lateral_margin_m + 0.01
                && offset >= -(right_width - line.lateral_margin_m) - 0.01,
            "racing line offset {offset:.2} m leaves the corridor at s = {:.1} m",
            frame.s_m
        );
        widest_left = widest_left.max(offset);
        widest_right = widest_right.min(offset);
        assert!(line.speed_kmh[index] > 20.0 && line.speed_kmh[index] <= 400.0);
    }
    assert!(
        widest_left > 2.5 && widest_right < -2.5,
        "the racing line should use the track width (left {widest_left:.2}, right {widest_right:.2})"
    );
    let slowest = line.speed_kmh.iter().copied().fold(f64::INFINITY, f64::min);
    let fastest = line
        .speed_kmh
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(
        (50.0..=120.0).contains(&slowest),
        "slowest speed {slowest:.1} km/h"
    );
    assert!(
        (300.0..=350.0).contains(&fastest),
        "top speed {fastest:.1} km/h"
    );
    let model = &line.speed_model;
    assert!(
        (75.0..=115.0).contains(&model.estimated_lap_time_s),
        "estimated lap time {:.2} s",
        model.estimated_lap_time_s
    );
}

#[test]
fn suzuka_provenance_records_odbl_and_field_sources() {
    let pack = load_suzuka();
    let provenance = &pack.provenance;
    assert_eq!(provenance.source, "OpenStreetMap");
    assert!(
        provenance
            .source_url
            .contains("openstreetmap.org/way/183391665")
    );
    assert!(provenance.queried_via.contains("Overpass"));
    assert_eq!(provenance.osm_base_timestamp, "2026-12-17T08:44:27Z");
    assert_eq!(provenance.license, "ODbL 1.0");
    assert_eq!(provenance.attribution, "© OpenStreetMap contributors");
    assert!(!provenance.official_f1_fia_maps_or_satellite_imagery_used);
    assert!(!provenance.tum_racetrack_database_used);
    assert_eq!(provenance.draft, "data/tracks/drafts/suzuka.json");

    let sources = &provenance.field_sources;
    for key in [
        "centerline",
        "start_finish",
        "sectors",
        "corners",
        "width_profile",
        "elevation_profile",
        "grid_slots",
        "pit_lane",
        "straight_mode_zones",
        "overtake",
        "kerbs",
        "run_off",
        "barriers",
        "track_limit_boundary",
        "racing_line",
        "racing_line_speed_profile",
        "scenery_anchors",
        "features",
    ] {
        let value = sources
            .get(key)
            .unwrap_or_else(|| panic!("missing field source for {key}"));
        assert!(!value.trim().is_empty(), "empty source for {key}");
    }
    assert!(sources["centerline"].contains("OpenStreetMap"));
    assert!(sources["start_finish"].contains("OpenStreetMap"));
    assert!(sources["straight_mode_zones"].contains("sourced"));
    assert!(sources["overtake"].contains("sourced"));
    assert!(sources["features"].contains("OpenStreetMap"));
    for estimated in [
        "width_profile",
        "elevation_profile",
        "grid_slots",
        "kerbs",
        "run_off",
        "barriers",
        "racing_line",
        "racing_line_speed_profile",
        "scenery_anchors",
    ] {
        assert!(
            sources[estimated].contains("estimated"),
            "{estimated} must be labelled estimated: {}",
            sources[estimated]
        );
    }
}

#[test]
fn monza_geometry_uses_x_east_z_north_and_runs_clockwise() {
    let pack = load_monza();
    let geometry = &pack.geometry;

    assert_eq!(geometry.units, "metres");
    assert_eq!(geometry.x_axis, "east");
    assert_eq!(geometry.z_axis, "north");
    assert_eq!(geometry.y_axis, "up");
    assert_eq!(geometry.direction_of_travel, Direction::Clockwise);
    assert!(geometry.signed_area_m2 < -900_000.0);
    assert!(geometry.lateral_convention.contains("positive left"));
    assert!(
        geometry
            .notes
            .iter()
            .any(|note| note.contains("z is north")),
        "geometry notes: {:?}",
        geometry.notes
    );
    assert!((geometry.origin_lat_deg - 45.6189632).abs() < 1e-6);
    assert!((geometry.origin_lon_deg - 9.2811729).abs() < 1e-6);

    // The start/finish line is the first centreline point at the origin.
    assert_eq!(pack.centerline.points[0], [0.0, 0.0]);
    assert_eq!(pack.start_finish.s_m, 0.0);
    assert_eq!(pack.start_finish.x, 0.0);
    assert_eq!(pack.start_finish.z, 0.0);
    let samples = CenterlineSamples::new(&pack.centerline);
    let after_wrap = samples.at_s(samples.length_m());
    assert!(after_wrap.x.abs() < 0.01 && after_wrap.z.abs() < 0.01);
    let (left_width, right_width) = pack
        .width_profile
        .sample(samples.length_m() / 2.0, samples.length_m());
    assert!(left_width > 2.0 && right_width > 2.0);
}

#[test]
fn monza_metadata_covers_every_feature_the_game_needs() {
    let pack = load_monza();
    let length_m = pack.centerline.length_m;

    // Width profile and track-limit boundary.
    assert!(pack.width_profile.anchors.len() >= 8);
    assert_eq!(
        pack.track_limit_boundary.left.len(),
        pack.centerline.points.len()
    );
    assert_eq!(
        pack.track_limit_boundary.right.len(),
        pack.centerline.points.len()
    );
    let mut widths_vary = false;
    let first_width = pack.width_profile.anchors[0].left_m;
    for anchor in &pack.width_profile.anchors {
        assert!(anchor.left_m > 0.0 && anchor.right_m > 0.0);
        widths_vary |= (anchor.left_m - first_width).abs() > 0.1;
    }
    assert!(widths_vary, "the width profile should vary around the lap");

    // Elevation profile: published change about 12.8 m, closed loop.
    let elevation = &pack.elevation_profile;
    assert!((elevation.published_range_m - 12.8).abs() < 0.05);
    assert!((elevation.range_m() - 12.8).abs() < 0.05);
    assert_eq!(elevation.anchors[0].s_m, 0.0);
    let last = &elevation.anchors[elevation.anchors.len() - 1];
    assert!((last.s_m - length_m).abs() < 0.01);
    assert!((last.y_m - elevation.anchors[0].y_m).abs() < 0.01);

    // Three sectors that tile the lap.
    assert_eq!(pack.sectors.len(), SECTOR_COUNT);
    assert_eq!(pack.sectors[0].start_s_m, 0.0);
    for pair in pack.sectors.windows(2) {
        assert_eq!(pair[0].end_s_m, pair[1].start_s_m);
    }
    assert!((pack.sectors[2].end_s_m - length_m).abs() < 0.01);
    for sector in &pack.sectors {
        assert!(sector.end_s_m - sector.start_s_m > 500.0);
    }

    // Named corners covering all eleven turns.
    let labels: Vec<&str> = pack
        .corners
        .iter()
        .map(|corner| corner.turns.as_str())
        .collect();
    for expected in ["T1-2", "T3", "T4-5", "T6", "T7", "T8", "T9-10", "T11"] {
        assert!(
            labels.contains(&expected),
            "missing corner {expected}: {labels:?}"
        );
    }
    assert!(pack.corners.iter().all(|corner| !corner.name.is_empty()));

    // 20 grid slots on the main straight before the line, alternating sides.
    assert_eq!(pack.grid_slots.len(), GRID_SLOT_COUNT);
    assert_eq!(pack.grid_slots.len(), 20);
    for (index, slot) in pack.grid_slots.iter().enumerate() {
        assert_eq!(slot.slot as usize, index + 1);
        assert!(slot.s_m > 0.0 && slot.s_m < length_m);
        assert!(
            slot.s_m > 5400.0 && slot.s_m < length_m,
            "slot {} is off the main straight",
            slot.slot
        );
        if index > 0 {
            assert!(slot.s_m < pack.grid_slots[index - 1].s_m);
            assert!(slot.lateral_m * pack.grid_slots[index - 1].lateral_m < 0.0);
        }
    }

    // Pit lane: entry, exit, lane, 20 boxes and the 80 km/h limit.
    let pit = &pack.pit_lane;
    assert_eq!(pit.speed_limit_kmh, 80.0);
    assert_eq!(pit.side, Side::Left);
    assert_eq!(pit.boxes.len(), PIT_BOX_COUNT);
    assert_eq!(pit.boxes.len(), 20);
    assert!(pit.entry_s_m > length_m - 600.0 && pit.entry_s_m < length_m);
    assert!(pit.exit_s_m > 0.0 && pit.exit_s_m < 600.0);
    assert!(pit.lane_offset_m > 7.5);
    assert!(pit.path.len() >= 20);
    for (index, pit_box) in pit.boxes.iter().enumerate() {
        assert_eq!(pit_box.slot as usize, index + 1);
        assert!(pit_box.s_m > pit.entry_s_m && pit_box.s_m < length_m);
        if index > 0 {
            assert!(pit_box.s_m > pit.boxes[index - 1].s_m);
        }
    }

    // Kerbs, run-off and barriers.
    assert!(pack.kerbs.len() >= 8);
    assert!(pack.kerbs.iter().any(|kerb| kerb.side == Side::Left));
    assert!(pack.kerbs.iter().any(|kerb| kerb.side == Side::Right));
    assert!(pack.kerbs.iter().all(|kerb| kerb.width_m >= 1.0));
    assert!(pack.run_off.len() >= 4);
    assert!(
        pack.run_off
            .iter()
            .any(|area| area.surface == engine::track::RunOffSurface::Gravel)
    );
    assert!(
        pack.run_off
            .iter()
            .any(|area| area.surface == engine::track::RunOffSurface::Asphalt)
    );
    for side in [Side::Left, Side::Right] {
        let mut covered_to = 0.0;
        let mut count = 0;
        for barrier in pack.barriers.iter().filter(|barrier| barrier.side == side) {
            assert!((barrier.start_s_m - covered_to).abs() < 0.01);
            assert!(barrier.end_s_m > barrier.start_s_m);
            covered_to = barrier.end_s_m;
            count += 1;
        }
        assert!(
            count >= 10,
            "{side:?} should have a full set of barrier segments"
        );
        assert!((covered_to - length_m).abs() < 0.01);
        assert!(
            pack.barriers
                .iter()
                .any(|barrier| barrier.side == side && barrier.kind == BarrierKind::Guardrail)
        );
    }

    // Scenery anchors for the 3D view, and no bridge or tunnel at Monza.
    assert!(pack.scenery_anchors.len() >= 20);
    assert!(
        pack.scenery_anchors
            .iter()
            .any(|anchor| anchor.kind == SceneryKind::Grandstand)
    );
    assert!(
        pack.scenery_anchors
            .iter()
            .any(|anchor| anchor.kind == SceneryKind::PitBuilding)
    );
    assert!(
        pack.scenery_anchors
            .iter()
            .any(|anchor| anchor.kind == SceneryKind::StartGantry)
    );
    assert!(pack.features.bridges.is_empty());
    assert!(pack.features.tunnels.is_empty());
}

#[test]
fn monza_has_four_straight_mode_zones_and_overtake_around_turn_11() {
    let pack = load_monza();
    let length_m = pack.centerline.length_m;

    let zones = &pack.straight_mode_zones;
    assert_eq!(zones.len(), 4);
    let names: Vec<&str> = zones.iter().map(|zone| zone.name.as_str()).collect();
    assert_eq!(names, ["t3_t4", "t7_t8", "t10_t11", "start_finish"]);

    let zone = |name: &str| {
        zones
            .iter()
            .find(|zone| zone.name == name)
            .unwrap_or_else(|| panic!("missing Straight Mode zone {name}"))
    };
    let start_finish = zone("start_finish");
    assert!(
        start_finish.start_s_m > start_finish.end_s_m,
        "the start/finish zone must wrap past the start/finish line"
    );
    assert!(start_finish.start_s_m <= 5260.0);
    assert!(start_finish.end_s_m <= 595.0);

    let t3_t4 = zone("t3_t4");
    let t7_t8 = zone("t7_t8");
    let t10_t11 = zone("t10_t11");
    for zone in [t3_t4, t7_t8, t10_t11] {
        assert!(zone.start_s_m < zone.end_s_m);
        assert!(
            zone.end_s_m - zone.start_s_m > 300.0,
            "{} is too short",
            zone.name
        );
    }
    // Zones sit on the straights between the named corners.
    let corner = |turns: &str| {
        pack.corners
            .iter()
            .find(|corner| corner.turns == turns)
            .unwrap_or_else(|| panic!("missing corner {turns}"))
    };
    assert_eq!(t3_t4.start_s_m, corner("T3").exit_s_m);
    assert!(t3_t4.end_s_m <= corner("T4-5").entry_s_m);
    assert_eq!(t7_t8.start_s_m, corner("T7").exit_s_m);
    assert!(t7_t8.end_s_m <= corner("T9-10").entry_s_m);
    assert_eq!(t10_t11.start_s_m, corner("T9-10").exit_s_m);
    assert!(t10_t11.end_s_m <= corner("T11").entry_s_m);
    assert_eq!(start_finish.start_s_m, corner("T11").exit_s_m);

    // Overtake detection before Turn 11, activation on the exit of Turn 11.
    let turn_11 = corner("T11");
    assert_eq!(pack.overtake.len(), 1);
    let overtake = &pack.overtake[0];
    assert!(
        overtake.detection_s_m < turn_11.entry_s_m,
        "detection {} m should come before Turn 11 entry {} m",
        overtake.detection_s_m,
        turn_11.entry_s_m
    );
    assert!(
        turn_11.entry_s_m - overtake.detection_s_m < 120.0,
        "detection should sit just before Turn 11"
    );
    assert!(
        overtake.detection_s_m >= t10_t11.start_s_m && overtake.detection_s_m <= t10_t11.end_s_m,
        "detection should sit on the T10–11 straight"
    );
    assert_eq!(overtake.activation_s_m, turn_11.exit_s_m);
    assert!(overtake.activation_s_m > overtake.detection_s_m);
    assert!(overtake.activation_s_m < length_m);
}

#[test]
fn monza_racing_line_and_speed_profile_are_usable_by_the_ai() {
    let pack = load_monza();
    let line = &pack.racing_line;
    let count = pack.centerline.points.len();
    let length_m = pack.centerline.length_m;
    let samples = CenterlineSamples::new(&pack.centerline);

    assert!(!line.method.is_empty());
    assert!(line.source.starts_with("estimated"));
    assert_eq!(line.offset_m.len(), count);
    assert_eq!(line.speed_kmh.len(), count);

    let mut widest_left = f64::NEG_INFINITY;
    let mut widest_right = f64::INFINITY;
    for (index, frame) in samples.frames().iter().enumerate() {
        let (left_width, right_width) = pack.width_profile.sample(frame.s_m, length_m);
        let offset = line.offset_m[index];
        assert!(
            offset <= left_width - line.lateral_margin_m + 0.01
                && offset >= -(right_width - line.lateral_margin_m) - 0.01,
            "racing line offset {offset:.2} m leaves the corridor at s = {:.1} m",
            frame.s_m
        );
        widest_left = widest_left.max(offset);
        widest_right = widest_right.min(offset);
        assert!(line.speed_kmh[index] > 20.0 && line.speed_kmh[index] <= 400.0);
    }
    assert!(
        widest_left > 3.0 && widest_right < -3.0,
        "the racing line should use the track width (left {widest_left:.2}, right {widest_right:.2})"
    );

    let slowest = line.speed_kmh.iter().copied().fold(f64::INFINITY, f64::min);
    let fastest = line
        .speed_kmh
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(
        (50.0..=120.0).contains(&slowest),
        "slowest speed {slowest:.1} km/h"
    );
    assert!(
        (300.0..=350.0).contains(&fastest),
        "top speed {fastest:.1} km/h"
    );
    let model = &line.speed_model;
    assert!(model.max_lateral_accel_mps2 > 0.0);
    assert!(model.max_braking_decel_mps2 > 0.0);
    assert!(model.max_accel_mps2 > 0.0);
    assert!((model.top_speed_kmh - fastest).abs() < 0.01);
    assert!(
        (60.0..=110.0).contains(&model.estimated_lap_time_s),
        "estimated lap time {:.2} s",
        model.estimated_lap_time_s
    );

    // A speed profile that is not derived from the line (all one speed) is
    // rejected: the lap time no longer matches.
    let mut pack = load_monza();
    pack.racing_line.speed_kmh.fill(200.0);
    let problems = pack.validate().unwrap_err();
    assert!(
        joint(&problems).contains("estimated_lap_time_s"),
        "{problems:?}"
    );
}

#[test]
fn monza_provenance_records_odbl_and_no_official_sources() {
    let pack = load_monza();
    let provenance = &pack.provenance;

    assert_eq!(provenance.source, "OpenStreetMap");
    assert!(
        provenance
            .source_url
            .contains("openstreetmap.org/relation/284565")
    );
    assert!(provenance.queried_via.contains("Overpass"));
    assert_eq!(provenance.osm_base_timestamp, "2026-12-17T08:39:16Z");
    assert_eq!(provenance.license, "ODbL 1.0");
    assert!(
        provenance
            .license_url
            .contains("opendatacommons.org/licenses/odbl")
    );
    assert_eq!(provenance.attribution, "© OpenStreetMap contributors");
    assert!(!provenance.official_f1_fia_maps_or_satellite_imagery_used);
    assert!(!provenance.tum_racetrack_database_used);
    assert!(provenance.tum_license.is_none());
    assert!(provenance.tum_attribution.is_none());
    assert!(provenance.importer.starts_with("track-import"));
    assert!(provenance.authoring_tool.starts_with("track-author"));
    assert_eq!(provenance.draft, "data/tracks/drafts/monza.json");

    let sources = &provenance.field_sources;
    for key in [
        "centerline",
        "start_finish",
        "sectors",
        "corners",
        "width_profile",
        "elevation_profile",
        "grid_slots",
        "pit_lane",
        "straight_mode_zones",
        "overtake",
        "kerbs",
        "run_off",
        "barriers",
        "track_limit_boundary",
        "racing_line",
        "racing_line_speed_profile",
        "scenery_anchors",
        "features",
    ] {
        let value = sources
            .get(key)
            .unwrap_or_else(|| panic!("missing field source for {key}"));
        assert!(!value.trim().is_empty(), "empty source for {key}");
    }
    assert!(sources["centerline"].contains("OpenStreetMap"));
    assert!(sources["start_finish"].contains("OpenStreetMap"));
    assert!(sources["straight_mode_zones"].contains("sourced"));
    assert!(sources["overtake"].contains("sourced"));
    for estimated in [
        "width_profile",
        "elevation_profile",
        "grid_slots",
        "pit_lane",
        "kerbs",
        "run_off",
        "barriers",
        "racing_line",
        "racing_line_speed_profile",
        "scenery_anchors",
    ] {
        assert!(
            sources[estimated].contains("estimated"),
            "{estimated} must be labelled estimated: {}",
            sources[estimated]
        );
    }

    // Official maps, missing attribution and uncredited TUM data are rejected.
    let mut pack = load_monza();
    pack.provenance
        .official_f1_fia_maps_or_satellite_imagery_used = true;
    assert!(joint(&pack.validate().unwrap_err()).contains("not allowed"));

    let mut pack = load_monza();
    pack.provenance.attribution.clear();
    assert!(joint(&pack.validate().unwrap_err()).contains("attribution"));

    let mut pack = load_monza();
    pack.provenance.tum_racetrack_database_used = true;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("TUM") && problems.contains("LGPL-3.0"),
        "{problems}"
    );
    pack.provenance.tum_license = Some("LGPL-3.0".to_string());
    pack.provenance.tum_attribution = Some("TUM racetrack database".to_string());
    assert_eq!(pack.validate(), Ok(()));
}

#[test]
fn cota_lap_length_sits_within_the_tighter_half_percent_target() {
    let pack = load_cota();

    assert_eq!(pack.circuit, "cota");
    assert_eq!(pack.name, "Circuit of the Americas");
    assert_eq!(pack.format, "130r.track-pack/1");
    assert_eq!(pack.official_length_m, 5513.0);

    let delta_pct =
        (pack.centerline.length_m - pack.official_length_m).abs() / pack.official_length_m * 100.0;
    assert!(
        delta_pct <= LENGTH_TARGET_PCT,
        "COTA is {delta_pct:.3} % from the official 5.513 km; target is within {LENGTH_TARGET_PCT} %"
    );
    assert!(
        delta_pct > 0.1,
        "the draft centreline is 0.22 % short of 5.513 km"
    );
    assert!(pack.centerline.closed);
    assert_eq!(pack.centerline.points.len(), 1375);
    let samples = CenterlineSamples::new(&pack.centerline);
    for frame in samples.frames() {
        let next = samples.at_s(frame.s_m + 4.0);
        let gap = (next.x - frame.x).hypot(next.z - frame.z);
        assert!(
            (2.5..=5.0).contains(&gap),
            "centreline spacing near s = {} m is {gap:.2} m",
            frame.s_m
        );
    }
}

#[test]
fn cota_geometry_runs_counter_clockwise_and_confirms_the_start_finish() {
    let pack = load_cota();
    let geometry = &pack.geometry;

    assert_eq!(geometry.units, "metres");
    assert_eq!(geometry.x_axis, "east");
    assert_eq!(geometry.z_axis, "north");
    assert_eq!(geometry.y_axis, "up");
    assert_eq!(geometry.direction_of_travel, Direction::CounterClockwise);
    assert!(
        geometry.signed_area_m2 > 400_000.0,
        "signed area {}",
        geometry.signed_area_m2
    );
    assert!(geometry.lateral_convention.contains("positive left"));
    assert!(
        geometry
            .notes
            .iter()
            .any(|note| note.contains("z is north")),
        "geometry notes: {:?}",
        geometry.notes
    );
    assert!(
        geometry
            .notes
            .iter()
            .any(|note| note.to_lowercase().contains("short course")),
        "geometry notes should record the excluded ways: {:?}",
        geometry.notes
    );
    assert!((geometry.origin_lat_deg - 30.1318909).abs() < 1e-6);
    assert!((geometry.origin_lon_deg - -97.639826).abs() < 1e-6);

    // The start/finish line is confirmed at the draft point, the middle of the
    // main straight: point 0, s = 0, heading southeast down the straight.
    assert_eq!(pack.centerline.points[0], [0.0, 0.0]);
    assert_eq!(pack.start_finish.s_m, 0.0);
    assert_eq!(pack.start_finish.x, 0.0);
    assert_eq!(pack.start_finish.z, 0.0);
    assert!(
        (pack.start_finish.heading_deg - -37.96).abs() < 0.05,
        "start heading {}",
        pack.start_finish.heading_deg
    );
    // The first 250 m and the last 250 m run straight along the same heading.
    let samples = CenterlineSamples::new(&pack.centerline);
    for s_m in [150.0, samples.length_m() - 150.0] {
        let frame = samples.at_s(s_m);
        assert!((frame.tangent_x - 0.788).abs() < 0.01, "s = {s_m} m");
        assert!((frame.tangent_z - -0.616).abs() < 0.01, "s = {s_m} m");
    }
}

#[test]
fn cota_metadata_covers_every_feature_the_game_needs() {
    let pack = load_cota();
    let length_m = pack.centerline.length_m;

    // Width profile spans about 12.8–15.9 m total and the boundary is derived.
    assert!(pack.width_profile.anchors.len() >= 12);
    let mut narrowest = f64::INFINITY;
    let mut widest: f64 = 0.0;
    for anchor in &pack.width_profile.anchors {
        assert!(anchor.left_m > 0.0 && anchor.right_m > 0.0);
        let total = anchor.left_m + anchor.right_m;
        narrowest = narrowest.min(total);
        widest = widest.max(total);
    }
    assert!(
        (narrowest - 12.8).abs() < 0.05 && (widest - 15.9).abs() < 0.05,
        "track width range {narrowest:.2}-{widest:.2} m"
    );
    assert_eq!(
        pack.track_limit_boundary.left.len(),
        pack.centerline.points.len()
    );
    assert_eq!(
        pack.track_limit_boundary.right.len(),
        pack.centerline.points.len()
    );

    // Elevation: 40 m published range, Turn 1 crest, low point at Turn 12.
    let elevation = &pack.elevation_profile;
    assert!((elevation.published_range_m - 40.0).abs() < 0.05);
    assert!((elevation.range_m() - 40.0).abs() < 0.05);
    assert_eq!(elevation.anchors[0].s_m, 0.0);
    let last = &elevation.anchors[elevation.anchors.len() - 1];
    assert!((last.s_m - length_m).abs() < 0.01);
    assert!((last.y_m - elevation.anchors[0].y_m).abs() < 0.01);
    let height_at = |s_m: f64| {
        let window = elevation
            .anchors
            .windows(2)
            .find(|pair| s_m >= pair[0].s_m && s_m <= pair[1].s_m)
            .expect("station between two elevation anchors");
        let t = (s_m - window[0].s_m) / (window[1].s_m - window[0].s_m);
        window[0].y_m + (window[1].y_m - window[0].y_m) * t
    };
    let start = height_at(0.0);
    let turn_1 = height_at(360.0);
    let turn_12 = height_at(3484.0);
    assert!(
        turn_1 - start > 15.0,
        "Turn 1 should climb from the start line: start {start:.1} m, Turn 1 {turn_1:.1} m"
    );
    assert!(turn_1 - turn_12 > 35.0, "the Esses should drop to Turn 12");
    for window in elevation.anchors.windows(2) {
        assert!(window[1].s_m > window[0].s_m);
    }

    // Three sectors that tile the lap.
    assert_eq!(pack.sectors.len(), SECTOR_COUNT);
    assert_eq!(pack.sectors[0].start_s_m, 0.0);
    for pair in pack.sectors.windows(2) {
        assert_eq!(pair[0].end_s_m, pair[1].start_s_m);
    }
    assert!((pack.sectors[2].end_s_m - length_m).abs() < 0.01);
    for sector in &pack.sectors {
        assert!(sector.end_s_m - sector.start_s_m > 1000.0);
    }

    // Named corners covering all twenty turns in order.
    let labels: Vec<&str> = pack
        .corners
        .iter()
        .map(|corner| corner.turns.as_str())
        .collect();
    for turn in 1..=20 {
        let expected = format!("T{turn}");
        assert!(
            labels.contains(&expected.as_str()),
            "missing corner {expected}: {labels:?}"
        );
    }
    assert!(pack.corners.iter().all(|corner| !corner.name.is_empty()));
    for pair in pack.corners.windows(2) {
        assert!(pair[1].entry_s_m >= pair[0].exit_s_m);
    }

    // 20 grid slots on the main straight before the line, alternating sides.
    assert_eq!(pack.grid_slots.len(), GRID_SLOT_COUNT);
    for (index, slot) in pack.grid_slots.iter().enumerate() {
        assert_eq!(slot.slot as usize, index + 1);
        assert!(
            slot.s_m > 5300.0 && slot.s_m < length_m,
            "slot {} is off the main straight",
            slot.slot
        );
        if index > 0 {
            assert!(slot.s_m < pack.grid_slots[index - 1].s_m);
            assert!(slot.lateral_m * pack.grid_slots[index - 1].lateral_m < 0.0);
        }
    }

    // Pit lane on the left of the main straight, wrapping past the line: 20
    // boxes and the 80 km/h limit.
    let pit = &pack.pit_lane;
    assert_eq!(pit.speed_limit_kmh, 80.0);
    assert_eq!(pit.side, Side::Left);
    assert_eq!(pit.boxes.len(), PIT_BOX_COUNT);
    assert!(pit.entry_s_m > 5100.0 && pit.entry_s_m < length_m);
    assert!(pit.exit_s_m > 0.0 && pit.exit_s_m < 400.0);
    assert!(pit.exit_s_m < pit.entry_s_m);
    assert!(pit.lane_offset_m > 8.0);
    assert!(pit.path.len() >= 30);
    for (index, pit_box) in pit.boxes.iter().enumerate() {
        assert_eq!(pit_box.slot as usize, index + 1);
        assert!(pit_box.s_m > pit.entry_s_m && pit_box.s_m < length_m);
        if index > 0 {
            assert!(pit_box.s_m > pit.boxes[index - 1].s_m);
        }
    }

    // Kerbs on both sides, run-off in asphalt and gravel, lap-covering barriers.
    assert!(pack.kerbs.len() >= 30);
    assert!(pack.kerbs.iter().any(|kerb| kerb.side == Side::Left));
    assert!(pack.kerbs.iter().any(|kerb| kerb.side == Side::Right));
    assert!(pack.run_off.len() >= 12);
    assert!(
        pack.run_off
            .iter()
            .any(|area| area.surface == engine::track::RunOffSurface::Gravel)
    );
    assert!(
        pack.run_off
            .iter()
            .any(|area| area.surface == engine::track::RunOffSurface::Asphalt)
    );
    for side in [Side::Left, Side::Right] {
        let mut covered_to = 0.0;
        let mut count = 0;
        for barrier in pack.barriers.iter().filter(|barrier| barrier.side == side) {
            assert!((barrier.start_s_m - covered_to).abs() < 0.01);
            assert!(barrier.end_s_m > barrier.start_s_m);
            covered_to = barrier.end_s_m;
            count += 1;
        }
        assert!(count >= 20, "{side:?} should have a full set of barriers");
        assert!((covered_to - length_m).abs() < 0.01);
        assert!(
            pack.barriers
                .iter()
                .any(|barrier| barrier.side == side && barrier.kind == BarrierKind::Guardrail)
        );
    }
    assert!(
        pack.barriers
            .iter()
            .any(|barrier| barrier.kind == BarrierKind::PitWall)
    );

    // Scenery anchors include the Turn 1 hill, the Esses, the stadium and a
    // tower; COTA's main loop has no bridge or tunnel.
    assert!(pack.scenery_anchors.len() >= 24);
    for kind in [
        SceneryKind::Grandstand,
        SceneryKind::PitBuilding,
        SceneryKind::StartGantry,
        SceneryKind::TreeCluster,
        SceneryKind::MarshalPost,
        SceneryKind::BigScreen,
        SceneryKind::Tower,
    ] {
        assert!(
            pack.scenery_anchors
                .iter()
                .any(|anchor| anchor.kind == kind),
            "missing scenery anchor of kind {kind:?}"
        );
    }
    let labels: Vec<&str> = pack
        .scenery_anchors
        .iter()
        .map(|anchor| anchor.label.as_str())
        .collect();
    for expected in [
        "turn_1_hill_grandstand",
        "esses_grandstand_1",
        "esses_grandstand_2",
        "observation_tower",
        "stadium_grandstand_1",
    ] {
        assert!(
            labels.contains(&expected),
            "missing scenery anchor {expected}"
        );
    }
    assert!(pack.features.bridges.is_empty());
    assert!(pack.features.tunnels.is_empty());
}

#[test]
fn cota_has_two_straight_mode_zones_and_overtake_out_of_turn_20() {
    let pack = load_cota();
    let length_m = pack.centerline.length_m;

    let zones = &pack.straight_mode_zones;
    assert_eq!(zones.len(), 2);
    let names: Vec<&str> = zones.iter().map(|zone| zone.name.as_str()).collect();
    assert_eq!(names, ["t11_t12", "start_finish"]);

    let corner = |turns: &str| {
        pack.corners
            .iter()
            .find(|corner| corner.turns == turns)
            .unwrap_or_else(|| panic!("missing corner {turns}"))
    };
    let turn_11 = corner("T11");
    let turn_12 = corner("T12");
    let turn_20 = corner("T20");
    let turn_1 = corner("T1");

    let t11_t12 = &zones[0];
    assert!(t11_t12.start_s_m > turn_11.exit_s_m);
    assert!(t11_t12.end_s_m < turn_12.entry_s_m);
    assert!(
        t11_t12.end_s_m - t11_t12.start_s_m > 900.0,
        "the T11–12 zone should cover the long back straight"
    );

    let start_finish = &zones[1];
    assert!(
        start_finish.start_s_m > start_finish.end_s_m,
        "the start/finish zone must wrap past the start/finish line"
    );
    assert!(start_finish.start_s_m > turn_20.exit_s_m);
    assert!(start_finish.start_s_m < length_m);
    assert!(start_finish.end_s_m < turn_1.entry_s_m);
    assert!(
        pack.straight_mode_zones
            .iter()
            .all(|zone| zone.name != "t1_t2"),
        "COTA has only the two 2026 zones"
    );

    // Overtake detection out of Turn 20, activation on the start/finish line.
    assert_eq!(pack.overtake.len(), 1);
    let overtake = &pack.overtake[0];
    assert!(
        overtake.detection_s_m > turn_20.exit_s_m && overtake.detection_s_m < length_m,
        "detection {} m should sit after Turn 20 exit {} m",
        overtake.detection_s_m,
        turn_20.exit_s_m
    );
    assert!(
        overtake.detection_s_m - turn_20.exit_s_m < 150.0,
        "detection should sit just out of Turn 20"
    );
    assert_eq!(overtake.activation_s_m, 0.0);
    assert_eq!(overtake.activation_x, 0.0);
    assert_eq!(overtake.activation_z, 0.0);
}

#[test]
fn cota_racing_line_and_speed_profile_are_usable_by_the_ai() {
    let pack = load_cota();
    let line = &pack.racing_line;
    let count = pack.centerline.points.len();
    let length_m = pack.centerline.length_m;
    let samples = CenterlineSamples::new(&pack.centerline);

    assert!(!line.method.is_empty());
    assert!(line.source.starts_with("estimated"));
    assert_eq!(line.offset_m.len(), count);
    assert_eq!(line.speed_kmh.len(), count);

    let mut widest_left = f64::NEG_INFINITY;
    let mut widest_right = f64::INFINITY;
    for (index, frame) in samples.frames().iter().enumerate() {
        let (left_width, right_width) = pack.width_profile.sample(frame.s_m, length_m);
        let offset = line.offset_m[index];
        assert!(
            offset <= left_width - line.lateral_margin_m + 0.01
                && offset >= -(right_width - line.lateral_margin_m) - 0.01,
            "racing line offset {offset:.2} m leaves the corridor at s = {:.1} m",
            frame.s_m
        );
        widest_left = widest_left.max(offset);
        widest_right = widest_right.min(offset);
        assert!(line.speed_kmh[index] > 20.0 && line.speed_kmh[index] <= 400.0);
    }
    assert!(
        widest_left > 3.0 && widest_right < -3.0,
        "the racing line should use the track width (left {widest_left:.2}, right {widest_right:.2})"
    );

    let slowest = line.speed_kmh.iter().copied().fold(f64::INFINITY, f64::min);
    let fastest = line
        .speed_kmh
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(
        (45.0..=100.0).contains(&slowest),
        "slowest speed {slowest:.1} km/h"
    );
    assert!(
        (300.0..=350.0).contains(&fastest),
        "top speed {fastest:.1} km/h"
    );
    let model = &line.speed_model;
    assert!(model.max_lateral_accel_mps2 > 0.0);
    assert!(model.max_braking_decel_mps2 > 0.0);
    assert!(model.max_accel_mps2 > 0.0);
    assert!((model.top_speed_kmh - fastest).abs() < 0.01);
    assert!(
        (85.0..=115.0).contains(&model.estimated_lap_time_s),
        "estimated lap time {:.2} s",
        model.estimated_lap_time_s
    );

    // A speed profile that is not derived from the line (all one speed) is
    // rejected: the lap time no longer matches.
    let mut pack = load_cota();
    pack.racing_line.speed_kmh.fill(200.0);
    let problems = pack.validate().unwrap_err();
    assert!(
        joint(&problems).contains("estimated_lap_time_s"),
        "{problems:?}"
    );
}

#[test]
fn cota_provenance_records_odbl_and_no_official_sources() {
    let pack = load_cota();
    let provenance = &pack.provenance;

    assert_eq!(provenance.source, "OpenStreetMap");
    assert!(
        provenance
            .source_url
            .contains("openstreetmap.org/way/118258939")
    );
    assert!(provenance.queried_via.contains("Overpass"));
    assert_eq!(provenance.osm_base_timestamp, "2026-12-17T08:40:21Z");
    assert_eq!(provenance.license, "ODbL 1.0");
    assert!(
        provenance
            .license_url
            .contains("opendatacommons.org/licenses/odbl")
    );
    assert_eq!(provenance.attribution, "© OpenStreetMap contributors");
    assert!(!provenance.official_f1_fia_maps_or_satellite_imagery_used);
    assert!(!provenance.tum_racetrack_database_used);
    assert!(provenance.tum_license.is_none());
    assert!(provenance.tum_attribution.is_none());
    assert!(provenance.importer.starts_with("track-import"));
    assert!(provenance.authoring_tool.starts_with("track-author"));
    assert_eq!(provenance.draft, "data/tracks/drafts/cota.json");

    let sources = &provenance.field_sources;
    for key in [
        "centerline",
        "start_finish",
        "sectors",
        "corners",
        "width_profile",
        "elevation_profile",
        "grid_slots",
        "pit_lane",
        "straight_mode_zones",
        "overtake",
        "kerbs",
        "run_off",
        "barriers",
        "track_limit_boundary",
        "racing_line",
        "racing_line_speed_profile",
        "scenery_anchors",
        "features",
    ] {
        let value = sources
            .get(key)
            .unwrap_or_else(|| panic!("missing field source for {key}"));
        assert!(!value.trim().is_empty(), "empty source for {key}");
    }
    assert!(sources["centerline"].contains("OpenStreetMap"));
    assert!(sources["centerline"].contains("excluded"));
    assert!(sources["start_finish"].contains("confirmed"));
    assert!(sources["straight_mode_zones"].contains("sourced"));
    assert!(sources["overtake"].contains("sourced"));
    for estimated in [
        "width_profile",
        "elevation_profile",
        "grid_slots",
        "pit_lane",
        "kerbs",
        "run_off",
        "barriers",
        "racing_line",
        "racing_line_speed_profile",
        "scenery_anchors",
    ] {
        assert!(
            sources[estimated].contains("estimated"),
            "{estimated} must be labelled estimated: {}",
            sources[estimated]
        );
    }
}

#[test]
fn input_log_round_trips_the_cota_track_id() {
    use engine::log::TrackId;

    assert_eq!(TrackId::Cota.label(), "cota");
    assert_eq!(TrackId::Cota.as_u8(), 3);
    assert_eq!(TrackId::from_u8(3), Some(TrackId::Cota));
    assert_eq!(TrackId::from_u8(5), Some(TrackId::Monaco));
    assert_eq!(TrackId::from_u8(6), None);
    let log = engine::InputLog {
        preset: engine::Preset::Advanced,
        calibration: engine::SteeringCalibration::X,
        substeps: engine::sim::DEFAULT_SUBSTEPS,
        seed: 130,
        track: TrackId::Cota,
        weather: engine::WeatherPreset::Dry,
        compound: engine::Compound::Medium,
        actions: vec![engine::ActionState::default().with(engine::ActionState::THROTTLE, true); 32],
    };
    let decoded = engine::InputLog::from_bytes(&log.to_bytes()).expect("COTA log decodes");
    assert_eq!(decoded.track, TrackId::Cota);
    assert_eq!(decoded, log);
}

#[test]
fn validator_rejects_an_unclosed_centerline() {
    let mut pack = load_monza();
    pack.centerline.closed = false;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("not closed"), "{problems}");

    // A large gap between the last point and the first breaks closure.
    let mut pack = load_monza();
    pack.centerline
        .points
        .truncate(pack.centerline.points.len() - 10);
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("not closed") && problems.contains("closing segment"),
        "{problems}"
    );

    // Repeating the first point at the end is not a closed 2–5 m resampling.
    let mut pack = load_monza();
    let first = pack.centerline.points[0];
    pack.centerline.points.push(first);
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("not closed"), "{problems}");

    // A spacing jump on an ordinary segment is reported with its indices.
    let mut pack = load_monza();
    pack.centerline.points.remove(100);
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("spacing between points"), "{problems}");
}

#[test]
fn validator_rejects_a_lap_length_outside_tolerance() {
    // 1.2 % off is rejected; 0.9 % off passes the ±1 % gate.
    let mut pack = load_monza();
    let length_m = pack.centerline.length_m;
    pack.official_length_m = length_m / 1.012;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("lap length") && problems.contains("outside tolerance"),
        "{problems}"
    );
    assert!(
        problems.contains(&format!("±{LENGTH_TOLERANCE_PCT:.1} %")),
        "{problems}"
    );

    pack.official_length_m = length_m / 0.988;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("outside tolerance"), "{problems}");

    pack.official_length_m = length_m / 1.009;
    assert_eq!(pack.validate(), Ok(()));

    // The stored length must match the point geometry.
    let mut pack = load_monza();
    pack.centerline.length_m += 1.0;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("does not match the point geometry"),
        "{problems}"
    );
}

#[test]
fn validator_rejects_missing_metadata() {
    // A missing section is rejected by the loader with the field name.
    let raw = fs::read_to_string(monza_path()).expect("read Monza pack");
    let mut value: serde_json::Value = serde_json::from_str(&raw).expect("parse Monza pack");
    let object = value.as_object_mut().expect("pack is a JSON object");
    object.remove("pit_lane");
    let temp = TempDir::new("missing-field");
    let path = temp.path().join("monza.json");
    fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
    let err = TrackPack::load(&path).unwrap_err();
    assert!(matches!(err, TrackError::Invalid { .. }), "got {err:?}");
    let message = err.to_string();
    assert!(message.contains("missing field `pit_lane`"), "{message}");

    // Emptying required metadata is caught by the validator.
    let mut pack = load_monza();
    pack.grid_slots.truncate(19);
    assert!(joint(&pack.validate().unwrap_err()).contains("grid_slots must contain 20"));

    let mut pack = load_monza();
    pack.pit_lane.boxes.truncate(19);
    assert!(joint(&pack.validate().unwrap_err()).contains("pit_lane.boxes must contain 20"));

    // An empty Straight Mode zone list is valid (Monaco ships none); any
    // other missing section is still rejected below.
    let mut pack = load_monza();
    pack.straight_mode_zones.clear();
    assert_eq!(pack.validate(), Ok(()));

    let mut pack = load_monza();
    pack.overtake.clear();
    assert!(joint(&pack.validate().unwrap_err()).contains("overtake is empty"));

    let mut pack = load_monza();
    pack.kerbs.clear();
    assert!(joint(&pack.validate().unwrap_err()).contains("kerbs is empty"));

    let mut pack = load_monza();
    pack.run_off.clear();
    assert!(joint(&pack.validate().unwrap_err()).contains("run_off is empty"));

    let mut pack = load_monza();
    pack.barriers.clear();
    assert!(joint(&pack.validate().unwrap_err()).contains("barriers is empty"));

    let mut pack = load_monza();
    pack.scenery_anchors.clear();
    assert!(joint(&pack.validate().unwrap_err()).contains("scenery_anchors is empty"));

    let mut pack = load_monza();
    pack.width_profile.anchors.clear();
    assert!(joint(&pack.validate().unwrap_err()).contains("width_profile.anchors is empty"));

    let mut pack = load_monza();
    pack.elevation_profile.anchors.clear();
    assert!(joint(&pack.validate().unwrap_err()).contains("elevation_profile"));

    let mut pack = load_monza();
    pack.sectors.pop();
    assert!(joint(&pack.validate().unwrap_err()).contains("sectors must contain 3"));

    let mut pack = load_monza();
    pack.corners.clear();
    assert!(joint(&pack.validate().unwrap_err()).contains("corners is empty"));

    let mut pack = load_monza();
    pack.racing_line.offset_m.truncate(10);
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("racing_line") && problems.contains("one offset and one speed"),
        "{problems}"
    );

    let mut pack = load_monza();
    pack.provenance.field_sources.clear();
    assert!(joint(&pack.validate().unwrap_err()).contains("field_sources is empty"));

    let mut pack = load_monza();
    pack.geometry.notes.clear();
    assert!(joint(&pack.validate().unwrap_err()).contains("geometry.notes"));

    let mut pack = load_monza();
    pack.track_limit_boundary.left.pop();
    assert!(joint(&pack.validate().unwrap_err()).contains("track_limit_boundary"));
}

#[test]
fn validator_rejects_unordered_zones() {
    // Straight Mode zones must be listed in ascending start order.
    let mut pack = load_monza();
    pack.straight_mode_zones.swap(0, 1);
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("straight_mode_zones are not ordered"),
        "{problems}"
    );

    // Sectors must be numbered and placed in lap order.
    let mut pack = load_monza();
    pack.sectors.swap(0, 1);
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("sectors are not ordered"), "{problems}");

    // Overtake detection pairs must be listed in ascending station order.
    let mut pack = load_buddh();
    pack.overtake.swap(0, 1);
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("overtake points are not ordered"),
        "{problems}"
    );

    // Kerbs on the same side must be ordered by station.
    let mut pack = load_monza();
    let first_right = pack
        .kerbs
        .iter()
        .position(|kerb| kerb.side == Side::Right)
        .unwrap();
    let second_right = pack
        .kerbs
        .iter()
        .skip(first_right + 1)
        .position(|kerb| kerb.side == Side::Right)
        .unwrap()
        + first_right
        + 1;
    pack.kerbs.swap(first_right, second_right);
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("kerbs on the right side are not ordered"),
        "{problems}"
    );

    // Corners must follow one another around the lap.
    let mut pack = load_monza();
    pack.corners.swap(0, 1);
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("corners are not ordered"), "{problems}");

    // Barriers on each side must be listed in order.
    let mut pack = load_monza();
    let first_left = pack
        .barriers
        .iter()
        .position(|barrier| barrier.side == Side::Left)
        .unwrap();
    let second_left = pack
        .barriers
        .iter()
        .skip(first_left + 1)
        .position(|barrier| barrier.side == Side::Left)
        .unwrap()
        + first_left
        + 1;
    pack.barriers.swap(first_left, second_left);
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("barriers on left are not ordered"),
        "{problems}"
    );
}

#[test]
fn validator_rejects_overlapping_or_gapped_zones() {
    // Two non-wrapping Straight Mode zones overlap.
    let mut pack = load_monza();
    let t3_t4 = pack
        .straight_mode_zones
        .iter_mut()
        .find(|zone| zone.name == "t3_t4")
        .unwrap();
    t3_t4.end_s_m = 2650.0;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("straight_mode_zones overlap"),
        "{problems}"
    );
    assert!(
        problems.contains("t3_t4") && problems.contains("t7_t8"),
        "{problems}"
    );

    // The wrapping start/finish zone overlaps the next zone across the line.
    let mut pack = load_monza();
    let start_finish = pack
        .straight_mode_zones
        .iter_mut()
        .find(|zone| zone.name == "start_finish")
        .unwrap();
    start_finish.end_s_m = 1500.0;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("straight_mode_zones overlap"),
        "{problems}"
    );
    assert!(
        problems.contains("start_finish") && problems.contains("t3_t4"),
        "{problems}"
    );

    // A zone with equal start and end is degenerate.
    let mut pack = load_monza();
    let t7_t8 = pack
        .straight_mode_zones
        .iter_mut()
        .find(|zone| zone.name == "t7_t8")
        .unwrap();
    t7_t8.end_s_m = t7_t8.start_s_m;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("invalid interval"), "{problems}");

    // Sectors with a gap between them.
    let mut pack = load_monza();
    pack.sectors[1].start_s_m += 40.0;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("sectors are not contiguous"),
        "{problems}"
    );

    // Overlapping kerbs on one side.
    let mut pack = load_monza();
    let first_right = pack
        .kerbs
        .iter()
        .position(|kerb| kerb.side == Side::Right)
        .unwrap();
    pack.kerbs[first_right].end_s_m = 700.0;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("kerbs on the right side overlap"),
        "{problems}"
    );

    // Overlapping barriers and a gap in the barrier line.
    let mut pack = load_monza();
    let second_left = pack
        .barriers
        .iter()
        .enumerate()
        .filter(|(_, barrier)| barrier.side == Side::Left)
        .nth(1)
        .map(|(index, _)| index)
        .unwrap();
    pack.barriers[second_left].start_s_m = 100.0;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("barriers on left overlap"), "{problems}");

    let mut pack = load_monza();
    let second_left = pack
        .barriers
        .iter()
        .enumerate()
        .filter(|(_, barrier)| barrier.side == Side::Left)
        .nth(1)
        .map(|(index, _)| index)
        .unwrap();
    pack.barriers[second_left].start_s_m = 160.0;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("barriers on left have a gap"),
        "{problems}"
    );
}

#[test]
fn validator_rejects_inconsistent_geometry_and_metadata_values() {
    // Declared direction disagrees with the winding of the centreline.
    let mut pack = load_monza();
    pack.geometry.direction_of_travel = Direction::CounterClockwise;
    assert!(joint(&pack.validate().unwrap_err()).contains("direction_of_travel"));

    // Wrong axis convention.
    let mut pack = load_monza();
    pack.geometry.z_axis = "south".to_string();
    assert!(joint(&pack.validate().unwrap_err()).contains("z_axis"));

    // Start/finish line moved off the first centreline point.
    let mut pack = load_monza();
    pack.start_finish.x = 25.0;
    assert!(joint(&pack.validate().unwrap_err()).contains("start_finish"));

    // Track-limit boundary no longer matches centreline ± width.
    let mut pack = load_monza();
    pack.track_limit_boundary.left[10][0] += 5.0;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(
        problems.contains("track_limit_boundary left side"),
        "{problems}"
    );

    // Elevation range no longer matches the published change.
    let mut pack = load_monza();
    for anchor in &mut pack.elevation_profile.anchors {
        anchor.y_m *= 1.5;
    }
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("elevation range"), "{problems}");

    // Grid slot outside the track width.
    let mut pack = load_monza();
    pack.grid_slots[0].lateral_m = 7.4;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("grid slot 1"), "{problems}");

    // Racing line outside the track corridor.
    let mut pack = load_monza();
    pack.racing_line.offset_m[100] = 50.0;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("racing_line.offset_m"), "{problems}");

    // Overtake point no longer on the centreline.
    let mut pack = load_monza();
    pack.overtake[0].detection_x += 5.0;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("overtake detection"), "{problems}");

    // Scenery anchor no longer matches its station.
    let mut pack = load_monza();
    pack.scenery_anchors[0].x += 10.0;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("scenery anchor"), "{problems}");

    // Pit lane speed limit and lane offset must be sensible and outside the track.
    let mut pack = load_monza();
    pack.pit_lane.speed_limit_kmh = 0.0;
    assert!(joint(&pack.validate().unwrap_err()).contains("speed_limit_kmh"));

    let mut pack = load_monza();
    pack.pit_lane.lane_offset_m = 7.6;
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("does not clear"), "{problems}");

    // Unsupported schema format.
    let mut pack = load_monza();
    pack.format = "130r.track-pack/0".to_string();
    assert!(joint(&pack.validate().unwrap_err()).contains("unsupported track pack format"));

    // Bridges and tunnels are validated when present (Monza ships none).
    let mut pack = load_monza();
    pack.features.tunnels.push(FeatureSpan {
        name: "test tunnel".to_string(),
        start_s_m: 300.0,
        end_s_m: 200.0,
        clearance_m: 0.0,
    });
    assert!(joint(&pack.validate().unwrap_err()).contains("features.tunnels"));

    // Corner banking outside the supported range is rejected.
    let mut pack = load_monza();
    pack.corners[0].bank_deg = Some(45.0);
    assert!(joint(&pack.validate().unwrap_err()).contains("bank_deg"));

    // Duplicate/unknown zone names are not needed, but a Zone with a bad
    // station is: the validator reports the zone name.
    let mut pack = load_monza();
    pack.straight_mode_zones.push(Zone {
        name: "outside_lap".to_string(),
        start_s_m: 100.0,
        end_s_m: 6000.0,
    });
    let problems = joint(&pack.validate().unwrap_err());
    assert!(problems.contains("outside_lap"), "{problems}");
}

#[test]
fn loader_reports_io_and_parse_errors_and_round_trips_a_pack_file() {
    let temp = TempDir::new("roundtrip");
    let missing = temp.path().join("missing.json");
    let err = TrackPack::load(&missing).unwrap_err();
    assert!(matches!(err, TrackError::Io { .. }), "got {err:?}");
    assert!(
        err.to_string().contains("could not read the track pack"),
        "{err}"
    );

    let garbage = temp.path().join("garbage.json");
    fs::write(&garbage, "not a track pack\n").unwrap();
    let err = TrackPack::load(&garbage).unwrap_err();
    assert!(matches!(err, TrackError::Invalid { .. }), "got {err:?}");
    assert!(err.to_string().contains("not valid"), "{err}");

    // Saving a valid pack to JSON and loading it again yields the same pack.
    let pack = load_monza();
    let written = temp.path().join("monza.json");
    let mut body = serde_json::to_string_pretty(&pack).expect("render pack");
    body.push('\n');
    fs::write(&written, body).unwrap();
    let reloaded = TrackPack::load(&written).expect("round-tripped pack loads");
    assert_eq!(reloaded, pack);

    // A semantically invalid file fails through the loader with the problem text.
    let mut broken = load_monza();
    broken.straight_mode_zones.swap(0, 1);
    let broken_path = temp.path().join("broken.json");
    fs::write(&broken_path, serde_json::to_string_pretty(&broken).unwrap()).unwrap();
    let err = TrackPack::load(&broken_path).unwrap_err();
    assert!(matches!(err, TrackError::Invalid { .. }), "got {err:?}");
    assert!(
        err.to_string()
            .contains("straight_mode_zones are not ordered"),
        "{err}"
    );
}

#[test]
fn from_json_loads_a_valid_pack_and_matches_the_file_loader() {
    let text = fs::read_to_string(monza_path()).expect("read the shipped Monza pack");
    let pack = TrackPack::from_json("embedded monza.json", &text)
        .expect("the embedded Monza pack parses and validates");
    assert_eq!(pack, load_monza());
    assert!(pack.validate().is_ok());
}

#[test]
fn from_json_reports_parse_and_validation_errors_against_the_label() {
    let err = TrackPack::from_json("embedded monza.json", "not a track pack\n").unwrap_err();
    assert!(matches!(err, TrackError::Invalid { .. }), "got {err:?}");
    let message = err.to_string();
    assert!(
        message.contains("embedded monza.json") && message.contains("not valid"),
        "{message}"
    );

    let mut broken = load_monza();
    broken.straight_mode_zones.swap(0, 1);
    let json = serde_json::to_string(&broken).expect("render broken pack");
    let err = TrackPack::from_json("embedded broken.json", &json).unwrap_err();
    assert!(matches!(err, TrackError::Invalid { .. }), "got {err:?}");
    let message = err.to_string();
    assert!(
        message.contains("embedded broken.json")
            && message.contains("straight_mode_zones are not ordered"),
        "{message}"
    );
}

fn buddh_path() -> PathBuf {
    shipped_tracks_dir().join("buddh.json")
}

fn load_buddh() -> TrackPack {
    TrackPack::load(&buddh_path()).expect("the shipped Buddh pack loads and validates")
}

#[test]
fn buddh_lap_length_sits_within_the_tighter_half_percent_target_on_a_closed_centerline() {
    let pack = load_buddh();

    assert_eq!(pack.circuit, "buddh");
    assert_eq!(pack.name, "Buddh International Circuit");
    assert_eq!(pack.format, "130r.track-pack/1");
    assert_eq!(pack.official_length_m, 5125.0);

    let delta_pct =
        (pack.centerline.length_m - pack.official_length_m).abs() / pack.official_length_m * 100.0;
    assert!(
        delta_pct <= LENGTH_TARGET_PCT,
        "Buddh is {delta_pct:.3} % from the official 5.125 km; target is within {LENGTH_TARGET_PCT} %"
    );
    assert!(pack.centerline.closed);
    assert!(pack.centerline.points.len() > 1000);
    let samples = CenterlineSamples::new(&pack.centerline);
    for frame in samples.frames() {
        let next = samples.at_s(frame.s_m + 4.0);
        let gap = (next.x - frame.x).hypot(next.z - frame.z);
        assert!(
            (3.0..=4.5).contains(&gap),
            "Buddh centreline spacing near s = {} m is {gap:.2} m",
            frame.s_m
        );
    }

    let geometry = &pack.geometry;
    assert_eq!(geometry.units, "metres");
    assert_eq!(geometry.x_axis, "east");
    assert_eq!(geometry.z_axis, "north");
    assert_eq!(geometry.direction_of_travel, Direction::Clockwise);
    assert!(geometry.signed_area_m2 < 0.0);
    assert!((geometry.origin_lat_deg - 28.3514274).abs() < 1e-6);
    assert!((geometry.origin_lon_deg - 77.5345722).abs() < 1e-6);
    assert_eq!(pack.centerline.points[0], [0.0, 0.0]);
    assert_eq!(pack.start_finish.s_m, 0.0);
    assert_eq!(pack.start_finish.x, 0.0);
    assert_eq!(pack.start_finish.z, 0.0);
    assert!((pack.start_finish.heading_deg - 109.91).abs() < 0.1);
}

#[test]
fn buddh_metadata_covers_every_feature_the_game_needs() {
    let pack = load_buddh();
    let length_m = pack.centerline.length_m;

    // Elevation spans the published ~14 m range and closes at the lap length.
    let elevation = &pack.elevation_profile;
    assert!((elevation.published_range_m - 14.0).abs() < 0.05);
    assert!((elevation.range_m() - 14.0).abs() < 0.05);
    assert_eq!(elevation.anchors[0].s_m, 0.0);
    let last = &elevation.anchors[elevation.anchors.len() - 1];
    assert!((last.s_m - length_m).abs() < 0.01);
    assert!((last.y_m - elevation.anchors[0].y_m).abs() < 0.01);

    // Three contiguous sectors tiling the lap.
    assert_eq!(pack.sectors.len(), SECTOR_COUNT);
    assert_eq!(pack.sectors[0].start_s_m, 0.0);
    for pair in pack.sectors.windows(2) {
        assert_eq!(pair[0].end_s_m, pair[1].start_s_m);
    }
    assert!((pack.sectors[2].end_s_m - length_m).abs() < 0.01);
    for sector in &pack.sectors {
        assert!(sector.end_s_m - sector.start_s_m > 500.0);
    }

    // Sixteen numbered corners; Turns 10-12 are the banked complex.
    assert_eq!(pack.corners.len(), 16);
    for (index, corner) in pack.corners.iter().enumerate() {
        let expected = format!("T{}", index + 1);
        assert_eq!(corner.turns, expected, "corner order");
        assert!(corner.entry_s_m < corner.apex_s_m && corner.apex_s_m < corner.exit_s_m);
    }
    for corner in &pack.corners {
        if matches!(corner.turns.as_str(), "T10" | "T11" | "T12") {
            assert!(
                corner.bank_deg.is_some_and(|bank| bank > 0.0),
                "{} should be banked",
                corner.turns
            );
        } else {
            assert_eq!(corner.bank_deg, None, "{} should be flat", corner.turns);
        }
    }
    let geometry = engine::track::TrackGeometry::new(pack.clone());
    assert!(geometry.bank_deg_at(100.0).abs() < 1e-6);
    assert!(geometry.bank_deg_at(3400.0) > 6.0);
    assert!(geometry.bank_deg_at(3800.0).abs() < 1e-6);

    // 20 staggered grid slots on the main straight before the line.
    assert_eq!(pack.grid_slots.len(), GRID_SLOT_COUNT);
    for (index, slot) in pack.grid_slots.iter().enumerate() {
        assert_eq!(slot.slot as usize, index + 1);
        assert!(slot.s_m > 4900.0 && slot.s_m < length_m);
        if index > 0 {
            assert!(slot.s_m < pack.grid_slots[index - 1].s_m);
            assert!(slot.lateral_m * pack.grid_slots[index - 1].lateral_m < 0.0);
        }
    }

    // Pit lane: left side of the main straight, 80 km/h, wrapping past the line.
    let pit = &pack.pit_lane;
    assert_eq!(pit.speed_limit_kmh, 80.0);
    assert_eq!(pit.side, Side::Left);
    assert!(pit.exit_s_m < pit.entry_s_m);
    assert!(pit.entry_s_m > 4744.0 && pit.entry_s_m < length_m);
    assert!(pit.exit_s_m > 0.0 && pit.exit_s_m < 260.0);
    assert_eq!(pit.boxes.len(), PIT_BOX_COUNT);
    assert!(pit.path.len() >= 20);
    for (index, pit_box) in pit.boxes.iter().enumerate() {
        assert_eq!(pit_box.slot as usize, index + 1);
        assert!(pit_box.s_m > pit.entry_s_m && pit_box.s_m < length_m);
        if index > 0 {
            assert!(pit_box.s_m > pit.boxes[index - 1].s_m);
        }
    }

    // Kerbs, run-off, barriers and scenery anchors.
    assert!(pack.kerbs.len() >= 16);
    assert!(pack.kerbs.iter().any(|kerb| kerb.side == Side::Left));
    assert!(pack.kerbs.iter().any(|kerb| kerb.side == Side::Right));
    assert!(pack.run_off.len() >= 8);
    assert!(
        pack.run_off
            .iter()
            .any(|area| area.surface == engine::track::RunOffSurface::Gravel)
    );
    assert!(
        pack.run_off
            .iter()
            .any(|area| area.surface == engine::track::RunOffSurface::Asphalt)
    );
    for side in [Side::Left, Side::Right] {
        let mut covered_to = 0.0;
        let mut count = 0;
        for barrier in pack.barriers.iter().filter(|barrier| barrier.side == side) {
            assert!((barrier.start_s_m - covered_to).abs() < 0.01);
            assert!(barrier.end_s_m > barrier.start_s_m);
            covered_to = barrier.end_s_m;
            count += 1;
        }
        assert!(count >= 10, "{side:?} should have a full set of barriers");
        assert!((covered_to - length_m).abs() < 0.01);
    }
    assert!(pack.scenery_anchors.len() >= 20);
    for kind in [
        SceneryKind::Grandstand,
        SceneryKind::PitBuilding,
        SceneryKind::StartGantry,
        SceneryKind::TreeCluster,
        SceneryKind::MarshalPost,
        SceneryKind::BigScreen,
    ] {
        assert!(
            pack.scenery_anchors
                .iter()
                .any(|anchor| anchor.kind == kind),
            "missing scenery kind {kind:?}"
        );
    }
    assert!(pack.features.bridges.is_empty());
    assert!(pack.features.tunnels.is_empty());
}

#[test]
fn buddh_has_two_straight_mode_zones_and_overtake_on_both_long_straights() {
    let pack = load_buddh();
    let length_m = pack.centerline.length_m;
    let corner = |turns: &str| {
        pack.corners
            .iter()
            .find(|corner| corner.turns == turns)
            .unwrap_or_else(|| panic!("missing corner {turns}"))
    };

    let zones = &pack.straight_mode_zones;
    assert_eq!(zones.len(), 2);
    let names: Vec<&str> = zones.iter().map(|zone| zone.name.as_str()).collect();
    assert_eq!(names, ["t3_t4", "start_finish"]);
    let t3_t4 = &zones[0];
    assert_eq!(t3_t4.start_s_m, corner("T3").exit_s_m);
    assert_eq!(t3_t4.end_s_m, corner("T4").entry_s_m);
    assert!(t3_t4.end_s_m - t3_t4.start_s_m > 1000.0);
    let start_finish = &zones[1];
    assert!(
        start_finish.end_s_m < start_finish.start_s_m,
        "wraps the line"
    );
    assert_eq!(start_finish.start_s_m, corner("T16").exit_s_m);
    assert_eq!(start_finish.end_s_m, corner("T1").entry_s_m);
    assert!(start_finish.start_s_m < length_m);

    // Two Overtake pairs: detection before Turn 3 / activation after Turn 3,
    // and detection after Turn 15 / activation after Turn 16.
    assert_eq!(pack.overtake.len(), 2);
    let back_straight = &pack.overtake[0];
    assert!(back_straight.detection_s_m < corner("T3").entry_s_m);
    assert!(corner("T3").entry_s_m - back_straight.detection_s_m < 120.0);
    assert_eq!(back_straight.activation_s_m, corner("T3").exit_s_m);
    let start_finish_straight = &pack.overtake[1];
    assert!(start_finish_straight.detection_s_m > corner("T15").exit_s_m);
    assert!(start_finish_straight.activation_s_m > corner("T16").exit_s_m);
    assert!(start_finish_straight.activation_s_m > start_finish_straight.detection_s_m);
    assert!(start_finish_straight.activation_s_m < length_m);
}

#[test]
fn buddh_racing_line_and_provenance_are_labelled() {
    let pack = load_buddh();
    let line = &pack.racing_line;
    let count = pack.centerline.points.len();
    assert_eq!(line.offset_m.len(), count);
    assert_eq!(line.speed_kmh.len(), count);
    assert!(line.source.starts_with("estimated"));
    let slowest = line.speed_kmh.iter().copied().fold(f64::INFINITY, f64::min);
    let fastest = line
        .speed_kmh
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(
        (50.0..=120.0).contains(&slowest),
        "slowest {slowest:.1} km/h"
    );
    assert!(
        (300.0..=350.0).contains(&fastest),
        "fastest {fastest:.1} km/h"
    );
    assert!(
        (60.0..=110.0).contains(&line.speed_model.estimated_lap_time_s),
        "estimated lap {:.2} s",
        line.speed_model.estimated_lap_time_s
    );

    let provenance = &pack.provenance;
    assert_eq!(provenance.source, "OpenStreetMap");
    assert!(
        provenance
            .source_url
            .contains("openstreetmap.org/relation/2532569")
    );
    assert_eq!(provenance.osm_base_timestamp, "2026-12-20T09:19:36Z");
    assert_eq!(provenance.license, "ODbL 1.0");
    assert_eq!(provenance.attribution, "© OpenStreetMap contributors");
    assert!(!provenance.official_f1_fia_maps_or_satellite_imagery_used);
    assert!(!provenance.tum_racetrack_database_used);
    assert_eq!(provenance.draft, "data/tracks/drafts/buddh.json");
    let sources = &provenance.field_sources;
    for key in [
        "centerline",
        "start_finish",
        "sectors",
        "corners",
        "banking",
        "width_profile",
        "elevation_profile",
        "grid_slots",
        "pit_lane",
        "straight_mode_zones",
        "overtake",
        "kerbs",
        "run_off",
        "barriers",
        "track_limit_boundary",
        "racing_line",
        "racing_line_speed_profile",
        "scenery_anchors",
        "features",
    ] {
        assert!(sources.contains_key(key), "missing field source for {key}");
    }
    assert!(sources["centerline"].contains("OpenStreetMap"));
    assert!(sources["start_finish"].contains("OpenStreetMap"));
    assert!(sources["straight_mode_zones"].contains("sourced"));
    assert!(sources["overtake"].contains("sourced"));
    for estimated in [
        "sectors",
        "corners",
        "banking",
        "width_profile",
        "elevation_profile",
        "grid_slots",
        "pit_lane",
        "kerbs",
        "run_off",
        "barriers",
        "racing_line",
        "racing_line_speed_profile",
        "scenery_anchors",
    ] {
        assert!(
            sources[estimated].contains("estimated"),
            "{estimated} must be labelled estimated: {}",
            sources[estimated]
        );
    }
}

#[test]
fn monaco_lap_length_sits_within_the_half_percent_target_and_closes() {
    let pack = load_monaco();

    assert_eq!(pack.circuit, "monaco");
    assert_eq!(pack.name, "Circuit de Monaco");
    assert_eq!(pack.official_length_m, 3337.0);
    let delta_pct =
        (pack.centerline.length_m - pack.official_length_m).abs() / pack.official_length_m * 100.0;
    assert!(
        delta_pct <= LENGTH_TARGET_PCT,
        "Monaco is {delta_pct:.3} % from the official 3.337 km; target is within {LENGTH_TARGET_PCT} %"
    );
    assert!(pack.centerline.closed);
    assert!(pack.centerline.points.len() > 1000);
    let samples = CenterlineSamples::new(&pack.centerline);
    for frame in samples.frames() {
        let next = samples.at_s(frame.s_m + 2.5);
        let gap = (next.x - frame.x).hypot(next.z - frame.z);
        assert!(
            (2.0..=5.0).contains(&gap),
            "centreline spacing near s = {} m is {gap:.2} m",
            frame.s_m
        );
    }

    // Geometry conventions: x east, z north, clockwise, start/finish at origin.
    let geometry = &pack.geometry;
    assert_eq!(geometry.units, "metres");
    assert_eq!(geometry.x_axis, "east");
    assert_eq!(geometry.z_axis, "north");
    assert_eq!(geometry.y_axis, "up");
    assert_eq!(geometry.direction_of_travel, Direction::Clockwise);
    assert!(geometry.signed_area_m2 < -100_000.0);
    assert!((geometry.origin_lat_deg - 43.7350269).abs() < 1e-6);
    assert!((geometry.origin_lon_deg - 7.4212652).abs() < 1e-6);
    assert_eq!(pack.centerline.points[0], [0.0, 0.0]);
    assert_eq!(pack.start_finish.s_m, 0.0);
    assert_eq!(pack.start_finish.x, 0.0);
    assert_eq!(pack.start_finish.z, 0.0);
}

#[test]
fn monaco_metadata_covers_the_street_circuit_features() {
    let pack = load_monaco();
    let length_m = pack.centerline.length_m;

    // Narrow estimated widths around the FIA 10 m reference (7-12 m total).
    assert!(pack.width_profile.anchors.len() >= 12);
    for anchor in &pack.width_profile.anchors {
        let total = anchor.left_m + anchor.right_m;
        assert!(
            (7.0..=12.0).contains(&total),
            "width {}–{} m at s = {} m is outside the 7–12 m range",
            anchor.left_m,
            anchor.right_m,
            anchor.s_m
        );
    }
    let (widest_left, _) = pack.width_profile.sample(0.0, length_m);
    let (hairpin_left, _) = pack.width_profile.sample(1265.0, length_m);
    assert!(
        hairpin_left < widest_left,
        "the hairpin is the narrowest section"
    );

    // About 42 m of elevation, closed loop.
    let elevation = &pack.elevation_profile;
    assert!((elevation.published_range_m - 42.0).abs() < 0.05);
    assert!((elevation.range_m() - 42.0).abs() < 0.05);
    assert_eq!(elevation.anchors[0].s_m, 0.0);
    let last = &elevation.anchors[elevation.anchors.len() - 1];
    assert!((last.s_m - length_m).abs() < 0.01);
    assert!((last.y_m - elevation.anchors[0].y_m).abs() < 0.01);

    // Three sectors tiling the lap.
    assert_eq!(pack.sectors.len(), SECTOR_COUNT);
    assert_eq!(pack.sectors[0].start_s_m, 0.0);
    for pair in pack.sectors.windows(2) {
        assert_eq!(pair[0].end_s_m, pair[1].start_s_m);
    }
    assert!((pack.sectors[2].end_s_m - length_m).abs() < 0.01);

    // Named Monaco corners from Sainte-Dévote to Antony Noghès, in lap order.
    let labels: Vec<&str> = pack
        .corners
        .iter()
        .map(|corner| corner.turns.as_str())
        .collect();
    for expected in [
        "T1", "T2", "T3", "T4", "T5", "T6", "T7", "T8", "T9", "T10-11", "T12", "T13-14", "T15-16",
        "T17", "T18-19",
    ] {
        assert!(
            labels.contains(&expected),
            "missing corner {expected}: {labels:?}"
        );
    }
    let corner = |turns: &str| {
        pack.corners
            .iter()
            .find(|corner| corner.turns == turns)
            .unwrap_or_else(|| panic!("missing corner {turns}"))
    };
    assert_eq!(corner("T1").name, "Sainte-Dévote");
    assert_eq!(corner("T6").name, "Fairmont Hairpin");
    assert_eq!(corner("T18-19").name, "Antony Noghès");
    assert!(
        corner("T6").exit_s_m - corner("T6").entry_s_m < 100.0,
        "the hairpin should be a compact corner complex"
    );

    // 20 staggered grid slots before the start/finish line on the main straight.
    assert_eq!(pack.grid_slots.len(), GRID_SLOT_COUNT);
    for (index, slot) in pack.grid_slots.iter().enumerate() {
        assert_eq!(slot.slot as usize, index + 1);
        assert!(slot.s_m > corner("T18-19").exit_s_m && slot.s_m < length_m);
        if index > 0 {
            assert!(slot.s_m < pack.grid_slots[index - 1].s_m);
            assert!(slot.lateral_m * pack.grid_slots[index - 1].lateral_m < 0.0);
        }
    }

    // Pit lane: left side, 80 km/h, 20 boxes, path from entry to exit.
    let pit = &pack.pit_lane;
    assert_eq!(pit.speed_limit_kmh, 80.0);
    assert_eq!(pit.side, Side::Left);
    assert_eq!(pit.boxes.len(), PIT_BOX_COUNT);
    assert_eq!(pit.boxes.len(), 20);
    assert!(pit.entry_s_m > corner("T18-19").exit_s_m && pit.entry_s_m < length_m);
    assert!(pit.exit_s_m > 0.0 && pit.exit_s_m < 300.0);
    assert!(pit.lane_offset_m > 6.5);
    assert!(pit.path.len() >= 20);
    for (index, pit_box) in pit.boxes.iter().enumerate() {
        assert_eq!(pit_box.slot as usize, index + 1);
    }

    // Rossa kerbs, minimal run-off and close lap-covering barriers.
    assert!(!pack.kerbs.is_empty());
    assert!(pack.kerbs.iter().all(|kerb| kerb.width_m >= 0.8));
    assert!(!pack.run_off.is_empty());
    assert!(pack.run_off.len() <= 8, "Monaco has minimal run-off");
    assert!(pack.run_off.iter().all(|area| area.width_m <= 4.0));
    for side in [Side::Left, Side::Right] {
        let mut covered_to = 0.0;
        for barrier in pack.barriers.iter().filter(|barrier| barrier.side == side) {
            assert!((barrier.start_s_m - covered_to).abs() < 0.01);
            assert!(barrier.end_s_m > barrier.start_s_m);
            covered_to = barrier.end_s_m;
            let (left, right) = pack.width_profile.sample(barrier.start_s_m, length_m);
            let half_width = match side {
                Side::Left => left,
                Side::Right => right,
            };
            assert!(
                barrier.offset_m >= half_width + 0.25,
                "barrier {} clears the track edge",
                barrier.name
            );
            // Close barriers: most walls sit within a couple of metres of the edge.
            if !matches!(barrier.kind, BarrierKind::PitWall) {
                assert!(
                    barrier.offset_m - half_width <= 4.0,
                    "barrier {} at s = {} m is far from the track edge",
                    barrier.name,
                    barrier.start_s_m
                );
            }
        }
        assert!((covered_to - length_m).abs() < 0.01);
    }

    // Track-limit boundary and derived racing line.
    assert_eq!(
        pack.track_limit_boundary.left.len(),
        pack.centerline.points.len()
    );
    assert_eq!(
        pack.track_limit_boundary.right.len(),
        pack.centerline.points.len()
    );
    assert!(!pack.racing_line.offset_m.is_empty());

    // Scenery: gantry, pit building, harbour, Casino Square, tunnel, grandstands.
    assert!(
        pack.scenery_anchors
            .iter()
            .any(|anchor| anchor.kind == SceneryKind::StartGantry)
    );
    assert!(
        pack.scenery_anchors
            .iter()
            .any(|anchor| anchor.kind == SceneryKind::PitBuilding)
    );
    assert!(
        pack.scenery_anchors
            .iter()
            .any(|anchor| anchor.kind == SceneryKind::Harbour && anchor.label.contains("harbour"))
    );
    assert!(
        pack.scenery_anchors
            .iter()
            .any(|anchor| anchor.kind == SceneryKind::Landmark && anchor.label.contains("casino"))
    );
    assert!(
        pack.scenery_anchors
            .iter()
            .any(|anchor| anchor.kind == SceneryKind::Grandstand)
    );

    // The Monaco tunnel and the Portier gallery from the two OSM tunnel ways.
    assert!(pack.features.bridges.is_empty());
    assert_eq!(pack.features.tunnels.len(), 2);
    assert_eq!(pack.features.tunnels[0].name, "portier_gallery");
    assert_eq!(pack.features.tunnels[1].name, "monaco_tunnel");
    assert!(pack.features.tunnels[1].start_s_m < corner("T9").apex_s_m);
    assert!(pack.features.tunnels[1].end_s_m > corner("T9").apex_s_m);
    assert!(pack.features.tunnels[1].clearance_m >= 4.5);
}

#[test]
fn monaco_has_no_straight_mode_zones_and_overtake_between_t16_17_and_t18_19() {
    let pack = load_monaco();
    let geometry = engine::track::TrackGeometry::new(pack.clone());
    let length_m = pack.centerline.length_m;

    assert!(
        pack.straight_mode_zones.is_empty(),
        "Monaco must not have any Straight Mode zones"
    );
    for step in 0..=200 {
        let s_m = length_m * step as f64 / 200.0;
        assert!(
            !geometry.in_straight_zone(s_m),
            "Straight Mode must stay closed at s = {s_m:.1} m"
        );
    }

    let corner = |turns: &str| {
        pack.corners
            .iter()
            .find(|corner| corner.turns == turns)
            .unwrap_or_else(|| panic!("missing corner {turns}"))
    };
    let pool_exit = corner("T15-16").exit_s_m;
    let rascasse_entry = corner("T17").entry_s_m;
    let noghes = corner("T18-19");
    assert_eq!(pack.overtake.len(), 1, "Monaco has one Overtake pair");
    let overtake = &pack.overtake[0];

    // Detection sits between Turn 16 (Swimming Pool exit) and Turn 17 (La Rascasse).
    assert!(
        overtake.detection_s_m > pool_exit && overtake.detection_s_m < rascasse_entry,
        "detection {} m must lie between T16 exit {pool_exit} m and T17 entry {rascasse_entry} m",
        overtake.detection_s_m
    );
    // Activation sits at the T18–19 exit, leading onto the start/finish straight.
    assert!(overtake.activation_s_m > noghes.exit_s_m);
    assert!(overtake.activation_s_m > overtake.detection_s_m);
    assert!(overtake.activation_s_m < pack.pit_lane.entry_s_m);
    assert!(overtake.activation_s_m < pack.grid_slots[19].s_m);
    assert!(overtake.activation_s_m < length_m);
}

#[test]
fn monaco_racing_line_and_speed_profile_are_usable_by_the_ai() {
    let pack = load_monaco();
    let line = &pack.racing_line;
    let count = pack.centerline.points.len();
    let length_m = pack.centerline.length_m;
    let samples = CenterlineSamples::new(&pack.centerline);

    assert!(line.source.starts_with("estimated"));
    assert_eq!(line.offset_m.len(), count);
    assert_eq!(line.speed_kmh.len(), count);
    for (index, frame) in samples.frames().iter().enumerate() {
        let (left_width, right_width) = pack.width_profile.sample(frame.s_m, length_m);
        let offset = line.offset_m[index];
        assert!(
            offset <= left_width - line.lateral_margin_m + 0.01
                && offset >= -(right_width - line.lateral_margin_m) - 0.01,
            "racing line offset {offset:.2} m leaves the corridor at s = {:.1} m",
            frame.s_m
        );
        assert!(line.speed_kmh[index] > 20.0 && line.speed_kmh[index] <= 400.0);
    }
    let slowest = line.speed_kmh.iter().copied().fold(f64::INFINITY, f64::min);
    let fastest = line
        .speed_kmh
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(
        (40.0..=90.0).contains(&slowest),
        "slowest speed {slowest:.1} km/h"
    );
    assert!(
        (250.0..=300.0).contains(&fastest),
        "top speed {fastest:.1} km/h"
    );
    let model = &line.speed_model;
    assert!((model.top_speed_kmh - fastest).abs() < 0.01);
    assert!(
        (60.0..=90.0).contains(&model.estimated_lap_time_s),
        "estimated lap time {:.2} s",
        model.estimated_lap_time_s
    );
}

#[test]
fn monaco_provenance_records_odbl_repairs_and_no_official_sources() {
    let pack = load_monaco();
    let provenance = &pack.provenance;

    assert_eq!(provenance.source, "OpenStreetMap");
    assert!(
        provenance
            .source_url
            .contains("openstreetmap.org/relation/148194")
    );
    assert_eq!(provenance.osm_base_timestamp, "2026-12-20T09:18:33Z");
    assert_eq!(provenance.license, "ODbL 1.0");
    assert_eq!(provenance.attribution, "© OpenStreetMap contributors");
    assert!(!provenance.official_f1_fia_maps_or_satellite_imagery_used);
    assert!(!provenance.tum_racetrack_database_used);
    assert!(provenance.tum_license.is_none());
    assert!(provenance.importer.starts_with("track-import"));
    assert!(provenance.authoring_tool.starts_with("track-author"));
    assert_eq!(provenance.draft, "data/tracks/drafts/monaco.json");

    let sources = &provenance.field_sources;
    for key in [
        "centerline",
        "start_finish",
        "sectors",
        "corners",
        "width_profile",
        "elevation_profile",
        "grid_slots",
        "pit_lane",
        "straight_mode_zones",
        "overtake",
        "kerbs",
        "run_off",
        "barriers",
        "track_limit_boundary",
        "racing_line",
        "racing_line_speed_profile",
        "scenery_anchors",
        "features",
    ] {
        assert!(
            sources
                .get(key)
                .is_some_and(|value| !value.trim().is_empty()),
            "missing field source for {key}"
        );
    }
    assert!(sources["centerline"].contains("OpenStreetMap"));
    assert!(sources["centerline"].contains("Portier"));
    assert!(sources["centerline"].contains("duplicate"));
    assert!(sources["start_finish"].contains("OpenStreetMap"));
    assert!(sources["straight_mode_zones"].contains("sourced"));
    assert!(sources["overtake"].contains("sourced"));
    assert!(sources["features"].contains("OpenStreetMap"));
    assert!(sources["features"].contains("tunnel"));
    for estimated in [
        "width_profile",
        "elevation_profile",
        "grid_slots",
        "pit_lane",
        "kerbs",
        "run_off",
        "barriers",
        "racing_line",
        "racing_line_speed_profile",
        "scenery_anchors",
    ] {
        assert!(
            sources[estimated].contains("estimated"),
            "{estimated} must be labelled estimated: {}",
            sources[estimated]
        );
    }
}

#[test]
fn kerb_contact_is_full_on_a_kerb_strip_and_zero_on_track_and_past_it() {
    let pack = load_monza();
    let track = engine::TrackGeometry::new(pack.clone());
    let kerb = pack.kerbs.first().expect("Monza has kerbs");
    let s = 0.5 * (kerb.start_s_m + kerb.end_s_m);
    let (left, right) = track.width_at(s);
    let (sign, edge) = match kerb.side {
        Side::Left => (1.0, left),
        Side::Right => (-1.0, right),
    };
    let on_kerb = track.kerb_contact(s, sign * (edge + 0.5 * kerb.width_m));
    assert!(on_kerb > 0.99, "contact on the kerb strip was {on_kerb}");
    assert_eq!(track.kerb_contact(s, 0.0), 0.0, "no kerb contact mid-track");
    assert_eq!(
        track.kerb_contact(s, sign * (edge - 0.3)),
        0.0,
        "no kerb contact well inside the track edge"
    );
    assert_eq!(
        track.kerb_contact(s, sign * (edge + kerb.width_m + 0.3)),
        0.0,
        "no kerb contact beyond the kerb strip"
    );
    // The opposite side only touches a kerb where its own strip is present.
    let opposite = -sign * (edge + 0.5 * kerb.width_m);
    let opposite_contact = track.kerb_contact(s, opposite);
    assert!(
        (0.0..=1.0).contains(&opposite_contact),
        "contact is bounded: {opposite_contact}"
    );
}

#[test]
fn validator_rejects_folded_inside_barrier_offsets() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/tracks/monza.json");
    let mut pack = TrackPack::load(&path).expect("the shipped Monza pack loads");
    for barrier in &mut pack.barriers {
        if barrier.name == "rettifilo_left" {
            barrier.offset_m = 16.0;
        }
    }
    let problems = pack
        .validate()
        .expect_err("a folded inside offset is rejected");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("folded inside offset")),
        "expected a folded inside offset problem, got {problems:?}"
    );
}

fn relocate_grandstand(pack: &mut TrackPack, label: &str, s_m: f64, lateral_m: f64) {
    let samples = CenterlineSamples::new(&pack.centerline);
    let frame = samples.at_s(s_m);
    let anchor = pack
        .scenery_anchors
        .iter_mut()
        .find(|anchor| anchor.label == label)
        .expect("grandstand anchor exists");
    anchor.s_m = s_m;
    anchor.lateral_m = lateral_m;
    anchor.x = frame.x + frame.left_x * lateral_m;
    anchor.z = frame.z + frame.left_z * lateral_m;
}

fn point_to_segment_distance(point: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dz = b[1] - a[1];
    let length_squared = dx * dx + dz * dz;
    let t = if length_squared > 0.0 {
        (((point[0] - a[0]) * dx + (point[1] - a[1]) * dz) / length_squared).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (point[0] - (a[0] + dx * t)).hypot(point[1] - (a[1] + dz * t))
}

/// Minimum plan-view gap between a stand footprint boundary and the tarmac
/// edges, from the two polyline endpoints of each road segment. Valid for
/// stands that do not cross or overlap the ribbon.
fn footprint_clearance_m(pack: &TrackPack, footprint: &[[f64; 2]; 4]) -> f64 {
    let samples = CenterlineSamples::new(&pack.centerline);
    let frames = samples.frames();
    let count = frames.len();
    let length_m = samples.length_m();
    let edges = [
        (footprint[0], footprint[1]),
        (footprint[1], footprint[2]),
        (footprint[2], footprint[3]),
        (footprint[3], footprint[0]),
    ];
    let mut best = f64::INFINITY;
    for index in 0..count {
        let a = frames[index];
        let b = frames[(index + 1) % count];
        let sa = a.s_m;
        let sb = if index + 1 == count {
            b.s_m + length_m
        } else {
            b.s_m
        };
        let (left_a, right_a) = pack.width_profile.sample(sa, length_m);
        let (left_b, right_b) = pack.width_profile.sample(sb, length_m);
        for (d_a, d_b) in [(left_a, left_b), (-right_a, -right_b)] {
            let p0 = [a.x + a.left_x * d_a, a.z + a.left_z * d_a];
            let p1 = [b.x + b.left_x * d_b, b.z + b.left_z * d_b];
            for (e0, e1) in edges {
                best = best
                    .min(point_to_segment_distance(p0, e0, e1))
                    .min(point_to_segment_distance(p1, e0, e1))
                    .min(point_to_segment_distance(e0, p0, p1))
                    .min(point_to_segment_distance(e1, p0, p1));
            }
        }
    }
    best
}

#[test]
fn validator_rejects_the_old_buddh_turn_3_grandstand_placement() {
    // The shared footprint covers the widest parts: roof half-width and the
    // front/back roof overhang around the seating block.
    assert_eq!(GRANDSTAND_WIDTH_M, 30.0);
    assert_eq!(GRANDSTAND_DEPTH_M, 13.0);
    assert_eq!(GRANDSTAND_ROOF_HALF_WIDTH_M, 16.0);
    assert_eq!(GRANDSTAND_ROOF_DEPTH_M, 15.5);
    assert_eq!(GRANDSTAND_ROOF_CENTRE_Z_M, 7.0);
    assert_eq!(GRANDSTAND_ROOF_FRONT_Z_M, -0.75);
    assert_eq!(GRANDSTAND_ROOF_BACK_Z_M, 14.75);

    let mut pack = load_buddh();
    relocate_grandstand(&mut pack, "t3_grandstand", 700.0, -28.0);
    let problems = pack
        .validate()
        .expect_err("the old Turn 3 placement overlaps the track");
    let message = problems
        .iter()
        .find(|problem| problem.contains("t3_grandstand"))
        .unwrap_or_else(|| panic!("expected a t3_grandstand problem, got {problems:?}"));
    assert!(
        message.contains("footprint overlaps the track ribbon"),
        "{message}"
    );
    assert!(message.contains("s = 639.95–667.95 m"), "{message}");
    assert!(message.contains("2.0 m clearance"), "{message}");
    // The anchor point itself is far outside the track at its own station.
    let (_, right_width) = pack.width_profile.sample(700.0, pack.centerline.length_m);
    assert!(
        28.0 > right_width + GRANDSTAND_TRACK_CLEARANCE_M,
        "the anchor point was never on the track at s = 700 m (right width {right_width:.2} m)"
    );
    assert!(
        !problems
            .iter()
            .any(|problem| problem.contains("sits on the track surface")),
        "{problems:?}"
    );
    // On the outside of Turn 3 the same station passes validation.
    relocate_grandstand(&mut pack, "t3_grandstand", 700.0, 28.0);
    assert_eq!(pack.validate(), Ok(()));
}

#[test]
fn validator_rejects_grandstand_roof_overhang_and_clearance_violations() {
    let mut pack = load_monza();
    let length_m = pack.centerline.length_m;
    let (_, right_width) = pack.width_profile.sample(230.0, length_m);

    // The anchor sits 0.25 m outside the tarmac edge (off the track), but the
    // roof front overhang reaches 0.75 m toward the track and clips the road.
    relocate_grandstand(&mut pack, "main_grandstand_1", 230.0, -(right_width + 0.25));
    let problems = pack
        .validate()
        .expect_err("the roof overhang clips the road");
    let message = problems
        .iter()
        .find(|problem| problem.contains("main_grandstand_1"))
        .unwrap_or_else(|| panic!("expected a main_grandstand_1 problem, got {problems:?}"));
    assert!(
        message.contains("footprint overlaps the track ribbon"),
        "{message}"
    );
    assert!(
        !problems
            .iter()
            .any(|problem| problem.contains("sits on the track surface")),
        "the anchor point itself is outside the track width: {problems:?}"
    );

    // No overlap, but the roof front edge is about 1.74 m from the tarmac:
    // below the 2.0 m minimum, so the stand is still rejected.
    relocate_grandstand(&mut pack, "main_grandstand_1", 230.0, -(right_width + 2.5));
    let problems = pack
        .validate()
        .expect_err("clearance below 2 m is rejected");
    let message = problems
        .iter()
        .find(|problem| problem.contains("main_grandstand_1"))
        .unwrap_or_else(|| panic!("expected a main_grandstand_1 problem, got {problems:?}"));
    assert!(message.contains("footprint comes within"), "{message}");
    assert!(
        message.contains("needs 2.0 m clearance from the tarmac edge"),
        "{message}"
    );

    // 2.25 m between the roof front edge and the tarmac edge passes.
    relocate_grandstand(&mut pack, "main_grandstand_1", 230.0, -(right_width + 3.0));
    assert_eq!(pack.validate(), Ok(()));
}

#[test]
fn every_shipped_grandstand_footprint_clears_the_tarmac_by_the_minimum_margin() {
    let expected = [
        ("buddh", 14usize),
        ("cota", 8),
        ("monaco", 6),
        ("monza", 8),
        ("suzuka", 15),
    ];
    for (circuit, expected_count) in expected {
        let pack = TrackPack::load(&shipped_tracks_dir().join(format!("{circuit}.json")))
            .expect("shipped pack loads and validates");
        let samples = CenterlineSamples::new(&pack.centerline);
        let mut count = 0;
        let mut tightest = (f64::INFINITY, String::new());
        for anchor in &pack.scenery_anchors {
            if anchor.kind != SceneryKind::Grandstand {
                continue;
            }
            count += 1;
            let footprint = grandstand_footprint(&samples, anchor.s_m, anchor.lateral_m);
            let clearance = footprint_clearance_m(&pack, &footprint);
            assert!(
                clearance >= GRANDSTAND_TRACK_CLEARANCE_M,
                "{circuit} grandstand `{}` clears the tarmac by only {clearance:.2} m",
                anchor.label
            );
            if clearance < tightest.0 {
                tightest = (clearance, anchor.label.clone());
            }
        }
        assert_eq!(count, expected_count, "{circuit} grandstand count");
        assert!(
            tightest.0 >= GRANDSTAND_TRACK_CLEARANCE_M,
            "{circuit} tightest stand `{}` is {:.2} m from the tarmac",
            tightest.1,
            tightest.0
        );
        // The largest valid stand placement is checked above; the tightest
        // shipped stand (Monaco Tabac) stays above the 2 m margin.
        if circuit == "monaco" {
            assert_eq!(tightest.1, "tabac_grandstand");
            assert!((tightest.0 - 2.27).abs() < 0.02, "{:.3}", tightest.0);
        }
    }
}
