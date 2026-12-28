//! Regression tests for `ou-ops` hardening (redaction, redirect refusal, stdin pipe
//! deadlock prevention, pagination cycle bounds, target version validation, and
//! `DATABASE_PASSWORD_FILE` consistency).

use std::collections::HashMap;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::{header, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use ou_ops::backup_check_in::check_in;
use ou_ops::clickhouse::ClickHouse;
use ou_ops::doctor::in_container_fallback::database_of;
use ou_ops::in_container::ContainerClusterKey;
use ou_ops::install::Install;
use ou_ops::runner::{Command, Input, Runner, SystemRunner};
use ou_ops::settings::{Environment, Settings};
use ou_ops::upgrade_postgres::is_valid_target_version;
use tempfile::tempdir;
use tokio::net::TcpListener;

#[test]
fn clickhouse_redacts_debug_and_malformed_url_credentials() -> Result<(), Box<dyn std::error::Error>>
{
    let env = Environment::new(
        Settings::parse("CLICKHOUSE_USER=admin\nCLICKHOUSE_PASSWORD=super-secret-ch\n"),
        HashMap::new(),
    );
    let ch = ClickHouse::of(&env, std::path::Path::new("/tmp"), None)?;
    let dbg = format!("{ch:?}");
    assert!(!dbg.contains("super-secret-ch"), "leaked password: {dbg}");

    let err = match ClickHouse::of(
        &env,
        std::path::Path::new("/tmp"),
        Some("http://alice:my-secret-pw@bad host:8123"),
    ) {
        Ok(_) => return Err("expected invalid URL error".into()),
        Err(err) => err,
    };
    assert!(
        !err.contains("my-secret-pw"),
        "error message leaked embedded password: {err}"
    );
    assert!(err.contains("[REDACTED]"), "{err}");
    Ok(())
}

#[tokio::test]
async fn clickhouse_http_does_not_follow_redirects() -> Result<(), Box<dyn std::error::Error>> {
    let sink_hits = Arc::new(AtomicUsize::new(0));
    let sink_hits_c = Arc::clone(&sink_hits);
    let sink_app = Router::new().route(
        "/",
        post(move || {
            let hits = Arc::clone(&sink_hits_c);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                (StatusCode::OK, "leaked")
            }
        }),
    );
    let sink_listener = TcpListener::bind("127.0.0.1:0").await?;
    let sink_addr = sink_listener.local_addr()?;
    let (tx_sink, rx_sink) = tokio::sync::oneshot::channel::<()>();
    let sink_srv = tokio::spawn(async move {
        let _ = axum::serve(sink_listener, sink_app)
            .with_graceful_shutdown(async move {
                let _ = rx_sink.await;
            })
            .await;
    });

    let redirect_target = format!("http://{sink_addr}/");
    let ch_app = Router::new().route(
        "/",
        post(move || {
            let loc = redirect_target.clone();
            async move { (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, loc)]) }
        }),
    );
    let ch_listener = TcpListener::bind("127.0.0.1:0").await?;
    let ch_addr = ch_listener.local_addr()?;
    let (tx_ch, rx_ch) = tokio::sync::oneshot::channel::<()>();
    let ch_srv = tokio::spawn(async move {
        let _ = axum::serve(ch_listener, ch_app)
            .with_graceful_shutdown(async move {
                let _ = rx_ch.await;
            })
            .await;
    });

    let env = Environment::new(
        Settings::parse("CLICKHOUSE_USER=default\nCLICKHOUSE_PASSWORD=ch-secret\n"),
        HashMap::new(),
    );
    let ch = ClickHouse::of(
        &env,
        std::path::Path::new("/tmp"),
        Some(&format!("http://{ch_addr}")),
    )?;
    assert!(ch.query(&SystemRunner, "SELECT 1").await.is_err());
    assert_eq!(sink_hits.load(Ordering::SeqCst), 0);

    let _ = tx_ch.send(());
    let _ = tx_sink.send(());
    let _ = ch_srv.await;
    let _ = sink_srv.await;
    Ok(())
}

#[test]
fn upgrade_postgres_target_version_validation() {
    assert!(is_valid_target_version("17"));
    assert!(is_valid_target_version("17.2"));
    assert!(is_valid_target_version("17.2-alpine"));
    assert!(!is_valid_target_version(""));
    assert!(!is_valid_target_version("alpine"));
    assert!(!is_valid_target_version("17\nINJECTED=1"));
    assert!(!is_valid_target_version("17; rm -rf /"));
    assert!(!is_valid_target_version("evil/17:latest"));
}

