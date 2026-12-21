use super::sql_engines::build_mysql_connect_options;
use super::sql_safety_and_net::*;
use super::*;
use chrono::{TimeZone, Utc};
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
        "SELECT /* outer /* inner */ */ 1",
        "SELECT /*!50000 DROP TABLE x */ 1",
        "SELECT xp_cmdshell('whoami')",
        "SELECT sp_configure('show advanced options', 1)",
        "SELECT $$DROP TABLE x$$",
    ] {
        assert!(
            validate_read_only_sql(bad).is_err(),
            "expected SqlQueryGuard to reject: {bad}"
        );
    }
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
            "rate(http_requests_total[120s]) + avg_over_time(x[30s])"
        );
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
    Ok(())
}
