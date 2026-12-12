//! Integration tests exercising the compiled `oneuptime` binary.

#[test]
fn oneuptime_binary_check_config_and_error_exit() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime");

    let ok = std::process::Command::new(bin)
        .args(["--role", "all", "--check-config"])
        .output()?;
    assert!(ok.status.success());
    assert!(String::from_utf8_lossy(&ok.stdout).contains("\"role\":\"all\""));

    let bad = std::process::Command::new(bin)
        .args(["--role", "bogus", "--check-config"])
        .output()?;
    assert!(!bad.status.success());

    let bad_env = std::process::Command::new(bin)
        .env("ENCRYPTION_SECRET_FILE", "/nonexistent/secret-file-path")
        .args(["--check-config"])
        .output()?;
    assert!(!bad_env.status.success());
    Ok(())
}
