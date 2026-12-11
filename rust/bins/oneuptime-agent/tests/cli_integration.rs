//! Integration tests for `oneuptime-agent`.

use std::process::Command;
use std::time::Duration;

#[test]
fn oneuptime_agent_binary_runs() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime-agent");
    assert!(Command::new(bin)
        .arg("--check-config")
        .output()?
        .status
        .success());
    assert!(!Command::new(bin)
        .args(["--collector", "bad"])
        .output()?
        .status
        .success());
    assert!(!Command::new(bin)
        .env("ENCRYPTION_SECRET_FILE", "/nonexistent/secret")
        .arg("--check-config")
        .output()?
        .status
        .success());

    // Configure + status + uninstall subcommands via binary
    let dir = tempfile::tempdir()?;
    let cfg_path = dir.path().join("config.json");
    assert!(Command::new(bin)
        .env("ONEUPTIME_AGENT_CONFIG_PATH", &cfg_path)
        .args([
            "configure",
            "--secret-key",
            "binary-test-key",
            "--oneuptime-url",
            "http://127.0.0.1:1",
        ])
        .output()?
        .status
        .success());
    assert!(cfg_path.exists());

    // Spawn daemon and shut down cleanly via SIGTERM
    let mut child = Command::new(bin)
        .env("ONEUPTIME_AGENT_CONFIG_PATH", &cfg_path)
        .args([
            "--collector",
            "host",
            "--health-host",
            "127.0.0.1",
            "--health-port",
            "0",
        ])
        .spawn()?;
    std::thread::sleep(Duration::from_millis(150));
    let _ = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status();
    let status = child.wait()?;
    assert!(status.success());
    Ok(())
}
