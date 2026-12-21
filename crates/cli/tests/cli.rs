#![allow(
    clippy::unwrap_used,
    reason = "integration tests unwrap expected results"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(args)
        .env("130R_NO_AUDIO", "1")
        .output()
        .expect("run the 130r binary")
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let number = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("cli-unit-{}-{label}-{number}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp config dir");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn version_prints_the_version_and_exits_zero() {
    let output = run(&["--version"]);

    assert!(output.status.success(), "status: {:?}", output.status);
    let stdout = String::from_utf8(output.stdout).expect("utf-8 stdout");
    assert_eq!(stdout.trim(), format!("130r {}", env!("CARGO_PKG_VERSION")));
}

#[test]
fn help_prints_usage_and_exits_zero() {
    let output = run(&["--help"]);

    assert!(output.status.success(), "status: {:?}", output.status);
    let stdout = String::from_utf8(output.stdout).expect("utf-8 stdout");
    assert!(stdout.contains("Usage:"), "stdout: {stdout}");
    assert!(stdout.contains("130r --version"), "stdout: {stdout}");
}

#[test]
fn unknown_flag_prints_usage_and_exits_non_zero() {
    let output = run(&["--fast"]);

    assert!(!output.status.success(), "status: {:?}", output.status);
    let stderr = String::from_utf8(output.stderr).expect("utf-8 stderr");
    assert!(stderr.contains("Usage:"), "stderr: {stderr}");
    assert!(stderr.contains("--fast"), "stderr: {stderr}");
}

#[test]
fn a_newer_schema_profile_fails_with_a_clear_message_and_is_not_overwritten() {
    let dir = TempDir::new("newer-schema");
    let path = dir.0.join("profile.json");
    let future = "{\n  \"schema_version\": 99,\n  \"name\": \"Future\",\n  \"settings\": {}\n}\n";
    fs::write(&path, future).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_130r"))
        .env("130R_CONFIG_DIR", &dir.0)
        .output()
        .expect("run the 130r binary");

    assert!(!output.status.success(), "status: {:?}", output.status);
    let stderr = String::from_utf8(output.stderr).expect("utf-8 stderr");
    assert!(stderr.contains("schema version 99"), "stderr: {stderr}");
    assert!(
        stderr.contains("newer than the supported version 3"),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("left unchanged"), "stderr: {stderr}");
    assert_eq!(fs::read_to_string(&path).unwrap(), future);
}

#[test]
fn drive_help_lists_the_prototype_options() {
    let output = run(&["drive", "--help"]);

    assert!(output.status.success(), "status: {:?}", output.status);
    let stdout = String::from_utf8(output.stdout).expect("utf-8 stdout");
    assert!(stdout.contains("Drive options:"), "stdout: {stdout}");
    assert!(
        stdout.contains("--preset beginner|advanced"),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("--steer x|y"), "stdout: {stdout}");
    assert!(stdout.contains("--log <file>"), "stdout: {stdout}");
}

#[test]
fn drive_rejects_unknown_options() {
    let output = run(&["drive", "--preset", "arcade"]);

    assert!(!output.status.success(), "status: {:?}", output.status);
    let stderr = String::from_utf8(output.stderr).expect("utf-8 stderr");
    assert!(stderr.contains("unknown preset"), "stderr: {stderr}");
    assert!(stderr.contains("Usage:"), "stderr: {stderr}");
}

#[test]
fn replay_rejects_a_missing_log_file() {
    let output = run(&["replay", "/definitely/not/a/130r/log.bin"]);

    assert!(!output.status.success(), "status: {:?}", output.status);
    let stderr = String::from_utf8(output.stderr).expect("utf-8 stderr");
    assert!(stderr.contains("130r:"), "stderr: {stderr}");
}

#[test]
fn replay_of_the_same_log_is_identical_across_processes() {
    let log = engine::InputLog {
        preset: engine::Preset::Advanced,
        calibration: engine::SteeringCalibration::X,
        substeps: engine::DEFAULT_SUBSTEPS,
        seed: 130,
        track: engine::TrackId::TestTrack,
        weather: engine::WeatherPreset::Dry,
        compound: engine::Compound::Soft,
        actions: vec![
            engine::ActionState::default().with(engine::ActionState::THROTTLE, true);
            400
        ],
    };
    let path = std::env::temp_dir().join(format!("130r-cli-replay-{}.bin", std::process::id()));
    log.save(&path).expect("save synthetic log");
    let path_text = path.to_str().expect("temp path is valid UTF-8");

    let first = run(&["replay", path_text]);
    let second = run(&["replay", path_text]);
    let _ = std::fs::remove_file(&path);

    assert!(first.status.success(), "status: {:?}", first.status);
    assert!(second.status.success(), "status: {:?}", second.status);
    assert_eq!(first.stdout, second.stdout, "replay output must match");
    let stdout = String::from_utf8(first.stdout).expect("utf-8 stdout");
    assert!(stdout.contains("ticks: 400"), "stdout: {stdout}");
    assert!(stdout.contains("history_hash: 0x"), "stdout: {stdout}");
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("laps_completed: 0")),
        "stdout: {stdout}"
    );
}

