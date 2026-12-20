//! Developer-only authoring tool for production track packs.
//!
//! It reads the reviewed OpenStreetMap drafts (`data/tracks/drafts/*.json`)
//! and writes the shipped packs (`data/tracks/*.json`) from each draft
//! centreline plus the curated circuit metadata in `monza.rs` or `monaco.rs`.
//! Every generated pack is validated with the public library validator before
//! it is written.
//!
//! With no arguments the tool rebuilds every preset (Monza and Monaco); pass
//! `--draft <path> --out <path>` to author a single pack from another draft.

mod monaco;
mod monza;
mod racing_line;

use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;

use engine::track::CenterlineSamples;
use engine::track::TrackLimitBoundary;
use engine::track::WidthProfile;
use serde::Deserialize;

/// Every shipped preset: draft path and output path.
const PRESETS: &[(&str, &str)] = &[
    ("data/tracks/drafts/monza.json", "data/tracks/monza.json"),
    ("data/tracks/drafts/monaco.json", "data/tracks/monaco.json"),
];

#[derive(Debug, Deserialize)]
pub struct Draft {
    pub circuit: String,
    pub name: String,
    pub official_length_m: f64,
    pub provenance: DraftProvenance,
    pub projection: DraftProjection,
    pub start_finish: DraftStartFinish,
    pub centerline: DraftCenterline,
}

#[derive(Debug, Deserialize)]
pub struct DraftProvenance {
    pub source: String,
    pub source_url: String,
    pub queried_via: String,
    pub osm_base_timestamp: String,
    pub license: String,
    pub license_url: String,
    pub attribution: String,
    pub official_f1_fia_maps_or_satellite_imagery_used: bool,
    pub importer: String,
}

#[derive(Debug, Deserialize)]
pub struct DraftProjection {
    pub origin_lat_deg: f64,
    pub origin_lon_deg: f64,
}

#[derive(Debug, Deserialize)]
pub struct DraftStartFinish {
    pub x: f64,
    pub z: f64,
    pub source: String,
}

#[derive(Debug, Deserialize)]
pub struct DraftCenterline {
    pub closed: bool,
    pub spline: String,
    pub points: Vec<[f64; 2]>,
}

fn main() -> ExitCode {
    match run() {
        Ok(summaries) => {
            for summary in summaries {
                println!("{summary}");
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<Vec<String>, String> {
    let mut draft_path: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--draft" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--draft needs a path".to_string())?;
                draft_path = Some(PathBuf::from(value));
            }
            "--out" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--out needs a path".to_string())?;
                out_path = Some(PathBuf::from(value));
            }
            other => {
                return Err(format!(
                    "unknown argument `{other}`; usage: track-author [--draft <path>] [--out <path>]"
                ));
            }
        }
    }
    let jobs: Vec<(PathBuf, PathBuf)> = match (draft_path, out_path) {
        (None, None) => PRESETS
            .iter()
            .map(|&(draft, out)| (PathBuf::from(draft), PathBuf::from(out)))
            .collect(),
        (Some(draft), Some(out)) => vec![(draft, out)],
        _ => {
            return Err(
                "pass both --draft <path> and --out <path>, or neither to rebuild every preset"
                    .to_string(),
            );
        }
    };
    let mut summaries = Vec::with_capacity(jobs.len());
    for (draft_path, out_path) in jobs {
        summaries.push(build_one(&draft_path, &out_path)?);
    }
    Ok(summaries)
}

fn build_one(draft_path: &Path, out_path: &Path) -> Result<String, String> {
    let draft_text = fs::read_to_string(draft_path)
        .map_err(|err| format!("could not read {}: {err}", draft_path.display()))?;
    let draft: Draft = serde_json::from_str(&draft_text)
        .map_err(|err| format!("could not parse {}: {err}", draft_path.display()))?;
    let pack = match draft.circuit.as_str() {
        "monza" => monza::build(&draft),
        "monaco" => monaco::build(&draft),
        other => return Err(format!("no authoring preset for circuit `{other}`")),
    };
    pack.validate().map_err(|problems| {
        format!(
            "generated {} pack failed validation:\n  {}",
            draft.circuit,
            problems.join("\n  ")
        )
    })?;
    let mut json = serde_json::to_string_pretty(&pack)
        .map_err(|err| format!("could not render pack: {err}"))?;
    json.push('\n');
    write_file(out_path, &json)?;
    Ok(summary(&pack, out_path))
}

fn write_file(path: &Path, contents: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("could not create {}: {err}", parent.display()))?;
    }
    fs::write(path, contents).map_err(|err| format!("could not write {}: {err}", path.display()))
}

fn summary(pack: &engine::track::TrackPack, out_path: &Path) -> String {
    let length = pack.centerline.length_m;
    let delta = (length - pack.official_length_m) / pack.official_length_m * 100.0;
    let model = &pack.racing_line.speed_model;
    let low_speed = pack
        .racing_line
        .speed_kmh
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min);
    let high_speed = pack
        .racing_line
        .speed_kmh
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    format!(
        "wrote {}\n  centreline: {} points, {length:.2} m ({delta:+.3} % vs official {:.1} m)\n  elevation range: {:.2} m (published {:.2} m)\n  straight mode zones: {}\n  racing line: estimated lap {:.2} s, {low_speed:.1}–{high_speed:.1} km/h",
        out_path.display(),
        pack.centerline.points.len(),
        pack.official_length_m,
        pack.elevation_profile.range_m(),
        pack.elevation_profile.published_range_m,
        pack.straight_mode_zones.len(),
        model.estimated_lap_time_s,
    )
}

/// Rounds to `decimals` decimal places and normalises -0.0 to 0.0.
pub(crate) fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    let rounded = (value * factor).round() / factor;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// World point at station `s_m` and signed lateral offset `lateral_m`.
pub(crate) fn point_at(samples: &CenterlineSamples, s_m: f64, lateral_m: f64) -> [f64; 2] {
    let frame = samples.at_s(s_m);
    [
        round_to(frame.x + frame.left_x * lateral_m, 3),
        round_to(frame.z + frame.left_z * lateral_m, 3),
    ]
}

/// Twice the signed area enclosed by the centreline in the x-z plane.
pub(crate) fn signed_area(points: &[[f64; 2]]) -> f64 {
    let count = points.len();
    let mut sum = 0.0;
    for (index, a) in points.iter().enumerate() {
        let b = points[(index + 1) % count];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    sum / 2.0
}

/// Track-limit boundary: the centreline offset by `width_profile` on both sides.
pub(crate) fn build_boundary(
    samples: &CenterlineSamples,
    width_profile: &WidthProfile,
) -> TrackLimitBoundary {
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
