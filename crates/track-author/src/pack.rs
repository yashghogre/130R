//! Shared pack assembly for the circuit presets.
//!
//! A preset supplies curated metadata (sections listed in `PackMeta`) and a pit
//! lane builder; this module adds the draft centreline, the derived
//! track-limit boundary, the racing line and speed profile, and the
//! provenance block.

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
use engine::track::TrackLimitBoundary;
use engine::track::TrackPack;
use engine::track::WidthAnchor;
use engine::track::WidthProfile;
use engine::track::Zone;

use crate::Draft;
use crate::racing_line;

/// Distance from the start/finish line back to pole position, in metres.
const GRID_POLE_SETBACK_M: f64 = 12.0;
/// Distance between consecutive grid slots along the track, in metres.
const GRID_SLOT_SPACING_M: f64 = 8.0;
/// Lateral offset of each grid slot from the centreline, in metres.
const GRID_SLOT_LATERAL_M: f64 = 2.6;

/// Curated circuit metadata used by [`build`]. Every slice is in lap order.
pub struct PackMeta {
    pub draft_path: &'static str,
    pub direction: Direction,
    /// Extra geometry notes appended after the four conventions shared by all
    /// packs.
    pub geometry_notes: &'static [&'static str],
    /// End of sector 1 in metres.
    pub sector_1_end_m: f64,
    /// End of sector 2 in metres.
    pub sector_2_end_m: f64,
    /// Corner complexes: turn label, public name, entry/apex/exit stations.
    pub corners: &'static [(&'static str, &'static str, f64, f64, f64)],
    pub width_source: &'static str,
    /// Track half-widths (s, left, right) in metres.
    pub width_anchors: &'static [(f64, f64, f64)],
    pub elevation_source: &'static str,
    pub elevation_published_range_m: f64,
    /// Elevation anchors (s, y) in metres before the closing anchor.
    pub elevation_anchors: &'static [(f64, f64)],
    /// Straight Mode zones (name, start, end) in metres.
    pub zones: &'static [(&'static str, f64, f64)],
    pub overtake_detection_m: f64,
    pub overtake_activation_m: f64,
    /// Kerbs: corner label, start, end, side, width in metres.
    pub kerbs: &'static [(&'static str, f64, f64, Side, f64)],
    /// Run-off areas: corner, start, end, side, surface, width in metres.
    pub run_off: &'static [(&'static str, f64, f64, Side, RunOffSurface, f64)],
    /// Left-side barriers covering the lap in order; a NaN end means the lap
    /// length.
    pub barriers_left: &'static [(&'static str, f64, f64, f64, BarrierKind)],
    /// Right-side barriers covering the lap in order; a NaN end means the lap
    /// length.
    pub barriers_right: &'static [(&'static str, f64, f64, f64, BarrierKind)],
    /// Scenery anchors: kind, label, station, signed lateral offset.
    pub scenery: &'static [(SceneryKind, &'static str, f64, f64)],
    /// Per-section source labels.
    pub field_sources: &'static [(&'static str, &'static str)],
    /// Bridges: name, start, end, clearance in metres.
    pub bridges: &'static [(&'static str, f64, f64, f64)],
    /// Tunnels: name, start, end, clearance in metres.
    pub tunnels: &'static [(&'static str, f64, f64, f64)],
}

fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    let rounded = (value * factor).round() / factor;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// World point at station `s_m` and signed lateral offset `lateral_m`.
pub fn point_at(samples: &CenterlineSamples, s_m: f64, lateral_m: f64) -> [f64; 2] {
    let frame = samples.at_s(s_m);
    [
        round_to(frame.x + frame.left_x * lateral_m, 3),
        round_to(frame.z + frame.left_z * lateral_m, 3),
    ]
}

