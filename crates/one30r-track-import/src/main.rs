//! Developer-only command-line entry point for the 130R track importer.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use one30r_track_import::fetch;
use one30r_track_import::json;
use one30r_track_import::osm;
use one30r_track_import::output;
use one30r_track_import::pipeline::{self, ImportedCircuit};

const USAGE: &str = "\
one30r-track-import - developer-only OpenStreetMap track importer for 130R

Usage:
  one30r-track-import [OPTIONS]

Reads Overpass responses (from the cache or a fresh pull), writes draft track
packs for Monza, Suzuka, COTA, Monaco and Buddh, and two Markdown validation
reports: 03a (Monza, Suzuka, COTA) and 03b (Monaco, Buddh).

Options:
  --cache-dir <DIR>   Overpass response cache (default: .cache/overpass)
  --out-dir <DIR>     Draft pack output directory (default: data/tracks/drafts)
  --report <FILE>     Markdown report for Spike 3a (default: docs/spikes/03a-track-import-report.md)
  --report-3b <FILE>  Markdown report for Spike 3b (default: docs/spikes/03b-track-import-report.md)
  --refresh           Ignore cached responses and fetch fresh from Overpass
  -h, --help          Print this help
";

#[derive(Debug)]
struct Options {
    cache_dir: PathBuf,
    out_dir: PathBuf,
    report: PathBuf,
    report_3b: PathBuf,
    refresh: bool,
}

fn parse_options(mut args: impl Iterator<Item = String>) -> Result<Option<Options>, String> {
    let mut options = Options {
        cache_dir: PathBuf::from(".cache/overpass"),
        out_dir: PathBuf::from("data/tracks/drafts"),
        report: PathBuf::from("docs/spikes/03a-track-import-report.md"),
        report_3b: PathBuf::from("docs/spikes/03b-track-import-report.md"),
        refresh: false,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--refresh" => options.refresh = true,
            "--cache-dir" => {
                options.cache_dir = PathBuf::from(
                    args.next()
                        .ok_or("--cache-dir requires a directory argument")?,
                );
            }
            "--out-dir" => {
                options.out_dir = PathBuf::from(
                    args.next()
                        .ok_or("--out-dir requires a directory argument")?,
                );
            }
            "--report" => {
                options.report =
                    PathBuf::from(args.next().ok_or("--report requires a file argument")?);
            }
            "--report-3b" => {
                options.report_3b =
                    PathBuf::from(args.next().ok_or("--report-3b requires a file argument")?);
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    Ok(Some(options))
}

fn write_file(path: &Path, contents: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    fs::write(path, contents).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

fn run(options: &Options) -> Result<bool, String> {
    let mut imported: Vec<ImportedCircuit> = Vec::new();
    for spec in &pipeline::CIRCUITS {
        let cached = fetch::load_or_fetch(
            &options.cache_dir,
            spec.cache_file,
            spec.overpass_query,
            // `--refresh` on the command line ignores an existing cache file.
            options.refresh,
        )
        .map_err(|error| format!("{}: {error}", spec.key))?;
        let doc = json::parse(&cached.body).map_err(|error| {
            format!("{}: invalid Overpass JSON: {error}", cached.path.display())
        })?;
        let pull =
            osm::parse_osm(&doc).map_err(|error| format!("{}: {error}", cached.path.display()))?;
        let pack =
            pipeline::build_pack(spec, &pull).map_err(|error| format!("{}: {error}", spec.key))?;

        let pack_path = options.out_dir.join(format!("{}.json", spec.key));
        write_file(&pack_path, &output::render_pack(&pack))?;

        println!(
            "{}: {:.2} m ({:+.3}% vs {:.1} m official), {} points @ {:.3} m, {} used / {} excluded ways, {} crossings, validation {}",
            spec.key,
            pack.length_m,
            pack.length_delta_pct,
            spec.official_length_m,
            pack.points.len(),
            pack.actual_spacing_m,
            pack.route.used_ways.len(),
            pack.route.excluded_ways.len(),
            pack.crossings.len(),
            if pack.validation.passed {
                "PASS"
            } else {
                "FAIL"
            }
        );
        imported.push(pack);
    }

    let mut spike_3a: Vec<ImportedCircuit> = Vec::new();
    let mut spike_3b: Vec<ImportedCircuit> = Vec::new();
    for pack in &imported {
        if matches!(pack.spec.key, "monaco" | "buddh") {
            spike_3b.push(pack.clone());
        } else {
            spike_3a.push(pack.clone());
        }
    }
    write_file(&options.report, &output::render_report(&spike_3a))?;
    write_file(&options.report_3b, &output::render_hard_report(&spike_3b))?;
    let all_passed = imported.iter().all(|pack| pack.validation.passed);
    if !all_passed {
        eprintln!(
            "one30r-track-import: validation failed; see {} and {}",
            options.report.display(),
            options.report_3b.display()
        );
    }
    Ok(all_passed)
}

fn main() -> ExitCode {
    let options = match parse_options(std::env::args().skip(1)) {
        Ok(Some(options)) => options,
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("one30r-track-import: {message}");
            eprint!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&options) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("one30r-track-import: {message}");
            ExitCode::FAILURE
        }
    }
}
