//! Integration tests for `oneuptime-runner`.

/// A port nothing listens on now, for a Runner's own server (`PORT`): Node's
/// Runner reads `PORT=0` as no port and keeps its default, 3875.
fn free_port() -> std::io::Result<String> {
    Ok(std::net::TcpListener::bind("0.0.0.0:0")?
        .local_addr()?
        .port()
        .to_string())
}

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

/// The runner's output for `--check-config` with `vars` set and nothing else of the
/// runner's own settings.
fn check_config_with(vars: &[(&str, &str)]) -> Result<String, Box<dyn std::error::Error>> {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_oneuptime-runner"));
    command.arg("--check-config");
    for name in [
        "LOG_LEVEL",
        "LOG_FORMAT",
        "PORT",
        "ONEUPTIME_RUNNER_SANDBOX_MODE",
        "RUST_LOG",
    ] {
        command.env_remove(name);
    }
    for (name, value) in vars {
        command.env(name, value);
    }
    let out = command.output()?;
    assert!(out.status.success(), "{out:?}");
    Ok(String::from_utf8(out.stdout)?)
}

#[test]
fn the_runner_logs_at_log_level_in_log_format_and_says_what_it_cannot_use(
) -> Result<(), Box<dyn std::error::Error>> {
    // Node's warnings, recorded from its code.
    let warnings = [
        "Invalid environment variable LOG_FORMAT=\"logfmt\" (expected one of text, json, in any case). Logging as text instead.",
        "Invalid environment variable PORT=\"abc\" (expected a whole number). Falling back to default 3875.",
        "ONEUPTIME_RUNNER_SANDBOX_MODE=\"Bogus\" is not a recognised sandbox mode; falling back to un-sandboxed host mode (refused on Global Runners). Valid values: host, docker, podman, gvisor, kata.",
    ];
    let settings = [
        ("LOG_FORMAT", "logfmt"),
        ("PORT", "abc"),
        ("ONEUPTIME_RUNNER_SANDBOX_MODE", "Bogus"),
    ];
    // At INFO, the default, each is said as a warning.
    let said = check_config_with(&settings)?;
    for warning in warnings {
        let line = said
            .lines()
            .find(|line| line.contains(warning))
            .ok_or(format!("not said: {warning}\n{said}"))?;
        assert!(line.contains("WARN"), "{line}");
    }
    assert!(said.contains("\"metricsPort\":3875"), "{said}");
    assert!(said.contains("\"sandboxMode\":\"host\""), "{said}");

    // At ERROR, none is.
    let mut quiet = settings.to_vec();
    quiet.push(("LOG_LEVEL", " error "));
    let said = check_config_with(&quiet)?;
    assert!(
        warnings.iter().all(|warning| !said.contains(warning)),
        "{said}"
    );

    // As JSON lines, at DEBUG.
    let said = check_config_with(&[
        ("LOG_FORMAT", " JSON "),
        ("PORT", "abc"),
        ("LOG_LEVEL", "debug"),
    ])?;
    let line = said
        .lines()
        .find(|line| line.contains("Invalid environment variable PORT"))
        .ok_or(said.clone())?;
    let logged: serde_json::Value = serde_json::from_str(line)?;
    assert_eq!(logged["level"], "WARN");
    assert_eq!(logged["fields"]["message"], warnings[1]);
    Ok(())
}

/// Leaves in `temp` what a step of a runner killed mid-step leaves: its directory, with its
/// secret, in the runner's kubeconfig or SSH directory (`parent`).
#[cfg(unix)]
fn plant(
    temp: &std::path::Path,
    parent: &str,
    step: &str,
) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    let dir = temp.join(parent).join(step);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("config"), "left by a step")?;
    Ok(dir)
}