/// Builds a production pack from the draft centreline, the preset metadata and
/// the preset's pit-lane builder.
pub fn build(
    draft: &Draft,
    meta: &PackMeta,
    build_pit_lane: fn(&CenterlineSamples, f64) -> PitLane,
) -> TrackPack {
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

    let mut geometry_notes = vec![
        "Local tangent plane in metres: x is east, z is north, y is elevation up.".to_string(),
        "The centreline is closed and starts at the start/finish line at (0, 0); the closing segment from the last point back to the first is implicit.".to_string(),
        "s is arc length in metres from the start/finish line and wraps at the lap length.".to_string(),
        "Heading is measured in degrees from +x (east) towards +z (north).".to_string(),
    ];
    geometry_notes.extend(meta.geometry_notes.iter().map(|note| (*note).to_string()));

    let geometry = Geometry {
        units: "metres".to_string(),
        x_axis: "east".to_string(),
        z_axis: "north".to_string(),
        y_axis: "up".to_string(),
        direction_of_travel: meta.direction,
        signed_area_m2: round_to(signed_area(&centerline.points), 1),
        origin_lat_deg: draft.projection.origin_lat_deg,
        origin_lon_deg: draft.projection.origin_lon_deg,
        lateral_convention: "d is signed lateral offset in metres: positive left of the travel direction, negative right; left normal = (-tangent_z, tangent_x)".to_string(),
        notes: geometry_notes,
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

    let s1 = meta.sector_1_end_m;
    let s2 = meta.sector_2_end_m;
    let sectors = vec![
        Sector {
            sector: 1,
            start_s_m: 0.0,
            end_s_m: s1,
        },
        Sector {
            sector: 2,
            start_s_m: s1,
            end_s_m: s2,
        },
        Sector {
            sector: 3,
            start_s_m: s2,
            end_s_m: stored_length_m,
        },
    ];

    let corners: Vec<Corner> = meta
        .corners
        .iter()
        .map(|&(turns, name, entry_s_m, apex_s_m, exit_s_m)| Corner {
            turns: turns.to_string(),
            name: name.to_string(),
            entry_s_m,
            apex_s_m,
            exit_s_m,
        })
        .collect();

    let width_profile = WidthProfile {
        source: meta.width_source.to_string(),
        anchors: meta
            .width_anchors
            .iter()
            .map(|&(s_m, left_m, right_m)| WidthAnchor {
                s_m,
                left_m,
                right_m,
            })
            .collect(),
    };

    let mut elevation_anchors: Vec<ElevationAnchor> = meta
        .elevation_anchors
        .iter()
        .map(|&(s_m, y_m)| ElevationAnchor { s_m, y_m })
        .collect();
    elevation_anchors.push(ElevationAnchor {
        s_m: stored_length_m,
        y_m: meta.elevation_anchors[0].1,
    });
    let elevation_profile = ElevationProfile {
        source: meta.elevation_source.to_string(),
        published_range_m: meta.elevation_published_range_m,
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
    let [detection_x, detection_z] = point_at(&samples, meta.overtake_detection_m, 0.0);
    let [activation_x, activation_z] = point_at(&samples, meta.overtake_activation_m, 0.0);

    let straight_mode_zones: Vec<Zone> = meta
        .zones
        .iter()
        .map(|&(name, start_s_m, end_s_m)| Zone {
            name: name.to_string(),
            start_s_m,
            end_s_m,
        })
        .collect();

    let overtake = Overtake {
        detection_s_m: meta.overtake_detection_m,
        detection_x,
        detection_z,
        activation_s_m: meta.overtake_activation_m,
        activation_x,
        activation_z,
    };

    let kerbs: Vec<Kerb> = meta
        .kerbs
        .iter()
        .map(|&(corner, start_s_m, end_s_m, side, width_m)| Kerb {
            corner: corner.to_string(),
            start_s_m,
            end_s_m,
            side,
            width_m,
        })
        .collect();

    let run_off: Vec<RunOff> = meta
        .run_off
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

    let barriers = build_barriers(stored_length_m, meta.barriers_left, meta.barriers_right);

    let track_limit_boundary = build_boundary(&samples, &width_profile);

    let racing_line = racing_line::compute(&centerline, &samples, &width_profile);

    let scenery_anchors: Vec<SceneryAnchor> = meta
        .scenery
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

    let field_sources: BTreeMap<String, String> = meta
        .field_sources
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
        draft: meta.draft_path.to_string(),
        field_sources,
    };

    let features = Features {
        bridges: meta
            .bridges
            .iter()
            .map(|&(name, start_s_m, end_s_m, clearance_m)| FeatureSpan {
                name: name.to_string(),
                start_s_m,
                end_s_m,
                clearance_m,
            })
            .collect(),
        tunnels: meta
            .tunnels
            .iter()
            .map(|&(name, start_s_m, end_s_m, clearance_m)| FeatureSpan {
                name: name.to_string(),
                start_s_m,
                end_s_m,
                clearance_m,
            })
            .collect(),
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
        features,
    }
}

fn signed_area(points: &[[f64; 2]]) -> f64 {
    let count = points.len();
    let mut sum = 0.0;
    for (index, a) in points.iter().enumerate() {
        let b = points[(index + 1) % count];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    sum / 2.0
}

fn build_barriers(
    length_m: f64,
    barriers_left: &[(&str, f64, f64, f64, BarrierKind)],
    barriers_right: &[(&str, f64, f64, f64, BarrierKind)],
) -> Vec<Barrier> {
    let mut barriers = Vec::with_capacity(barriers_left.len() + barriers_right.len());
    for side in [Side::Left, Side::Right] {
        let segments = match side {
            Side::Left => barriers_left,
            Side::Right => barriers_right,
        };
        for &(name, start_s_m, end_s_m, offset_m, kind) in segments {
            let end_s_m = if end_s_m.is_nan() { length_m } else { end_s_m };
            barriers.push(Barrier {
                name: name.to_string(),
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

fn build_boundary(samples: &CenterlineSamples, width_profile: &WidthProfile) -> TrackLimitBoundary {
    let length_m = samples.length_m();
    let mut left = Vec::with_capacity(samples.frames().len());
    let mut right = Vec::with_capacity(samples.frames().len());
    for frame in samples.frames() {
        let (left_width, right_width) = width_profile.sample(frame.s_m, length_m);
        left.push([
            round_to(frame.x + frame.left_x * left_width, 3),
            round_to(frame.z + frame.left_z * left_width, 3),
        ]);
        right.push([
            round_to(frame.x - frame.left_x * right_width, 3),
            round_to(frame.z - frame.left_z * right_width, 3),
        ]);
    }
    TrackLimitBoundary {
        definition: "left and right track edges: centreline offset by width_profile (left positive, right negative), one point per centreline point".to_string(),
        left,
        right,
    }
}