#[test]
fn debug_redacts_secret_bearing_structs() {
    let settings = Settings::parse("DATABASE_PASSWORD=db-secret-val\nHOST=example.com\n");
    assert!(!format!("{settings:?}").contains("db-secret-val"));

    let env = Environment::new(
        settings.clone(),
        HashMap::from([(
            "ENCRYPTION_SECRET".to_string(),
            "enc-secret-val".to_string(),
        )]),
    );
    let env_dbg = format!("{env:?}");
    assert!(!env_dbg.contains("db-secret-val"));
    assert!(!env_dbg.contains("enc-secret-val"));

    let db = database_of(&settings);
    assert!(!format!("{db:?}").contains("db-secret-val"));

    let key = ContainerClusterKey {
        key_file: Some("/run/secrets/key".to_string()),
        key_file_error: None,
        encoded_header: Some("secret-cluster-header".to_string()),
    };
    assert!(!format!("{key:?}").contains("secret-cluster-header"));
}

#[test]
fn database_password_file_is_honored_by_install_and_doctor_fallback(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let pw_file = dir.path().join("db.pass");
    fs::write(&pw_file, "from-secret-file\n")?;
    let config_text = format!(
        "DATABASE_PASSWORD_FILE={}\nDATABASE_PASSWORD=fallback-val\n",
        pw_file.display()
    );
    fs::write(dir.path().join("config.env"), &config_text)?;

    let install = Install::load(dir.path(), HashMap::new());
    assert_eq!(install.database_password(), "from-secret-file");
    assert_eq!(
        install.password("DATABASE_BACKUP_PASSWORD"),
        "from-secret-file"
    );

    let db = database_of(&Settings::parse(&config_text));
    assert_eq!(db.password, "from-secret-file");
    Ok(())
}

#[cfg(unix)]
#[test]
fn runner_feeds_large_stdin_without_deadlocking() {
    // 256 KiB exceeds Linux's 64 KiB pipe capacity; writing stdin synchronously before
    // draining stdout would deadlock with `/bin/cat`.
    let payload = vec![b'A'; 256 * 1024];
    let cmd = Command::new("cat", Vec::<String>::new())
        .stdin(Input::Bytes(payload.clone()))
        .timeout(Duration::from_secs(5));
    let finished = SystemRunner.run(&cmd);
    assert!(
        finished.succeeded(),
        "cat failed or timed out: {:?}",
        finished.error
    );
    assert_eq!(finished.stdout.len(), payload.len());
}

#[tokio::test]
async fn backup_check_in_breaks_on_duplicate_continue_token(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let sa_dir = dir.path().join("sa");
    fs::create_dir_all(&sa_dir)?;
    fs::write(sa_dir.join("token"), "sa-token")?;
    fs::write(sa_dir.join("ca.crt"), "")?;
    fs::write(sa_dir.join("namespace"), "oneuptime")?;

    let requests = Arc::new(AtomicUsize::new(0));
    let requests_c = Arc::clone(&requests);
    let k8s_app = Router::new().route(
        "/apis/postgresql.cnpg.io/v1/namespaces/oneuptime/backups",
        get(move || {
            let count = Arc::clone(&requests_c);
            async move {
                count.fetch_add(1, Ordering::SeqCst);
                Json(serde_json::json!({
                    "metadata": { "continue": "loop-forever-token" },
                    "items": []
                }))
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, k8s_app)
            .with_graceful_shutdown(async move {
                let _ = rx.await;
            })
            .await;
    });

    let sa_str = sa_dir.display().to_string();
    let api_url = format!("http://{addr}");
    let env = move |key: &str| match key {
        "ONEUPTIME_SECRET" => Some("a-long-random-non-shipped-cluster-key-123456".to_string()),
        "ONEUPTIME_BACKUP_REPORT_SERVICE_ACCOUNT_DIR" => Some(sa_str.clone()),
        "ONEUPTIME_BACKUP_REPORT_API_URL" => Some(api_url.clone()),
        "ONEUPTIME_BACKUP_REPORT_NAMESPACE" => Some("oneuptime".to_string()),
        "ONEUPTIME_BACKUP_REPORT_CLUSTER" => Some("oneuptime-pg".to_string()),
        _ => None,
    };
    let mut out = Vec::new();
    let words = ["cloudnativepg".to_string()];
    let code = tokio::time::timeout(
        Duration::from_secs(5),
        check_in(&words, &env, Duration::from_secs(2), &mut out),
    )
    .await?;
    assert_eq!(code, 0);
    // Page 1 returns "loop-forever-token", page 2 repeats it and breaks out immediately.
    assert_eq!(requests.load(Ordering::SeqCst), 2);

    let _ = tx.send(());
    let _ = srv.await;
    Ok(())
}
