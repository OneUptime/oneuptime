//! Integration tests for `oneuptime-runner`.

#[test]
fn oneuptime_runner_binary_runs() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime-runner");
    let check_out = std::process::Command::new(bin)
        .arg("--check-config")
        .output()?;
    assert!(check_out.status.success());
    let stdout = String::from_utf8(check_out.stdout)?;
    assert!(stdout.contains("\"binary\":\"oneuptime-runner\""));
    assert!(stdout.contains("\"sandboxMode\":\"host\""));

    // Verify sandbox succeeds for self-hosted project runner
    assert!(std::process::Command::new(bin)
        .arg("--verify-sandbox")
        .output()?
        .status
        .success());

    // Global runner hard-refuses host sandbox on --verify-sandbox
    assert!(!std::process::Command::new(bin)
        .env("ONEUPTIME_RUNNER_IS_GLOBAL", "true")
        .arg("--verify-sandbox")
        .output()?
        .status
        .success());

    assert!(!std::process::Command::new(bin)
        .arg("--bad")
        .output()?
        .status
        .success());
    assert!(!std::process::Command::new(bin)
        .env("ENCRYPTION_SECRET_FILE", "/nonexistent/secret")
        .arg("--check-config")
        .output()?
        .status
        .success());
    Ok(())
}
