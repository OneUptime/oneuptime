//! Regression tests for `ou-ops` hardening (redaction, redirect refusal, stdin pipe
//! deadlock prevention, pagination cycle bounds, target version validation, and
//! `DATABASE_PASSWORD_FILE` consistency).

use std::collections::HashMap;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::{header, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use ou_ops::backup_check_in::check_in;
use ou_ops::clickhouse::{
    drop_views, export, is_native_destination, keep_storage_only, mask_destination_output,
    secrets_of_destination, storage_tables, ClickHouse,
};
use ou_ops::console::Console;
use ou_ops::doctor::in_container_fallback::database_of;
use ou_ops::dumps::disk_space;
use ou_ops::encryption_secret::raw_setting_value;
use ou_ops::files::{
    create_private_dir_all, create_private_file, open_private_append, write_file_atomically,
    PRIVATE_DIR_MODE, PRIVATE_MODE,
};
use ou_ops::in_container::ContainerClusterKey;
use ou_ops::ingress::{ingress_request_of, published_ingress_of};
use ou_ops::init::{run as run_init, InitArgs, InitContext};
use ou_ops::install::Install;
use ou_ops::runner::{Command, Finished, Input, Runner, SystemRunner};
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

#[derive(Default)]
struct StubRunner {
    answers: HashMap<String, Finished>,
    calls: std::sync::Mutex<Vec<Vec<String>>>,
}

impl StubRunner {
    fn with(pairs: &[(&str, Finished)]) -> Self {
        let mut answers = HashMap::new();
        for (needle, answer) in pairs {
            answers.insert((*needle).to_string(), answer.clone());
        }
        Self {
            answers,
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl Runner for StubRunner {
    fn run(&self, command: &Command) -> Finished {
        let mut argv = vec![command.program.clone()];
        argv.extend(command.args.iter().cloned());
        let line = argv.join(" ");
        if let Ok(mut guard) = self.calls.lock() {
            guard.push(argv);
        }
        for (needle, answer) in &self.answers {
            if line.contains(needle) {
                return answer.clone();
            }
        }
        Finished::exited(0, "")
    }
}

#[tokio::test]
async fn clickhouse_rejects_unsafe_table_and_view_names_and_clause_injection(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempdir()?;
    let env = Environment::new(
        Settings::parse("CLICKHOUSE_USER=admin\nCLICKHOUSE_PASSWORD=pw\n"),
        HashMap::new(),
    );
    let ch = ClickHouse::of(&env, dir.path(), None)?;

    // storage_tables & export refuse traversal / SQLi table names.
    for evil_table in [
        "../outside",
        "good`; DROP TABLE x; --",
        "tbl' OR '1'='1",
        "a/b",
    ] {
        let runner = StubRunner::with(&[(
            "SELECT name, engine FROM system.tables",
            Finished::exited(0, &format!("{evil_table}\tMergeTree\n")),
        )]);
        assert!(
            storage_tables(&ch, &runner, "oneuptime").await.is_err(),
            "storage_tables accepted {evil_table:?}"
        );
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut input = std::io::empty();
        let mut console = Console::new(&mut out, &mut err, &mut input);
        assert!(
            !export(
                &ch,
                &runner,
                "oneuptime",
                dir.path(),
                "ch-1",
                0,
                &mut console
            )
            .await,
            "export accepted {evil_table:?}"
        );
    }

    // drop_views refuses unsafe view names.
    let bad_views = StubRunner::with(&[(
        "engine = 'MaterializedView'",
        Finished::exited(0, "bad`; DROP DATABASE oneuptime; --\n"),
    )]);
    assert!(drop_views(&ch, &bad_views, "oneuptime", None)
        .await
        .is_err());

    // keep_storage_only refuses unsafe names while still allowing ClickHouse .inner_id.* backing tables.
    let bad_restore = StubRunner::with(&[
        ("engine = 'MaterializedView'", Finished::exited(0, "")),
        (
            "SELECT name, engine FROM system.tables",
            Finished::exited(0, "evil`table\tDistributed\n"),
        ),
    ]);
    assert!(keep_storage_only(&ch, &bad_restore, "oneuptime")
        .await
        .is_err());

    let inner_ok = StubRunner::with(&[
        ("engine = 'MaterializedView'", Finished::exited(0, "")),
        (
            "SELECT name, engine FROM system.tables",
            Finished::exited(
                0,
                ".inner_id.12345678-1234-4123-8123-1234567890ab\tMergeTree\n",
            ),
        ),
    ]);
    assert!(keep_storage_only(&ch, &inner_ok, "oneuptime").await.is_ok());

    // Strict balanced-paren + string-tokenized destination parser.
    assert!(is_native_destination(
        r"S3('https://s3.example/b/p', 'id\'x', 'sec\'ret)with)parens')"
    ));
    assert!(is_native_destination("S3('https://s3.example/b', NOSIGN)"));
    assert!(!is_native_destination(
        "File('a') SETTINGS allow_s3_native_copy=0"
    ));
    assert!(!is_native_destination(
        "File('a') SETTINGS base_backup = File('b')"
    ));
    assert!(!is_native_destination("S3('a') -- trailing comment"));
    assert!(!is_native_destination("S3('a' /* comment */)"));
    assert!(!is_native_destination("S3('unclosed)"));
    assert!(!is_native_destination("S3('a'))"));

    // ClickHouse \' / '' escapes and URL userinfo redaction in secrets_of_destination.
    let escaped = r"S3('https://alice:url-pass-42@s3.example/b/p', 'id\'x', 'sec\'ret-99')";
    let secrets = secrets_of_destination(escaped);
    assert!(secrets.iter().any(|s| s == "url-pass-42"), "{secrets:?}");
    assert!(secrets.iter().any(|s| s == r"sec\'ret-99"), "{secrets:?}");
    assert!(secrets.iter().any(|s| s == "sec'ret-99"), "{secrets:?}");
    let masked = mask_destination_output(r"Code: 499 url-pass-42 sec\'ret-99 sec'ret-99", escaped);
    assert!(!masked.contains("url-pass-42"), "{masked}");
    assert!(!masked.contains("sec\\'ret-99"), "{masked}");
    assert!(!masked.contains("sec'ret-99"), "{masked}");
    Ok(())
}

#[test]
fn init_rejects_newline_injection_and_quotes_compose_special_chars(
) -> Result<(), Box<dyn std::error::Error>> {
    let template = fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../config.example.env"),
    )?;
    let rendered = serde_json::json!({
        "name": "oneuptime",
        "services": {"postgres": {"image": "postgres:15", "volumes": [
            {"type": "volume", "source": "postgres", "target": "/var/lib/postgresql/data"}
        ]}},
        "volumes": {"postgres": {"name": "oneuptime_postgres"}}
    })
    .to_string();
    let answers = vec![
        (
            "docker info",
            crate::world::ok("27.1.1|16000000000|/var/lib/docker|host|[name=seccomp]\n"),
        ),
        ("docker compose version", crate::world::ok("v2.29.1\n")),
        ("docker compose config", crate::world::ok(&rendered)),
        (
            "docker volume inspect",
            crate::world::failed(
                1,
                "Error response from daemon: get oneuptime_postgres: no such volume",
            ),
        ),
        ("docker volume ls", crate::world::ok("")),
        ("df -Pk", crate::world::ok(crate::world::ROOMY_DF)),
    ];

    let run_case = |args: InitArgs| -> Result<String, Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        fs::write(dir.path().join("config.example.env"), &template)?;
        let runner = crate::common::FakeRunner::new(&answers);
        let mut made = 0_u32;
        let mut make_secret = || {
            made += 1;
            format!("{made:064x}")
        };
        let mut make_vapid_keys = || Ok(("A".repeat(87), "B".repeat(43)));
        let mut ctx = InitContext {
            runner: &runner,
            process: HashMap::new(),
            uid: ou_ops::files::current_uid(),
            make_secret: &mut make_secret,
            make_vapid_keys: &mut make_vapid_keys,
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut input = std::io::empty();
        let mut console = Console::new(&mut out, &mut err, &mut input);
        let code = run_init(
            &InitArgs {
                folder: dir.path().to_path_buf(),
                ..args
            },
            &mut ctx,
            &mut console,
        );
        assert_eq!(
            code,
            0,
            "init failed: out={} err={}",
            String::from_utf8_lossy(&out),
            String::from_utf8_lossy(&err)
        );
        Ok(fs::read_to_string(dir.path().join("config.env"))?)
    };

    // Newline injection in admin password or SMTP fields is refused cleanly.
    let contents_nl = run_case(InitArgs {
        host: Some("oneuptime.example.com".to_string()),
        https_mode: Some("http".to_string()),
        first_admin_email: Some("admin@example.com".to_string()),
        first_admin_password: Some("ValidPassword123\nINJECTED_KEY=evil".to_string()),
        smtp_host: Some("smtp.example.com".to_string()),
        smtp_port: Some("587".to_string()),
        smtp_username: Some("user\nEVIL=1".to_string()),
        smtp_password: Some("smtp-pass-ok".to_string()),
        smtp_from: Some("alerts@example.com".to_string()),
        non_interactive: true,
        ..InitArgs::default()
    })?;
    assert!(!contents_nl.contains("INJECTED_KEY=evil"), "{contents_nl}");
    assert!(!contents_nl.contains("EVIL=1"), "{contents_nl}");

    // Values with `$` and ` #` are safely single-quoted for Docker Compose.
    let contents_special = run_case(InitArgs {
        host: Some("oneuptime.example.com".to_string()),
        https_mode: Some("http".to_string()),
        first_admin_email: Some("admin@example.com".to_string()),
        first_admin_password: Some("Strong$Pass #12345".to_string()),
        smtp_host: Some("smtp.example.com".to_string()),
        smtp_port: Some("587".to_string()),
        smtp_username: Some("smtp$user".to_string()),
        smtp_password: Some("smtp$pass #99".to_string()),
        smtp_from: Some("alerts@example.com".to_string()),
        smtp_from_name: Some("Alerts #1 $Ops".to_string()),
        non_interactive: true,
        ..InitArgs::default()
    })?;
    assert!(
        contents_special.contains("ONEUPTIME_FIRST_ADMIN_PASSWORD='Strong$Pass #12345'\n"),
        "{contents_special}"
    );
    assert!(
        contents_special.contains("GLOBAL_EMAIL_SMTP_USERNAME='smtp$user'\n"),
        "{contents_special}"
    );
    assert!(
        contents_special.contains("GLOBAL_EMAIL_SMTP_PASSWORD='smtp$pass #99'\n"),
        "{contents_special}"
    );
    assert!(
        contents_special.contains("GLOBAL_EMAIL_FROM_NAME='Alerts #1 $Ops'\n"),
        "{contents_special}"
    );
    Ok(())
}

#[test]
fn encryption_secret_raw_rhs_and_ingress_host_and_df_separator_and_private_perms(
) -> Result<(), Box<dyn std::error::Error>> {
    // raw_setting_value preserves quotes, $, ` #`, and spaces verbatim.
    let cfg = "ENCRYPTION_SECRET='my$secret #1'\n";
    assert_eq!(
        raw_setting_value(cfg, "ENCRYPTION_SECRET").as_deref(),
        Some("'my$secret #1'")
    );

    // published_ingress_of rejects arbitrary hostnames (no cluster-key SSRF to external hosts).
    assert_eq!(published_ingress_of(Some("evil.example.com:80")), None);
    assert_eq!(published_ingress_of(Some("[evil.example.com]:8080")), None);
    assert_eq!(published_ingress_of(Some("127.0.0.1:0")), None);
    assert_eq!(published_ingress_of(Some("127.0.0.1:70000")), None);
    assert_eq!(ingress_request_of(Some("evil.example.com:80"), false), None);
    assert_eq!(
        published_ingress_of(Some("127.0.0.1:8080")),
        Some(("127.0.0.1".to_string(), 8080))
    );
    assert_eq!(
        published_ingress_of(Some("[::1]:8080")),
        Some(("[::1]".to_string(), 8080))
    );

    // disk_space passes `--` before paths (including paths beginning with `-`).
    let runner = StubRunner::with(&[(
        "df -Pk -- -weird-dir",
        Finished::exited(0, "Filesystem 1024-blocks Used Available Capacity Mounted\n/dev/sda1 2000 500 1500 25% /\n"),
    )]);
    assert_eq!(
        disk_space(&runner, std::path::Path::new("-weird-dir")),
        Some((2000 * 1024, 1500 * 1024))
    );
    let calls = runner.calls.lock().map_err(|_| "lock poisoned")?.clone();
    assert_eq!(
        calls[0],
        vec!["df", "-Pk", "--", "-weird-dir"]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
    );

    // Private directory / file creation and atomic config file permissions.
    #[cfg(unix)]
    {
        let dir = tempdir()?;
        let backups = dir.path().join("Backups");
        create_private_dir_all(&backups)?;
        assert_eq!(
            fs::metadata(&backups)?.permissions().mode() & 0o777,
            PRIVATE_DIR_MODE
        );

        let dump = backups.join("db.backup");
        drop(create_private_file(&dump)?);
        assert_eq!(
            fs::metadata(&dump)?.permissions().mode() & 0o777,
            PRIVATE_MODE
        );

        let log = backups.join("backup.log");
        drop(open_private_append(&log)?);
        assert_eq!(
            fs::metadata(&log)?.permissions().mode() & 0o777,
            PRIVATE_MODE
        );

        let config = dir.path().join("config.env");
        write_file_atomically(&config, "SECRET=1\n", PRIVATE_MODE)?;
        assert_eq!(
            fs::metadata(&config)?.permissions().mode() & 0o777,
            PRIVATE_MODE
        );
    }
    Ok(())
}
