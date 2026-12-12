//! The compiled binary runs ou-ops' commands with their scripts' exit codes.

use std::process::Command;

#[test]
fn doctor_runs_and_exits_as_npm_run_doctor() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime");
    let folder = tempfile::tempdir()?;
    let missing = Command::new(bin)
        .arg("doctor")
        .arg("--folder")
        .arg(folder.path())
        .output()?;
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stdout).contains("config.env is missing"));
    let invalid = Command::new(bin)
        .args(["doctor", "--fix", "--json"])
        .arg("--folder")
        .arg(folder.path())
        .output()?;
    assert_eq!(invalid.status.code(), Some(2));
    let report: serde_json::Value = serde_json::from_slice(&invalid.stdout)?;
    assert_eq!(report["findings"][0]["id"], "doctor-option-invalid");
    Ok(())
}
