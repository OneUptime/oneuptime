//! Integration tests for `oneuptime-agent`.

#[test]
fn oneuptime_agent_binary_runs() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime-agent");
    assert!(std::process::Command::new(bin)
        .arg("--check-config")
        .output()?
        .status
        .success());
    assert!(!std::process::Command::new(bin)
        .args(["--collector", "bad"])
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
