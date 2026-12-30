//! Comprehensive tests for `doctor/{logs_and_bundle,in_container_fallback,address,config_checks,quickstart,mod}.rs`.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration as StdDuration;

use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use chrono::{Duration, TimeZone, Utc};
use ou_ops::doctor::address::{
    address_check_findings, address_findings, ask_address_check, certificate_findings,
    is_loopback_or_empty, otlp_grpc_findings, otlp_grpc_target_of, proxy_findings, CertificateInfo,
    CertificateOutcome, ADDRESS_CHECK_PATH,
};
use ou_ops::doctor::config_checks::{host_findings, picked_port_findings};
use ou_ops::doctor::in_container_fallback::{
    ask_the_app, check_clickhouse, check_postgres, check_valkey, clickhouse_answer_of,
    clickhouse_findings, database_of, datastore_findings, disk_entry_of, postgres_answer_of,
    postgres_findings, valkey_answer_of, valkey_findings, volume_disk_findings, volume_disks_of,
    ClickhouseAnswer, PostgresAnswer, ValkeyAnswer, VolumeDisk, CLICKHOUSE_MARK, POSTGRES_MARK,
    VALKEY_MARK,
};
use ou_ops::doctor::logs_and_bundle::{
    compose_log_line_of, logs_section_of, reference_of, shown_line_of, since_of, time_words_of,
    window_words_of, write_support_bundle, BundleInputs, SUPPORT_BUNDLE_PATH,
};
use ou_ops::doctor::quickstart::{run as run_quickstart, QuickstartContext};
use ou_ops::doctor::{run_with_hooks, DoctorArgs, DoctorContext, DoctorHooks};
use ou_ops::http::{Answer, Asked};
use ou_ops::in_container::APP_ANSWER_MARK;
use ou_ops::in_container_diagnose::OtlpGrpcAnswer;
use ou_ops::runner::Finished;
use ou_ops::settings::{Environment, Settings};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

use crate::common::{serve, FakeRunner, Terminal, TestResult};

