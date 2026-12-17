//! `SecurityEvents:ScanLogsForSecurityEvents` on the test PostgreSQL and ClickHouse: log lines
//! stored as ingest stores them (arrived at `createdAt`), a "Your logs" source turned on as the
//! Dashboard turns it on, and the effects of a scan read back - the security events stored for
//! the lines that hold a security record and none for the rest, every line of a window read past
//! a page, the source's cursor and result, a backlog skipped and said, and a security product's
//! threat opening a case. Node's `SecurityLogScanner` is the reference.

// A security event row has more columns than `json!` expands by default.
#![recursion_limit = "256"]

use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ChParamType, ClickHouseClient,
    ClickHouseConfig, QuerySettings, Statement,
};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_log_scan::scan_logs_for_security_events;
use ou_testkit::TestClickHouseDatabase;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "log-scan-test-encryption-secret-0123456789abcdef";

/// The log and security events tables alone, as the baseline makes them, on a database of the
/// test's own: the scan reads and writes no other.
async fn fresh_clickhouse() -> TestResult<Option<(TestClickHouseDatabase, ClickHouseClient)>> {
    let Some(db) = TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let server = db.server();
    let mut config = ClickHouseConfig::new(&server.base_url);
    config.database = db.database().to_string();
    config.username = server.username.clone();
    config.password = server.password.clone();
    let client = ClickHouseClient::new(config)?;
    client
        .execute_on_server(&format!(
            "CREATE DATABASE IF NOT EXISTS `{}`",
            db.database()
        ))
        .await?;
    client
        .execute(
            "CREATE TABLE IF NOT EXISTS LogItemV3 (
                `projectId` String, `primaryEntityId` String, `primaryEntityType` Nullable(String),
                `time` DateTime64(9), `timeUnixNano` UInt64, `severityText` String,
                `severityNumber` Int32, `attributes` Map(String, String),
                `traceId` Nullable(String), `spanId` Nullable(String), `sessionId` String,
                `body` Nullable(String), `retentionDate` DateTime, `_id` String, `createdAt` DateTime
            ) ENGINE = MergeTree() ORDER BY (projectId, time, primaryEntityId)",
        )
        .await?;
    client
        .execute(
            "CREATE TABLE IF NOT EXISTS SecurityEventItemV1 (
                `projectId` String, `primaryEntityId` String, `primaryEntityType` Nullable(String),
                `time` DateTime64(9), `eventUid` String, `categoryUid` Int32, `categoryName` String,
                `classUid` Int32, `className` String, `activityName` String, `severityId` Int32,
                `severityName` String, `statusName` String, `message` String, `vendorName` String,
                `productName` String, `ruleId` String, `ruleName` String,
                `mitreTactics` Array(String), `mitreTechniques` Array(String),
                `principalUser` String, `principalHost` String, `principalIp` String,
                `principalProcess` String, `processName` String, `processPath` String,
                `processCommandLine` String, `parentProcessName` String, `parentProcessPath` String,
                `parentProcessCommandLine` String, `targetUser` String, `targetHost` String,
                `targetIp` String, `targetPort` Int32, `targetResource` String,
                `observables` Array(String), `traceId` String, `spanId` String,
                `sessionId` String, `requestOutcome` String, `attributes` Map(String, String),
                `attributeKeys` Array(String) DEFAULT mapKeys(attributes),
                `retentionDate` DateTime, `_id` String, `createdAt` DateTime
            ) ENGINE = MergeTree() ORDER BY (projectId, time, primaryEntityId)",
        )
        .await?;
    Ok(Some((db, client)))
}

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let p = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{p}', 'Logs', 'logs-{s}', 1, 'System', now(), now());
           INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color", "order", "isNewStatus", "isClosedStatus", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{p}', 'New', 'new-{s}', '#ef4444', 1, true, false, 1, 'System', now(), now()),
                  (gen_random_uuid(), '{p}', 'Closed', 'closed-{s}', '#16a34a', 4, false, true, 1, 'System', now(), now());
           INSERT INTO "SecurityCasePriority" ("_id", "projectId", "name", "slug", "color", "order", "isCriticalPriority", "isHighPriority", "isMediumPriority", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{p}', 'Critical', 'critical-{s}', '#ef4444', 1, true, false, false, 1, 'System', now(), now()),
                  (gen_random_uuid(), '{p}', 'High', 'high-{s}', '#f97316', 2, false, true, false, 1, 'System', now(), now()),
                  (gen_random_uuid(), '{p}', 'Medium', 'medium-{s}', '#eab308', 3, false, false, true, 1, 'System', now(), now());"#,
        s = p.simple()
    )))
    .execute(pool)
    .await?;
    Ok(p)
}