#[test]
fn track_path_override_loads_a_file_instead_of_the_embedded_pack() {
    let temp = TempDir::new("track-override");
    let log = engine::InputLog {
        preset: engine::Preset::Advanced,
        calibration: engine::SteeringCalibration::X,
        substeps: engine::DEFAULT_SUBSTEPS,
        seed: 130,
        track: engine::TrackId::Monza,
        weather: engine::WeatherPreset::Dry,
        compound: engine::Compound::Soft,
        actions: vec![engine::ActionState::default(); 10],
    };
    let log_path = temp.0.join("monza-log.bin");
    log.save(&log_path).expect("save synthetic Monza log");
    let log_text = log_path.to_str().expect("temp path is valid UTF-8");

    let embedded = Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(["replay", log_text])
        .env("130R_NO_AUDIO", "1")
        .env_remove("130R_TRACK_PATH")
        .output()
        .expect("run the 130r binary");
    assert!(embedded.status.success(), "status: {:?}", embedded.status);

    // The same pack at another path loads through 130R_TRACK_PATH.
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/tracks/monza.json");
    let copy = temp.0.join("monza-copy.json");
    fs::copy(&shipped, &copy).expect("copy the shipped Monza pack");
    let copy_text = copy.to_str().expect("temp path is valid UTF-8");
    let overridden = Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(["replay", log_text])
        .env("130R_NO_AUDIO", "1")
        .env("130R_TRACK_PATH", copy_text)
        .output()
        .expect("run the 130r binary");
    assert!(
        overridden.status.success(),
        "status: {:?}",
        overridden.status
    );
    assert_eq!(
        overridden.stdout, embedded.stdout,
        "the override pack drives the same replay as the embedded pack"
    );

    // A broken override is reported against its own path, not the embedded pack.
    let broken = temp.0.join("broken-override.json");
    fs::write(&broken, "not a track pack\n").expect("write broken pack");
    let broken_text = broken.to_str().expect("temp path is valid UTF-8");
    let failed = Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(["replay", log_text])
        .env("130R_NO_AUDIO", "1")
        .env("130R_TRACK_PATH", broken_text)
        .output()
        .expect("run the 130r binary");
    assert!(!failed.status.success(), "status: {:?}", failed.status);
    let stderr = String::from_utf8(failed.stderr).expect("utf-8 stderr");
    assert!(
        stderr.contains("broken-override.json") && stderr.contains("not valid"),
        "stderr: {stderr}"
    );
}

#[test]
fn audio_demo_writes_a_pcm_wav_without_a_device() {
    let temp = TempDir::new("audio-demo");
    let out = temp.0.join("engine-check.wav");
    let out_text = out.to_str().expect("temp path is valid UTF-8");
    let output = run(&["audio-demo", "--out", out_text]);
    assert!(output.status.success(), "status: {:?}", output.status);
    let stdout = String::from_utf8(output.stdout).expect("utf-8 stdout");
    assert!(stdout.contains("wrote"), "stdout: {stdout}");

    let bytes = fs::read(&out).expect("demo WAV written");
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    let rate = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
    assert_eq!(rate, 48_000);
    assert!(bytes.len() > 44 + 48_000 * 2 * 8, "over 8 s of audio");
    assert!(
        bytes[44..].iter().any(|&byte| byte != 0),
        "the demo is not all silence"
    );
    assert!(
        !run(&["audio-demo"]).status.success(),
        "audio-demo without --out fails"
    );
    assert!(
        !run(&["audio-demo", "--out", out_text, "--bogus"])
            .status
            .success(),
        "unknown option fails"
    );
}

#[test]
fn npm_package_metadata_matches_the_workspace_version() {
    let package = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../npm/package.json"
    ));
    assert!(
        package.contains("\"name\": \"130r\","),
        "package: {package}"
    );
    let version = format!("\"version\": \"{}\",", env!("CARGO_PKG_VERSION"));
    assert!(package.contains(version.as_str()), "package: {package}");
    assert!(
        package.contains("\"description\": \"130R — Terminal Formula Racing\","),
        "package: {package}"
    );
    assert!(
        package.contains("\"license\": \"MIT OR Apache-2.0\","),
        "package: {package}"
    );
    assert!(package.contains("\"130r\": \"130r\""), "package: {package}");
    let files = concat!(
        "\"files\": [\n",
        "    \"130r\",\n",
        "    \"README.md\",\n",
        "    \"LICENSE-MIT\",\n",
        "    \"LICENSE-APACHE\",\n",
        "    \"ODbL-1.0.txt\"\n",
        "  ],"
    );
    assert!(package.contains(files), "package: {package}");
    assert!(
        package.contains("\"os\": [\n    \"darwin\"\n  ],"),
        "package: {package}"
    );
    assert!(
        package.contains("\"cpu\": [\n    \"arm64\"\n  ],"),
        "package: {package}"
    );
    assert!(
        package.contains("\"url\": \"git+https://github.com/yashghogre/130R.git\","),
        "package: {package}"
    );
    assert!(
        package.contains("\"directory\": \"npm\""),
        "package: {package}"
    );

    let odbl = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../npm/ODbL-1.0.txt"
    ));
    assert!(odbl.starts_with("## ODC Open Database License (ODbL)\n"));
    assert!(odbl.contains("10.4 Choice of law."));
    assert!(odbl.len() > 20_000, "full ODbL text is present");

    let readme = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md"));
    assert!(readme.contains("© OpenStreetMap contributors"));
    assert!(readme.contains("Open Database License"));
}
