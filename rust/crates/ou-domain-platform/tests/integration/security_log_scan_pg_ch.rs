//! `SecurityEvents:ScanLogsForSecurityEvents` on the test PostgreSQL and ClickHouse: log lines
//! stored as ingest stores them (arrived at `createdAt`), a "Your logs" source turned on as the
//! Dashboard turns it on, and the effects of a scan read back - the security events stored for
//! the lines that hold a security record and none for the rest, every line of a window read past
//! a page, the source's cursor and result, a backlog skipped and said, a security product's
//! threat opening a case, those that wait for theirs, and what each threat adds to the risk of who
//! it names, and what a scan that is tried again after it failed stores. Node's
//! `SecurityLogScanner` is the reference.

use crate::common::real_time::{
    add_rule, close_queue, open_queue, stored, waiting, EVERY_EVENT, NOT_TOLD,
};
use crate::common::stored_jobs::{stop_as_it_opens_cases, StoredJobs};
use crate::detection_rules_pg_ch::{save_rule, FAILED_SIGN_IN_SIGMA};
// A security event row has more columns than `json!` expands by default.
use chrono::{DateTime, Duration, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::{LocalCacheBackend, ValkeyCacheBackend};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ChParamType, ClickHouseClient,
    QuerySettings, Statement,
};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_reads::oneuptime_aws_sessions::{
    remember as remember_aws_session, AwsRolePurpose, RememberAwsSession,
};
use ou_domain_core::cloud_savings::aws::role_session_name;
use ou_domain_platform::detection_rule_evaluator::evaluate_due_detection_rules;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_event_store_once::{
    lock_key, SECURITY_EVENT_PRODUCT_LOCK_NAMESPACE,
};
use ou_domain_platform::security_log_scan::scan_logs_for_security_events;
use ou_domain_platform::security_threats_waiting::{CASES_PER_RUN, OPEN_WAITING_CASES_JOB};
use ou_domain_platform::security_trusted_proxies::clear_cache as clear_trusted_proxies_cache;
use ou_domain_platform::security_user_erasure::erased_tokens::clear_cache as clear_erased_tokens_cache;
use ou_domain_platform::security_vault_lookups::clear_scrub_rule_cache;
use ou_jobs::PgJobQueue;
use ou_security::log_parsers::SecurityLogFormat;
use ou_testkit::TestClickHouseDatabase;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "log-scan-test-encryption-secret-0123456789abcdef";

