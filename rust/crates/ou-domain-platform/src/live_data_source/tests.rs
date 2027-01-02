use super::sql_engines::{build_mysql_connect_options, sanitize_sql_error};
use super::sql_safety_and_net::*;
use super::*;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{TimeZone, Utc};
use ou_config::EnvSource;
use ou_database_agent::statements::SqlReadOnlyDialect;
use ou_http_kit::ssrf::AllowlistEntry;
use sqlx::mysql::MySqlSslMode;
use std::net::IpAddr;

#[tokio::test]
async fn the_next_address_is_tried_only_where_nothing_answered(
) -> Result<(), Box<dyn std::error::Error>> {
    let first: IpAddr = "::1".parse()?;
    let second: IpAddr = "127.0.0.1".parse()?;
    let refused = || sqlx::Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionRefused));

    // Refused at the first address, or silent there until the timeout: the next answers.
    for unanswered in [refused(), sqlx::Error::PoolTimedOut] {
        let mut tried = Vec::new();
        let mut unanswered = Some(unanswered);
        let connected = first_answering(&[first, second], |address| {
            tried.push(address);
            let failure = unanswered.take();
            async move {
                match failure {
                    Some(failure) => Err(failure),
                    None => Ok(address),
                }
            }
        })
        .await?;
        assert_eq!(connected, second);
        assert_eq!(tried, [first, second]);
    }

    // A password or a certificate refused at the first is the answer: no other is tried.
    let mut tried = Vec::new();
    let refusal = first_answering(&[first, second], |address| {
        tried.push(address);
        async {
            Err::<IpAddr, _>(sqlx::Error::Protocol(
                "password authentication failed".to_string(),
            ))
        }
    })
    .await;
    assert!(
        matches!(refusal, Err(sqlx::Error::Protocol(_))),
        "{refusal:?}"
    );
    assert_eq!(tried, [first]);

    // Nothing answers anywhere: why the last did not.
    let none = first_answering(&[first, second], |_| async { Err::<IpAddr, _>(refused()) }).await;
    assert!(matches!(none, Err(sqlx::Error::Io(_))), "{none:?}");
    Ok(())
}

#[test]
fn sql_query_guard_allows_safe_queries_and_blocks_writes_and_smuggling() {
    assert!(validate_read_only_sql("SELECT 1").is_ok());
    assert!(validate_read_only_sql("SELECT 'DROP TABLE users' AS note FROM t;").is_ok());
    assert!(validate_read_only_sql("WITH cte AS (SELECT 1 AS a) SELECT a FROM cte").is_ok());
    assert!(validate_read_only_sql("SELECT \"delete\" FROM events -- drop table").is_ok());
    assert!(validate_read_only_sql("SELECT \"file\", 'pg_read_file()' FROM events").is_ok());
    assert!(validate_read_only_sql("EXPLAIN SELECT * FROM metrics").is_ok());

    for bad in [
        "DROP TABLE users",
        "INSERT INTO x VALUES (1)",
        "UPDATE users SET a = 1",
        "DELETE FROM users",
        "SELECT 1; SELECT 2",
        "WITH d AS (DELETE FROM users RETURNING *) SELECT * FROM d",
        "SELECT * INTO outfile_tbl FROM users",
        "SELECT 'a\\' ; DROP TABLE x'",
        r"SELECT E'\''; DROP TABLE users; -- '",
        r"SELECT E'\\'; DROP TABLE users",
        "SELECT /* outer /* inner */ */ 1",
        "SELECT /* outer /* inner */ */ pg_read_file('/etc/passwd')",
        "SELECT pg_read_file/*x*/('/etc/passwd')",
        r#"SELECT "pg_read_file"('/etc/passwd')"#,
        r#"SELECT "pg_read_file"/*x*/('/etc/passwd')"#,
        r#"SELECT pg_catalog."dblink"('conn', 'SELECT 1')"#,
        r#"SELECT "lo_import"('/etc/passwd')"#,
        r#"SELECT "file"('/etc/passwd')"#,
        r#"SELECT "xp_cmdshell"('whoami')"#,
        "SELECT /*!50000 DROP TABLE x */ 1",
        "SELECT xp_cmdshell('whoami')",
        "SELECT sp_configure('show advanced options', 1)",
    ] {
        assert!(
            validate_read_only_sql(bad).is_err(),
            "expected SqlQueryGuard to reject: {bad}"
        );
        assert!(
            validate_read_only_sql_for_dialect(bad, SqlReadOnlyDialect::Postgres).is_err(),
            "expected Postgres SqlQueryGuard to reject: {bad}"
        );
    }

    // PostgreSQL alone reads this as a text.
    let quoted = "SELECT $$DROP TABLE x$$";
    assert!(validate_read_only_sql(quoted).is_err());
    assert!(validate_read_only_sql_for_dialect(quoted, SqlReadOnlyDialect::Postgres).is_ok());
}

#[test]
fn macro_replacements_preserve_longer_tokens() {
    let start = Utc.with_ymd_and_hms(2026, 3, 1, 10, 0, 0).single();
    let end = Utc.with_ymd_and_hms(2026, 3, 1, 11, 0, 0).single();
    assert!(start.is_some() && end.is_some());
    if let (Some(s), Some(e)) = (start, end) {
        let sql = apply_sql_time_macros(
            "SELECT * FROM t WHERE ts >= $__startTime AND ms >= $__startTimeMs AND span = $__rangeSeconds",
            s,
            e,
        );
        assert!(sql.contains("'2026-03-01 10:00:00'"), "{sql}");
        assert!(sql.contains(&s.timestamp_millis().to_string()), "{sql}");
        assert!(sql.contains("span = 3600"), "{sql}");

        let prom = apply_grafana_interval_macros(
            "rate(http_requests_total[$__rate_interval]) + avg_over_time(x[$__interval])",
            s,
            e,
            30,
        );
        assert_eq!(
            prom,
            "rate(http_requests_total[60s]) + avg_over_time(x[30s])"
        );
        // A step of its own is no shorter than a metric is read.
        for (step, filled) in [
            (1, "15s 15000 60s 60000 3600s 3600 3600000 $__range_x"),
            (300, "300s 300000 315s 315000 3600s 3600 3600000 $__range_x"),
        ] {
            let query = "$__interval ${__interval_ms} ${__rate_interval} $__rate_interval_ms \
                         $__range $__range_s ${__range_ms} $__range_x";
            assert_eq!(apply_grafana_interval_macros(query, s, e, step), filled);
        }
    }
}

