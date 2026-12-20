//! Seam 1: production track packs through the public loader, model and
//! validator, with temporary files for mutated packs and no terminal involved.

use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use engine::track::BarrierKind;
use engine::track::CenterlineSamples;
use engine::track::Direction;
use engine::track::FeatureSpan;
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

fn monaco_path() -> PathBuf {
    shipped_tracks_dir().join("monaco.json")
}

fn load_monza() -> TrackPack {
    TrackPack::load(&monza_path()).expect("the shipped Monza pack loads and validates")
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
    assert!(
        names.iter().any(|name| name == "monza.json"),
        "shipped track packs: {names:?}"
    );
    assert!(
        names.iter().any(|name| name == "monaco.json"),
        "shipped track packs: {names:?}"
    );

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
    let overtake = &pack.overtake;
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
    pack.overtake.detection_x += 5.0;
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
    let overtake = &pack.overtake;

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