/// The log and security events tables alone, as the baseline makes them: the scan reads and
/// writes no other.
async fn fresh_clickhouse() -> TestResult<Option<(TestClickHouseDatabase, ClickHouseClient)>> {
    Ok(fresh_clickhouse_tables(&["LogItemV3", "SecurityEventItemV1"]).await?)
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
pub(crate) fn log_row(
    project_id: Uuid,
    body: &str,
    time: DateTime<Utc>,
    arrived: DateTime<Utc>,
) -> Value {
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

pub(crate) async fn store(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    ch.insert_json_each_row_bytes(table, body.as_bytes())
        .await?;
    Ok(())
}

pub(crate) async fn events_of(ch: &ClickHouseClient, project_id: Uuid) -> TestResult<Vec<Value>> {
    let mut stmt = Statement::from_sql(
        "SELECT eventUid, className, severityName, statusName, principalIp, principalUser, targetUser, productName, requestOutcome, traceId, message, attributes, primaryEntityId FROM ",
    );
    stmt.push_identifier(ch.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    Ok(ch
        .query_statement_json_values(&stmt, &QuerySettings::background())
        .await?)
}

pub(crate) async fn add_source(
    pool: &PgPool,
    project_id: Uuid,
    cursor: DateTime<Utc>,
) -> TestResult<Uuid> {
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
    // Its feed says how it came, once, as Node's `ServiceService` wrote it for ingest.
    let told: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "serviceFeedEventType", "feedInfoInMarkdown" FROM "ServiceFeed" WHERE "serviceId" = $1"#,
    )
    .bind(service)
    .fetch_all(&pool)
    .await?;
    let first = told
        .first()
        .map(|(kind, line)| (kind.as_str(), line.as_str()));
    assert!(
        told.len() == 1
            && first.is_some_and(|(kind, line)| kind == "ServiceCreated"
                && line.starts_with("🤖 [Service OneUptime Logs](")
                && line.ends_with(&format!("/service/{service}) was created automatically by OneUptime the first time telemetry for it arrived."))),
        "{told:?}"
    );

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

/// A case says which service each of its log lines came from, by its name.
#[tokio::test]
async fn an_event_and_its_case_name_the_service_that_wrote_the_line() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let [project, other] = [seed_project(&pool).await?, seed_project(&pool).await?];
    let [checkout, payments] = [Uuid::new_v4(), Uuid::new_v4()];
    for (service, of, name) in [
        (checkout, project, "checkout"),
        (payments, other, "payments"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(service)
        .bind(of)
        .bind(name)
        .bind(format!("{name}-{}", service.simple()))
        .execute(&pool)
        .await?;
    }
    let now = Utc::now();
    add_source(&pool, project, now - Duration::minutes(10)).await?;
    let at = now - Duration::minutes(8);
    let rows = [
        (THREAT, "OpenTelemetry", checkout),
        // A service that this project does not have.
        (
            "sshd[2210]: Failed password for root from 203.0.113.7 port 52314 ssh2",
            "OpenTelemetry",
            payments,
        ),
        // A host is no service, whatever its id.
        (
            "sudo: alice : TTY=pts/0 ; PWD=/home/alice ; USER=root ; COMMAND=/usr/bin/id",
            "Host",
            checkout,
        ),
    ]
    .map(|(line, kind, source)| {
        let mut row = log_row(project, line, at, at);
        row["primaryEntityId"] = json!(source.to_string());
        row["primaryEntityType"] = json!(kind);
        row
    });
    store(&ch, "LogItemV3", &rows).await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());

    let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!(
        (summary.sources_failed, summary.events_found),
        (0, 3),
        "{summary:?}"
    );
    let mut events = events_of(&ch, project).await?;
    events.sort_by_key(|event| event["principalIp"].to_string());
    let named: Vec<Value> = events
        .iter()
        .map(|event| {
            json!([
                event["principalIp"],
                event["attributes"]["oneuptime.log.service"]
            ])
        })
        .collect();
    assert_eq!(
        named,
        [
            json!(["", null]),
            json!(["198.51.100.23", "checkout"]),
            json!(["203.0.113.7", null]),
        ]
    );
    let kept: Value = sqlx::query_scalar(
        r#"SELECT "matchedEvents" FROM "SecurityDetection" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        kept["events"][0]["attributes"]["oneuptime.log.service"], "checkout",
        "{kept}"
    );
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
    // Only the last day is read: a long budget reads it to the end. The next scan skips nothing,
    // and the source still says what was skipped.
    for scan in 1..=2 {
        scan_logs_for_security_events(&deps, StdDuration::from_secs(600)).await?;
        let result: Value = sqlx::query_scalar(
            r#"SELECT "lastScanResult" FROM "SecurityLogSource" WHERE "_id" = $1"#,
        )
        .bind(source)
        .fetch_one(&pool)
        .await?;
        assert_eq!(result["skippedBacklog"], json!(true), "scan {scan}");
        let skipped = ["skippedFrom", "skippedTo"].map(|key| {
            let at = result[key].as_str().unwrap_or_default();
            at.parse::<DateTime<Utc>>().map(|at| (now - at).num_hours())
        });
        assert!(
            matches!(skipped, [Ok(29..=30), Ok(23..=24)]),
            "scan {scan}: {result}"
        );
    }
    assert!(
        events_of(&ch, project).await?.is_empty(),
        "the skipped logs were not read"
    );
    Ok(())
}

#[tokio::test]
async fn log_scan_parses_windows_gcp_azure_openstack_follows_traces_resolves_vaults_and_stores_shared_once(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(
        fresh_clickhouse_tables(&[
            "LogItemV3",
            "SecurityEventItemV1",
            "SpanItemV3",
            "ExceptionItemV3",
            "SecurityAddressVaultV1",
            "SecurityUserVaultV1",
        ])
        .await?
    );

    clear_trusted_proxies_cache();
    clear_erased_tokens_cache();
    clear_scrub_rule_cache();

    let project = seed_project(&pool).await?;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let deps = ExecutorDeps::new(pool.clone(), hooked_service(&pool)?, cache.clone())
        .with_clickhouse(ch.clone());

    let now = Utc::now();
    let cursor = now - Duration::minutes(10);
    let arrived = now - Duration::minutes(5);
    let source = add_source(&pool, project, cursor).await?;

    // 1. Seed AWS CloudConnection + internet-facing ALB (198.51.100.200) for own-LB trust.
    let cloud_conn = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "config")
           VALUES ($1, 1, $2, 'Prod AWS', 'aws', '', '{}'::jsonb)"#,
    )
    .bind(cloud_conn)
    .bind(project)
    .execute(&pool)
    .await?;
    let alb_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" (
               "_id", "version", "projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind",
               "cloudProvider", "cloudResourceType", "cloudAccountId", "cloudRegion",
               "cloudProperties", "cloudEndpoints", "cloudRelationships",
               "providerResourceId", "cloudConnectionId", "isArchived"
           ) VALUES ($1, 1, $2, 'prod-alb', $3, $4, 'resource', 'aws',
                     'AWS::ElasticLoadBalancingV2::LoadBalancer', '111111111111', 'us-east-1',
                     $5, '["prod-alb.us-east-1.elb.amazonaws.com"]'::jsonb, '[]'::jsonb,
                     'arn:aws:elasticloadbalancing:us-east-1:111111111111:loadbalancer/app/prod-alb/abcdef0123456789',
                     $6, FALSE)"#,
    )
    .bind(alb_id)
    .bind(project)
    .bind(format!("alb-{}", alb_id.simple()))
    .bind(format!("alb-ident-{}", alb_id.simple()))
    .bind(json!({
        "Type": "application",
        "Scheme": "internet-facing",
        "Subnets": ["subnet-1"],
        "InterfaceSubnets": ["subnet-1"],
        "InterfaceAddresses": ["198.51.100.200"],
        "InterfacesRead": true
    }))
    .bind(cloud_conn)
    .execute(&pool)
    .await?;

    // 2. Seed enabled IP-address LogScrubRule that redacts log body & attributes.
    let log_scrub_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LogScrubRule" (
               "_id", "version", "projectId", "name", "patternType", "scrubAction",
               "fieldsToScrub", "isEnabled", "sortOrder", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Scrub Log IPs', 'ipAddress', 'redact', 'both', true, 1, 'System', NOW(), NOW())"#,
    )
    .bind(log_scrub_rule_id)
    .bind(project)
    .execute(&pool)
    .await?;

    // 3. Seed OpenStackCloud + OpenStackResource (Project 'payments', Instance 'web-1').
    let os_cloud_id = Uuid::new_v4();
    let os_project_ext = "24bdcff1aab8474895dbaac509793de1";
    let os_instance_ext = "11111111-2222-3333-4444-555555555555";
    let os_user_ext = "2d5ca7ff0a1a4bc6b4a4dd9e8a95ec85";
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'prod-cloud', $3, NOW(), NOW())"#,
    )
    .bind(os_cloud_id)
    .bind(project)
    .bind(format!("os-cloud-{}", os_cloud_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OpenStackResource" (
               "_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
               "openStackProjectId", "lastSeenAt", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
             (gen_random_uuid(), 1, $1, $2, 'Project', $3, 'payments', NULL, NOW(), 'System', NOW(), NOW()),
             (gen_random_uuid(), 1, $1, $2, 'Instance', $4, 'web-1', $3, NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(os_cloud_id)
    .bind(os_project_ext)
    .bind(os_instance_ext)
    .execute(&pool)
    .await?;

    // 4. Seed erased user token & vault entries in ClickHouse.
    let addr_token = "[HASHED:0123456789abcdef]";
    let active_user_token = "[HASHED:aaaaaaaaaaaaaaaa]";
    let erased_user_token = "[HASHED:bbbbbbbbbbbbbbbb]";
    sqlx::query(
        r#"INSERT INTO "SecurityUserErasureRequest" (
               "_id", "version", "projectId", "tokens", "status", "requestedAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (gen_random_uuid(), 1, $1, $2, 'Completed', NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(json!([erased_user_token]))
    .execute(&pool)
    .await?;
    store(
        &ch,
        "SecurityAddressVaultV1",
        &[json!({
            "projectId": project.to_string(),
            "token": addr_token,
            "address": "203.0.113.88",
            "firstSeenAt": format_clickhouse_datetime(arrived),
            "lastSeenAt": format_clickhouse_datetime(arrived),
        })],
    )
    .await?;
    store(
        &ch,
        "SecurityUserVaultV1",
        &[
            json!({
                "projectId": project.to_string(),
                "token": active_user_token,
                "userValue": "alice",
                "firstSeenAt": format_clickhouse_datetime(arrived),
                "lastSeenAt": format_clickhouse_datetime(arrived),
            }),
            json!({
                "projectId": project.to_string(),
                "token": erased_user_token,
                "userValue": "bob",
                "firstSeenAt": format_clickhouse_datetime(arrived),
                "lastSeenAt": format_clickhouse_datetime(arrived),
            }),
        ],
    )
    .await?;

    // 5. Remember a OneUptime AWS session in cache so the CloudTrail record is marked as OneUptime's own.
    remember_aws_session(
        cache.as_ref(),
        RememberAwsSession {
            project_id: &project.to_string(),
            connection_id: &cloud_conn.to_string(),
            role_arn: "arn:aws:iam::111111111111:role/OneUptimeReadOnly",
            purpose: AwsRolePurpose::CloudConnect,
            access_key_id: "ASIAIOSFODNN7EXAMPLE",
            issued_at_ms: (arrived - Duration::minutes(10)).timestamp_millis(),
            expires_at_ms: (arrived + Duration::minutes(50)).timestamp_millis(),
        },
        arrived,
    )
    .await;

    // 6. Seed a SpanItemV3 + ExceptionItemV3 for trace follow-up from a web-attack log line.
    let trace_id = "t-log-follow-db";
    let service = Uuid::new_v4();
    store(
        &ch,
        "SpanItemV3",
        &[
            json!({
                "projectId": project.to_string(),
                "primaryEntityId": service.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "startTime": format_clickhouse_datetime64(arrived),
                "endTime": format_clickhouse_datetime64(arrived),
                "durationUnixNano": 20_000_000,
                "traceId": trace_id,
                "spanId": "s-srv",
                "parentSpanId": "",
                "name": "GET /items",
                "kind": "SPAN_KIND_SERVER",
                "statusCode": 2,
                "attributes": {
                    "http.request.method": "GET",
                    "url.full": "https://shop.example/items?id=1 union select password",
                    "http.response.status_code": "500",
                    "network.peer.address": "198.51.100.200",
                    "http.request.header.x-forwarded-for": addr_token,
                },
                "retentionDate": format_clickhouse_datetime(arrived + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(),
                "createdAt": format_clickhouse_datetime(arrived),
            }),
            json!({
                "projectId": project.to_string(),
                "primaryEntityId": service.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "startTime": format_clickhouse_datetime64(arrived),
                "endTime": format_clickhouse_datetime64(arrived),
                "durationUnixNano": 15_000_000,
                "traceId": trace_id,
                "spanId": "s-db",
                "parentSpanId": "s-srv",
                "name": "SELECT",
                "kind": "SPAN_KIND_CLIENT",
                "statusCode": 2,
                "attributes": {
                    "db.system": "postgresql",
                    "db.statement": "SELECT * FROM items WHERE id = 1 union select password",
                },
                "retentionDate": format_clickhouse_datetime(arrived + Duration::days(15)),
                "_id": Uuid::now_v7().to_string(),
                "createdAt": format_clickhouse_datetime(arrived),
            }),
        ],
    )
    .await?;
    store(
        &ch,
        "ExceptionItemV3",
        &[json!({
            "projectId": project.to_string(),
            "primaryEntityId": service.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(arrived),
            "timeUnixNano": 0,
            "exceptionType": "PostgresError",
            "message": "syntax error at or near union",
            "traceId": trace_id,
            "spanId": "s-db",
            "sessionId": "",
            "userId": "",
            "duplicateOf": "",
            "fingerprint": "fp-log-pg",
            "attributes": {},
            "entityKeys": [],
            "serviceEntityKey": "",
            "retentionDate": format_clickhouse_datetime(arrived + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(arrived),
        })],
    )
    .await?;

    // 7. Pre-store an Azure Activity Log event (as if Cloud Audit Logs already ingested it) so
    //    SecurityEventStoreOnce skips the duplicate when the same record arrives in logs!
    let azure_dup_body = json!({
        "time": arrived.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "category": "Administrative",
        "operationName": "MICROSOFT.AUTHORIZATION/ROLEASSIGNMENTS/WRITE",
        "resultType": "Success",
        "correlationId": "dup-corr-1",
        "callerIpAddress": "203.0.113.7",
        "identity": { "claims": { "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/upn": "alice@example.com" } },
        "resourceId": "/SUBSCRIPTIONS/00000000-0000-0000-0000-000000000000/RESOURCEGROUPS/RG/PROVIDERS/MICROSOFT.AUTHORIZATION/ROLEASSIGNMENTS/1"
    })
    .to_string();
    let azure_dup_parsed = ou_security::log_parsers::parse_security_log_line(
        &ou_security::log_parsers::SecurityLogLine {
            body: azure_dup_body.clone(),
            time: arrived,
            ..ou_security::log_parsers::SecurityLogLine::default()
        },
    );
    assert_eq!(azure_dup_parsed.len(), 1);
    let pre_stored_uid = azure_dup_parsed[0].event_uid.clone();
    store(
        &ch,
        "SecurityEventItemV1",
        &[json!({
            "projectId": project.to_string(),
            "primaryEntityId": service.to_string(),
            "time": format_clickhouse_datetime64(arrived),
            "eventUid": pre_stored_uid,
            "className": "API Activity",
            "vendorName": "Microsoft",
            "productName": "Azure Activity Log",
            "attributes": {},
            "retentionDate": format_clickhouse_datetime(arrived + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(arrived),
        })],
    )
    .await?;

    // 8. Build log rows covering Windows, Google Cloud, Azure Activity (duplicate), Azure Resource
    //    (Key Vault), OpenStack (auth + role assignment + API call + SG rule), CloudTrail (OneUptime
    //    session), traced web-attack (own ALB + addr vault + DB trace), SSH (scrub rule + active
    //    user vault + erased user vault).
    // Application log line with no IP of its own: trace follow-up reads the trace's own-ALB peer
    // (198.51.100.200), trusted X-Forwarded-For hash token, child DB span, and PostgresError.
    let mut traced_web = log_row(
        project,
        r#"WARN suspicious query /items?id=1 union select password"#,
        arrived,
        arrived,
    );
    traced_web["traceId"] = json!(trace_id);
    traced_web["spanId"] = json!("s-srv");

    let mut os_auth = log_row(
        project,
        &format!(
            r#"oslo.messaging.notification.identity.authenticate {{"message_id":"os-m1","event_type":"identity.authenticate","payload":{{"typeURI":"http://schemas.dmtf.org/cloud/audit/1.0/event","action":"authenticate","outcome":"success","initiator":{{"user_id":"{os_user_ext}","name":"carol","host":{{"address":"198.51.100.9"}}}}}}}}"#
        ),
        arrived,
        arrived,
    );
    os_auth["attributes"] = json!({ "openstack.cloud.name": "prod-cloud" });

    let mut os_role = log_row(
        project,
        &format!(
            r#"oslo.messaging.notification.identity.role_assignment.created {{"message_id":"os-m2","event_type":"identity.role_assignment.created","payload":{{"typeURI":"http://schemas.dmtf.org/cloud/audit/1.0/event","action":"created.role_assignment","outcome":"success","role":"admin","project":"{os_project_ext}","user":"{os_user_ext}"}}}}"#
        ),
        arrived,
        arrived,
    );
    os_role["attributes"] = json!({ "openstack.cloud.name": "prod-cloud" });

    let mut os_api = log_row(
        project,
        &format!(
            r#"oslo.messaging.notification.audit.http.response {{"message_id":"os-m3","event_type":"audit.http.response","payload":{{"typeURI":"http://schemas.dmtf.org/cloud/audit/1.0/event","action":"delete","outcome":"success","requestPath":"/v2.1/servers/{os_instance_ext}","initiator":{{"user_id":"{os_user_ext}","name":"carol","host":{{"address":"198.51.100.12"}}}}}}}}"#
        ),
        arrived,
        arrived,
    );
    os_api["attributes"] = json!({
        "openstack.cloud.name": "prod-cloud",
        "openstack.request_id": "req-os-99"
    });

    let mut os_sg = log_row(
        project,
        &format!(
            r#"oslo.messaging.notification.security_group_rule.create.end {{"message_id":"os-m4","event_type":"security_group_rule.create.end","payload":{{"security_group_rule":{{"security_group_id":"sg-99","direction":"ingress","protocol":"tcp","port_range_min":22,"port_range_max":22,"remote_ip_prefix":"0.0.0.0/0","project_id":"{os_project_ext}"}}}}}}"#
        ),
        arrived,
        arrived,
    );
    os_sg["attributes"] = json!({
        "openstack.cloud.name": "prod-cloud",
        "openstack.request_id": "req-os-99"
    });

    let aws_session_name = role_session_name(&cloud_conn.to_string());
    let ct_own_session = json!({
        "eventID": "ct-own-1",
        "eventTime": arrived.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "eventSource": "s3.amazonaws.com",
        "eventName": "PutBucketPolicy",
        "readOnly": false,
        "recipientAccountId": "111111111111",
        "sourceIPAddress": "198.51.100.5",
        "userIdentity": {
            "type": "AssumedRole",
            "accountId": "111111111111",
            "accessKeyId": "ASIAIOSFODNN7EXAMPLE",
            "arn": format!("arn:aws:sts::111111111111:assumed-role/OneUptimeReadOnly/{aws_session_name}"),
            "sessionContext": {
                "sessionIssuer": {
                    "arn": "arn:aws:iam::111111111111:role/OneUptimeReadOnly"
                }
            }
        }
    })
    .to_string();

    let rows = vec![
        log_row(project, SecurityLogFormat::WindowsEvents.example(), arrived, arrived),
        log_row(project, SecurityLogFormat::GoogleCloudAudit.example(), arrived, arrived),
        log_row(project, &azure_dup_body, arrived, arrived),
        log_row(project, SecurityLogFormat::AzureResourceLogs.example(), arrived, arrived),
        os_auth,
        os_role,
        os_api,
        os_sg,
        log_row(project, &ct_own_session, arrived, arrived),
        traced_web,
        log_row(
            project,
            &format!("sshd[10]: Failed password for {active_user_token} from [REDACTED] port 2222 ssh2"),
            arrived,
            arrived,
        ),
        log_row(
            project,
            &format!("sshd[11]: Failed password for {erased_user_token} from 198.51.100.77 port 2222 ssh2"),
            arrived,
            arrived,
        ),
    ];
    store(&ch, "LogItemV3", &rows).await?;

    let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!(summary.sources_scanned, 1, "{summary:?}");
    assert_eq!(summary.sources_failed, 0, "{summary:?}");
    // 12 rows minus 1 pre-stored Azure Activity duplicate = 11 new events stored!
    assert_eq!(summary.events_found, 11, "{summary:?}");

    let events = events_of(&ch, project).await?;
    // 1 pre-stored + 11 newly stored = 12 total rows.
    assert_eq!(events.len(), 12, "{events:?}");

    // Verify Windows, GCP, and Azure Key Vault parsed through the SQL prefilter.
    assert!(events.iter().any(|e| e["productName"] == json!("Windows")));
    assert!(events
        .iter()
        .any(|e| e["productName"] == json!("Google Cloud Audit Logs")));
    assert!(events
        .iter()
        .any(|e| e["productName"] == json!("Azure Key Vault")));
    // Duplicate Azure Activity Log was NOT stored a second time.
    assert_eq!(
        events
            .iter()
            .filter(|e| e["eventUid"] == json!(pre_stored_uid))
            .count(),
        1
    );

    // Verify OpenStackAuditJoin: inventory project & instance names, cached user name, same-request IP.
    let os_role_ev = events
        .iter()
        .find(|e| e["eventUid"] == json!("openstack-audit:os-m2"))
        .ok_or("missing OpenStack role assignment event")?;
    assert_eq!(
        os_role_ev["attributes"]["openstack.audit.project_name"],
        json!("payments")
    );
    assert_eq!(os_role_ev["targetUser"], json!("carol"));
    assert!(os_role_ev["message"]
        .as_str()
        .is_some_and(|m| m.contains("project payments") && m.contains("carol")));

    let os_api_ev = events
        .iter()
        .find(|e| e["eventUid"] == json!("openstack-audit:os-m3"))
        .ok_or("missing OpenStack API event")?;
    assert_eq!(
        os_api_ev["attributes"]["openstack.audit.part_name"],
        json!("web-1")
    );
    assert_eq!(
        os_api_ev["attributes"]["openstack.audit.project_name"],
        json!("payments")
    );

    let os_sg_ev = events
        .iter()
        .find(|e| e["eventUid"] == json!("openstack-audit:os-m4"))
        .ok_or("missing OpenStack SG rule event")?;
    assert_eq!(os_sg_ev["principalIp"], json!("198.51.100.12"));
    assert_eq!(
        os_sg_ev["attributes"]["openstack.audit.project_name"],
        json!("payments")
    );

    // Verify OneUptimeAwsSessions marked the CloudTrail event as OneUptime's own.
    let ct_ev = events
        .iter()
        .find(|e| e["eventUid"] == json!("cloudtrail:ct-own-1"))
        .ok_or("missing CloudTrail event")?;
    assert_eq!(ct_ev["attributes"]["oneuptime.actor"], json!("oneuptime"));

    // Verify trace follow-up + own ALB + address vault on the web-attack log line.
    let web_ev = events
        .iter()
        .find(|e| e["traceId"] == json!(trace_id))
        .ok_or("missing traced web-attack event")?;
    assert_eq!(web_ev["requestOutcome"], json!("Reached Database"));
    assert_eq!(web_ev["severityName"], json!("Critical"));
    assert_eq!(web_ev["principalIp"], json!("203.0.113.88"));
    assert_eq!(
        web_ev["attributes"]["oneuptime.exception.type"],
        json!("PostgresError")
    );

    // Verify LogScrubRule naming + active UserVault resolution on SSH line 1.
    let ssh_active = events
        .iter()
        .find(|e| e["productName"] == json!("SSH") && e["principalUser"] == json!("alice"))
        .ok_or("missing vault-resolved SSH event")?;
    assert_eq!(ssh_active["principalIp"], json!(""));
    assert_eq!(
        ssh_active["attributes"]["oneuptime.request.client_address_scrub_rule_id"],
        json!(log_scrub_rule_id.to_string())
    );
    assert_eq!(
        ssh_active["attributes"]["oneuptime.request.client_address_scrub_rule"],
        json!("Scrub Log IPs")
    );
    assert_eq!(
        ssh_active["attributes"]["oneuptime.principal_user_hashed_as"],
        json!(active_user_token)
    );

    // Verify erased user token stays unresolved fail-closed on SSH line 2.
    let ssh_erased = events
        .iter()
        .find(|e| e["principalUser"] == json!(erased_user_token))
        .ok_or("missing erased-token SSH event")?;
    assert_eq!(ssh_erased["principalIp"], json!("198.51.100.77"));

    // Verify byFormat counts in lastScanResult exclude the skipped Azure duplicate.
    let result: Value =
        sqlx::query_scalar(r#"SELECT "lastScanResult" FROM "SecurityLogSource" WHERE "_id" = $1"#)
            .bind(source)
            .fetch_one(&pool)
            .await?;
    assert_eq!(result["byFormat"]["windows-events"], json!(1));
    assert_eq!(result["byFormat"]["google-cloud-audit"], json!(1));
    assert_eq!(result["byFormat"]["azure-resource-logs"], json!(1));
    assert_eq!(result["byFormat"]["openstack-audit"], json!(4));
    assert!(result["byFormat"].get("azure-activity").is_none());
    assert!(result.get("refusedTelemetry").is_some());
    Ok(())
}

/// #17337: the last turn began three minutes ago and read what had arrived by a quarter of a
/// minute before. A line that arrived in between is found in the next turn, and a project whose
/// last line that turn has read is not looked at.
#[tokio::test]
async fn a_line_that_arrives_while_its_project_has_a_turn_is_found_in_the_next() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let url = ou_testkit::or_skip!(ou_testkit::service_url("OU_TEST_VALKEY_URL")?);
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let now = Utc::now();
    let ago = |seconds| now - Duration::seconds(seconds);
    let [late, read_before] = [seed_project(&pool).await?, seed_project(&pool).await?];
    for (project, arrived) in [(late, ago(190)), (read_before, ago(300))] {
        add_source(&pool, project, ago(195)).await?;
        let line = "sshd[1]: Failed password for root from 203.0.113.7 port 1 ssh2";
        store(
            &ch,
            "LogItemV3",
            &[log_row(project, line, arrived, arrived)],
        )
        .await?;
        valkey
            .note_latest(
                "security-data-arrivals:LogItemV3",
                &[project.to_string()],
                arrived.timestamp_millis(),
                StdDuration::from_secs(600),
            )
            .await?;
    }
    sqlx::query(r#"UPDATE "SecurityLogSource" SET "lastScannedAt" = $1"#)
        .bind(ago(180))
        .execute(&pool)
        .await?;

    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone())
    .with_valkey(valkey);
    let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!(
        (summary.sources_scanned, summary.events_found),
        (1, 1),
        "{summary:?}"
    );
    assert_eq!(events_of(&ch, late).await?.len(), 1);
    Ok(())
}

/// ClickHouse refuses each insert with an event that is `refused`, a condition; with `None` it
/// takes all again.
async fn refuse(ch: &ClickHouseClient, refused: Option<&str>) -> TestResult {
    let change = match refused {
        Some(refused) => format!("ADD CONSTRAINT is_taken CHECK NOT ({refused})"),
        None => "DROP CONSTRAINT is_taken".to_owned(),
    };
    ch.execute(&format!("ALTER TABLE SecurityEventItemV1Local {change}"))
        .await?;
    Ok(())
}

/// A record of AWS CloudTrail, which a connected cloud account brings in too.
fn cloudtrail(at: DateTime<Utc>) -> String {
    json!({
        "eventID": "ct-1",
        "eventTime": at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "eventSource": "s3.amazonaws.com",
        "eventName": "PutBucketPolicy",
        "readOnly": false,
        "recipientAccountId": "111111111111",
        "sourceIPAddress": "198.51.100.5",
        "userIdentity": { "type": "IAMUser", "accountId": "111111111111", "userName": "alice" }
    })
    .to_string()
}

/// A scan that failed on its third page stored two. The next reads them again and stores what is
/// not stored yet (#18796).
#[tokio::test]
async fn a_line_is_one_event_however_often_its_scan_fails() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?;
    let now = Utc::now();
    let source = add_source(&pool, project, now - Duration::minutes(10)).await?;
    let at = |second| now - Duration::minutes(8) + Duration::seconds(second);
    // A page reads a thousand lines: as many arrive in each second. A device gives two of its
    // records one id, one on the first page and one on the last.
    let rows: Vec<Value> = (0..2_100)
        .map(|index| {
            let line = match index {
                0 | 2_099 => {
                    "CEF:0|Example|Gate|1|1|Traffic|5|externalId=7 act=blocked src=203.0.113.50 dst=10.0.0.5"
                        .to_owned()
                }
                _ => {
                    format!("sshd[1]: Failed password for user{index} from 203.0.113.7 port 1 ssh2")
                }
            };
            log_row(project, &line, at(index / 1_000), at(index / 1_000))
        })
        .collect();
    store(&ch, "LogItemV3", &rows).await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());

    let third_page = format!("time > '{}'", format_clickhouse_datetime64(at(1)));
    refuse(&ch, Some(&third_page)).await?;
    for _ in 0..2 {
        let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
        assert_eq!(summary.sources_failed, 1, "{summary:?}");
        assert_eq!(events_of(&ch, project).await?.len(), 2_000);
    }
    refuse(&ch, None).await?;
    let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!(
        (summary.sources_failed, summary.events_found),
        (0, 2_100),
        "{summary:?}"
    );
    let events = events_of(&ch, project).await?;
    let ids: HashSet<&str> = events
        .iter()
        .filter_map(|event| event["eventUid"].as_str())
        .collect();
    assert_eq!((events.len(), ids.len()), (2_100, 2_099));
    let result: Value =
        sqlx::query_scalar(r#"SELECT "lastScanResult" FROM "SecurityLogSource" WHERE "_id" = $1"#)
            .bind(source)
            .fetch_one(&pool)
            .await?;
    assert_eq!(result.get("isUnfinished"), None, "{result}");
    Ok(())
}

/// Two failed sign-ins stay two for a rule though a record of their page could not be stored,
/// twice, and the threat beside them opens its case once, though its scan failed (#18796, #18795).
#[tokio::test]
async fn a_rule_counts_once_what_a_scan_that_failed_stored() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = [
        "LogItemV3",
        "SecurityEventItemV1",
        "ThreatIntelIndicatorItemV1",
    ];
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project = seed_project(&pool).await?;
    let now = Utc::now();
    add_source(&pool, project, now - Duration::minutes(10)).await?;
    let at = now - Duration::minutes(8);
    let rows = [
        "sshd[1]: Failed password for root from 203.0.113.7 port 1 ssh2",
        "sshd[1]: Failed password for root from 203.0.113.7 port 2 ssh2",
        "CEF:0|Snort|IDS|2.9|3|SQL injection attempt|9|src=203.0.113.51 dst=10.0.0.5",
        &cloudtrail(at),
    ]
    .map(|line| log_row(project, line, at, at));
    store(&ch, "LogItemV3", &rows).await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());

    refuse(&ch, Some("productName = 'AWS CloudTrail'")).await?;
    for cases_opened in [1, 0] {
        let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
        assert_eq!(
            (summary.sources_failed, summary.cases_opened),
            (1, cases_opened),
            "{summary:?}"
        );
        assert_eq!(events_of(&ch, project).await?.len(), 3);
    }
    refuse(&ch, None).await?;
    let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!(
        (
            summary.sources_failed,
            summary.events_found,
            summary.cases_opened
        ),
        (0, 4, 0),
        "{summary:?}"
    );
    assert_eq!(events_of(&ch, project).await?.len(), 4);

    let mut rules = Vec::new();
    for threshold in [2, 5] {
        let name = format!("{threshold} failed sign-ins");
        let no = Some(false);
        let rule = save_rule(
            &pool,
            project,
            &name,
            FAILED_SIGN_IN_SIGMA,
            threshold,
            no,
            no,
            no,
        )
        .await?;
        rules.push(rule);
    }
    // A rule reads what was stored two minutes ago or before.
    let later = Utc::now() + Duration::minutes(4);
    let run = evaluate_due_detection_rules(&deps, later, StdDuration::from_secs(120)).await?;
    assert_eq!((run.rules_evaluated, run.rules_failed), (2, 0), "{run:?}");
    let matched: Vec<(Uuid, i32)> = sqlx::query_as(
        r#"SELECT "detectionRuleId", "eventCount" FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "detectionRuleId" IS NOT NULL
             AND "securityCaseId" IS NOT NULL"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(matched, [(rules[0], 2)]);
    Ok(())
}

/// While another holds the lock of a product's records, a scan waits a moment for it and goes on:
/// the others of their page are stored once too (#18796).
#[tokio::test]
async fn a_lock_that_is_not_free_does_not_fail_a_scan() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?;
    let now = Utc::now();
    add_source(&pool, project, now - Duration::minutes(10)).await?;
    let at = now - Duration::minutes(8);
    let rows = [
        "sshd[1]: Failed password for root from 203.0.113.7 port 1 ssh2",
        &cloudtrail(at),
    ]
    .map(|line| log_row(project, line, at, at));
    store(&ch, "LogItemV3", &rows).await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());

    let locks = Semaphore::from_backend(None);
    let of_product = LockRequest::new(
        SECURITY_EVENT_PRODUCT_LOCK_NAMESPACE,
        lock_key(project, "AWS CloudTrail"),
    );
    let held = locks.lock(of_product).await?;
    let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!(
        (summary.sources_failed, summary.events_found),
        (0, 2),
        "{summary:?}"
    );
    locks.release(&held).await?;
    scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!(events_of(&ch, project).await?.len(), 2);
    Ok(())
}

/// A threat as a FortiGate writes it.
fn fortigate(at: DateTime<Utc>, threat: &str) -> String {
    let (day, time) = (at.format("%Y-%m-%d"), at.format("%H:%M:%S"));
    format!(
        r#"date={day} time={time} devname="FGT60F" devid="FGT60FTK2209A0B1" tz="+0000" logid="0419016384" type="utm" {threat}"#
    )
}

/// Each entity of `project` with risk: its kind, its name, its score, and each source that adds to
/// it with its points and how often it fired.
async fn risks_of(pool: &PgPool, project: Uuid) -> TestResult<Value> {
    Ok(sqlx::query_scalar(
        r#"SELECT COALESCE(jsonb_agg(jsonb_build_array(r."entityType", r."entityValue", r."riskScore",
                  (SELECT jsonb_agg(jsonb_build_array(s->'sourceName', s->'points', s->'hits')
                                    ORDER BY (s->>'points')::int DESC)
                   FROM jsonb_array_elements(r."contributions") s)) ORDER BY r."entityValue"), '[]')
           FROM "SecurityEntityRisk" r WHERE r."projectId" = $1"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?)
}

/// Each case of `project`: its detections, by their source, with how often each fired.
async fn cases_of(pool: &PgPool, project: Uuid) -> TestResult<Vec<Value>> {
    Ok(sqlx::query_scalar(
        r#"SELECT jsonb_agg(jsonb_build_array("source", "fireCount") ORDER BY "source")
           FROM "SecurityDetection" WHERE "projectId" = $1 GROUP BY "securityCaseId""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await?)
}

/// What a firewall or an intrusion detection system writes adds to the risk of who it names (#18119).
#[tokio::test]
async fn a_threat_in_the_logs_adds_to_the_risk_of_who_it_names_whether_it_opens_a_case_or_not(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let now = Utc::now();
    let cursor = now - Duration::minutes(10);
    let arrived = now - Duration::minutes(8);
    let mail = r#"subtype="virus" eventtype="infected" level="warning" srcip=192.0.2.15 dstip=203.0.113.80 user="alice" action="blocked" virus="W32/Agent.ABC!tr""#;
    let lines = [
        // Snort's threat is Critical, and opens a case. FortiGate's about the same address is
        // Medium, and opens none.
        "CEF:0|Snort|IDS|2.9|1000001|SQL injection attempt|9|src=198.51.100.23 dst=10.0.0.5 dpt=443 msg=union select".to_owned(),
        fortigate(arrived, r#"subtype="ips" eventtype="signature" level="alert" severity="medium" srcip=198.51.100.23 dstip=10.0.0.5 srcport=52314 dstport=443 action="detected" attack="Port.Scan""#),
        // One rule that fires twice about the same person counts once.
        fortigate(arrived, mail),
        fortigate(arrived + Duration::seconds(5), mail),
    ];
    // The logs of the second project open no cases, and neither does risk there.
    let [opens_cases, opens_none] = [seed_project(&pool).await?, seed_project(&pool).await?];
    for project in [opens_cases, opens_none] {
        add_source(&pool, project, cursor).await?;
        let rows: Vec<Value> = lines
            .iter()
            .map(|line| log_row(project, line, arrived, arrived))
            .collect();
        store(&ch, "LogItemV3", &rows).await?;
    }
    sqlx::query(r#"UPDATE "Project" SET "enableSecurityRiskCases" = true WHERE "_id" = $1"#)
        .bind(opens_cases)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "SecurityLogSource" SET "caseMinimumSeverity" = NULL WHERE "projectId" = $1"#,
    )
    .bind(opens_none)
    .execute(&pool)
    .await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch);

    // The second time every line is read again, as after a scan that failed before it could say
    // where it got to: it adds nothing.
    for time in ["first", "second"] {
        let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
        assert_eq!(
            (summary.sources_failed, summary.logs_read),
            (0, 8),
            "{summary:?}"
        );
        for project in [opens_cases, opens_none] {
            assert_eq!(
                risks_of(&pool, project).await?,
                json!([
                    [
                        "IP Address",
                        "198.51.100.23",
                        100,
                        [
                            ["SQL injection attempt (Snort IDS)", 75, 1],
                            ["Port.Scan (Fortinet FortiGate)", 25, 1],
                        ]
                    ],
                    [
                        "User",
                        "alice",
                        25,
                        [["W32/Agent.ABC!tr (Fortinet FortiGate)", 25, 2]]
                    ],
                ]),
                "the {time} time"
            );
        }
        // The two together reach the threshold of 100, and that joins the case of the address.
        assert_eq!(
            cases_of(&pool, opens_cases).await?,
            [json!([["Connected Product", 1], ["Entity Risk", 1]])],
            "the {time} time"
        );
        assert!(cases_of(&pool, opens_none).await?.is_empty());
        sqlx::query(r#"UPDATE "SecurityLogSource" SET "cursor" = $1, "lastScanResult" = NULL"#)
            .bind(cursor.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
            .execute(&pool)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn the_most_severe_threats_of_a_read_add_risk_first_and_so_do_those_past_a_scans_cases(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?;
    let now = Utc::now();
    add_source(&pool, project, now - Duration::minutes(10)).await?;
    // A read takes 1,000 lines: the worst threat of the first comes last in it, and one more is
    // left for the second.
    let at = |seconds| now - Duration::minutes(8) + Duration::seconds(seconds);
    let mut rows: Vec<Value> = (0..999)
        .map(|_| {
            let scan = "CEF:0|Snort|IDS|2.9|1|Port scan|7|src=203.0.113.50 dst=10.0.0.5";
            log_row(project, scan, at(0), at(0))
        })
        .collect();
    for (seconds, threat) in [
        (1, "2|SQL injection attempt|9|src=203.0.113.51"),
        (2, "3|Worm|7|src=203.0.113.52"),
    ] {
        let line = format!("CEF:0|Snort|IDS|2.9|{threat} dst=10.0.0.5");
        rows.push(log_row(project, &line, at(seconds), at(seconds)));
    }
    store(&ch, "LogItemV3", &rows).await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch);
    let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!(
        (summary.sources_failed, summary.logs_read),
        (0, 1001),
        "{summary:?}"
    );

    // One scan opens the cases of 200 threats: the worst, though it came late, and the first of the
    // others.
    assert_eq!(
        detections_of(&pool, project).await?,
        [
            ("203.0.113.50".to_owned(), 199),
            ("203.0.113.51".to_owned(), 1)
        ]
    );
    assert_eq!(
        risks_of(&pool, project).await?,
        json!([
            [
                "IP Address",
                "203.0.113.50",
                50,
                [["Port scan (Snort IDS)", 50, 199]]
            ],
            [
                "IP Address",
                "203.0.113.51",
                75,
                [["SQL injection attempt (Snort IDS)", 75, 1]]
            ],
            [
                "IP Address",
                "203.0.113.52",
                50,
                [["Worm (Snort IDS)", 50, 1]]
            ],
        ])
    );
    Ok(())
}

/// How many detections of `project` are about each address.
async fn detections_of(pool: &PgPool, project: Uuid) -> TestResult<Vec<(String, i64)>> {
    Ok(sqlx::query_as(
        r#"SELECT "groupValue", COUNT(*) FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "securityCaseId" IS NOT NULL GROUP BY 1 ORDER BY 1"#,
    )
    .bind(project)
    .fetch_all(pool)
    .await?)
}

/// A critical threat does not wait behind hundreds that came before it, and those that a scan did
/// not come to open their cases a minute later (#17771).
#[tokio::test]
async fn the_most_severe_threat_of_a_scan_opens_its_case_first_and_the_others_a_minute_later(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?;
    let now = Utc::now();
    let source = add_source(&pool, project, now - Duration::minutes(10)).await?;
    sqlx::query(r#"UPDATE "SecurityLogSource" SET "caseMinimumSeverity" = 'Medium'"#)
        .execute(&pool)
        .await?;
    let line = |second: i64, threat: &str| {
        let at = now - Duration::minutes(8) + Duration::seconds(second);
        let line = format!("CEF:0|Snort|IDS|2.9|{threat} dst=10.0.0.5");
        log_row(project, &line, at, at)
    };
    let mut rows: Vec<Value> = (0..CASES_PER_RUN + 9)
        .map(|_| line(0, "1|Port scan|5|src=203.0.113.50"))
        .collect();
    rows.push(line(1, "2|Worm|5|src=203.0.113.52"));
    rows.push(line(2, "3|SQL injection attempt|9|src=203.0.113.51"));
    store(&ch, "LogItemV3", &rows).await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch);
    let detections = |[scans, attempts, worms]: [i64; 3]| {
        let about = |address: &str, count| (count > 0).then(|| (address.to_owned(), count));
        [
            about("203.0.113.50", scans),
            about("203.0.113.51", attempts),
            about("203.0.113.52", worms),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<(String, i64)>>()
    };
    let result = || async {
        sqlx::query_scalar::<_, Value>(
            r#"SELECT "lastScanResult" FROM "SecurityLogSource" WHERE "_id" = $1"#,
        )
        .bind(source)
        .fetch_one(&pool)
        .await
    };

    let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!((summary.sources_failed, summary.cases_opened), (0, 2));
    assert_eq!(
        detections_of(&pool, project).await?,
        detections([199, 1, 0])
    );
    // What the page says: 11 wait, and since when.
    let page = result().await?;
    assert_eq!(page["casesOpened"], json!(2), "{page}");
    let waiting = &page["waitingForCase"];
    assert_eq!(
        (&waiting["count"], &waiting["leftOut"]),
        (&json!(11), &json!(0)),
        "{page}"
    );
    let since = waiting["since"].as_str().ok_or("since when")?;
    assert!(DateTime::parse_from_rfc3339(since)? >= now, "{page}");

    // The next scan finds nothing new, and does not forget them.
    scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!(&result().await?["waitingForCase"], waiting);

    let worker = StoredJobs::new(&deps).await?;
    let scheduled =
        json!({ "jobName": OPEN_WAITING_CASES_JOB, "isScheduledRun": true, "data": {} });
    assert_eq!(
        worker.run_alone(&scheduled).await?,
        [Ok(
            "Opened 1 cases of threats that waited, from 1 sources".to_owned()
        )]
    );
    assert_eq!(
        detections_of(&pool, project).await?,
        detections([209, 1, 1])
    );
    let page = result().await?;
    assert_eq!(page.get("waitingForCase"), None, "{page}");
    assert!(page.get("logsRead").is_some(), "{page}");
    Ok(())
}

/// A threat that opens a case.
const THREAT: &str =
    "CEF:0|Snort|IDS|2.9|1000001|SQL injection attempt|9|src=198.51.100.23 dst=10.0.0.5";

/// A project whose logs hold one line that is a security event: where its next scan starts, and
/// what that runs with.
async fn one_line(
    pool: &PgPool,
    ch: &ClickHouseClient,
    line: &str,
) -> TestResult<(Uuid, String, ExecutorDeps)> {
    let project = seed_project(pool).await?;
    let now = Utc::now();
    let cursor = now - Duration::minutes(10);
    add_source(pool, project, cursor).await?;
    let at = now - Duration::minutes(8);
    store(ch, "LogItemV3", &[log_row(project, line, at, at)]).await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    let cursor = cursor.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    Ok((project, cursor, deps))
}

/// A scan moves on past what it stored, so a threat is in line for its case first (#18795).
#[tokio::test]
async fn a_scan_that_cannot_put_a_threat_in_line_stores_nothing_and_the_next_opens_its_case(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let (project, cursor, deps) = one_line(&pool, &ch, THREAT).await?;
    let scan = || scan_logs_for_security_events(&deps, StdDuration::from_secs(300));

    sqlx::query(
        r#"ALTER TABLE "ou_threats_waiting" ADD CONSTRAINT "closed" CHECK (false) NOT VALID"#,
    )
    .execute(&pool)
    .await?;
    let summary = scan().await?;
    assert_eq!((summary.sources_failed, summary.cases_opened), (1, 0));
    let source: Value = sqlx::query_scalar(r#"SELECT to_jsonb(s) FROM "SecurityLogSource" s"#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(source["cursor"], json!(cursor));
    let error = source["lastError"].as_str().unwrap_or_default();
    assert!(
        error.contains("could not be put in line for their security cases"),
        "{error}"
    );
    assert!(events_of(&ch, project).await?.is_empty());

    sqlx::query(r#"ALTER TABLE "ou_threats_waiting" DROP CONSTRAINT "closed""#)
        .execute(&pool)
        .await?;
    let summary = scan().await?;
    assert_eq!((summary.sources_failed, summary.cases_opened), (0, 1));
    assert_eq!(events_of(&ch, project).await?.len(), 1);
    assert_eq!(
        cases_of(&pool, project).await?,
        [json!([["Connected Product", 1]])]
    );
    Ok(())
}

#[tokio::test]
async fn a_threat_whose_event_cannot_be_stored_opens_its_case_once() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let (project, _, deps) = one_line(&pool, &ch, THREAT).await?;
    let events = format!("{}.SecurityEventItemV1", ch.database());
    ch.execute_on_server(&format!("RENAME TABLE {events} TO {events}Away"))
        .await?;
    let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!((summary.sources_failed, summary.cases_opened), (1, 1));

    // The next scan stores the event, and brings the threat a second time.
    ch.execute_on_server(&format!("RENAME TABLE {events}Away TO {events}"))
        .await?;
    let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!((summary.sources_failed, summary.cases_opened), (0, 0));
    assert_eq!(events_of(&ch, project).await?.len(), 1);
    assert_eq!(
        cases_of(&pool, project).await?,
        [json!([["Connected Product", 1]])]
    );
    Ok(())
}

#[tokio::test]
async fn a_threat_opens_its_case_after_the_server_stopped_in_the_middle_of_its_scan() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let (project, _, deps) = one_line(&pool, &ch, THREAT).await?;
    let scanning = deps.clone();
    stop_as_it_opens_cases(&pool, project, async move {
        scan_logs_for_security_events(&scanning, StdDuration::from_secs(300)).await
    })
    .await?;
    assert_eq!(events_of(&ch, project).await?.len(), 1);
    assert!(cases_of(&pool, project).await?.is_empty());

    let worker = StoredJobs::new(&deps).await?;
    let scheduled =
        json!({ "jobName": OPEN_WAITING_CASES_JOB, "isScheduledRun": true, "data": {} });
    assert_eq!(
        worker.run_alone(&scheduled).await?,
        [Ok(
            "Opened 1 cases of threats that waited, from 1 sources".to_owned()
        )]
    );
    assert_eq!(
        cases_of(&pool, project).await?,
        [json!([["Connected Product", 1]])]
    );
    Ok(())
}

/// The project's rules that run in real time hear of an event before it is stored (#18824): of a
/// line that only the logs bring, and of a record that a cloud connection may bring too.
#[tokio::test]
async fn a_line_the_rules_cannot_be_told_of_is_not_stored_and_read_again() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let called_at = Utc::now() - Duration::minutes(8);
    let record = json!({
        "eventID": "a-call",
        "eventTime": called_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "eventSource": "iam.amazonaws.com",
        "eventName": "CreateAccessKey",
        "userIdentity": { "type": "IAMUser" },
        "readOnly": false,
    });
    for line in [THREAT, &record.to_string()] {
        let (project, cursor, deps) = one_line(&pool, &ch, line).await?;
        add_rule(&pool, project, EVERY_EVENT, 1).await?;
        close_queue(&pool).await?;
        let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
        assert_eq!(summary.sources_failed, 1, "{line}");
        let (stands_at, error): (String, String) = sqlx::query_as(
            r#"SELECT "cursor", "lastError" FROM "SecurityLogSource" WHERE "projectId" = $1"#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stands_at, cursor);
        assert!(error.contains(NOT_TOLD), "{error}");
        assert!(stored(&ch, project).await?.is_empty(), "{line}");

        open_queue(&pool).await?;
        for _ in 0..2 {
            let summary = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
            assert_eq!(summary.sources_failed, 0, "{line}");
        }
        let stored = stored(&ch, project).await?;
        assert_eq!(stored.len(), 1, "{line}");
        assert_eq!(waiting(&pool).await?, stored);
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&pool)
            .await?;
    }
    Ok(())
}

/// #18860: nobody can look up just now who a line's hashed user is.
#[tokio::test]
async fn a_line_waits_up_to_an_hour_for_the_user_it_hides_to_be_looked_up() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(
        fresh_clickhouse_tables(&["LogItemV3", "SecurityEventItemV1", "SecurityUserVaultV1"])
            .await?
    );
    let hashed = "[HASHED:cccccccccccccccc]";
    let line = format!("sshd[10]: Failed password for {hashed} from 198.51.100.77 port 22 ssh2");
    let (project, cursor, deps) = one_line(&pool, &ch, &line).await?;
    let seen_at = format_clickhouse_datetime(Utc::now());
    let user = json!({
        "projectId": project.to_string(),
        "token": hashed,
        "userValue": "alice",
        "firstSeenAt": seen_at,
        "lastSeenAt": seen_at,
    });
    store(&ch, "SecurityUserVaultV1", &[user]).await?;
    let scan = || scan_logs_for_security_events(&deps, StdDuration::from_secs(300));
    let source = || {
        sqlx::query_as::<_, (String, Option<String>)>(
            r#"SELECT "cursor", "lastError" FROM "SecurityLogSource""#,
        )
        .fetch_one(&pool)
    };
    let away = "RENAME TABLE SecurityUserVaultV1 TO SecurityUserVaultV1Away";

    ch.execute(away).await?;
    assert_eq!(scan().await?.events_found, 0);
    assert!(events_of(&ch, project).await?.is_empty());
    let (stands_at, error) = source().await?;
    assert_eq!(stands_at, cursor);
    let error = error.ok_or("the source says why")?;
    assert!(
        error.starts_with("The hashed users could not be looked up"),
        "{error}"
    );

    ch.execute("RENAME TABLE SecurityUserVaultV1Away TO SecurityUserVaultV1")
        .await?;
    assert_eq!(scan().await?.events_found, 1);
    assert_eq!(source().await?.1, None);
    let events = events_of(&ch, project).await?;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["principalUser"], json!("alice"));

    // One that waited for more than an hour is stored as it is; the later one waits again.
    ch.execute(away).await?;
    let long_ago = Utc::now() - Duration::hours(2);
    store(
        &ch,
        "LogItemV3",
        &[log_row(project, &line, long_ago, long_ago)],
    )
    .await?;
    let before =
        (long_ago - Duration::minutes(1)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    sqlx::query(r#"UPDATE "SecurityLogSource" SET "cursor" = $1"#)
        .bind(before)
        .execute(&pool)
        .await?;
    assert_eq!(scan().await?.events_found, 1);
    let events = events_of(&ch, project).await?;
    assert_eq!(events.len(), 2, "{events:?}");
    let still_hashed = |event: &Value| event["principalUser"] == json!(hashed);
    assert_eq!(events.iter().filter(|event| still_hashed(event)).count(), 1);
    Ok(())
}