#[tokio::test]
async fn resolve_and_validate_url_blocks_cluster_hosts_gke_services_and_metadata() {
    let strict = SsrfPolicy::default();
    for blocked in [
        "http://oneuptime-postgresql:5432/",
        "http://oneuptime-postgresql.default.svc.cluster.local:5432/",
        "http://oneuptime-postgresql.default.svc:5432/",
        "http://metadata.google.internal/computeMetadata/v1/",
        "http://34.118.224.1:5432/",
        "http://34.118.239.254:443/",
    ] {
        let err = resolve_and_validate_url(blocked, &strict).await;
        assert!(
            err.is_err(),
            "expected strict SsrfPolicy to reject {blocked}, got {err:?}"
        );
    }

    // Cloud metadata endpoints stay forbidden even when private networks are enabled.
    let private_allowed = SsrfPolicy {
        allow_private_networks: true,
        ..SsrfPolicy::default()
    };
    assert!(resolve_and_validate_url(
        "http://metadata.google.internal/computeMetadata/v1/",
        &private_allowed
    )
    .await
    .is_err());
}

#[test]
fn sql_query_guard_blocks_dialect_bypasses_and_dangerous_functions() {
    // 1. MySQL `#` line-comment quote-smuggling & `--<non-ws>` bypasses.
    for bad_mysql in [
        "SELECT 1 # '\nINTO OUTFILE '/tmp/pwn' -- '",
        "SELECT 1--1 INTO OUTFILE '/tmp/pwn'",
        "SELECT 1 INTO DUMPFILE '/tmp/pwn'",
        "SELECT LOAD_FILE('/etc/passwd')",
        "SELECT * FROM users FOR UPDATE",
        "SELECT * FROM users LOCK IN SHARE MODE",
    ] {
        assert!(
            validate_read_only_sql_for_dialect(bad_mysql, SqlReadOnlyDialect::MySql).is_err(),
            "MySQL guard must reject: {bad_mysql}"
        );
        assert!(
            validate_read_only_sql(bad_mysql).is_err(),
            "Generic guard must reject: {bad_mysql}"
        );
    }

    // 2. PostgreSQL `[...]` array subscript bypass, row-locking `FOR SHARE`, and server-side functions.
    for bad_pg in [
        "SELECT (ARRAY[(SELECT pg_read_file('/etc/passwd'))])[1]",
        "SELECT pg_ls_dir('/etc')",
        "SELECT lo_import('/etc/passwd')",
        "SELECT lo_export(1234, '/tmp/out')",
        "SELECT * FROM dblink('host=127.0.0.1', 'SELECT 1') AS t(a int)",
        "SELECT * FROM users FOR SHARE",
        "SELECT * FROM users FOR KEY SHARE",
        "SELECT [drop] FROM users",
    ] {
        assert!(
            validate_read_only_sql_for_dialect(bad_pg, SqlReadOnlyDialect::Postgres).is_err(),
            "Postgres guard must reject: {bad_pg}"
        );
    }

    // 3. ClickHouse external/filesystem table functions blocked as calls, but normal columns allowed.
    for bad_ch in [
        "SELECT * FROM url('http://169.254.169.254/latest/meta-data/')",
        "SELECT * FROM file('/etc/passwd')",
        "SELECT * FROM s3('https://bucket/key')",
        "SELECT * FROM remote('10.0.0.1', default, tbl)",
        "SELECT * FROM remoteSecure('10.0.0.1', default, tbl)",
    ] {
        assert!(
            validate_read_only_sql_for_dialect(bad_ch, SqlReadOnlyDialect::ClickHouse).is_err(),
            "ClickHouse guard must reject: {bad_ch}"
        );
    }
    assert!(validate_read_only_sql_for_dialect(
        "SELECT url, file, remote, s3, share FROM logs",
        SqlReadOnlyDialect::ClickHouse,
    )
    .is_ok());

    // 4. MSSQL allows T-SQL `[...]` quoted identifiers while rejecting stacked / write statements.
    assert!(validate_read_only_sql_for_dialect(
        "SELECT [drop] FROM [users]",
        SqlReadOnlyDialect::MsSql
    )
    .is_ok());
    assert!(validate_read_only_sql_for_dialect(
        "SELECT 1) AS x; DROP TABLE users",
        SqlReadOnlyDialect::MsSql
    )
    .is_err());
}

/// The other databases themselves take one statement alone.
#[test]
fn a_query_of_sql_server_is_one_select() {
    for (query, reason) in [
        ("SELECT 1 AS a SELECT 2 AS b", "Only a single SQL statement"),
        (
            "SELECT a FROM t PRINT 'a'",
            "is not allowed in read-only data source queries: PRINT.",
        ),
        ("SELECT NEXT VALUE FOR numbers", "queries: NEXT VALUE FOR."),
        ("SHOW tables", "(must start with SELECT, WITH)"),
    ] {
        let read = validate_read_only_sql_for_dialect(query, SqlReadOnlyDialect::MsSql);
        let refusal = read.err().unwrap_or_default();
        assert!(refusal.contains(reason), "{query}: {refusal}");
        let read = validate_read_only_sql_for_dialect(query, SqlReadOnlyDialect::MySql);
        assert!(read.is_ok(), "{query}: {read:?}");
    }
    for query in [
        "WITH t AS (SELECT 1 AS a) SELECT a FROM t UNION ALL SELECT 2 OPTION (RECOMPILE)",
        "SELECT [open] FROM (SELECT 5AS [open]) AS t -- it's",
    ] {
        let read = validate_read_only_sql_for_dialect(query, SqlReadOnlyDialect::MsSql);
        assert!(read.is_ok(), "{query}: {read:?}");
    }
}

