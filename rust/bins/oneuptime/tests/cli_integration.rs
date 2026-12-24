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

/// The settings of a server whose PostgreSQL is at `url`, and which has no other datastore.
#[cfg(unix)]
fn postgres_settings(url: &str) -> Result<Vec<(&'static str, String)>, url::ParseError> {
    let url = url::Url::parse(url)?;
    Ok(vec![
        (
            "DATABASE_HOST",
            url.host_str().unwrap_or_default().to_string(),
        ),
        ("DATABASE_PORT", url.port().unwrap_or(5432).to_string()),
        ("DATABASE_USERNAME", url.username().to_string()),
        (
            "DATABASE_PASSWORD",
            url.password().unwrap_or_default().to_string(),
        ),
        (
            "DATABASE_NAME",
            url.path().trim_start_matches('/').to_string(),
        ),
        ("OPENTELEMETRY_PROMETHEUS_PORT", "off".to_string()),
        ("BIND_HOST", "127.0.0.1".to_string()),
        // No listener for telemetry, whose ports another test may hold.
        ("RECEIVES_INGRESS_TRAFFIC", "false".to_string()),
    ])
}

#[cfg(unix)]
#[tokio::test]
async fn a_pooler_that_keeps_no_prepared_statements_is_named_with_what_to_set(
) -> Result<(), Box<dyn std::error::Error>> {
    use ou_testkit::{PreparedStatements, TestPgDatabase, TransactionPooler};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    let bin = env!("CARGO_BIN_EXE_oneuptime");
    let database = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    let loses = TransactionPooler::start(database.url(), PreparedStatements::Lost).await?;
    let settings = postgres_settings(loses.url())?;
    let what_to_set = "The connection pooler in front of PostgreSQL does not keep prepared statements. Set max_prepared_statements in PgBouncer (1.21 or later), or connect to PostgreSQL directly.";

    // Before an update stops the release that runs, and before anything is migrated.
    for arguments in [&["migrate", "--check-connection"][..], &["migrate"]] {
        let refused = tokio::process::Command::new(bin)
            .args(arguments)
            .envs(settings.clone())
            .output()
            .await?;
        let said = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success(), "{arguments:?}");
        assert!(said.contains(what_to_set), "{arguments:?}: {said}");
    }

    // The server says so at once, and goes on trying.
    let free = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = free.local_addr()?.port().to_string();
    drop(free);
    let mut server = tokio::process::Command::new(bin)
        .args(["--role", "all", "--port", &port])
        .envs(settings)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut lines = BufReader::new(server.stdout.take().ok_or("missing stdout")?).lines();
    let mut errors = server.stderr.take().ok_or("missing stderr")?;
    let line = tokio::time::timeout(Duration::from_secs(60), async {
        while let Some(line) = lines.next_line().await? {
            if line.contains("Waiting for PostgreSQL") {
                return Ok(line);
            }
        }
        let mut said = String::new();
        errors.read_to_string(&mut said).await?;
        Err::<_, Box<dyn std::error::Error>>(format!("the server ended: {said}").into())
    })
    .await??;
    assert!(
        line.contains("the connection pooler in front of it does not keep prepared statements (42P05). Check max_prepared_statements in PgBouncer, and set it to 200 (PgBouncer 1.21 or later), or connect to PostgreSQL directly"),
        "{line}"
    );
    assert!(server.try_wait()?.is_none());

    // One that keeps them is as good as PostgreSQL itself.
    let keeps = TransactionPooler::start(database.url(), PreparedStatements::Kept).await?;
    for url in [keeps.url(), database.url()] {
        let taken = tokio::process::Command::new(bin)
            .args(["migrate", "--check-connection"])
            .envs(postgres_settings(url)?)
            .output()
            .await?;
        assert!(taken.status.success(), "{taken:?}");
    }
    Ok(())
}
