use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_130r"))
        .args(args)
        .output()
        .expect("run the 130r binary")
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let number = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "one30r-cli-unit-{}-{label}-{number}",
            std::process::id()
        ));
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
        stderr.contains("newer than the supported version 1"),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("left unchanged"), "stderr: {stderr}");
    assert_eq!(fs::read_to_string(&path).unwrap(), future);
}