#[test]
fn mysql_connect_options_preserve_sni_and_verify_identity_over_pinned_ip() {
    let base = build_mysql_connect_options(
        "db.example.com",
        3306,
        Some("prod"),
        Some("reader"),
        Some("secret"),
        true,
        true,
    );
    let pinned = base.host("93.184.216.34");
    assert_eq!(pinned.get_host(), "93.184.216.34");
    assert!(matches!(
        pinned.get_ssl_mode(),
        MySqlSslMode::VerifyIdentity
    ));
    assert!(
        format!("{pinned:?}").contains("db.example.com"),
        "expected original SNI hostname to remain stored: {pinned:?}"
    );

    let insecure =
        build_mysql_connect_options("db.example.com", 3306, None, None, None, true, false);
    assert!(matches!(insecure.get_ssl_mode(), MySqlSslMode::Required));

    let plain = build_mysql_connect_options("db.example.com", 3306, None, None, None, false, true);
    assert!(matches!(plain.get_ssl_mode(), MySqlSslMode::Disabled));
}

/// The driver keeps each type a server describes inside the one made of it, and lets go of them a
/// step of the stack for each. This many would end the server.
#[test]
fn a_postgres_server_that_describes_types_without_end_is_an_error_of_its_data_source(
) -> Result<(), Box<dyn std::error::Error>> {
    let refused = ou_testkit::block_on_a_server_thread(|| async {
        let port = ou_postgres_relay::testing::serve(100_000, None).await?;
        let source = DataSourceRecord {
            data_source_type: "PostgreSQL".to_string(),
            database_host: Some("127.0.0.1".to_string()),
            database_port: Some(port),
            additional_options: Some(serde_json::json!({ "sslEnabled": false })),
            ..DataSourceRecord::default()
        };
        let executor = LiveDataSourceExecutor::new(
            None,
            SsrfPolicy {
                allow_private_networks: true,
                allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".into())],
                ..SsrfPolicy::default()
            },
        );
        let now = Utc::now();
        let request = |query| DataSourceQueryRequest {
            project_id: "p1",
            source: Some(&source),
            query,
            result_kind: "Table",
            start_date: now,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        };
        let select = request("SELECT price FROM orders");
        let explain = request("EXPLAIN SELECT price FROM orders");
        Ok::<_, std::io::Error>([
            executor.test_postgres(&source).await.err(),
            executor.query_postgres(&source, &select).await.err(),
            executor.query_postgres(&source, &explain).await.err(),
        ])
    })??;
    for refused in refused {
        let refused = refused.ok_or("it was read")?;
        assert!(refused.contains("more than 100 levels deep"), "{refused}");
    }
    Ok(())
}

#[tokio::test]
async fn live_postgres_query_supports_show_and_explain_and_blocks_file_read(
) -> Result<(), Box<dyn std::error::Error>> {
    let Ok(pg_url) = std::env::var("OU_TEST_PG_URL") else {
        return Ok(());
    };
    let parsed = url::Url::parse(&pg_url)?;
    let host = parsed.host_str().unwrap_or("127.0.0.1").to_string();
    let port = parsed.port().unwrap_or(5432);
    let db_name = parsed.path().trim_start_matches('/').to_string();
    let username = parsed.username().to_string();
    let password = parsed.password().unwrap_or("").to_string();

    let source = DataSourceRecord {
        id: "ds-pg-live".to_string(),
        project_id: "proj-pg-live".to_string(),
        name: "Local PG".to_string(),
        data_source_type: "PostgreSQL".to_string(),
        endpoint: String::new(),
        database_host: Some(host),
        database_port: Some(port),
        database_name: Some(db_name),
        username: Some(username),
        password: Some(password),
        additional_options: Some(serde_json::json!({ "sslEnabled": false })),
        ..DataSourceRecord::default()
    };

    let executor = LiveDataSourceExecutor::new(
        None,
        SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost(
                source.database_host.clone().unwrap_or_default(),
            )],
            ..SsrfPolicy::default()
        },
    );
    let now = Utc::now();
    let start = now - chrono::Duration::hours(1);

    let show_res = executor
        .query_postgres(
            &source,
            &DataSourceQueryRequest {
                project_id: "proj-pg-live",
                source: Some(&source),
                query: "SHOW server_version",
                result_kind: "Table",
                start_date: start,
                end_date: now,
                step_in_seconds: None,
                service_ids: None,
                excluded_service_ids: None,
                series_labels: None,
            },
        )
        .await
        .map_err(|e| format!("SHOW server_version failed: {e}"))?;
    let show_rows = show_res.result["rows"]
        .as_array()
        .ok_or("SHOW rows array")?;
    assert_eq!(show_rows.len(), 1);
    assert!(show_rows[0]["server_version"]
        .as_str()
        .is_some_and(|v| !v.is_empty()));

    let explain_res = executor
        .query_postgres(
            &source,
            &DataSourceQueryRequest {
                project_id: "proj-pg-live",
                source: Some(&source),
                query: "EXPLAIN SELECT 1",
                result_kind: "Table",
                start_date: start,
                end_date: now,
                step_in_seconds: None,
                service_ids: None,
                excluded_service_ids: None,
                series_labels: None,
            },
        )
        .await
        .map_err(|e| format!("EXPLAIN SELECT 1 failed: {e}"))?;
    let explain_rows = explain_res.result["rows"]
        .as_array()
        .ok_or("EXPLAIN rows array")?;
    assert!(!explain_rows.is_empty());
    assert!(explain_rows[0]["QUERY PLAN"]
        .as_str()
        .is_some_and(|p| p.contains("Result")));

    let blocked = executor
        .query_postgres(
            &source,
            &DataSourceQueryRequest {
                project_id: "proj-pg-live",
                source: Some(&source),
                query: "SELECT (ARRAY[(SELECT pg_read_file('/etc/passwd'))])[1]",
                result_kind: "Table",
                start_date: start,
                end_date: now,
                step_in_seconds: None,
                service_ids: None,
                excluded_service_ids: None,
                series_labels: None,
            },
        )
        .await;
    assert!(
        blocked.is_err(),
        "pg_read_file inside ARRAY[...] must be rejected"
    );

    // The rows are read up to a size in all.
    for (rows, refused) in [(20, None), (80, Some("takes more than 64 MB"))] {
        let query = format!("SELECT repeat('x', 1000000) AS note FROM generate_series(1, {rows})");
        let read = executor
            .query_postgres(
                &source,
                &DataSourceQueryRequest {
                    project_id: "proj-pg-live",
                    source: Some(&source),
                    query: &query,
                    result_kind: "Table",
                    start_date: start,
                    end_date: now,
                    step_in_seconds: None,
                    service_ids: None,
                    excluded_service_ids: None,
                    series_labels: None,
                },
            )
            .await;
        match refused {
            None => assert_eq!(read?.result["rows"].as_array().map(<[_]>::len), Some(rows)),
            Some(words) => assert!(read.err().is_some_and(|said| said.contains(words))),
        }
    }
    Ok(())
}

