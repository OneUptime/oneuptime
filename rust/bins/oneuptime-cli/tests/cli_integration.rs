//! Integration tests for `oneuptime-cli`.

#[test]
fn oneuptime_cli_binary_runs() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime-cli");
    assert!(std::process::Command::new(bin)
        .arg("info")
        .output()?
        .status
        .success());
    assert!(!std::process::Command::new(bin)
        .arg("nope")
        .output()?
        .status
        .success());
    assert!(!std::process::Command::new(bin)
        .env("ENCRYPTION_SECRET_FILE", "/nonexistent/secret")
        .arg("info")
        .output()?
        .status
        .success());
    Ok(())
}
