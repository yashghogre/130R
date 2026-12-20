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