#[test]
fn the_host_the_headers_the_times_and_the_errors_of_a_data_source(
) -> Result<(), Box<dyn std::error::Error>> {
    // database_host_port variants
    let ds = |ep: &str, host: Option<&str>, port: Option<u16>| DataSourceRecord {
        endpoint: ep.into(),
        database_host: host.map(str::to_string),
        database_port: port,
        ..DataSourceRecord::default()
    };
    assert_eq!(
        database_host_port(&ds("", Some("db.local"), Some(5433)), 5432)?,
        ("db.local".into(), 5433)
    );
    assert_eq!(
        database_host_port(&ds("postgres://pg.local:5439/db", None, None), 5432)?,
        ("pg.local".into(), 5439)
    );
    assert_eq!(
        database_host_port(&ds("[::1]:5434", None, None), 5432)?,
        ("::1".into(), 5434)
    );
    assert_eq!(
        database_host_port(&ds("plain-host", None, None), 5432)?,
        ("plain-host".into(), 5432)
    );
    assert!(database_host_port(&ds("", None, None), 5432).is_err());

    // Auth & custom headers
    let mut bearer_ds = ds("http://127.0.0.1:9090", None, None);
    bearer_ds.api_token = Some("tok123".into());
    bearer_ds
        .custom_headers
        .insert("X-Tenant".into(), "acme".into());
    let h_bearer = build_auth_headers(&bearer_ds)?;
    assert_eq!(
        h_bearer.get("authorization").and_then(|v| v.to_str().ok()),
        Some("Bearer tok123")
    );
    assert_eq!(
        h_bearer.get("x-tenant").and_then(|v| v.to_str().ok()),
        Some("acme")
    );

    let mut basic_ds = ds("http://127.0.0.1:9090", None, None);
    basic_ds.username = Some("admin".into());
    basic_ds.password = Some("s3cr3t".into());
    let h_basic = build_auth_headers(&basic_ds)?;
    assert!(h_basic
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("Basic ")));

    let mut bad_hdr_ds = ds("http://127.0.0.1:9090", None, None);
    bad_hdr_ds
        .custom_headers
        .insert("X-Bad".into(), "line1\r\nX-Inject: 1".into());
    assert!(build_custom_headers_only(&bad_hdr_ds).is_err());

    // URL, status, time helpers
    assert_eq!(
        build_url_with_query("http://a.test/", "v1/q", &[]).as_deref(),
        Ok("http://a.test/v1/q")
    );
    assert_eq!(
        build_url_with_query("http://a.test/", "/v1/q", &[("k", "v 1".into())]).as_deref(),
        Ok("http://a.test/v1/q?k=v+1")
    );
    assert!(ensure_http_ok(&bearer_ds, 200, b"ok", "Prom").is_ok());
    // It is quoted without what the data source is connected to with.
    let refused = ensure_http_ok(&bearer_ds, 500, b" no tok123 of acme here ", "Prom");
    assert_eq!(
        refused.err().as_deref(),
        Some("Prom returned HTTP 500: no [REDACTED] of [REDACTED] here")
    );
    let t0 = Utc
        .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
        .single()
        .ok_or("t0")?;
    let t1 = t0 + chrono::Duration::milliseconds(500);
    assert_eq!(format_unix_seconds(t0), t0.timestamp().to_string());
    assert!(format_unix_seconds(t1).ends_with(".500"));
    assert_eq!(
        to_unix_nanoseconds(t0),
        (i128::from(t0.timestamp_millis()) * 1_000_000).to_string()
    );
    // About 250 points, of ten seconds to a day.
    for (seconds, step) in [(0, 10), (2_501, 11), (7_200, 29), (86_400_000, 86_400)] {
        let end = t0 + chrono::Duration::seconds(seconds);
        assert_eq!(default_step_in_seconds(t0, end), step, "{seconds}");
    }
    let times = apply_elasticsearch_time_macros(
        "$__startTime $__endTime $__startTimeMs $__rangeSeconds",
        t0,
        t1,
    );
    assert_eq!(
        times,
        "2026-06-01T10:00:00.000Z 2026-06-01T10:00:00.500Z 1780308000000 0"
    );

    // decrypt_custom_headers (plain, stringified, {_type: "Encrypted"})
    let dec = |s: String| s.replace("enc:", "");
    assert_eq!(
        decrypt_custom_headers(
            Some(serde_json::json!({"X-A": "enc:1", "X-N": 2, "X-Null": null})),
            dec
        )
        .get("X-A")
        .map(String::as_str),
        Some("1")
    );
    assert_eq!(
        decrypt_custom_headers(Some(serde_json::json!("enc:{\"X-B\":\"ok\"}")), dec)
            .get("X-B")
            .map(String::as_str),
        Some("ok")
    );
    assert_eq!(
        decrypt_custom_headers(
            Some(serde_json::json!({"_type": "Encrypted", "value": "enc:{\"X-C\":\"v\"}"})),
            dec
        )
        .get("X-C")
        .map(String::as_str),
        Some("v")
    );
    // Each value is decrypted once: one that looks encrypted in headers that were encrypted whole
    // is what somebody typed there.
    for whole in [
        serde_json::json!("enc:{\"X-D\":\"enc:typed\"}"),
        serde_json::json!({"_type": "Encrypted", "value": "enc:{\"X-D\":\"enc:typed\"}"}),
    ] {
        let once = |text: String| text.strip_prefix("enc:").unwrap_or(&text).to_string();
        let headers = decrypt_custom_headers(Some(whole.clone()), once);
        assert_eq!(
            headers.get("X-D").map(String::as_str),
            Some("enc:typed"),
            "{whole}"
        );
    }

    // sanitize_sql_error
    let mut err_src = ds("", Some("secret-host"), Some(3306));
    err_src.username = Some("secret-user".into());
    err_src.password = Some("secret-pass".into());
    err_src.api_token = Some("secret-tok".into());
    let sanitized = sanitize_sql_error(
        "failed secret-user@secret-host with secret-pass secret-tok",
        &err_src,
    );
    assert!(!sanitized.contains("secret-"));

    Ok(())
}