/// Runs the runner against a local OneUptime that records every call, sends `signal` once the
/// runner is talking to it, and checks the runner signs off and exits cleanly, with what a
/// step left in its temporary directory removed when it started and when it stopped.
#[cfg(unix)]
async fn signs_off_on(signal: &str) -> Result<(), Box<dyn std::error::Error>> {
    use axum::http::{StatusCode, Uri};
    use std::future::IntoFuture;
    use std::process::Stdio;
    use std::time::Duration;

    let temp = tempfile::tempdir()?;
    let before = plant(temp.path(), "oneuptime-kubectl", "job-before")?;

    let (calls_tx, mut calls) = tokio::sync::mpsc::unbounded_channel::<String>();
    let oneuptime = axum::Router::new().fallback(move |uri: Uri| {
        let calls_tx = calls_tx.clone();
        async move {
            let path = uri.path().to_string();
            let status = if path == "/runner-ingest/disconnect" {
                StatusCode::OK
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            };
            let _ = calls_tx.send(path);
            status
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let oneuptime_url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(axum::serve(listener, oneuptime).into_future());

    let runner = tokio::process::Command::new(env!("CARGO_BIN_EXE_oneuptime-runner"))
        .env("ONEUPTIME_URL", &oneuptime_url)
        .env(
            "ONEUPTIME_RUNNER_ID",
            "11111111-1111-1111-1111-111111111111",
        )
        .env("ONEUPTIME_RUNNER_KEY", "test-key-12345678")
        .env("PORT", free_port()?)
        .env("TMPDIR", temp.path())
        .env_remove("ONEUPTIME_RUNNER_IS_GLOBAL")
        .env_remove("ONEUPTIME_RUNNER_SANDBOX_MODE")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let pid = runner.id().ok_or("runner exited at once")?.to_string();

    // Any call means the runner is up, with its signal handlers in place.
    let first_call = tokio::time::timeout(Duration::from_secs(60), calls.recv())
        .await?
        .ok_or("OneUptime fake stopped")?;
    assert!(first_call.starts_with("/runner-ingest/"), "{first_call}");
    assert!(!before.exists(), "{before:?}");
    let during = plant(temp.path(), "oneuptime-ssh", "job-during")?;
    assert!(tokio::process::Command::new("kill")
        .args([format!("-{signal}").as_str(), pid.as_str()])
        .status()
        .await?
        .success());

    let out = tokio::time::timeout(Duration::from_secs(60), runner.wait_with_output()).await??;
    assert!(out.status.success(), "SIG{signal}: {out:?}");
    assert!(String::from_utf8(out.stdout)?.contains("\"status\":\"disconnected\""));
    assert!(!during.exists(), "{during:?}");
    let mut later_calls = Vec::new();
    while let Ok(call) = calls.try_recv() {
        later_calls.push(call);
    }
    assert!(
        later_calls
            .iter()
            .any(|call| call == "/runner-ingest/disconnect"),
        "{later_calls:?}"
    );
    server.abort();
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn sigterm_signs_the_runner_off() -> Result<(), Box<dyn std::error::Error>> {
    signs_off_on("TERM").await
}

#[cfg(unix)]
#[tokio::test]
async fn sigint_signs_the_runner_off() -> Result<(), Box<dyn std::error::Error>> {
    signs_off_on("INT").await
}

/// Starts the runner binary against `oneuptime_url`, as a project runner on the host sandbox
/// unless `extra_env` says otherwise, with `temp` its temporary directory.
#[cfg(unix)]
fn spawn_runner(
    oneuptime_url: &str,
    args: &[&str],
    extra_env: &[(&str, &str)],
    temp: &std::path::Path,
) -> std::io::Result<tokio::process::Child> {
    tokio::process::Command::new(env!("CARGO_BIN_EXE_oneuptime-runner"))
        .args(args)
        .env("ONEUPTIME_URL", oneuptime_url)
        .env(
            "ONEUPTIME_RUNNER_ID",
            "11111111-1111-1111-1111-111111111111",
        )
        .env("ONEUPTIME_RUNNER_KEY", "test-key-12345678")
        .env("PORT", free_port()?)
        .env("RUST_LOG", "info")
        .env("NO_COLOR", "1")
        .env("TMPDIR", temp)
        .env_remove("ONEUPTIME_RUNNER_IS_GLOBAL")
        .env_remove("ONEUPTIME_RUNNER_SANDBOX_MODE")
        .envs(extra_env.iter().copied())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
}

#[cfg(unix)]
async fn send_signal(signal: &str, pid: &str) -> Result<(), Box<dyn std::error::Error>> {
    let sent = tokio::process::Command::new("kill")
        .args([format!("-{signal}").as_str(), pid])
        .status()
        .await?;
    assert!(sent.success(), "kill -{signal} {pid}");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn sigterm_while_the_sandbox_is_checked_stops_the_runner_unconnected(
) -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    // A container engine whose `--version` hangs, saying where it is when it starts. It is
    // written from another process: a file open for writing here could be inherited by a
    // child another test thread forks at that moment, and the runner would then fail to run
    // it ("Text file busy").
    let dir = tempfile::tempdir()?;
    let engine = dir.path().join("podman");
    let started = dir.path().join("engine.pid");
    let written = std::process::Command::new("/bin/sh")
        .args(["-c", r#"printf '%s' "$1" > "$0""#])
        .arg(&engine)
        .arg("#!/bin/sh\necho $$ > \"$FAKE_ENGINE_PID_FILE\"\nexec sleep 30\n")
        .status()?;
    assert!(written.success(), "could not write the fake engine");
    std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755))?;
    let path = format!(
        "{}:{}",
        dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let started_path = started.display().to_string();

    // Nothing listens here: the runner must not get as far as calling OneUptime.
    let runner = spawn_runner(
        "http://127.0.0.1:9",
        &["--sandbox-mode", "podman"],
        &[
            ("PATH", path.as_str()),
            ("FAKE_ENGINE_PID_FILE", started_path.as_str()),
        ],
        dir.path(),
    )?;
    let pid = runner.id().ok_or("runner exited at once")?.to_string();
    let deadline = Instant::now() + Duration::from_secs(60);
    let engine_pid = loop {
        let written = std::fs::read_to_string(&started).unwrap_or_default();
        if written.ends_with('\n') {
            break written.trim().to_string();
        }
        assert!(Instant::now() < deadline, "the sandbox check never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    send_signal("TERM", &pid).await?;
    // Well before the engine would answer.
    let out = tokio::time::timeout(Duration::from_secs(20), runner.wait_with_output()).await??;
    send_signal("KILL", &engine_pid).await?;
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout)?;
    assert!(
        stdout.contains(r#"{"binary":"oneuptime-runner","status":"stopped"}"#),
        "{stdout}"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_second_signal_while_signing_off_forces_the_runner_out(
) -> Result<(), Box<dyn std::error::Error>> {
    use axum::http::{StatusCode, Uri};
    use std::future::IntoFuture;
    use std::time::Duration;

    // A OneUptime that never answers the sign-off.
    let (calls_tx, mut calls) = tokio::sync::mpsc::unbounded_channel::<String>();
    let oneuptime = axum::Router::new().fallback(move |uri: Uri| {
        let calls_tx = calls_tx.clone();
        async move {
            let signing_off = uri.path() == "/runner-ingest/disconnect";
            let _ = calls_tx.send(uri.path().to_string());
            if signing_off {
                std::future::pending::<()>().await;
            }
            StatusCode::SERVICE_UNAVAILABLE
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let oneuptime_url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(axum::serve(listener, oneuptime).into_future());

    let temp = tempfile::tempdir()?;
    let runner = spawn_runner(&oneuptime_url, &[], &[], temp.path())?;
    let pid = runner.id().ok_or("runner exited at once")?.to_string();
    let first_call = tokio::time::timeout(Duration::from_secs(60), calls.recv())
        .await?
        .ok_or("OneUptime fake stopped")?;
    assert!(first_call.starts_with("/runner-ingest/"), "{first_call}");

    send_signal("TERM", &pid).await?;
    loop {
        let call = tokio::time::timeout(Duration::from_secs(60), calls.recv())
            .await?
            .ok_or("OneUptime fake stopped")?;
        if call == "/runner-ingest/disconnect" {
            break;
        }
    }
    // The sign-off is stuck: a second signal ends the runner without waiting for it.
    send_signal("INT", &pid).await?;
    let out = tokio::time::timeout(Duration::from_secs(60), runner.wait_with_output()).await??;
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stdout = String::from_utf8(out.stdout)?;
    assert!(
        stdout.contains("received SIGINT while already shutting down; forcing exit"),
        "{stdout}"
    );
    server.abort();
    Ok(())
}
