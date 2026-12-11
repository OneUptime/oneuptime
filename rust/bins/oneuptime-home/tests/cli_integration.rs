//! Integration tests for the `oneuptime-home` binary.

#[test]
fn oneuptime_home_binary_runs() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime-home");
    assert!(std::process::Command::new(bin)
        .arg("--check-config")
        .output()?
        .status
        .success());
    assert!(!std::process::Command::new(bin)
        .arg("--unknown")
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