#[tokio::test]
async fn live_mock_http_and_ch_data_source_engines_execute_queries_and_handle_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    let app = Router::new()
        .route(
            "/api/v1/query",
            get(|| async {
                Json(serde_json::json!({
                    "status": "success",
                    "data": { "resultType": "vector", "result": [{ "metric": { "job": "api" }, "value": [1700000000, "5"] }] }
                }))
            }),
        )
        .route(
            "/api/v1/query_range",
            get(|| async {
                Json(serde_json::json!({
                    "status": "success",
                    "data": { "resultType": "matrix", "result": [{ "metric": { "job": "api" }, "values": [[1700000000, "5"]] }] }
                }))
            }),
        )
        .route("/loki/api/v1/labels", get(|| async { Json(serde_json::json!({"status": "success"})) }))
        .route(
            "/loki/api/v1/query_range",
            get(|axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>| async move {
                if q.get("query").is_some_and(|s| s.contains("rate(")) {
                    Json(serde_json::json!({
                        "status": "success",
                        "data": { "resultType": "matrix", "result": [{ "metric": { "app": "api" }, "values": [[1700000000, "2"]] }] }
                    }))
                } else {
                    Json(serde_json::json!({
                        "status": "success",
                        "data": { "resultType": "streams", "result": [{ "stream": { "app": "api" }, "values": [["1700000000000000000", "hello"]] }] }
                    }))
                }
            }),
        )
        .route("/", get(|| async { Json(serde_json::json!({"cluster_name": "es"})) }))
        .route(
            "/logs/_search",
            post(|| async {
                Json(serde_json::json!({
                    "hits": { "hits": [{ "_source": { "msg": "ok" } }] },
                    "aggregations": { "ts": { "buckets": [{ "key_as_string": "2026-06-01T10:00:00Z", "key": 1780308000000_i64, "doc_count": 3 }] } }
                }))
            }),
        )
        .route("/rest", get(|| async { Json(serde_json::json!({"ok": true})) }))
        .route(
            "/rest/rows",
            post(|| async {
                Json(serde_json::json!({
                    "items": [{ "timestamp": "2026-06-01T10:00:00Z", "value": 9.0, "svc": "api" }]
                }))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");
    let executor = LiveDataSourceExecutor::new(
        None,
        SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".into())],
            ..SsrfPolicy::default()
        },
    );
    let now = Utc::now();
    let start = now - chrono::Duration::hours(1);
    fn mk_req<'a>(
        src: &'a DataSourceRecord,
        q: &'a str,
        kind: &'a str,
        start: chrono::DateTime<Utc>,
        end: chrono::DateTime<Utc>,
    ) -> DataSourceQueryRequest<'a> {
        DataSourceQueryRequest {
            project_id: "p1",
            source: Some(src),
            query: q,
            result_kind: kind,
            start_date: start,
            end_date: end,
            step_in_seconds: Some(60),
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        }
    }

    // Prometheus
    let prom_src = DataSourceRecord {
        endpoint: base.clone(),
        data_source_type: "Prometheus".into(),
        ..DataSourceRecord::default()
    };
    executor.test_prometheus(&prom_src).await?;
    assert_eq!(
        executor
            .query_prometheus(
                &prom_src,
                &mk_req(&prom_src, "up", "TimeSeries", start, now)
            )
            .await?
            .result_kind,
        "TimeSeries"
    );
    assert_eq!(
        executor
            .query_prometheus(&prom_src, &mk_req(&prom_src, "up", "Table", start, now))
            .await?
            .result_kind,
        "Table"
    );

    // Loki
    let loki_src = DataSourceRecord {
        endpoint: base.clone(),
        data_source_type: "Loki".into(),
        ..DataSourceRecord::default()
    };
    executor.test_loki(&loki_src).await?;
    assert_eq!(
        executor
            .query_loki(
                &loki_src,
                &mk_req(&loki_src, "{app=\"api\"}", "Table", start, now)
            )
            .await?
            .result_kind,
        "Table"
    );
    assert!(executor
        .query_loki(
            &loki_src,
            &mk_req(&loki_src, "{app=\"api\"}", "TimeSeries", start, now)
        )
        .await
        .is_err());
    assert_eq!(
        executor
            .query_loki(
                &loki_src,
                &mk_req(
                    &loki_src,
                    "rate({app=\"api\"}[1m])",
                    "TimeSeries",
                    start,
                    now
                )
            )
            .await?
            .result_kind,
        "TimeSeries"
    );
    assert_eq!(
        executor
            .query_loki(
                &loki_src,
                &mk_req(&loki_src, "rate({app=\"api\"}[1m])", "Table", start, now)
            )
            .await?
            .result_kind,
        "Table"
    );

    // Elasticsearch
    let es_src = DataSourceRecord {
        endpoint: base.clone(),
        data_source_type: "Elasticsearch".into(),
        additional_options: Some(serde_json::json!({"elasticsearchIndex": "logs"})),
        ..DataSourceRecord::default()
    };
    executor.test_elasticsearch(&es_src).await?;
    assert_eq!(
        executor
            .query_elasticsearch(&es_src, &mk_req(&es_src, "{}", "Table", start, now))
            .await?
            .result_kind,
        "Table"
    );
    assert_eq!(
        executor
            .query_elasticsearch(&es_src, &mk_req(&es_src, "{}", "TimeSeries", start, now))
            .await?
            .result_kind,
        "TimeSeries"
    );
    assert!(executor
        .query_elasticsearch(&es_src, &mk_req(&es_src, "not-json", "Table", start, now))
        .await
        .is_err());
    assert!(executor
        .query_elasticsearch(&es_src, &mk_req(&es_src, "[]", "Table", start, now))
        .await
        .is_err());

    // REST API
    let rest_src = DataSourceRecord {
        endpoint: format!("{base}/rest"),
        data_source_type: "RestApi".into(),
        ..DataSourceRecord::default()
    };
    executor.test_rest_api(&rest_src).await?;
    let rest_q = serde_json::json!({
        "path": "/rows",
        "method": "POST",
        "body": { "since": "$__startTime" },
        "rowsPath": "items",
        "timestampField": "timestamp",
        "valueField": "value",
        "seriesField": "svc",
        "labelFields": ["svc"]
    })
    .to_string();
    assert_eq!(
        executor
            .query_rest_api(&rest_src, &mk_req(&rest_src, &rest_q, "Table", start, now))
            .await?
            .result_kind,
        "Table"
    );
    assert_eq!(
        executor
            .query_rest_api(
                &rest_src,
                &mk_req(&rest_src, &rest_q, "TimeSeries", start, now)
            )
            .await?
            .result_kind,
        "TimeSeries"
    );
    assert!(executor
        .query_rest_api(
            &rest_src,
            &mk_req(
                &rest_src,
                r#"{"path":"https://evil.test"}"#,
                "Table",
                start,
                now
            )
        )
        .await
        .is_err());
    assert!(executor
        .query_rest_api(
            &rest_src,
            &mk_req(&rest_src, r#"{"method":"PUT"}"#, "Table", start, now)
        )
        .await
        .is_err());

    // Real ClickHouse against local ClickHouse if configured
    if let Ok(ch_url) = std::env::var("OU_TEST_CLICKHOUSE_URL") {
        let parsed = url::Url::parse(&ch_url)?;
        let ch_src = DataSourceRecord {
            endpoint: format!(
                "{}://{}:{}",
                parsed.scheme(),
                parsed.host_str().unwrap_or("127.0.0.1"),
                parsed.port().unwrap_or(8123)
            ),
            database_name: Some("default".into()),
            username: Some(parsed.username().to_string()),
            password: parsed.password().map(str::to_string),
            data_source_type: "ClickHouse".into(),
            ..DataSourceRecord::default()
        };
        executor.test_clickhouse(&ch_src).await?;
        let ch_tbl = executor
            .query_clickhouse(
                &ch_src,
                &mk_req(
                    &ch_src,
                    "SELECT 1 AS n, 'ok' AS status",
                    "Table",
                    start,
                    now,
                ),
            )
            .await?;
        assert_eq!(ch_tbl.result["rows"][0]["status"], serde_json::json!("ok"));
        let ch_ts = executor
            .query_clickhouse(
                &ch_src,
                &mk_req(
                    &ch_src,
                    "SELECT '2026-06-01T10:00:00Z' AS timestamp, 42 AS value",
                    "TimeSeries",
                    start,
                    now,
                ),
            )
            .await?;
        assert_eq!(ch_ts.result["data"][0]["value"], serde_json::json!(42.0));
    }

    // Real Postgres test_postgres + SELECT wrapped TimeSeries
    if let Ok(pg_url) = std::env::var("OU_TEST_PG_URL") {
        let parsed = url::Url::parse(&pg_url)?;
        let pg_src = DataSourceRecord {
            database_host: Some(parsed.host_str().unwrap_or("127.0.0.1").to_string()),
            database_port: Some(parsed.port().unwrap_or(5432)),
            database_name: Some(parsed.path().trim_start_matches('/').to_string()),
            username: Some(parsed.username().to_string()),
            password: parsed.password().map(str::to_string),
            additional_options: Some(serde_json::json!({"sslEnabled": false})),
            ..DataSourceRecord::default()
        };
        executor.test_postgres(&pg_src).await?;
        let pg_ts = executor
            .query_postgres(
                &pg_src,
                &mk_req(
                    &pg_src,
                    "SELECT '2026-06-01T10:00:00Z' AS timestamp, 7.5 AS value",
                    "TimeSeries",
                    start,
                    now,
                ),
            )
            .await?;
        assert_eq!(pg_ts.result["data"][0]["value"], serde_json::json!(7.5));
    }

    // MySQL & MSSQL missing-host error paths
    let empty_sql = DataSourceRecord::default();
    assert!(executor.test_mysql(&empty_sql).await.is_err());
    assert!(executor.test_sql_server(&empty_sql).await.is_err());
    Ok(())
}

