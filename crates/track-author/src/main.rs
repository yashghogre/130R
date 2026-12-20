//! Developer-only authoring tool for production track packs.
//!
//! It reads a reviewed OpenStreetMap draft (`data/tracks/drafts/<circuit>.json`)
//! and writes the production pack (`data/tracks/<circuit>.json`) from the draft
//! centreline plus the curated metadata in the circuit module (`monza.rs`,
//! `suzuka.rs`, `buddh.rs`, `cota.rs` or `monaco.rs`). The generated pack is
//! validated with the public library validator before it is written.
//! `--circuit` selects one preset: `monza`, `suzuka`, `buddh`, `cota` or
//! `monaco`; without it all five are built.

#![forbid(unsafe_code)]

mod buddh;
mod common;
mod cota;
mod monaco;
mod monza;
mod pack;
mod racing_line;
mod suzuka;

use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;

use serde::Deserialize;

/// Supported circuits: key, default draft path and default output path.
const CIRCUITS: &[(&str, &str, &str)] = &[
    (
        "monza",
        "data/tracks/drafts/monza.json",
        "data/tracks/monza.json",
    ),
    (
        "suzuka",
        "data/tracks/drafts/suzuka.json",
        "data/tracks/suzuka.json",
    ),
    (
        "buddh",
        "data/tracks/drafts/buddh.json",
        "data/tracks/buddh.json",
    ),
    (
        "cota",
        "data/tracks/drafts/cota.json",
        "data/tracks/cota.json",
    ),
    (
        "monaco",
        "data/tracks/drafts/monaco.json",
        "data/tracks/monaco.json",
    ),
];

const USAGE: &str = "usage: track-author [--circuit monza|suzuka|buddh|cota|monaco] [--draft <path>] [--out <path>]";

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
        Ok(summary) => {
            println!("{summary}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<String, String> {
    let mut circuit: Option<String> = None;
    let mut draft_override: Option<PathBuf> = None;
    let mut out_override: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--circuit" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("--circuit needs a circuit; {USAGE}"))?;
                if !CIRCUITS.iter().any(|&(key, _, _)| key == value) {
                    return Err(format!("unknown circuit `{value}`; {USAGE}"));
                }
                circuit = Some(value);
            }
            "--draft" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--draft needs a path".to_string())?;
                draft_override = Some(PathBuf::from(value));
            }
            "--out" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--out needs a path".to_string())?;
                out_override = Some(PathBuf::from(value));
            }
            other => {
                return Err(format!("unknown argument `{other}`; {USAGE}"));
            }
        }
    }
    if let Some(circuit) = circuit {
        return build_circuit(&circuit, draft_override, out_override);
    }
    if draft_override.is_some() || out_override.is_some() {
        return Err(format!("--draft and --out require --circuit; {USAGE}"));
    }
    let mut summaries = Vec::with_capacity(CIRCUITS.len());
    for &(key, _, _) in CIRCUITS {
        summaries.push(build_circuit(key, None, None)?);
    }
    Ok(summaries.join("\n"))
}

fn build_circuit(
    circuit: &str,
    draft_override: Option<PathBuf>,
    out_override: Option<PathBuf>,
) -> Result<String, String> {
    let (_, default_draft, default_out) = CIRCUITS
        .iter()
        .find(|&&(key, _, _)| key == circuit)
        .copied()
        .ok_or_else(|| format!("unknown circuit `{circuit}`; {USAGE}"))?;
    let draft_path = draft_override.unwrap_or_else(|| PathBuf::from(default_draft));
    let out_path = out_override.unwrap_or_else(|| PathBuf::from(default_out));
    let draft_text = fs::read_to_string(&draft_path)
        .map_err(|err| format!("could not read {}: {err}", draft_path.display()))?;
    let draft: Draft = serde_json::from_str(&draft_text)
        .map_err(|err| format!("could not parse {}: {err}", draft_path.display()))?;
    if draft.circuit != circuit {
        return Err(format!(
            "draft {} is for circuit `{}`, not `{circuit}`",
            draft_path.display(),
            draft.circuit
        ));
    }
    let pack = match circuit {
        "monza" => monza::build(&draft),
        "suzuka" => suzuka::build(&draft),
        "buddh" => buddh::build(&draft),
        "cota" => cota::build(&draft),
        "monaco" => monaco::build(&draft),
        other => return Err(format!("unknown circuit `{other}`")),
    };
    pack.validate().map_err(|problems| {
        format!(
            "generated pack failed validation:\n  {}",
            problems.join("\n  ")
        )
    })?;
    let mut json = serde_json::to_string_pretty(&pack)
        .map_err(|err| format!("could not render pack: {err}"))?;
    json.push('\n');
    write_file(&out_path, &json)?;
    Ok(summary(&pack, &out_path))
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
