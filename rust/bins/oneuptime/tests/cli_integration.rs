//! Integration tests exercising the compiled `oneuptime` binary.

#[cfg(unix)]
use std::io::{BufRead, BufReader};
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use std::time::{Duration, Instant};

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

#[cfg(unix)]
#[test]
fn oneuptime_binary_home_role_stops_cleanly_on_sigterm() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime");
    let free = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = free.local_addr()?.port().to_string();
    drop(free);
    let mut child = std::process::Command::new(bin)
        .args(["--role", "home", "--port", &port])
        .env("BIND_HOST", "127.0.0.1")
        .env("OPENTELEMETRY_PROMETHEUS_PORT", "off")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let stdout = child.stdout.take().ok_or("missing stdout")?;
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let mut saw_listening = false;
    for _ in 0..40 {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        if line.contains("oneuptime server listening") {
            saw_listening = true;
            break;
        }
    }
    assert!(saw_listening, "expected server listening log line");

    // Send SIGTERM to exercise wait_for_os_shutdown_signal() + run_cli() shutdown path.
    let pid = child.id().to_string();
    let kill_status = std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()?;
    assert!(kill_status.success());

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            return Err("oneuptime --role home did not exit after SIGTERM".into());
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    assert!(status.success(), "expected clean exit, got {status}");
    Ok(())
}