#[tokio::test]
async fn live_executor_env_dispatch_and_promql() -> Result<(), Box<dyn std::error::Error>> {
    // 1. from_config_and_env + clickhouse_config_from_settings + Debug + builders
    let env = EnvSource::from_pairs([
        ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "not-a-bool"),
        ("CLICKHOUSE_HOST", "127.0.0.1"),
        ("CLICKHOUSE_PORT", "58123"),
        ("CLICKHOUSE_DATABASE", "default"),
    ]);
    let cfg = PlatformConfig {
        is_billing_enabled: true,
        ..PlatformConfig::default()
    };
    let exec_from_env =
        LiveDataSourceExecutor::from_config_and_env(&cfg, &env).with_ssrf_policy(SsrfPolicy {
            allow_private_networks: true,
            ..SsrfPolicy::default()
        });
    assert!(format!("{exec_from_env:?}").contains("LiveDataSourceExecutor"));

    // 2. postgres_ssl_mode + normalize_data_source_type + test_connection/execute_query dispatch
    assert!(matches!(postgres_ssl_mode(None), PgSslMode::Prefer));
    assert!(matches!(
        postgres_ssl_mode(Some(&serde_json::json!({"sslEnabled": true}))),
        PgSslMode::VerifyFull
    ));
    assert!(matches!(
        postgres_ssl_mode(Some(
            &serde_json::json!({"sslEnabled": true, "sslRejectUnauthorized": false})
        )),
        PgSslMode::Require
    ));
    let unknown = DataSourceRecord {
        data_source_type: "OracleDB".to_string(),
        ..DataSourceRecord::default()
    };
    assert!(exec_from_env
        .test_connection(&unknown)
        .await
        .err()
        .unwrap_or_default()
        .contains("No connector is registered"));

    let now = Utc::now();
    let start = now - chrono::Duration::minutes(15);
    let unknown_req = DataSourceQueryRequest {
        project_id: "proj-1",
        source: Some(&unknown),
        query: "SELECT 1",
        result_kind: "Table",
        start_date: start,
        end_date: now,
        step_in_seconds: Some(60),
        service_ids: None,
        excluded_service_ids: None,
        series_labels: None,
    };
    assert!(exec_from_env
        .execute_query(unknown_req)
        .await
        .err()
        .unwrap_or_default()
        .contains("No connector is registered"));

    // 3. Built-in project metrics PromQL: missing CH, blank project_id, and live ClickHouse
    let no_ch = LiveDataSourceExecutor::new(None, SsrfPolicy::default());
    let prom_req_no_ch = DataSourceQueryRequest {
        project_id: "proj-1",
        source: None,
        query: "up",
        result_kind: "TimeSeries",
        start_date: start,
        end_date: now,
        step_in_seconds: None,
        service_ids: None,
        excluded_service_ids: None,
        series_labels: None,
    };
    assert!(no_ch
        .execute_query(prom_req_no_ch)
        .await
        .err()
        .unwrap_or_default()
        .contains("ClickHouse"));

    if let Some((_ch_db, ch_client)) =
        ou_db_ch::testing::fresh_clickhouse_tables(&["MetricItemV3", "MutableMetricItem"]).await?
    {
        let with_ch = no_ch.clone().with_clickhouse(ch_client);
        let blank_proj = DataSourceQueryRequest {
            project_id: "   ",
            source: None,
            query: "up",
            result_kind: "TimeSeries",
            start_date: start,
            end_date: now,
            step_in_seconds: Some(60),
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        };
        assert!(with_ch
            .execute_query(blank_proj)
            .await
            .err()
            .unwrap_or_default()
            .contains("names no project"));

        let pid = uuid::Uuid::new_v4().to_string();
        let ts_req = DataSourceQueryRequest {
            project_id: &pid,
            source: None,
            query: "http_requests_total",
            result_kind: "TimeSeries",
            start_date: start,
            end_date: now,
            step_in_seconds: Some(60),
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        };
        let ts_out = with_ch.execute_query(ts_req).await?;
        assert_eq!(ts_out.result_kind, "TimeSeries");

        let tbl_req = DataSourceQueryRequest {
            project_id: &pid,
            source: None,
            query: "http_requests_total",
            result_kind: "Table",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        };
        let tbl_out = with_ch.execute_query(tbl_req).await?;
        assert_eq!(tbl_out.result_kind, "Table");
    }

    // 4. sanitize_sql_error redacts all secrets + build_mysql_connect_options variants
    let secret_src = DataSourceRecord {
        password: Some("s3cr3t!".into()),
        api_token: Some("tok-xyz".into()),
        database_host: Some("db.internal".into()),
        username: Some("admin_u".into()),
        ..DataSourceRecord::default()
    };
    let clean = sanitize_sql_error(
        "failed connecting admin_u@db.internal with s3cr3t! and tok-xyz",
        &secret_src,
    );
    assert!(!clean.contains("s3cr3t!"));
    assert!(!clean.contains("tok-xyz"));
    assert!(!clean.contains("db.internal"));
    assert!(!clean.contains("admin_u"));
    let _ = build_mysql_connect_options(
        "[::1]",
        3306,
        Some("appdb"),
        Some("u"),
        Some("p"),
        true,
        false,
    );
    Ok(())
}