#[tokio::test]
async fn logs_and_bundle_covers_parsers_log_search_and_support_bundle_fallbacks() -> TestResult {
    // 1. Log line, timestamp, since, window_words, reference parsers
    assert!(compose_log_line_of("no separator here").is_none());
    assert!(compose_log_line_of("   | msg").is_none());
    let l1 = compose_log_line_of("ou-app-1 | 2026-12-12T10:20:30.123456Z ERROR boom\r")
        .ok_or("expected compose_log_line_of")?;
    assert_eq!(l1.service, "ou-app");
    assert!(shown_line_of(&l1).starts_with("2026-12-12 10:20:30 UTC  ERROR boom"));

    let l2 =
        compose_log_line_of("worker | 2026-12-12T10:20:30+05:30 2026-12-12 10:20:30 already timed")
            .ok_or("expected l2")?;
    assert_eq!(l2.service, "worker");
    assert_eq!(
        time_words_of("2026-12-12T10:20:30+05:30"),
        "2026-12-12 10:20:30 +05:30"
    );
    assert_eq!(time_words_of("not-a-ts"), "not-a-ts");
    assert!(shown_line_of(&l2).starts_with("2026-12-12 10:20:30 already timed"));

    let l3 = compose_log_line_of("db | plain no timestamp").ok_or("expected l3")?;
    assert!(l3.time.is_none());
    assert_eq!(shown_line_of(&l3), "plain no timestamp");

    for (raw, expected) in [
        ("2d", Some("48h")),
        ("0d", None),
        ("15m", Some("15m")),
        ("1.5h", Some("1.5h")),
        ("200ms", Some("200ms")),
        ("100µs", Some("100µs")),
        ("0s", None),
        ("2026-12-12", Some("2026-12-12")),
        (
            "2026-12-12 10:30:00+02:00",
            Some("2026-12-12T10:30:00+02:00"),
        ),
        ("2026-12-12T10:30:00.5Z", Some("2026-12-12T10:30:00.5Z")),
        ("1700000000.5", Some("1700000000.5")),
        ("not-valid", None),
    ] {
        assert_eq!(since_of(raw).as_deref(), expected, "since_of({raw:?})");
    }

    for (raw, expected) in [
        ("1h", "in the last hour"),
        ("6h", "in the last 6 hours"),
        ("48h", "in the last 2 days"),
        ("1m", "in the last minute"),
        ("30m", "in the last 30 minutes"),
        ("1s", "in the last second"),
        ("10s", "in the last 10 seconds"),
        ("1.5h", "in the last 1.5h"),
        ("2026-12-12", "since 2026-12-12"),
    ] {
        assert_eq!(window_words_of(raw), expected);
    }

    assert_eq!(reference_of("REQ-1234").as_deref(), Some("req-1234"));
    assert_eq!(reference_of("abc"), None);
    assert_eq!(reference_of("bad$ref"), None);

    // 2. logs_section_of: command failure, no errors, errors + >5 cap, reference found + >10 hidden + not found + timeout
    let dir = tempfile::tempdir()?;
    let env = Environment::new(Settings::parse(""), HashMap::new());
    let r_err = FakeRunner::new(&[(
        "docker compose",
        Finished {
            stderr: "daemon down".to_string(),
            ..Finished::exited(1, "")
        },
    )]);
    assert!(logs_section_of(&r_err, dir.path(), &env, "1h", None)
        .iter()
        .any(|l| l.contains("daemon down")));

    let r_clean = FakeRunner::new(&[(
        "docker compose",
        Finished::exited(0, "app-1 | 2026-12-12T10:00:00Z info started\n"),
    )]);
    assert!(logs_section_of(&r_clean, dir.path(), &env, "1h", None)
        .iter()
        .any(|l| l.contains("No service logged an error")));
    assert!(
        logs_section_of(&r_clean, dir.path(), &env, "1h", Some("ref999"))
            .iter()
            .any(|l| l.contains("No service logged a line that names reference ref999"))
    );

    // Generate 12 reference hits and 7 error lines with timeout
    let mut big_log = String::new();
    for i in 0..12 {
        big_log.push_str(&format!(
            "app-1 | 2026-12-12T10:00:{i:02}Z context before {i}\n"
        ));
        big_log.push_str(&format!(
            "app-1 | 2026-12-12T10:00:{i:02}Z ERROR failure req-abcd #{i}\n"
        ));
        big_log.push_str("app-1 |     at fn (/app/x.js:1:1)\n");
        big_log.push_str(&format!(
            "app-1 | 2026-12-12T10:00:{i:02}Z after line a {i}\n"
        ));
        big_log.push_str(&format!(
            "app-1 | 2026-12-12T10:00:{i:02}Z after line b {i}\n"
        ));
    }
    let r_to = FakeRunner::new(&[("docker compose", Finished::timed_out(&big_log, ""))]);
    let err_lines = logs_section_of(&r_to, dir.path(), &env, "1h", None);
    assert!(err_lines
        .iter()
        .any(|l| l.contains("Errors in the last hour")));
    assert!(err_lines
        .iter()
        .any(|l| l.contains("only part of the window")));

    let ref_lines = logs_section_of(&r_to, dir.path(), &env, "24h", Some("req-abcd"));
    assert!(ref_lines
        .iter()
        .any(|l| l.contains("Lines that name reference req-abcd")));
    assert!(ref_lines
        .iter()
        .any(|l| l.contains("more lines name it after these")));

    // 3. write_support_bundle: ingress 200 JSON, ingress 404 + exec fallback variants, docker_works=false
    let now = Utc
        .with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
        .single()
        .unwrap_or_default();
    let addr_ok = serve(Router::new().route(
        SUPPORT_BUNDLE_PATH,
        post(|| async {
            (
                StatusCode::OK,
                json!({
                    "doctor": {"version": {"current": "18.8.0"}, "addressProof": "drop-me"},
                    "secretEcho": "super-secret-password-999"
                })
                .to_string(),
            )
        }),
    ))
    .await?;
    let raw_cfg = format!(
        "HOST=bundle.example.com\nONEUPTIME_HTTP_PORT=127.0.0.1:{}\nONEUPTIME_SECRET=cluster-key-12345678\nDATABASE_PASSWORD=super-secret-password-999\n",
        addr_ok.port()
    );
    let settings = Settings::parse(&raw_cfg);
    let env_ok = Environment::new(settings.clone(), HashMap::new());
    let runner_b = FakeRunner::new(&[
        ("docker version", Finished::exited(0, "Docker 27.0\n")),
        ("docker compose", Finished::exited(0, "ok output\n")),
        (
            "docker inspect",
            Finished::exited(0, "name state=running\n"),
        ),
    ]);
    let mut out_lines = Vec::new();
    let inputs = BundleInputs {
        folder: dir.path(),
        settings: &settings,
        raw_config: &raw_cfg,
        runner: &runner_b,
        env: &env_ok,
        docker_works: true,
        service_names: &["app".to_string()],
        running_services: &["app".to_string()],
        server_answer: None,
        said: &["Doctor ran".to_string()],
        now,
        hostname: Some("host-1"),
    };
    assert!(format!("{inputs:?}").contains("BundleInputs"));
    let written = write_support_bundle(&inputs, &mut out_lines)
        .await
        .ok_or("expected WrittenBundle")?;
    assert!(written.file.is_file());
    assert_eq!(
        fs::metadata(&written.file)?.permissions().mode() & 0o777,
        0o600
    );
    assert!(written.missing.is_empty(), "{:?}", written.missing);

    // Fallback when ingress returns 404/401/500/200-non-json + app exec returns various AppAnswer shapes
    for (status, body, exec_stdout) in [
        (
            StatusCode::NOT_FOUND,
            "",
            format!("{APP_ANSWER_MARK}{{\"status\":200,\"body\":\"{{\\\"ok\\\":true}}\"}}"),
        ),
        (
            StatusCode::UNAUTHORIZED,
            "",
            format!("{APP_ANSWER_MARK}{{\"skipped\":true,\"keyFile\":\"/sec/k\",\"keyFileError\":\"EACCES\"}}"),
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "",
            format!("{APP_ANSWER_MARK}{{\"skipped\":true,\"keyFile\":\"/sec/k\"}}"),
        ),
        (
            StatusCode::OK,
            "not-json",
            format!("{APP_ANSWER_MARK}{{\"skipped\":true}}"),
        ),
        (
            StatusCode::NOT_FOUND,
            "",
            format!("{APP_ANSWER_MARK}{{\"error\":\"ECONNREFUSED\"}}"),
        ),
        (
            StatusCode::NOT_FOUND,
            "",
            format!("{APP_ANSWER_MARK}{{\"status\":200,\"body\":\"truncated\"}}"),
        ),
        (
            StatusCode::NOT_FOUND,
            "",
            format!("{APP_ANSWER_MARK}{{\"status\":503,\"body\":\"\"}}"),
        ),
    ] {
        let addr_f = serve(Router::new().route(
            SUPPORT_BUNDLE_PATH,
            post(move || async move { (status, body) }),
        ))
        .await?;
        let s_f = Settings::parse(&format!(
            "ONEUPTIME_HTTP_PORT=127.0.0.1:{}\nONEUPTIME_SECRET=cluster-key-12345678\n",
            addr_f.port()
        ));
        let e_f = Environment::new(s_f.clone(), HashMap::new());
        let r_f = FakeRunner::new(&[("docker compose", Finished::exited(0, &exec_stdout))]);
        let mut lines_f = Vec::new();
        let inp = BundleInputs {
            folder: dir.path(),
            settings: &s_f,
            raw_config: "",
            runner: &r_f,
            env: &e_f,
            docker_works: true,
            service_names: &["app".to_string()],
            running_services: &["app".to_string()],
            server_answer: None,
            said: &[],
            now,
            hostname: None,
        };
        let _ = write_support_bundle(&inp, &mut lines_f).await;
    }

    // docker_works = false with placeholder secret
    let s_no_docker = Settings::parse("ONEUPTIME_SECRET=secret\n");
    let e_nd = Environment::new(s_no_docker.clone(), HashMap::new());
    let mut lines_nd = Vec::new();
    let inp_nd = BundleInputs {
        folder: dir.path(),
        settings: &s_no_docker,
        raw_config: "",
        runner: &FakeRunner::default(),
        env: &e_nd,
        docker_works: false,
        service_names: &[],
        running_services: &[],
        server_answer: None,
        said: &[],
        now,
        hostname: Some("myhost"),
    };
    let w_nd = write_support_bundle(&inp_nd, &mut lines_nd)
        .await
        .ok_or("expected bundle even without docker")?;
    assert!(w_nd.missing.iter().any(|m| m.contains("containers/")));
    Ok(())
}

