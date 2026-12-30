//! Regression tests for Valkey Query Console timeout/connection cleanup and
//! ClickHouse restore pre-check scratch database cleanup.

#[path = "support/backups.rs"]
mod backups;
#[path = "support/fake_clickhouse.rs"]
mod fake_clickhouse;
#[path = "support/object_storage.rs"]
mod object_storage;
#[path = "support/postgres_tools.rs"]
mod postgres_tools;

use backups::{add_project, Installation, TestResult, TELEMETRY};
use fake_clickhouse::status;
use ou_cache::{ValkeyCacheBackend, ValkeyTimeouts, ValkeyTls};
use ou_ee::admin_query_console::run_valkey_commands_within;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

async fn read_resp_command<R: AsyncRead + Unpin>(reader: &mut BufReader<R>) -> Option<Vec<String>> {
    let mut header = String::new();
    if reader.read_line(&mut header).await.ok()? == 0 {
        return None;
    }
    let count: usize = header.trim_end().strip_prefix('*')?.parse().ok()?;
    let mut command = Vec::with_capacity(count);
    for _ in 0..count {
        let mut length = String::new();
        if reader.read_line(&mut length).await.ok()? == 0 {
            return None;
        }
        let length: usize = length.trim_end().strip_prefix('$')?.parse().ok()?;
        let mut bulk = vec![0_u8; length + 2];
        reader.read_exact(&mut bulk).await.ok()?;
        bulk.truncate(length);
        command.push(String::from_utf8_lossy(&bulk).into_owned());
    }
    Some(command)
}

struct MockValkeyState {
    accepted: AtomicUsize,
    quits: AtomicUsize,
    stalled_closed: AtomicUsize,
}

async fn start_stalling_valkey() -> std::io::Result<(String, Arc<MockValkeyState>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("redis://127.0.0.1:{}", listener.local_addr()?.port());
    let state = Arc::new(MockValkeyState {
        accepted: AtomicUsize::new(0),
        quits: AtomicUsize::new(0),
        stalled_closed: AtomicUsize::new(0),
    });
    let state_loop = Arc::clone(&state);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            state_loop.accepted.fetch_add(1, Ordering::SeqCst);
            let conn_state = Arc::clone(&state_loop);
            tokio::spawn(serve_stalling_conn(stream, conn_state));
        }
    });
    Ok((url, state))
}

async fn serve_stalling_conn(stream: TcpStream, state: Arc<MockValkeyState>) {
    let (read, mut write) = tokio::io::split(stream);
    let mut reader = BufReader::new(read);
    while let Some(command) = read_resp_command(&mut reader).await {
        let verb = command
            .first()
            .map(|v| v.to_ascii_uppercase())
            .unwrap_or_default();
        if verb == "GET" && command.get(1).map(String::as_str) == Some("stall") {
            // Simulate a wedged socket: never answer this command or any follow-up QUIT;
            // only observe when the client tears down the TCP socket.
            let mut drain = Vec::new();
            let _ = reader.read_to_end(&mut drain).await;
            state.stalled_closed.fetch_add(1, Ordering::SeqCst);
            return;
        }
        let reply = match verb.as_str() {
            "PING" => "+PONG\r\n".to_string(),
            "CLIENT" => ":7\r\n".to_string(),
            "QUIT" => {
                state.quits.fetch_add(1, Ordering::SeqCst);
                "+OK\r\n".to_string()
            }
            "INFO" => {
                let body = "# Server\r\nredis_version:9.1.3\r\nuptime_in_seconds:60\r\n";
                format!("${}\r\n{body}\r\n", body.len())
            }
            _ => "-ERR unknown command\r\n".to_string(),
        };
        if write.write_all(reply.as_bytes()).await.is_err() || verb == "QUIT" {
            break;
        }
    }
}

