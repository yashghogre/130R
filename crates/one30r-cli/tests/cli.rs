use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(args)
        .output()
        .expect("run the 130r binary")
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
    let log = one30r_core::InputLog {
        preset: one30r_core::Preset::Advanced,
        calibration: one30r_core::SteeringCalibration::X,
        substeps: one30r_core::DEFAULT_SUBSTEPS,
        seed: 130,
        actions: vec![
            one30r_core::ActionState::default()
                .with(one30r_core::ActionState::THROTTLE, true);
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
