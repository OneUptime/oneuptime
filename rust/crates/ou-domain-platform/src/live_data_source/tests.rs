use super::sql_safety_and_net::*;
use super::*;
use chrono::{TimeZone, Utc};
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