/// When a Valkey command times out over a wedged socket (even when the base client has an
/// unbounded `default_command_timeout`), the console aborts the stalled connection handle
/// immediately instead of hanging in `client.quit().await`, runs subsequent commands on a
/// fresh connection, and closes healthy connections cleanly with `QUIT`.
#[tokio::test]
async fn valkey_console_aborts_wedged_connection_on_timeout_and_closes_healthy_cleanly(
) -> TestResult {
    let (url, state) = start_stalling_valkey().await?;
    let valkey = ValkeyCacheBackend::connect_with(
        &url,
        &ValkeyTls::default(),
        ValkeyTimeouts {
            connect: Duration::from_secs(2),
            command: None,
        },
    )
    .await?;

    // Refused-only commands are parsed and rejected before opening any console connection.
    let base_conns = state.accepted.load(Ordering::SeqCst);
    let refused = run_valkey_commands_within(
        Some(&valkey),
        "FLUSHALL\nSET k v",
        true,
        Duration::from_millis(200),
    )
    .await?;
    assert_eq!(refused["commandsRun"], 2);
    assert_eq!(refused["results"][0]["ok"], false);
    assert_eq!(refused["results"][1]["ok"], false);
    assert_eq!(state.accepted.load(Ordering::SeqCst), base_conns);

    // First command stalls forever on a wedged socket; timeout aborts the handle immediately
    // without blocking on QUIT, and the next command succeeds on a fresh connection which
    // then closes cleanly via QUIT.
    let started = Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        run_valkey_commands_within(
            Some(&valkey),
            "GET stall\nPING",
            true,
            Duration::from_millis(150),
        ),
    )
    .await??;
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "console stalled waiting on wedged socket: {:?}",
        started.elapsed()
    );
    assert_eq!(result["commandsRun"], 2);
    assert_eq!(result["results"][0]["ok"], false);
    assert_eq!(
        result["results"][0]["error"],
        "Valkey command timed out after 150ms"
    );
    assert_eq!(result["results"][1]["ok"], true);
    assert_eq!(result["results"][1]["reply"], "PONG");

    // Wait briefly for the server tasks to observe both the clean QUIT on the healthy
    // console connection and TCP EOF on the aborted wedged connection.
    let mut observed_both = false;
    for _ in 0..50 {
        if state.quits.load(Ordering::SeqCst) >= 1
            && state.stalled_closed.load(Ordering::SeqCst) >= 1
        {
            observed_both = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        observed_both,
        "expected healthy QUIT (got {}) and wedged EOF (got {})",
        state.quits.load(Ordering::SeqCst),
        state.stalled_closed.load(Ordering::SeqCst),
    );
    Ok(())
}

/// ClickHouse restore always drops the `<live>_restore_check_<short>` scratch database
/// whether `start_restore` fails or `wait(&check_id).done()` fails.
#[tokio::test]
async fn clickhouse_restore_precheck_drops_scratch_database_on_start_and_wait_errors() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    add_project(&pool, "Shop").await?;
    let backup = acme.back_up(true).await?;

    // 1. start_restore fails on the pre-check RESTORE: scratch database is still dropped after.
    acme.clickhouse.take_statements();
    acme.clickhouse
        .fail("RESTORE", 1, "Code: 597. DB::Exception: BACKUP_NOT_FOUND");
    let id = acme.queue("restore", true, Some(backup.id), None).await?;
    sqlx::query(r#"UPDATE "BackupRun" SET "includesPostgres" = false WHERE _id = $1"#)
        .bind(id)
        .execute(&pool)
        .await?;
    acme.run_next().await?;
    let run = acme.run(id).await?;
    assert_eq!(run.status, "failed", "{run:?}");
    let stmts = acme.clickhouse.take_statements();
    let restore_pos = stmts
        .iter()
        .position(|s| s.starts_with("RESTORE DATABASE") && s.contains("_restore_check_"))
        .ok_or("expected precheck RESTORE statement")?;
    assert!(
        stmts[restore_pos + 1..]
            .iter()
            .any(|s| s.starts_with("DROP DATABASE IF EXISTS") && s.contains("_restore_check_")),
        "expected scratch DB DROP after failed start_restore; statements: {stmts:?}"
    );
    assert_eq!(acme.clickhouse.databases(), vec![TELEMETRY]);

    // 2. wait(&check_id).done() fails on the pre-check restore: scratch database is dropped after.
    acme.clickhouse.take_statements();
    acme.clickhouse.script(vec![vec![status(
        "RESTORE_FAILED",
        "Code: 2. Corrupt backup archive",
        0,
        0,
    )]]);
    let id = acme.queue("restore", true, Some(backup.id), None).await?;
    sqlx::query(r#"UPDATE "BackupRun" SET "includesPostgres" = false WHERE _id = $1"#)
        .bind(id)
        .execute(&pool)
        .await?;
    acme.run_next().await?;
    let run = acme.run(id).await?;
    assert_eq!(run.status, "failed", "{run:?}");
    assert!(
        run.error().contains("Corrupt backup archive"),
        "{}",
        run.error()
    );
    let stmts = acme.clickhouse.take_statements();
    let restore_pos = stmts
        .iter()
        .position(|s| s.starts_with("RESTORE DATABASE") && s.contains("_restore_check_"))
        .ok_or("expected precheck RESTORE statement")?;
    assert!(
        stmts[restore_pos + 1..]
            .iter()
            .any(|s| s.starts_with("DROP DATABASE IF EXISTS") && s.contains("_restore_check_")),
        "expected scratch DB DROP after failed wait().done(); statements: {stmts:?}"
    );
    assert_eq!(acme.clickhouse.databases(), vec![TELEMETRY]);
    Ok(())
}
