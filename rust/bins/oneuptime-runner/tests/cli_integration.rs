//! Integration tests for `oneuptime-runner`.

#[test]
fn oneuptime_runner_binary_runs() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime-runner");
    assert!(std::process::Command::new(bin)
        .arg("--check-config")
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
