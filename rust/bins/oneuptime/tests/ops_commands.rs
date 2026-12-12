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

#[test]
fn backup_and_restore_run_and_exit_as_the_scripts() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;

    let bin = env!("CARGO_BIN_EXE_oneuptime");
    let folder = tempfile::tempdir()?;
    let fake_bin = folder.path().join("bin");
    std::fs::create_dir(&fake_bin)?;
    std::fs::write(fake_bin.join("docker"), "#!/bin/sh\nexit 1\n")?;
    std::fs::set_permissions(
        fake_bin.join("docker"),
        std::fs::Permissions::from_mode(0o755),
    )?;
    std::fs::write(folder.path().join("config.env"), "")?;
    let backup = Command::new(bin)
        .args(["backup", "--folder"])
        .arg(folder.path())
        .env("PATH", &fake_bin)
        .output()?;
    assert_eq!(backup.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&backup.stdout).contains("Backup failed: pg_dump exited with 1.")
    );
    let restore = Command::new(bin)
        .args(["restore", "--folder"])
        .arg(folder.path())
        .env("PATH", &fake_bin)
        .output()?;
    assert_eq!(restore.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&restore.stderr)
        .starts_with("Restore failed: there is no backup in "));
    // init writes config.env as the installer does, and stops where npm start stops: Docker does not answer.
    std::fs::remove_file(folder.path().join("config.env"))?;
    std::fs::write(folder.path().join("config.example.env"), "HOST=localhost\n")?;
    let init = Command::new(bin)
        .args(["init", "--host", "example.com", "--folder"])
        .arg(folder.path())
        .env("PATH", &fake_bin)
        .output()?;
    assert_eq!(init.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&init.stdout).contains("  ✗ Docker did not answer (no answer).")
    );
    assert_eq!(
        std::fs::read_to_string(folder.path().join("config.env"))?,
        "HOST=example.com\n"
    );
    Ok(())
}
