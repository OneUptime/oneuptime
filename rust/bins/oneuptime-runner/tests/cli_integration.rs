//! Integration tests for `oneuptime-runner`.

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

/// Runs the runner against a local OneUptime that records every call, sends `signal` once the
/// runner is talking to it, and checks the runner signs off and exits cleanly.
#[cfg(unix)]
async fn signs_off_on(signal: &str) -> Result<(), Box<dyn std::error::Error>> {
    use axum::http::{StatusCode, Uri};
    use std::future::IntoFuture;
    use std::process::Stdio;
    use std::time::Duration;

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
        .env("PORT", "0")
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
    assert!(tokio::process::Command::new("kill")
        .args([format!("-{signal}").as_str(), pid.as_str()])
        .status()
        .await?
        .success());

    let out = tokio::time::timeout(Duration::from_secs(60), runner.wait_with_output()).await??;
    assert!(out.status.success(), "SIG{signal}: {out:?}");
    assert!(String::from_utf8(out.stdout)?.contains("\"status\":\"disconnected\""));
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