fn hooked_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    )))
}

/// A log line, stored as ingest stores it: written at `time`, arrived at `arrived`.
fn log_row(project_id: Uuid, body: &str, time: DateTime<Utc>, arrived: DateTime<Utc>) -> Value {
    json!({
        "projectId": project_id.to_string(),
        "primaryEntityId": project_id.to_string(),
        "primaryEntityType": "OpenTelemetry",
        "time": format_clickhouse_datetime64(time),
        "timeUnixNano": 0,
        "severityText": "Information",
        "severityNumber": 9,
        "attributes": { "host.name": "web-01" },
        "traceId": "",
        "spanId": "",
        "sessionId": "",
        "body": body,
        "retentionDate": format_clickhouse_datetime(arrived + Duration::days(15)),
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(arrived),
    })
}

async fn store(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    ch.insert_json_each_row_bytes(table, body.as_bytes())
        .await?;
    Ok(())
}

async fn events_of(ch: &ClickHouseClient, project_id: Uuid) -> TestResult<Vec<Value>> {
    let mut stmt = Statement::from_sql(
        "SELECT className, statusName, principalIp, principalUser, message, attributes, primaryEntityId FROM ",
    );
    stmt.push_identifier(ch.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    Ok(ch
        .query_statement_json_values(&stmt, &QuerySettings::background())
        .await?)
}

async fn add_source(pool: &PgPool, project_id: Uuid, cursor: DateTime<Utc>) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityLogSource" ("_id", "version", "projectId", "isEnabled", "cursor",
               "caseMinimumSeverity", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, true, $3, 'High', 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(cursor.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn a_scan_stores_the_security_records_of_every_line_that_arrived_and_opens_a_case_for_a_threat(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());

    let now = Utc::now();
    let cursor = now - Duration::minutes(10);
    let source = add_source(&pool, project, cursor).await?;
    let arrived = now - Duration::minutes(8);
    let mut rows = Vec::new();
    // More candidate lines than one page reads, in one window: none may be skipped.
    for index in 0..1203 {
        rows.push(log_row(
            project,
            &format!(
                "sshd[2210]: Failed password for invalid user admin{index} from 203.0.113.7 port 52314 ssh2"
            ),
            arrived - Duration::seconds(30),
            arrived,
        ));
    }
    rows.push(log_row(
        project,
        "sudo: alice : TTY=pts/0 ; PWD=/home/alice ; USER=root ; COMMAND=/usr/bin/cat /etc/shadow",
        arrived,
        arrived,
    ));
    // A security product's threat, in CEF: it opens a case at the source's High minimum.
    rows.push(log_row(
        project,
        "CEF:0|Snort|IDS|2.9|1000001|SQL injection attempt|9|src=198.51.100.23 dst=10.0.0.5 dpt=443 msg=union select",
        arrived,
        arrived,
    ));
    // Lines that hold no security record.
    rows.push(log_row(project, "GET /healthz 200 1ms", arrived, arrived));
    rows.push(log_row(project, "user alice logged out", arrived, arrived));
    // A line that arrived before the cursor was read before.
    rows.push(log_row(
        project,
        "sshd[1]: Failed password for root from 192.0.2.99 port 1 ssh2",
        now - Duration::minutes(20),
        now - Duration::minutes(20),
    ));
    store(&ch, "LogItemV3", &rows).await?;

    let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!(summary.sources_scanned, 1, "{summary:?}");
    assert_eq!(summary.sources_failed, 0, "{summary:?}");

    let events = events_of(&ch, project).await?;
    let ssh = events
        .iter()
        .filter(|e| {
            e.get("principalIp").and_then(Value::as_str) == Some("203.0.113.7")
                && e.get("className").and_then(Value::as_str) == Some("Authentication")
        })
        .count();
    assert_eq!(
        ssh, 1203,
        "every failed sign-in of the window is stored, past the first page"
    );
    assert!(events.iter().any(|e| e
        .get("message")
        .and_then(Value::as_str)
        .is_some_and(|m| m.contains("/etc/shadow"))));
    assert!(!events
        .iter()
        .any(|e| e.get("principalIp").and_then(Value::as_str) == Some("192.0.2.99")));
    assert_eq!(
        events.len(),
        1203 + 2,
        "{:?}",
        events.iter().map(|e| e.get("message")).collect::<Vec<_>>()
    );
    // Filed under the project's "OneUptime Logs" service, made for it.
    let service: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Service" WHERE "projectId" = $1 AND "name" = 'OneUptime Logs'"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert!(events
        .iter()
        .all(|e| e.get("primaryEntityId").and_then(Value::as_str)
            == Some(service.to_string().as_str())));

    // The threat opened a case as a connected product's alert does.
    let case = sqlx::query(
        r#"SELECT c."source", d."fingerprint" FROM "SecurityCase" c
           JOIN "SecurityDetection" d ON d."securityCaseId" = c."_id"
           WHERE c."projectId" = $1"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(case.len(), 1);
    assert_eq!(
        case[0].get::<Option<String>, _>("source").as_deref(),
        Some("Connected Product")
    );
    assert!(case[0].get::<String, _>("fingerprint").starts_with("logs:"));

    // The source says where it got to and what it found, by format.
    let row = sqlx::query(
        r#"SELECT "cursor", "lastScanResult", "lastError", "lastEventFoundAt" FROM "SecurityLogSource" WHERE "_id" = $1"#,
    )
    .bind(source)
    .fetch_one(&pool)
    .await?;
    let cursor_after: String = row.get("cursor");
    let cursor_after = DateTime::parse_from_rfc3339(&cursor_after)?.with_timezone(&Utc);
    assert!(
        (cursor_after - (now - Duration::seconds(15)))
            .num_seconds()
            .abs()
            <= 5
    );
    assert!(row.get::<Option<String>, _>("lastError").is_none());
    assert!(row
        .get::<Option<DateTime<Utc>>, _>("lastEventFoundAt")
        .is_some());
    let result: Value = row.get("lastScanResult");
    assert_eq!(result["byFormat"]["ssh-sign-in"], json!(1203));
    assert_eq!(result["byFormat"]["sudo"], json!(1));
    assert_eq!(result["byFormat"]["cef"], json!(1));
    assert_eq!(result["casesOpened"], json!(1));
    assert_eq!(result["skippedBacklog"], json!(false));
    assert!(result["lastFoundAtByFormat"]["ssh-sign-in"].is_string());

    // The next scan reads nothing it read before.
    let again = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!(again.events_found, 0, "{again:?}");
    assert_eq!(events_of(&ch, project).await?.len(), 1203 + 2);
    Ok(())
}

#[tokio::test]
async fn a_scan_that_fell_a_day_behind_skips_ahead_and_says_which_logs_it_skipped() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    let now = Utc::now();
    let source = add_source(&pool, project, now - Duration::hours(30)).await?;
    store(
        &ch,
        "LogItemV3",
        &[log_row(
            project,
            "sshd[2]: Failed password for root from 198.51.100.4 port 2 ssh2",
            now - Duration::hours(26),
            now - Duration::hours(26),
        )],
    )
    .await?;
    // Only the last day is read: a long budget reads it to the end.
    scan_logs_for_security_events(&deps, StdDuration::from_secs(600)).await?;
    let result: Value =
        sqlx::query_scalar(r#"SELECT "lastScanResult" FROM "SecurityLogSource" WHERE "_id" = $1"#)
            .bind(source)
            .fetch_one(&pool)
            .await?;
    assert_eq!(result["skippedBacklog"], json!(true));
    assert!(result["skippedFrom"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));
    assert!(
        events_of(&ch, project).await?.is_empty(),
        "the skipped logs were not read"
    );
    Ok(())
}