/// A chart's time and number are found whatever PostgreSQL's type of them is, and a table shows
/// what each type is.
#[tokio::test]
async fn a_real_postgres_is_charted_by_its_dates_and_shown_by_its_types(
) -> Result<(), Box<dyn std::error::Error>> {
    let Ok(pg_url) = std::env::var("OU_TEST_PG_URL") else {
        return Ok(());
    };
    let parsed = url::Url::parse(&pg_url)?;
    let source = DataSourceRecord {
        data_source_type: "PostgreSQL".to_string(),
        database_host: parsed.host_str().map(str::to_string),
        database_port: parsed.port(),
        database_name: Some(parsed.path().trim_start_matches('/').to_string()),
        username: Some(parsed.username().to_string()),
        password: parsed.password().map(str::to_string),
        additional_options: Some(serde_json::json!({ "sslEnabled": false })),
        ..DataSourceRecord::default()
    };
    let executor = LiveDataSourceExecutor::new(
        None,
        SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost(
                source.database_host.clone().unwrap_or_default(),
            )],
            ..SsrfPolicy::default()
        },
    );
    let now = Utc::now();
    let ask = async |query: &str, result_kind: &str| {
        let request = DataSourceQueryRequest {
            project_id: "p1",
            source: Some(&source),
            query,
            result_kind,
            start_date: now - chrono::Duration::hours(1),
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        };
        let answer = executor.execute_query(request).await?;
        serde_json::to_string(&answer.result).map_err(|error| error.to_string())
    };

    for (time, at) in [
        ("'2026-12-25 09:30:00.25'::timestamp", "09:30:00.250"),
        ("'2026-12-25 10:30:00+01'::timestamptz", "09:30:00.000"),
        ("'2026-12-25'::date", "00:00:00.000"),
    ] {
        let query = format!(
            "SELECT 'eu' AS region, {time} AS time, 7.50::numeric AS orders, 3::int8 AS failed \
             -- the last hour"
        );
        assert_eq!(
            ask(&query, "TimeSeries").await?,
            format!(
                r#"{{"data":[{{"timestamp":"2026-12-25T{at}Z","value":7.5,"attributes":{{"region":"eu","failed":"3"}}}}],"truncated":false}}"#
            ),
            "{time}"
        );
    }
    for (query, said) in [
        (
            "SELECT now() AS created_at, 1 AS value",
            "Time-series queries must return a time column named one of: time, timestamp, date, \
             ts. Got columns: created_at, value. Use the Table widget for non-time-series \
             results.",
        ),
        (
            "WITH shops AS (SELECT 'eu' AS region) SELECT now() AS ts, region FROM shops",
            "Time-series queries must return a numeric column (name it \"value\"). Got columns: \
             ts, region.",
        ),
    ] {
        assert_eq!(ask(query, "TimeSeries").await.err().as_deref(), Some(said));
    }

    let query = r#"SELECT true AS paid, 12::int2 AS i2, 34::int4 AS i4, 56::int8 AS i8,
            1.5::float4 AS f4, 2.25::float8 AS f8, 7.50::numeric AS price,
            '{"k": [1]}'::jsonb AS more, '{1,2}'::int4[] AS places,
            '11111111-1111-1111-1111-111111111111'::uuid AS id, '01:30:00'::interval AS took,
            '\x01'::bytea AS key, 'infinity'::timestamp AS until, 'web-01' AS host,
            NULL::int4 AS none, 1 AS "Total $", 2 AS "Total $""#;
    let table: serde_json::Value = serde_json::from_str(&ask(query, "Table").await?)?;
    let columns = table["columns"].as_array().ok_or("columns")?;
    let read = columns.iter().map(|column| {
        let key = column["key"].as_str().unwrap_or_default();
        assert_eq!(column["title"], key);
        let kind = column["type"].as_str().unwrap_or_default();
        (key, kind, table["rows"][0][key].clone())
    });
    use serde_json::json;
    assert_eq!(
        read.collect::<Vec<_>>(),
        [
            ("paid", "Boolean", json!(true)),
            ("i2", "Number", json!(12)),
            ("i4", "Number", json!(34)),
            ("i8", "Text", json!("56")),
            ("f4", "Number", json!(1.5)),
            ("f8", "Number", json!(2.25)),
            ("price", "Text", json!("7.50")),
            ("more", "Json", json!(r#"{"k":[1]}"#)),
            ("places", "Json", json!("[1,2]")),
            ("id", "Text", json!("11111111-1111-1111-1111-111111111111")),
            ("took", "Text", json!("01:30:00")),
            ("key", "Json", json!("[binary]")),
            ("until", "Text", json!("infinity")),
            ("host", "Text", json!("web-01")),
            ("none", "Text", json!(null)),
            ("Total $", "Number", json!(2)),
        ]
    );

    // The text of a query is one statement, also behind a comment.
    for query in [
        "SELECT 1 AS a /* */ ; SELECT 2 AS b",
        "SELECT 1 AS a; -- \n SELECT 2 AS b",
    ] {
        assert!(ask(query, "Table").await.is_err(), "{query}");
    }
    let many = "SELECT n FROM generate_series(1, 1500) AS n";
    let many: serde_json::Value = serde_json::from_str(&ask(many, "Table").await?)?;
    assert_eq!(many["truncated"], json!(true));
    assert_eq!(many["rows"].as_array().map(Vec::len), Some(1_000));
    assert_eq!(many["rows"][999], json!({ "n": 1_000 }));
    Ok(())
}

#[test]
fn live_data_source_executor_blocks_private_addresses_when_billing_enabled_even_if_env_false() {
    let cloud_env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
    ]);
    let cloud_cfg = PlatformConfig {
        is_billing_enabled: true,
        ..PlatformConfig::default()
    };
    let cloud_exec = LiveDataSourceExecutor::from_config_and_env(&cloud_cfg, &cloud_env);
    assert!(!cloud_exec.ssrf_policy.allow_private_networks);
    for ip in [IpAddr::from([10, 0, 0, 1]), IpAddr::from([192, 168, 1, 10])] {
        assert!(
            cloud_exec
                .ssrf_policy
                .validate_url_and_ips(&format!("http://{ip}/"), &[ip])
                .is_err(),
            "cloud LiveDataSourceExecutor must block RFC1918 {ip} even when DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=false"
        );
    }

    let self_hosted_env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "false"),
        ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
    ]);
    let self_hosted_cfg = PlatformConfig {
        is_billing_enabled: false,
        ..PlatformConfig::default()
    };
    let self_hosted_exec =
        LiveDataSourceExecutor::from_config_and_env(&self_hosted_cfg, &self_hosted_env);
    assert!(self_hosted_exec.ssrf_policy.allow_private_networks);
    for ip in [IpAddr::from([10, 0, 0, 1]), IpAddr::from([192, 168, 1, 10])] {
        assert!(
            self_hosted_exec
                .ssrf_policy
                .validate_url_and_ips(&format!("http://{ip}/"), &[ip])
                .is_ok(),
            "self-hosted LiveDataSourceExecutor must allow RFC1918 {ip} when both flags are false"
        );
    }
    // The machine that runs the containers, by its name there, is one of them (#17558).
    for (exec, is_asked) in [(&cloud_exec, false), (&self_hosted_exec, true)] {
        let checked = exec.ssrf_policy.validate_hostname("host.docker.internal");
        assert_eq!(checked.is_ok(), is_asked);
    }
}