#[test]
fn in_container_fallback_covers_postgres_valkey_clickhouse_and_volume_disks() -> TestResult {
    let dir = tempfile::tempdir()?;
    let bundled = Settings::parse("DATABASE_PORT=5433\nDATABASE_PASSWORD=pw\n");
    let external = Settings::parse("DATABASE_HOST=pg.external\nDATABASE_PORT=5432\nDATABASE_USERNAME=ou\nDATABASE_NAME=mydb\nDATABASE_PASSWORD=pw\n");
    assert_eq!(database_of(&bundled).host, "postgres");
    assert_eq!(database_of(&external).host, "pg.external");

    // ask_the_app
    let env = Environment::new(bundled.clone(), HashMap::new());
    let r_app = FakeRunner::new(&[(
        "docker compose",
        Finished::exited(
            0,
            &format!("{APP_ANSWER_MARK}{{\"status\":200,\"body\":\"{{}}\"}}"),
        ),
    )]);
    assert!(ask_the_app(&r_app, dir.path(), &env).is_some());

    // why_not_run_of variants via postgres_answer_of
    for fin in [
        Finished::timed_out("", ""),
        Finished::not_run("spawn fail"),
        Finished {
            stderr: "x".repeat(250),
            ..Finished::exited(1, "")
        },
        Finished::exited(3, ""),
        Finished::exited(0, &format!("{POSTGRES_MARK}weird\n")),
    ] {
        assert!(matches!(
            postgres_answer_of(&fin),
            PostgresAnswer::Unchecked { .. }
        ));
    }
    assert_eq!(
        postgres_answer_of(&Finished::exited(0, &format!("{POSTGRES_MARK}accepted\n"))),
        PostgresAnswer::Accepted
    );

    // Every single Postgres refusal reason for both bundled and external configs
    let refusal_lines = [
        (
            "psql: error: FATAL: password authentication failed for user \"postgres\"",
            "postgres-password-refused",
        ),
        (
            "psql: error: fe_sendauth: no password supplied",
            "postgres-password-empty",
        ),
        (
            "psql: error: FATAL: sorry, too many clients already",
            "postgres-too-many-connections",
        ),
        (
            "psql: error: FATAL: database \"oneuptimedb\" does not exist",
            "postgres-database-missing",
        ),
        (
            "psql: error: FATAL: role \"postgres\" does not exist",
            "postgres-user-missing",
        ),
        (
            "psql: error: FATAL: the database system is starting up",
            "postgres-starting",
        ),
        (
            "psql: error: FATAL: the database system is shutting down",
            "postgres-shutting-down",
        ),
        (
            "psql: error: could not translate host name \"pg\" to address",
            "postgres-host-unresolved",
        ),
        (
            "psql: error: connection to server failed: timeout expired",
            "postgres-not-answering",
        ),
        (
            "psql: error: connection to server failed: Connection refused",
            "postgres-not-listening",
        ),
        (
            "psql: error: SSL SYSCALL error: EOF detected",
            "postgres-refused",
        ),
    ];
    for (err_line, expected_id) in refusal_lines {
        let ans = postgres_answer_of(&Finished::exited(
            0,
            &format!("{POSTGRES_MARK}refused\n{err_line}\n"),
        ));
        let fb = postgres_findings(&ans, &bundled);
        assert_eq!(fb[0].id.as_deref(), Some(expected_id));
        let fe = postgres_findings(&ans, &external);
        assert_eq!(fe[0].id.as_deref(), Some(expected_id));
    }
    // A database set to another language says it in that one.
    let said = "ПОДРОБНОСТИ: соединение закрыто";
    assert_eq!(
        postgres_answer_of(&Finished::exited(
            0,
            &format!("{POSTGRES_MARK}refused\n{said}\n")
        )),
        PostgresAnswer::Refused {
            reason: "other",
            said: said.to_string()
        }
    );
    assert_eq!(
        postgres_findings(&PostgresAnswer::Accepted, &bundled)[0]
            .id
            .as_deref(),
        Some("postgres-password-accepted")
    );
    assert_eq!(
        postgres_findings(
            &PostgresAnswer::Unchecked {
                why: "x".to_string()
            },
            &bundled
        )[0]
        .id
        .as_deref(),
        Some("postgres-password-unchecked")
    );

    // Valkey & ClickHouse answers + findings + check_* + datastore_findings
    assert!(matches!(
        valkey_answer_of(&Finished::not_run("err")),
        ValkeyAnswer::Unchecked { .. }
    ));
    assert!(matches!(
        valkey_answer_of(&Finished::exited(
            0,
            &format!("{VALKEY_MARK}failed\nNOAUTH\n")
        )),
        ValkeyAnswer::Failed { .. }
    ));
    let v_full = valkey_answer_of(&Finished::exited(
        0,
        &format!("{VALKEY_MARK}answered\nused_memory:960\nmaxmemory:1000\nused_memory_human:960B\nmaxmemory_human:1000B\n"),
    ));
    assert_eq!(
        valkey_findings(&v_full)[0].id.as_deref(),
        Some("valkey-memory")
    );
    let v_ok_lim = valkey_answer_of(&Finished::exited(
        0,
        &format!("{VALKEY_MARK}answered\nused_memory:100\nmaxmemory:1000\n"),
    ));
    assert_eq!(
        valkey_findings(&v_ok_lim)[0].id.as_deref(),
        Some("valkey-ok")
    );
    let v_ok_unlim = valkey_answer_of(&Finished::exited(
        0,
        &format!("{VALKEY_MARK}answered\nused_memory:100\nmaxmemory:0\n"),
    ));
    assert_eq!(
        valkey_findings(&v_ok_unlim)[0].id.as_deref(),
        Some("valkey-ok")
    );
    assert_eq!(
        valkey_findings(&ValkeyAnswer::Unchecked {
            why: "x".to_string()
        })[0]
            .id
            .as_deref(),
        Some("valkey-unchecked")
    );
    assert_eq!(
        valkey_findings(&ValkeyAnswer::Failed {
            said: "NOAUTH".to_string()
        })[0]
            .id
            .as_deref(),
        Some("valkey")
    );

    assert!(matches!(
        clickhouse_answer_of(&Finished::not_run("err")),
        ClickhouseAnswer::Unchecked { .. }
    ));
    assert_eq!(
        clickhouse_answer_of(&Finished::exited(
            0,
            &format!("{CLICKHOUSE_MARK}answered\nOk.\n")
        )),
        ClickhouseAnswer::Answered
    );
    assert!(matches!(
        clickhouse_answer_of(&Finished::exited(
            0,
            &format!("{CLICKHOUSE_MARK}failed\nrefused\n")
        )),
        ClickhouseAnswer::Failed { .. }
    ));
    assert_eq!(
        clickhouse_findings(&ClickhouseAnswer::Unchecked {
            why: "x".to_string()
        })[0]
            .id
            .as_deref(),
        Some("clickhouse-unchecked")
    );
    assert_eq!(
        clickhouse_findings(&ClickhouseAnswer::Failed {
            said: "err".to_string()
        })[0]
            .id
            .as_deref(),
        Some("clickhouse")
    );
    assert_eq!(
        clickhouse_findings(&ClickhouseAnswer::Answered)[0]
            .id
            .as_deref(),
        Some("clickhouse-ok")
    );

    let r_ds = FakeRunner::new(&[("docker compose", Finished::exited(0, ""))]);
    let _ = check_postgres(&r_ds, dir.path(), &env, &bundled);
    let _ = check_valkey(&r_ds, dir.path(), &env);
    let _ = check_clickhouse(&r_ds, dir.path(), &env);
    let ds_f = datastore_findings(
        &r_ds,
        dir.path(),
        &env,
        &bundled,
        &["app".to_string()],
        &["valkey".to_string(), "clickhouse".to_string()],
    );
    assert!(ds_f
        .iter()
        .any(|f| f.id.as_deref() == Some("postgres-password-unchecked")));
    let ds_pg = datastore_findings(
        &r_ds,
        dir.path(),
        &env,
        &bundled,
        &["postgres".to_string()],
        &["postgres".to_string()],
    );
    assert_eq!(ds_pg.len(), 1);

    // Volume disks
    assert!(disk_entry_of("one line").is_none());
    let df_sample = "Filesystem 1024-blocks Used Available Capacity Mounted\n/dev/vdb 1000000 900000 100000 90% /data\n";
    let d_parsed = disk_entry_of(df_sample).ok_or("expected VolumeDisk")?;
    let r_df = FakeRunner::new(&[("docker compose", Finished::exited(0, df_sample))]);
    let vdisks = volume_disks_of(
        &r_df,
        dir.path(),
        &env,
        &["postgres".to_string(), "clickhouse".to_string()],
    );
    assert_eq!(vdisks.len(), 2);

    // root_disk = None + empty -> disk-unchecked
    assert_eq!(
        volume_disk_findings(None, "/var/lib/docker", &[], 1_000_000_000)[0]
            .id
            .as_deref(),
        Some("disk-unchecked")
    );
    // Low disk (2 volumes on same disk, without root_disk -> Docker Desktop note)
    let low = volume_disk_findings(None, "/var/lib/docker", &vdisks, 500_000_000);
    assert_eq!(low[0].id.as_deref(), Some("disk-low"));
    assert!(low[0]
        .message
        .contains("the postgres and clickhouse volumes are"));
    // Low disk with different root_disk + ok disk
    let root = VolumeDisk {
        filesystem: "/dev/vda".to_string(),
        total_bytes: 50_000_000_000,
        free_bytes: 40_000_000_000,
    };
    let ok_f = volume_disk_findings(
        Some(&root),
        "/var/lib/docker",
        &[("postgres".to_string(), Some(d_parsed.clone()))],
        10_000_000,
    );
    assert_eq!(ok_f[0].id.as_deref(), Some("disk-ok"));
    // Same disk as root is skipped
    assert!(volume_disk_findings(
        Some(&d_parsed),
        "/var/lib/docker",
        &[("postgres".to_string(), Some(d_parsed.clone()))],
        10_000_000,
    )
    .is_empty());
    Ok(())
}

