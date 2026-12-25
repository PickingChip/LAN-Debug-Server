use std::process::Command;

#[test]
fn help_exits_successfully() {
    let output = Command::new(env!("CARGO_BIN_EXE_lan-debug-server"))
        .arg("--help")
        .output()
        .expect("run --help");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("--jlink-path"));
    assert!(stdout.contains("--data-dir"));
    assert!(stdout.contains("--bind"));
}

#[test]
fn invalid_jlink_path_exits_nonzero() {
    let output = Command::new(env!("CARGO_BIN_EXE_lan-debug-server"))
        .args(["--jlink-path", "/definitely/missing/jlink"])
        .output()
        .expect("run with invalid jlink path");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("J-Link path is invalid") || stderr.contains("invalid"),
        "stderr was: {stderr}"
    );
}