/// The host and the user of a connection are names: one that is a plain word stands in the words
/// of an error too, and those stay readable (#19600).
#[test]
fn an_error_keeps_the_words_that_the_user_or_the_host_is_only_a_part_of() {
    let mut source = DataSourceRecord {
        password: Some("sesame".into()),
        api_token: Some("tok".into()),
        database_host: Some("db".into()),
        username: Some("sa".into()),
        ..DataSourceRecord::default()
    };
    for (error, shown) in [
        (
            "Invalid object name 'sales.messages'.",
            "Invalid object name 'sales.messages'.",
        ),
        (
            "Login failed for user 'sa'. (db:1433)",
            "Login failed for user '[REDACTED]'. ([REDACTED]:1433)",
        ),
        (
            "sa@db: no feedback for dba, sa_1, größe_sa and ésa: sa",
            "[REDACTED]@[REDACTED]: no feedback for dba, sa_1, größe_sa and ésa: [REDACTED]",
        ),
        ("opensesame mytoken", "open[REDACTED] my[REDACTED]en"),
    ] {
        assert_eq!(sanitize_sql_error(error, &source), shown);
    }
    // No other word holds a name such as these: it goes wherever it stands.
    source.database_host = Some("db.example.com".into());
    source.username = Some("app@shop".into());
    assert_eq!(
        sanitize_sql_error("x%2Fdb.example.com%2F as myapp@shops", &source),
        "x%2F[REDACTED]%2F as my[REDACTED]s"
    );
}