#[tokio::test]
async fn address_config_checks_quickstart_and_doctor_run_cover_remaining_branches() -> TestResult {
    // 1. doctor/address.rs: is_loopback_or_empty, address_findings, proxy_findings, ask_address_check, address_check_findings, certificate_findings, otlp_grpc
    assert!(is_loopback_or_empty(""));
    assert!(is_loopback_or_empty("[::1]:8080"));
    assert!(!is_loopback_or_empty("status.example.com"));

    let ok200: Asked = Ok(Answer {
        status: 200,
        body: String::new(),
        json: Some(json!({"request": {"host": "status.example.com.", "isHttps": true}})),
    });
    assert_eq!(
        address_findings("https://status.example.com", &ok200)[0]
            .id
            .as_deref(),
        Some("address-reaches")
    );
    assert_eq!(
        address_findings(
            "https://status.example.com",
            &Ok(Answer {
                status: 502,
                body: String::new(),
                json: None
            })
        )[0]
        .id
        .as_deref(),
        Some("address-not-this-oneuptime")
    );
    assert_eq!(
        address_findings("https://status.example.com", &Err("ETIMEDOUT".to_string()))[0]
            .id
            .as_deref(),
        Some("address-unreachable-from-server")
    );

    assert_eq!(
        proxy_findings("https://status.example.com", "status.example.com", &ok200)[0]
            .id
            .as_deref(),
        Some("proxy-passes-host")
    );
    let rw_warn: Asked = Ok(Answer {
        status: 200,
        body: String::new(),
        json: Some(json!({"request": {"host": "localhost", "isHttps": false}})),
    });
    let f_rw = proxy_findings("https://status.example.com", "status.example.com", &rw_warn);
    assert!(f_rw
        .iter()
        .any(|f| f.id.as_deref() == Some("proxy-rewrites-host")));
    assert!(f_rw
        .iter()
        .any(|f| f.id.as_deref() == Some("proxy-drops-forwarded-proto")));
    let rw_fix: Asked = Ok(Answer {
        status: 200,
        body: String::new(),
        json: Some(json!({"request": {"host": "", "isHttps": true}})),
    });
    assert!(
        proxy_findings("http://status.example.com", "status.example.com", &rw_fix)[0]
            .message
            .contains("with no host name it could read")
    );

    // ask_address_check & address_check_findings
    assert!(
        ask_address_check(&Settings::parse("ONEUPTIME_SECRET=secret\n"))
            .await
            .is_none()
    );
    let ac_addr = serve(Router::new().route(
        ADDRESS_CHECK_PATH,
        post(|| async {
            (
                StatusCode::OK,
                json!({
                    "findings": [
                        {"id": "ws", "level": "fix", "title": "WS", "sentence": "WS blocked.", "fixSentence": "Fix WS.", "guidePath": "/docs/ws"},
                        {"id": "info1", "level": "info", "title": "Note", "sentence": "Info note."}
                    ],
                    "result": {
                        "address": "https://status.example.com",
                        "steps": [
                            {"step": "dns", "outcome": "ok"},
                            {"step": "reach", "outcome": "ok"},
                            {"step": "websocket", "outcome": "ok"},
                            {"step": "request-size", "outcome": "ok", "bytes": 1500000},
                            {"step": "grpc", "outcome": "ok"}
                        ]
                    }
                })
                .to_string(),
            )
        }),
    ))
    .await?;
    let ac_resp = ask_address_check(&Settings::parse(&format!(
        "ONEUPTIME_SECRET=real-secret-123456\nONEUPTIME_HTTP_PORT=127.0.0.1:{}\n",
        ac_addr.port()
    )))
    .await;
    let f_ac = address_check_findings(ac_resp.as_ref(), "https://status.example.com");
    assert!(f_ac.iter().any(|f| f.id.as_deref() == Some("ws")));
    assert!(f_ac.iter().any(|f| f.message.contains("1.5 MB")));

    assert!(address_check_findings(None, "https://x").is_empty());
    assert!(address_check_findings(
        Some(&Ok(Answer {
            status: 404,
            body: String::new(),
            json: None
        })),
        "https://x"
    )
    .is_empty());
    assert_eq!(
        address_check_findings(
            Some(&Ok(Answer {
                status: 500,
                body: String::new(),
                json: None
            })),
            "https://x"
        )[0]
        .id
        .as_deref(),
        Some("address-check-unanswered")
    );
    for unreached_body in [
        json!({"result": {"steps": [{"step": "dns", "outcome": "failed"}]}}),
        json!({"result": {"steps": [{"step": "dns", "outcome": "error", "error": "ETIMEDOUT"}]}}),
        json!({"result": {"steps": [{"step": "dns", "outcome": "ok"}, {"step": "reach", "outcome": "failed", "status": 502}]}}),
        json!({"result": {"steps": [{"step": "dns", "outcome": "ok"}, {"step": "reach", "outcome": "error", "error": "ECONNREFUSED"}]}}),
    ] {
        let r: Asked = Ok(Answer {
            status: 200,
            body: String::new(),
            json: Some(unreached_body),
        });
        assert!(address_check_findings(Some(&r), "https://x")
            .iter()
            .any(|f| f.message.contains("could not be opened")));
    }

    // certificate_findings: Failed, unauthorized, expired, expiring (days & hours, short-lived), valid
    let now = Utc
        .with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
        .single()
        .unwrap_or_default();
    assert_eq!(
        certificate_findings(
            "app.example.com",
            &CertificateOutcome::Failed("ECONNREFUSED".to_string()),
            now,
            &["CoreSSL err".to_string()],
            "",
            ""
        )[0]
        .id
        .as_deref(),
        Some("https-not-answering")
    );
    let cert_unauth = CertificateInfo {
        authorized: false,
        authorization_error: Some("self-signed".to_string()),
        subject: "CN=app.example.com".to_string(),
        issuer: "Self".to_string(),
        valid_from: Some(now - Duration::days(1)),
        valid_to: Some(now + Duration::days(90)),
    };
    assert_eq!(
        certificate_findings(
            "app.example.com",
            &CertificateOutcome::Presented(cert_unauth),
            now,
            &[],
            "",
            ""
        )[0]
        .id
        .as_deref(),
        Some("certificate-not-issued")
    );
    let cert_exp = CertificateInfo {
        authorized: true,
        authorization_error: None,
        subject: "CN=app.example.com".to_string(),
        issuer: "LE".to_string(),
        valid_from: Some(now - Duration::days(90)),
        valid_to: Some(now - Duration::days(1)),
    };
    assert_eq!(
        certificate_findings(
            "app.example.com",
            &CertificateOutcome::Presented(cert_exp),
            now,
            &[],
            "",
            ""
        )[0]
        .id
        .as_deref(),
        Some("certificate-expired")
    );
    let cert_soon_hrs = CertificateInfo {
        authorized: true,
        authorization_error: None,
        subject: "CN=app.example.com".to_string(),
        issuer: "LE".to_string(),
        valid_from: Some(now - Duration::days(5)),
        valid_to: Some(now + Duration::hours(4)),
    };
    let f_hrs = certificate_findings(
        "app.example.com",
        &CertificateOutcome::Presented(cert_soon_hrs),
        now,
        &[],
        "",
        "",
    );
    assert_eq!(f_hrs[0].id.as_deref(), Some("certificate-expiring"));
    assert!(f_hrs[0].message.contains("4 hours"));
    let cert_valid = CertificateInfo {
        authorized: true,
        authorization_error: None,
        subject: "CN=app.example.com".to_string(),
        issuer: "Let's Encrypt".to_string(),
        valid_from: Some(now - Duration::days(10)),
        valid_to: Some(now + Duration::days(80)),
    };
    assert_eq!(
        certificate_findings(
            "app.example.com",
            &CertificateOutcome::Presented(cert_valid),
            now,
            &[],
            "",
            ""
        )[0]
        .id
        .as_deref(),
        Some("certificate-valid")
    );

    // otlp_grpc_target_of & otlp_grpc_findings
    assert!(otlp_grpc_target_of(&Settings::parse("")).is_none());
    assert!(otlp_grpc_target_of(&Settings::parse("ONEUPTIME_OTLP_GRPC_PORT=0\n")).is_none());
    assert_eq!(
        otlp_grpc_target_of(&Settings::parse("ONEUPTIME_OTLP_GRPC_PORT=[::1]:4317\n"))
            .map(|t| t.address)
            .as_deref(),
        Some("::1")
    );
    let s_grpc = Settings::parse("ONEUPTIME_OTLP_GRPC_PORT=4317\n");
    for code in ["0", "3", "7", "8", "12", "13", "14", "16", "99"] {
        assert_eq!(
            otlp_grpc_findings(
                &s_grpc,
                &OtlpGrpcAnswer {
                    http_status: Some(200),
                    grpc_status: Some(code.to_string()),
                    error: None,
                },
            )[0]
            .id
            .as_deref(),
            Some("otlp-grpc-answers")
        );
    }
    assert_eq!(
        otlp_grpc_findings(
            &Settings::parse("ONEUPTIME_OTLP_GRPC_PORT=4317\nNGINX_HTTP2=off\n"),
            &OtlpGrpcAnswer::default(),
        )[0]
        .id
        .as_deref(),
        Some("otlp-grpc-http2-off")
    );
    assert_eq!(
        otlp_grpc_findings(
            &s_grpc,
            &OtlpGrpcAnswer {
                http_status: Some(503),
                grpc_status: None,
                error: None
            },
        )[0]
        .id
        .as_deref(),
        Some("otlp-grpc-ingest-down")
    );
    assert_eq!(
        otlp_grpc_findings(
            &s_grpc,
            &OtlpGrpcAnswer {
                http_status: Some(404),
                grpc_status: None,
                error: None
            },
        )[0]
        .id
        .as_deref(),
        Some("otlp-grpc-port-taken")
    );
    assert_eq!(
        otlp_grpc_findings(&s_grpc, &OtlpGrpcAnswer::failed("ECONNREFUSED"))[0]
            .id
            .as_deref(),
        Some("otlp-grpc-unreachable")
    );

    // 2. config_checks: host_findings invalid shapes + picked_port_findings
    let long_label = format!("{}.example.com", "a".repeat(64));
    for bad_host in [
        "[2001:db8::1]:",
        "[2001:db8::1]:99999",
        "[not-ipv6]",
        "2001:db8::1",
        "2001:db8::1:8080",
        "a:b:c",
        ":8080",
        "example.com:",
        "example.com:notaport",
        ".example.com",
        "a..b.com",
        "-bad.example.com",
        &long_label,
        "bad$char.example.com",
        "münchen.de",
    ] {
        let fh = host_findings(&Settings::parse(&format!("HOST={bad_host}\n")));
        assert!(
            fh.iter().any(|f| f.id.as_deref() == Some("host-invalid")),
            "{bad_host}: {fh:?}"
        );
    }
    let fp = picked_port_findings(&Settings::parse(
        "ONEUPTIME_HTTP_PORT=127.0.0.1:\nSTATUS_PAGE_HTTPS_PORT=0\nONEUPTIME_OTLP_GRPC_PORT=0\n",
    ));
    assert!(!fp.is_empty());

    // 3. quickstart::run Unix socket Docker error shapes
    let dir = tempfile::tempdir()?;
    for (own_resp, list_resp, expected) in [
        ("HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n", "", "HTTP 500"),
        ("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}", "", "does not run under Docker Compose"),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 59\r\n\r\n{\"Config\":{\"Labels\":{\"com.docker.compose.project\":\"ou\"}}}",
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n",
            "Docker did not list them",
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 59\r\n\r\n{\"Config\":{\"Labels\":{\"com.docker.compose.project\":\"ou\"}}}",
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nbad",
            "Docker did not list them",
        ),
    ] {
        let sock_path = dir.path().join(format!("docker-{}.sock", expected.len()));
        let _ = fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path)?;
        let own_s = own_resp.to_string();
        let list_s = list_resp.to_string();
        let srv = tokio::spawn(async move {
            for resp in [own_s, list_s] {
                if resp.is_empty() {
                    break;
                }
                if let Ok((mut stream, _)) = listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf).await;
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                }
            }
        });
        let sock_str = sock_path.display().to_string();
        let q_env = |k: &str| match k {
            "ONEUPTIME_SECRET" => Some("secret".to_string()),
            "DOCTOR_DOCKER_SOCKET" => Some(sock_str.clone()),
            "SERVER_APP_HOSTNAME" => Some("127.0.0.1".to_string()),
            "APP_PORT" => Some("1".to_string()),
            "DATABASE_HOST" => Some("127.0.0.1".to_string()),
            "DATABASE_PORT" => Some("1".to_string()),
            "VALKEY_HOST" => Some("127.0.0.1".to_string()),
            "VALKEY_PORT" => Some("1".to_string()),
            "CLICKHOUSE_HOST" => Some("127.0.0.1".to_string()),
            "CLICKHOUSE_PORT" => Some("1".to_string()),
            _ => None,
        };
        let ctx = QuickstartContext {
            env: &q_env,
            hostname: "cid-1".to_string(),
            now,
            check_timeout: StdDuration::from_secs(1),
            server_timeout: StdDuration::from_secs(1),
        };
        let mut t = Terminal::default();
        let _ = run_quickstart(&[], &mut t.console(), &ctx).await;
        srv.abort();
        assert!(t.said().contains(expected), "missing {expected:?} in:\n{}", t.said());
    }

    // 4. doctor/mod.rs: run_with_hooks exercising --logs, --bundle, --report, in-container fallback, public proof & TLS hooks
    let install_dir = dir.path().join("install");
    fs::create_dir(&install_dir)?;
    fs::write(
        install_dir.join("config.env"),
        "HOST=app.example.com\nHTTP_PROTOCOL=https\nPROVISION_SSL=true\nONEUPTIME_SECRET=real-secret-key-123456\n",
    )?;
    let runner_doc = FakeRunner::new(&[
        ("docker --version", Finished::exited(0, "Docker version 27.0.0\n")),
        ("docker compose version", Finished::exited(0, "v2.29.7\n")),
        ("docker info", Finished::exited(0, "27.3.1|16000000000|/var/lib/docker|srv|[]\n")),
        ("docker compose config --services", Finished::exited(0, "app\npostgres\ningress\n")),
        (
            "docker compose ps --all --format json",
            Finished::exited(
                0,
                &json!([
                    {"Service": "app", "State": "running", "Health": "starting", "Name": "ou-app-1"},
                    {"Service": "postgres", "State": "running", "Health": "healthy", "Name": "ou-pg-1"},
                    {"Service": "ingress", "State": "running", "Health": "healthy", "Name": "ou-ing-1"}
                ])
                .to_string(),
            ),
        ),
        (
            "docker compose exec -T app oneuptime in-container doctor",
            Finished::exited(0, &format!("{APP_ANSWER_MARK}{{\"skipped\":true,\"keyFile\":\"/sec/k\",\"keyFileError\":\"EACCES\"}}")),
        ),
        ("docker compose logs", Finished::exited(0, "app-1 | 2026-12-12T11:00:00Z ERROR CoreSSL failed\n")),
    ]);
    let mut args = DoctorArgs {
        folder: install_dir.clone(),
        logs: true,
        all: true,
        ..DoctorArgs::default()
    };
    let mut mk_secret = || "generated-secret-1234567890abcdef".to_string();
    let mut doc_ctx = DoctorContext {
        runner: &runner_doc,
        now,
        uid: Some(1000),
        make_secret: &mut mk_secret,
    };
    let check_cert_hook = |_h: String, _p: u16, _ca: Option<String>| {
        Box::pin(async {
            CertificateOutcome::Presented(CertificateInfo {
                authorized: false,
                authorization_error: Some("self-signed".to_string()),
                subject: "CN=app.example.com".to_string(),
                issuer: "Self".to_string(),
                valid_from: None,
                valid_to: None,
            })
        })
            as std::pin::Pin<Box<dyn std::future::Future<Output = CertificateOutcome> + Send>>
    };
    let hooks = DoctorHooks {
        host: Some(ou_ops::preflight_checks::HostInfo {
            platform: "linux".to_string(),
            hostname: "other".to_string(),
            systemd: false,
        }),
        check_certificate: Some(&check_cert_hook),
        ..DoctorHooks::default()
    };
    let mut t = Terminal::default();
    let _ = run_with_hooks(&args, &mut t.console(), &mut doc_ctx, &hooks).await;
    assert!(t.said().contains("CoreSSL failed"), "{}", t.said());

    // Also exercise --report + --every 15m + --bundle
    args.logs = false;
    args.report = true;
    args.every = Some("15m".to_string());
    args.bundle = true;
    let mut t2 = Terminal::default();
    let _ = run_with_hooks(&args, &mut t2.console(), &mut doc_ctx, &hooks).await;
    Ok(())
}
