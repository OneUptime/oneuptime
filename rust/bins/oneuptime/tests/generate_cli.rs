//! `oneuptime generate`: the binary writes a target, `--check` passes on what it wrote and
//! fails, naming the file, once a generated file is edited by hand.

use std::process::Command;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn oneuptime(args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new(env!("CARGO_BIN_EXE_oneuptime"))
        .args(args)
        // The repository root is found from here (rust/bins/oneuptime).
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
}

#[test]
fn generate_ts_sdk_then_check_catches_a_hand_edit() -> TestResult {
    let out = tempfile::tempdir()?;
    let dir = out.path().to_str().ok_or("temp dir is not UTF-8")?;

    let written = oneuptime(&["generate", "ts-sdk", "--out", dir])?;
    assert!(
        written.status.success(),
        "{}",
        String::from_utf8_lossy(&written.stderr)
    );
    assert!(String::from_utf8_lossy(&written.stdout).starts_with("ts-sdk: wrote "));
    let incident = out.path().join("src/generated/DatabaseModels/Incident.ts");
    assert!(std::fs::read_to_string(&incident)?.contains("export interface Incident {"));

    let fresh = oneuptime(&["generate", "ts-sdk", "--out", dir, "--check"])?;
    assert!(
        fresh.status.success(),
        "{}",
        String::from_utf8_lossy(&fresh.stderr)
    );
    assert!(String::from_utf8_lossy(&fresh.stdout).contains("are up to date"));

    std::fs::write(&incident, "// edited by hand\n")?;
    let stale = oneuptime(&["generate", "ts-sdk", "--out", dir, "--check"])?;
    assert!(!stale.status.success());
    let message = String::from_utf8_lossy(&stale.stderr);
    assert!(
        message.contains("src/generated/DatabaseModels/Incident.ts differs"),
        "{message}"
    );
    Ok(())
}

#[test]
fn generate_refuses_an_unknown_target_and_a_missing_repository() -> TestResult {
    let unknown = oneuptime(&["generate", "everything"])?;
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("invalid value 'everything'"));

    let elsewhere = tempfile::tempdir()?;
    let root = elsewhere.path().to_str().ok_or("temp dir is not UTF-8")?;
    let missing = oneuptime(&["generate", "mcp", "--repo-root", root])?;
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("VERSION"));
    Ok(())
}
