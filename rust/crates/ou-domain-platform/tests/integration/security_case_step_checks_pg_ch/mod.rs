//! Live PostgreSQL + ClickHouse + Valkey + mock-HTTP integration tests for
//! `SecurityCases:CheckResponseSteps` and `SecurityCases:CheckResponseStepsNow`.

mod blocks_case_facts_and_runner_pg_ch;
mod product_readback_and_aws_pg;
mod unread_case_pg_ch;

use crate::common::stored_jobs::StoredJobs;
use crate::common::TestResult;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_code_host::pull_request_state::PullRequestState;
use ou_config::EnvSource;
use ou_crypto::encrypt;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::testing::{fresh_pool, Outage};
use ou_db_pg::{
    PgHookRegistry, PgService, PgServiceConfig, RealtimeEvent, RealtimeEventEmitter, SqlxPgExecutor,
};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::security_case_connections::match_rules::{
    SECURITY_LOG_RESOURCE_ID_ATTRIBUTE, SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE,
};
use ou_domain_platform::security_case_ingest::{SOURCE_CONNECTED_PRODUCT, SOURCE_DETECTION_RULE};
use ou_domain_platform::security_case_notifications::SETUP_TEST_SOURCE_IP;
use ou_domain_platform::security_case_step_checks::checks::FIX_ROUTE_ROLLOUT_GRACE_MINUTES;
use ou_domain_platform::security_case_step_checks::evidence::address_requests::{
    get_bucket_cache_key, AddressRequestsSource, ADDRESS_REQUESTS_BUCKET_MS,
};
use ou_domain_platform::security_case_step_checks::evidence::case_facts::{
    read_address_facts, read_fix_changes, read_route_attacks,
};
use ou_domain_platform::security_case_step_checks::evidence::{
    LiveEvidenceDeps, LiveStepCheckEvidence,
};
use ou_domain_platform::security_case_step_checks::helpers::{
    RouteAttackScope, RouteMatch, RouteMatchKind,
};
use ou_domain_platform::security_case_step_checks::response_plan::{
    ResponseActionKind, ResponsePlan,
};
use ou_domain_platform::security_case_step_checks::types::{words, StepCheckEvidence};
use ou_domain_platform::security_case_step_checks::{
    SecurityCaseStepCheckExecutor, SecurityCaseStepCheckRunner, CHECK_RESPONSE_STEPS_JOB,
    CHECK_RESPONSE_STEPS_NOW_JOB,
};
use ou_domain_platform::security_connections::crowdsec_own_address::CROWDSEC_OWN_ADDRESS_RULE_NAME;
use ou_domain_platform::security_data_hooks::security_case_step_checks::request_check;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_signals::security_case_grouping_key;
use ou_jobs::PgJobQueue;
use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use ou_security_connectors::containment::ContainmentAction;
use ou_security_connectors::transport::{
    ConnectorTransport, HttpBody, HttpRequest, HttpResponse, TransportError,
};
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use uuid::Uuid;

pub(super) const TEST_SECRET: &str = "step-checks-test-encryption-secret";
pub(super) const CH_TABLES: &[&str] = &[
    "SpanItemV3",
    "LogItemV3",
    "SecurityEventItemV1",
    "ChangeEventV1",
    "ThreatIntelIndicatorItemV1",
];

type TransportHandler = Box<dyn Fn(&HttpRequest) -> HttpResponse + Send + Sync>;

pub(super) struct ScriptedTransport {
    calls: Mutex<Vec<(String, String, String)>>,
    handler: TransportHandler,
}

impl fmt::Debug for ScriptedTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScriptedTransport").finish_non_exhaustive()
    }
}

impl ScriptedTransport {
    pub(super) fn new(
        handler: impl Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            handler: Box::new(handler),
        })
    }

    pub(super) fn recorded(&self) -> Vec<(String, String, String)> {
        self.calls.lock().clone()
    }
}

#[async_trait]
impl ConnectorTransport for ScriptedTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let body = match &request.body {
            None => String::new(),
            Some(HttpBody::Text(s)) => s.clone(),
            Some(HttpBody::Form(pairs)) => pairs
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("&"),
        };
        self.calls
            .lock()
            .push((request.method.to_string(), request.url.clone(), body));
        Ok((self.handler)(&request))
    }
}

#[derive(Default)]
pub(super) struct RecordingRealtime {
    pub(super) events: Mutex<Vec<RealtimeEvent>>,
}

#[async_trait]
impl RealtimeEventEmitter for RecordingRealtime {
    async fn emit_realtime(&self, event: RealtimeEvent) {
        self.events.lock().push(event);
    }
}

pub(super) fn ok_json(value: Value) -> HttpResponse {
    HttpResponse::new(200, value.to_string(), BTreeMap::new())
}

pub(super) fn status_json(status: u16, value: Value) -> HttpResponse {
    HttpResponse::new(status, value.to_string(), BTreeMap::new())
}

pub(super) async fn insert_ch_rows(
    ch: &ClickHouseClient,
    table: &str,
    rows: &[Value],
) -> TestResult {
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    let settings = ou_db_ch::ClickHouseInsertSettings::default().synchronous();
    ch.insert_json_each_row_bytes_with_settings(table, body.as_bytes(), &settings)
        .await?;
    Ok(())
}

pub(super) async fn build_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut registry = PgHookRegistry::new();
    register_model_hooks(
        &mut registry,
        &SecurityDataHookDeps {
            postgres: Some(pool.clone()),
            ..SecurityDataHookDeps::default()
        },
    )?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: TEST_SECRET.to_string(),
            hooks: registry,
            ..PgServiceConfig::default()
        },
    )))
}

pub(super) struct SeededProject {
    pub(super) project_id: Uuid,
    pub(super) open_status_id: Uuid,
    pub(super) contained_status_id: Uuid,
    pub(super) closed_status_id: Uuid,
    pub(super) priority_id: Uuid,
}

pub(super) async fn seed_project_with_statuses(
    pool: &PgPool,
    mark_contained_when_verified: bool,
) -> TestResult<SeededProject> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "name", "slug", "version", "markSecurityCaseContainedWhenVerified",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 'Step Check Test', $2, 1, $3, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("step-check-{}", project_id.simple()))
    .bind(mark_contained_when_verified)
    .execute(pool)
    .await?;

    let open_status_id = Uuid::new_v4();
    let contained_status_id = Uuid::new_v4();
    let closed_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" (
               "_id", "version", "projectId", "name", "slug", "color",
               "isNewStatus", "isAcknowledgedStatus", "isContainedStatus", "isClosedStatus",
               "order", "createdAt", "updatedAt"
           ) VALUES
           ($1, 1, $4, 'Open', 'open', '#3b82f6', TRUE, FALSE, FALSE, FALSE, 1, NOW(), NOW()),
           ($2, 1, $4, 'Contained', 'contained', '#10b981', FALSE, FALSE, TRUE, FALSE, 3, NOW(), NOW()),
           ($3, 1, $4, 'Closed', 'closed', '#6b7280', FALSE, FALSE, FALSE, TRUE, 4, NOW(), NOW())"#,
    )
    .bind(open_status_id)
    .bind(contained_status_id)
    .bind(closed_status_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let priority_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "version", "projectId", "name", "slug", "color", "isHighPriority", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'High', 'high', '#ef4444', TRUE, 2, NOW(), NOW())"#,
    )
    .bind(priority_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    Ok(SeededProject {
        project_id,
        open_status_id,
        contained_status_id,
        closed_status_id,
        priority_id,
    })
}

pub(super) struct CaseSeed<'a> {
    pub(super) project_id: Uuid,
    pub(super) status_id: Uuid,
    pub(super) priority_id: Uuid,
    pub(super) number: i32,
    pub(super) grouping_key: &'a str,
    pub(super) entities: Value,
    pub(super) mitre_tactics: Value,
    pub(super) mitre_techniques: Value,
    pub(super) opened_at: DateTime<Utc>,
    pub(super) next_step_check_at: Option<DateTime<Utc>>,
    pub(super) closed_at: Option<DateTime<Utc>>,
    pub(super) ai_response_state: Option<&'a str>,
}

pub(super) async fn seed_security_case(pool: &PgPool, spec: CaseSeed<'_>) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "version", "projectId", "caseNumber", "caseNumberWithPrefix",
               "title", "source", "groupingKey", "entities", "mitreTactics", "mitreTechniques",
               "securityCaseStatusId", "securityCasePriorityId",
               "firstDetectedAt", "lastDetectedAt", "nextStepCheckAt", "closedAt",
               "aiResponseState", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, $4,
               $5, 'Detection Rule', $6, $7, $8, $9,
               $10, $11,
               $12, $12, $13, $14,
               $15, 'System', $12, $12
           )"#,
    )
    .bind(id)
    .bind(spec.project_id)
    .bind(spec.number)
    .bind(format!("SEC-{}", spec.number))
    .bind(format!("Case {}", spec.number))
    .bind(spec.grouping_key)
    .bind(spec.entities)
    .bind(spec.mitre_tactics)
    .bind(spec.mitre_techniques)
    .bind(spec.status_id)
    .bind(spec.priority_id)
    .bind(spec.opened_at)
    .bind(spec.next_step_check_at)
    .bind(spec.closed_at)
    .bind(spec.ai_response_state)
    .execute(pool)
    .await?;
    Ok(id)
}

/// An active block of `ip` for `case_id`, applied at Cloudflare: its own confirmation is stale,
/// its destination's fresh (#12499).
async fn seed_confirmed_block(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
    ip: &str,
    now: DateTime<Utc>,
) -> TestResult {
    let block_id = Uuid::new_v4();
    let applied_at = now - Duration::minutes(50);
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "securityCaseId", "indicatorType", "value",
               "action", "state", "reach", "source", "reason", "createdByActorType",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'IpAddress', $4, 'Block', 'Active', 'Edge', 'Person', 'Block attacker', 'System', $5, $5)"#,
    )
    .bind(block_id)
    .bind(project_id)
    .bind(case_id)
    .bind(ip)
    .bind(applied_at)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityBlockEnforcement" (
               "_id", "version", "projectId", "securityBlockId", "provider", "destinationKey",
               "destinationName", "state", "appliedAt", "lastConfirmedAt", "providerRef",
               "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, 'Cloudflare', 'Cloudflare:zone-1',
               'Cloudflare Edge', 'Applied', $4, $5, 'cf-rule-123', $4, $4
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(block_id)
    .bind(applied_at)
    .bind(now - Duration::hours(2))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityBlockDestinationConfirmation" ("projectId", "destinationKey", "confirmedAt", "version")
           VALUES ($1, 'Cloudflare:zone-1', $2, 1)
           ON CONFLICT DO NOTHING"#,
    )
    .bind(project_id)
    .bind(now - Duration::minutes(2))
    .execute(pool)
    .await?;
    Ok(())
}

/// What an event on a case asks for, done from what the queue holds of it (#17444).
#[tokio::test]
async fn a_check_asked_for_at_once_checks_the_cases_steps() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(CH_TABLES).await?);
    let service = build_service(&pool).await?;
    let seeded = seed_project_with_statuses(&pool, false).await?;
    let now = Utc::now();
    let ip = "198.51.100.78";
    // Not due: only the request brings its check.
    let case_id = seed_security_case(
        &pool,
        CaseSeed {
            project_id: seeded.project_id,
            status_id: seeded.open_status_id,
            priority_id: seeded.priority_id,
            number: 1,
            grouping_key: "ip:198.51.100.78",
            entities: json!([{ "type": "IP Address", "value": ip }]),
            mitre_tactics: json!([]),
            mitre_techniques: json!([]),
            opened_at: now - Duration::minutes(60),
            next_step_check_at: Some(now + Duration::hours(1)),
            closed_at: None,
            ai_response_state: None,
        },
    )
    .await?;
    seed_confirmed_block(&pool, seeded.project_id, case_id, ip, now).await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(ou_cache::LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch)
    .with_env(EnvSource::from_pairs([("ENCRYPTION_SECRET", TEST_SECRET)]));
    let worker = StoredJobs::new(&deps).await?;

    let (project, case) = (seeded.project_id.to_string(), case_id.to_string());
    request_check(Some(&pool), &project, &case).await;
    let ends = worker.run(CHECK_RESPONSE_STEPS_NOW_JOB).await?;
    assert!(matches!(ends.as_slice(), [Ok(_)]), "{ends:?}");
    let state: Option<String> = sqlx::query_scalar(
        r#"SELECT "state" FROM "SecurityCaseStepCheck" WHERE "securityCaseId" = $1 AND "stepKey" = $2"#,
    )
    .bind(case_id)
    .bind(format!("contain:block-ip:{ip}"))
    .fetch_optional(&pool)
    .await?;
    assert_eq!(state.as_deref(), Some("Verified"), "{ends:?}");
    Ok(())
}

#[tokio::test]
async fn check_due_cases_verifies_block_with_destination_confirmation_caches_in_valkey_auto_contains_and_nudges_ai(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(CH_TABLES).await?);
    let valkey_url = ou_testkit::or_skip!(ou_testkit::service_url("OU_TEST_VALKEY_URL")?);
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let service = build_service(&pool).await?;

    let seeded = seed_project_with_statuses(&pool, true).await?;
    let now = Utc::now();
    let opened_at = now - Duration::minutes(150);
    let ip = "198.51.100.77";

    // 1. Closed case due for check -> runner clears nextStepCheckAt to NULL without checking.
    let closed_case = seed_security_case(
        &pool,
        CaseSeed {
            project_id: seeded.project_id,
            status_id: seeded.closed_status_id,
            priority_id: seeded.priority_id,
            number: 1,
            grouping_key: "closed-case",
            entities: json!([{ "type": "IP Address", "value": ip }]),
            mitre_tactics: json!([]),
            mitre_techniques: json!([]),
            opened_at,
            next_step_check_at: Some(now - Duration::minutes(5)),
            closed_at: Some(now - Duration::minutes(10)),
            ai_response_state: None,
        },
    )
    .await?;

    // 2. Setup-test case due for check -> runner clears nextStepCheckAt to NULL without checking.
    let setup_key = security_case_grouping_key(Some(SETUP_TEST_SOURCE_IP), "");
    let setup_case = seed_security_case(
        &pool,
        CaseSeed {
            project_id: seeded.project_id,
            status_id: seeded.open_status_id,
            priority_id: seeded.priority_id,
            number: 2,
            grouping_key: &setup_key,
            entities: json!([{ "type": "IP Address", "value": ip }]),
            mitre_tactics: json!([]),
            mitre_techniques: json!([]),
            opened_at,
            next_step_check_at: Some(now - Duration::minutes(4)),
            closed_at: None,
            ai_response_state: None,
        },
    )
    .await?;

    // 3. Open case with AI actively working -> verified block promotes to Contained & nudges AI.
    let open_case = seed_security_case(
        &pool,
        CaseSeed {
            project_id: seeded.project_id,
            status_id: seeded.open_status_id,
            priority_id: seeded.priority_id,
            number: 3,
            grouping_key: "ip:198.51.100.77",
            entities: json!([{ "type": "IP Address", "value": ip }]),
            mitre_tactics: json!([]),
            mitre_techniques: json!([]),
            opened_at,
            next_step_check_at: Some(now - Duration::minutes(3)),
            closed_at: None,
            ai_response_state: Some("Working"),
        },
    )
    .await?;

    // An active block whose Cloudflare enforcement is made fresh by its destination's confirmation.
    seed_confirmed_block(&pool, seeded.project_id, open_case, ip, now).await?;

    // Insert Cloudflare stopped request in ClickHouse + historical SpanItemV3 in a settled
    // quarter-hour bucket (>60m settled window so it gets cached in Valkey).
    let quiet_span_at = now - Duration::minutes(120);
    let bucket_start_ms = (quiet_span_at.timestamp_millis() / ADDRESS_REQUESTS_BUCKET_MS)
        * ADDRESS_REQUESTS_BUCKET_MS;
    let bucket_start = DateTime::from_timestamp_millis(bucket_start_ms)
        .ok_or("valid quarter-hour bucket start")?;
    let expected_valkey_key = get_bucket_cache_key(
        seeded.project_id,
        AddressRequestsSource::Spans,
        ip,
        bucket_start,
    );

    insert_ch_rows(
        &ch,
        "SpanItemV3",
        &[json!({
            "projectId": seeded.project_id.to_string(),
            "primaryEntityId": Uuid::new_v4().to_string(),
            "primaryEntityType": "OpenTelemetry",
            "startTime": format_clickhouse_datetime64(quiet_span_at),
            "endTime": format_clickhouse_datetime64(quiet_span_at),
            "durationUnixNano": 5_000_000,
            "traceId": "trace-old-1",
            "spanId": "span-old-1",
            "name": "GET /login",
            "kind": "SPAN_KIND_SERVER",
            "attributes": {
                "client.address": ip,
                "http.response.status_code": "403"
            },
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(quiet_span_at),
        })],
    )
    .await?;

    insert_ch_rows(
        &ch,
        "SecurityEventItemV1",
        &[json!({
            "projectId": seeded.project_id.to_string(),
            "primaryEntityId": Uuid::new_v4().to_string(),
            "time": format_clickhouse_datetime64(now - Duration::minutes(10)),
            "eventUid": "cf-stop-1",
            "className": "HTTP Activity",
            "vendorName": "Cloudflare",
            "productName": "Cloudflare WAF",
            "principalIp": ip,
            "attributes": {
                "oneuptime.edge.action": "blocked",
                "oneuptime.edge.sample_interval": "1",
                "cloudflare.rule.id": "cf-rule-123"
            },
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now - Duration::minutes(10)),
        })],
    )
    .await?;

    let realtime = Arc::new(RecordingRealtime::default());
    let transport = ScriptedTransport::new(|_| status_json(404, json!({})));
    let runner = SecurityCaseStepCheckRunner::new(LiveEvidenceDeps {
        pool: pool.clone(),
        service: Arc::clone(&service),
        clickhouse: Some(ch.clone()),
        cache: Some(Arc::clone(&valkey) as Arc<dyn CacheBackend>),
        clouds: None,
        transport,
        encryption_secret: Some(TEST_SECRET.to_string()),
        previous_encryption_secret: None,
    })
    .with_realtime(Arc::clone(&realtime) as Arc<dyn RealtimeEventEmitter>);

    let checked_count = runner.check_due_cases(now).await?;
    assert_eq!(checked_count, 3);

    // Closed & setup-test cases had nextStepCheckAt cleared to NULL and wrote 0 checks.
    for skipped_id in [closed_case, setup_case] {
        let next_at: Option<DateTime<Utc>> =
            sqlx::query_scalar(r#"SELECT "nextStepCheckAt" FROM "SecurityCase" WHERE "_id" = $1"#)
                .bind(skipped_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(next_at, None);
        let check_rows: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "SecurityCaseStepCheck" WHERE "securityCaseId" = $1"#,
        )
        .bind(skipped_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(check_rows, 0);
    }

    // Open case wrote Verified block step check with Cloudflare stopped-request fact!
    let check_row = sqlx::query(
        r#"SELECT "state", "evidence" FROM "SecurityCaseStepCheck"
           WHERE "securityCaseId" = $1 AND "stepKey" = $2"#,
    )
    .bind(open_case)
    .bind(format!("contain:block-ip:{ip}"))
    .fetch_one(&pool)
    .await?;
    let state: String = check_row.try_get("state")?;
    assert_eq!(state, "Verified");
    let evidence: Value = check_row.try_get("evidence")?;
    let evidence_text = evidence.to_string();
    assert!(
        evidence_text.contains("Cloudflare Edge"),
        "expected Cloudflare Edge destination in evidence: {evidence_text}"
    );
    assert!(
        evidence_text.contains("Cloudflare has stopped"),
        "expected Cloudflare stopped fact in evidence: {evidence_text}"
    );

    // Case was promoted to Contained, containedAt stamped, AI nudged, and nextStepCheckAt advanced!
    let case_row = sqlx::query(
        r#"SELECT "securityCaseStatusId", "containedAt", "aiNextLookAt", "nextStepCheckAt"
           FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(open_case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        case_row.try_get::<Option<Uuid>, _>("securityCaseStatusId")?,
        Some(seeded.contained_status_id)
    );
    assert!(case_row
        .try_get::<Option<DateTime<Utc>>, _>("containedAt")?
        .is_some());
    assert!(case_row
        .try_get::<Option<DateTime<Utc>>, _>("aiNextLookAt")?
        .is_some());
    let next_at: Option<DateTime<Utc>> = case_row.try_get("nextStepCheckAt")?;
    assert!(next_at.is_some_and(|t| t > now));

    // A follow-up check hits the CAS UPDATE path on SecurityCaseStepCheck and emits a realtime event.
    let rerun = runner
        .check_case_now(seeded.project_id, open_case, now + Duration::minutes(1))
        .await?;
    assert!(rerun.is_claimed);
    assert!(
        realtime
            .events
            .lock()
            .iter()
            .any(|e| e.table_name == "SecurityCaseStepCheck" && e.event_type == "update"),
        "expected realtime update event for SecurityCaseStepCheck"
    );

    // Quarter-hour bucket cached in real Valkey (and clean up every bucket key for our test project!).
    let cached_bucket = valkey.get(&expected_valkey_key).await?;
    let window_start_ms = ((opened_at - Duration::minutes(30)).timestamp_millis()
        / ADDRESS_REQUESTS_BUCKET_MS)
        * ADDRESS_REQUESTS_BUCKET_MS;
    let mut cursor_ms = window_start_ms;
    while cursor_ms <= (now + Duration::minutes(5)).timestamp_millis() {
        if let Some(dt) = DateTime::from_timestamp_millis(cursor_ms) {
            for src in [AddressRequestsSource::Spans, AddressRequestsSource::Logs] {
                let k = get_bucket_cache_key(seeded.project_id, src, ip, dt);
                let _ = valkey.delete(&k).await;
            }
        }
        cursor_ms += ADDRESS_REQUESTS_BUCKET_MS;
    }
    assert!(
        cached_bucket.is_some(),
        "expected Valkey quarter-hour bucket key {expected_valkey_key} to be populated"
    );
    Ok(())
}

#[tokio::test]
async fn block_address_regression_writes_step_check_feed_and_enqueues_step_regressed_notification(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(CH_TABLES).await?);
    let service = build_service(&pool).await?;

    // markSecurityCaseContainedWhenVerified = false -> never auto-promotes to Contained
    let seeded = seed_project_with_statuses(&pool, false).await?;
    let now = Utc::now();
    let opened_at = now - Duration::minutes(90);
    let ip = "203.0.113.55";

    let case_id = seed_security_case(
        &pool,
        CaseSeed {
            project_id: seeded.project_id,
            status_id: seeded.open_status_id,
            priority_id: seeded.priority_id,
            number: 10,
            grouping_key: "ip:203.0.113.55",
            entities: json!([{ "type": "IP Address", "value": ip }]),
            mitre_tactics: json!([]),
            mitre_techniques: json!([]),
            opened_at,
            next_step_check_at: Some(now - Duration::minutes(1)),
            closed_at: None,
            ai_response_state: None,
        },
    )
    .await?;

    // Historical traffic 50 minutes ago (quiet for >30m) -> LooksDone.
    let quiet_at = now - Duration::minutes(50);
    insert_ch_rows(
        &ch,
        "SpanItemV3",
        &[json!({
            "projectId": seeded.project_id.to_string(),
            "primaryEntityId": Uuid::new_v4().to_string(),
            "primaryEntityType": "OpenTelemetry",
            "startTime": format_clickhouse_datetime64(quiet_at),
            "endTime": format_clickhouse_datetime64(quiet_at),
            "durationUnixNano": 5_000_000,
            "traceId": "trace-quiet-1",
            "spanId": "span-quiet-1",
            "name": "GET /admin",
            "kind": "SPAN_KIND_SERVER",
            "attributes": {
                "client.address": ip,
                "http.response.status_code": "403"
            },
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(quiet_at),
        })],
    )
    .await?;

    let runner = SecurityCaseStepCheckRunner::new(LiveEvidenceDeps {
        pool: pool.clone(),
        service: Arc::clone(&service),
        clickhouse: Some(ch.clone()),
        cache: None,
        clouds: None,
        transport: ScriptedTransport::new(|_| status_json(404, json!({}))),
        encryption_secret: Some(TEST_SECRET.to_string()),
        previous_encryption_secret: None,
    });

    let first = runner
        .check_case_now(seeded.project_id, case_id, now)
        .await?;
    assert!(first.is_claimed);
    assert!(!first.is_contained);
    assert!(first.regressed_step_keys.is_empty());

    let state_after_first: String = sqlx::query_scalar(
        r#"SELECT "state" FROM "SecurityCaseStepCheck" WHERE "securityCaseId" = $1 AND "stepKey" = $2"#,
    )
    .bind(case_id)
    .bind(format!("contain:block-ip:{ip}"))
    .fetch_one(&pool)
    .await?;
    assert_eq!(state_after_first, "Looks Done");

    // Traffic resumes AFTER LooksDone -> Regressed + StepCheck feed + StepRegressed notification job!
    let t2 = now + Duration::minutes(5);
    let resumed_at = now + Duration::minutes(2);
    insert_ch_rows(
        &ch,
        "SpanItemV3",
        &[json!({
            "projectId": seeded.project_id.to_string(),
            "primaryEntityId": Uuid::new_v4().to_string(),
            "primaryEntityType": "OpenTelemetry",
            "startTime": format_clickhouse_datetime64(resumed_at),
            "endTime": format_clickhouse_datetime64(resumed_at),
            "durationUnixNano": 5_000_000,
            "traceId": "trace-resumed-1",
            "spanId": "span-resumed-1",
            "name": "GET /admin",
            "kind": "SPAN_KIND_SERVER",
            "attributes": {
                "client.address": ip,
                "http.response.status_code": "200"
            },
            "retentionDate": format_clickhouse_datetime(t2 + Duration::days(15)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(resumed_at),
        })],
    )
    .await?;

    // While the queue cannot take the notice, the step stays as it was: the next look finds that
    // it stopped holding.
    let outage = Outage::of_writes(&pool, &["ou_jobs"]).await?;
    let unwritten = runner.check_case_now(seeded.project_id, case_id, t2).await;
    outage.end(&pool).await?;
    assert!(unwritten.is_err(), "{unwritten:?}");
    let state_unwritten: String = sqlx::query_scalar(
        r#"SELECT "state" FROM "SecurityCaseStepCheck" WHERE "securityCaseId" = $1 AND "stepKey" = $2"#,
    )
    .bind(case_id)
    .bind(format!("contain:block-ip:{ip}"))
    .fetch_one(&pool)
    .await?;
    assert_eq!(state_unwritten, "Looks Done");

    let second = runner
        .check_case_now(seeded.project_id, case_id, t2)
        .await?;
    assert!(second.is_claimed);
    assert_eq!(
        second.regressed_step_keys,
        vec![format!("contain:block-ip:{ip}")]
    );

    let state_after_second: String = sqlx::query_scalar(
        r#"SELECT "state" FROM "SecurityCaseStepCheck" WHERE "securityCaseId" = $1 AND "stepKey" = $2"#,
    )
    .bind(case_id)
    .bind(format!("contain:block-ip:{ip}"))
    .fetch_one(&pool)
    .await?;
    assert_eq!(state_after_second, "Regressed");

    // Regression timeline feed item created with StepCheck event type & Red500.
    let feed_row = sqlx::query(
        r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown", "displayColor"
           FROM "SecurityCaseFeed"
           WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = 'StepCheck'"#,
    )
    .bind(case_id)
    .fetch_one(&pool)
    .await?;
    let markdown: String = feed_row.try_get("feedInfoInMarkdown")?;
    let more_markdown: Option<String> = feed_row.try_get("moreInformationInMarkdown")?;
    let color: String = feed_row.try_get("displayColor")?;
    assert!(markdown.contains("🚨"));
    assert!(more_markdown
        .as_deref()
        .is_some_and(|m| m.contains("Response Plan step: **")));
    assert_eq!(color, "#ef4444");

    // StepRegressed notification enqueued in ou_jobs table.
    let job_payload: Value = sqlx::query_scalar(
        r#"SELECT "payload"->'data' FROM "ou_jobs"
           WHERE "payload"->>'jobName' = 'SecurityCases:SendNotification'
             AND "payload"->'data'->>'kind' = 'StepRegressed'
             AND "payload"->'data'->>'securityCaseId' = $1"#,
    )
    .bind(case_id.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        job_payload.get("stepKey").and_then(Value::as_str),
        Some(format!("contain:block-ip:{ip}").as_str())
    );
    Ok(())
}

#[derive(Default)]
struct FakeAwsState {
    actions: Mutex<Vec<String>>,
}

async fn fake_aws_iam_handler(
    State(state): State<Arc<FakeAwsState>>,
    _headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let text = String::from_utf8_lossy(&body).to_string();
    let action = text
        .split('&')
        .find_map(|p| p.strip_prefix("Action="))
        .unwrap_or("")
        .to_string();
    state.actions.lock().push(action.clone());
    match action.as_str() {
        "GetUser" => (
            StatusCode::OK,
            r#"<GetUserResponse><GetUserResult><User><UserName>deploy-bot</UserName><UserId>AIDA12345</UserId><Arn>arn:aws:iam::111122223333:user/deploy-bot</Arn></User></GetUserResult></GetUserResponse>"#,
        ),
        "ListAttachedUserPolicies" => (
            StatusCode::OK,
            r#"<ListAttachedUserPoliciesResponse><ListAttachedUserPoliciesResult><AttachedPolicies></AttachedPolicies><IsTruncated>false</IsTruncated></ListAttachedUserPoliciesResult></ListAttachedUserPoliciesResponse>"#,
        ),
        _ => (
            StatusCode::BAD_REQUEST,
            "<Error><Code>InvalidAction</Code></Error>",
        ),
    }
}

#[tokio::test]
async fn external_products_verify_contain_user_host_credentials_mfa_and_aws_iam_then_detect_regression(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let service = build_service(&pool).await?;
    let seeded = seed_project_with_statuses(&pool, true).await?;
    let now = Utc::now();
    let opened_at = now - Duration::minutes(40);
    let reset_at = (opened_at + Duration::minutes(10)).to_rfc3339();
    let cleared_at = (opened_at + Duration::minutes(11)).to_rfc3339();

    let case_id = seed_security_case(
        &pool,
        CaseSeed {
            project_id: seeded.project_id,
            status_id: seeded.open_status_id,
            priority_id: seeded.priority_id,
            number: 20,
            grouping_key: "user:alice@acme.com",
            entities: json!([
                { "type": "User", "value": "alice@acme.com" },
                { "type": "Host", "value": "web-01" }
            ]),
            mitre_tactics: json!(["TA0006"]),
            mitre_techniques: json!(["T1098"]),
            opened_at,
            next_step_check_at: Some(now - Duration::minutes(1)),
            closed_at: None,
            ai_response_state: None,
        },
    )
    .await?;

    // Separate brute-force case to exercise fix:brute-force (RESPONSE_MAX_FIX_STEPS = 2).
    let mfa_case_id = seed_security_case(
        &pool,
        CaseSeed {
            project_id: seeded.project_id,
            status_id: seeded.open_status_id,
            priority_id: seeded.priority_id,
            number: 21,
            grouping_key: "brute-force:alice@acme.com",
            entities: json!([{ "type": "User", "value": "alice@acme.com" }]),
            mitre_tactics: json!([]),
            mitre_techniques: json!(["T1110"]),
            opened_at,
            next_step_check_at: Some(now - Duration::minutes(1)),
            closed_at: None,
            ai_response_state: None,
        },
    )
    .await?;

    // Seed Okta + CrowdStrike SecurityEventConnections (encrypted secrets).
    let okta_secrets = encrypt(&json!({ "apiToken": "okta-tok" }).to_string(), TEST_SECRET);
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "config", "secrets",
               "alertingOnly", "isEnabled", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Okta Prod', 'okta', '{"orgUrl":"https://acme.okta.com"}'::jsonb, $3, FALSE, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(okta_secrets)
    .execute(&pool)
    .await?;

    let cs_secrets = encrypt(
        &json!({ "clientSecret": "cs-sec" }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "config", "secrets",
               "alertingOnly", "isEnabled", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'CrowdStrike Prod', 'crowdstrike-falcon', '{"cloud":"us-1","clientId":"cs-cid"}'::jsonb, $3, FALSE, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(cs_secrets)
    .execute(&pool)
    .await?;

    // Seed AWS CloudConnection with securityCaseChecks = "on" + AWS AttachUserPolicy kept event!
    let aws_conn_id = Uuid::new_v4();
    let aws_secrets = encrypt(
        &json!({ "accessKeyId": "AKIAIOSFODNN7EXAMPLE", "secretAccessKey": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY" }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection" (
               "_id", "version", "projectId", "name", "provider", "secrets", "config",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Prod AWS', 'aws', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(aws_conn_id)
    .bind(seeded.project_id)
    .bind(aws_secrets)
    .bind(json!({
        "authMethod": "aws-access-key",
        "accountId": "111122223333",
        "securityCaseChecks": "on"
    }))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityCaseEvidence" (
               "_id", "projectId", "securityCaseId", "kind", "name", "eventUid", "eventTime",
               "eventSnapshot", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, 'Event', 'AttachUserPolicy', 'evt-aws-1', $4, $5, 1, 'System', $4, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(case_id)
    .bind(opened_at + Duration::minutes(2))
    .bind(json!({
        "time": (opened_at + Duration::minutes(2)).to_rfc3339(),
        "vendorName": "AWS",
        "attributes": {
            "eventSource": "iam.amazonaws.com",
            "eventName": "AttachUserPolicy",
            "recipientAccountId": "111122223333",
            "oneuptime.cloud.connection_id": aws_conn_id.to_string(),
            "requestParameters.userName": "deploy-bot",
            "requestParameters.policyArn": "arn:aws:iam::aws:policy/AdministratorAccess"
        }
    }))
    .execute(&pool)
    .await?;

    // Start local mock AWS IAM server.
    let fake_aws = Arc::new(FakeAwsState::default());
    let aws_router = Router::new()
        .fallback(fake_aws_iam_handler)
        .with_state(Arc::clone(&fake_aws));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let aws_server = tokio::spawn(async move {
        let _ = axum::serve(listener, aws_router).await;
    });
    let clouds = Arc::new(
        Clouds::local(
            &format!("http://{addr}"),
            AwsKeys {
                access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
                secret_access_key: "secret".to_string(),
                session_token: None,
            },
        )
        .map_err(|e| format!("clouds: {e}"))?,
    );

    let okta_suspended = Arc::new(AtomicBool::new(true));
    let okta_flag = Arc::clone(&okta_suspended);
    let transport = ScriptedTransport::new(move |req| {
        if req
            .url
            .contains("acme.okta.com/api/v1/users/alice%40acme.com")
        {
            let status = if okta_flag.load(Ordering::SeqCst) {
                "SUSPENDED"
            } else {
                "ACTIVE"
            };
            ok_json(json!({
                "id": "00u-alice",
                "status": status,
                "statusChanged": reset_at,
                "passwordChanged": reset_at,
                "profile": { "login": "alice@acme.com" }
            }))
        } else if req.url.contains("acme.okta.com/api/v1/logs") {
            ok_json(json!([{ "published": cleared_at }]))
        } else if req
            .url
            .contains("acme.okta.com/api/v1/users/00u-alice/factors")
        {
            ok_json(
                json!([{ "id": "f1", "status": "ACTIVE", "factorType": "token:software:totp" }]),
            )
        } else if req.url.contains("crowdstrike.com/oauth2/token") {
            ok_json(json!({ "access_token": "cs-tok" }))
        } else if req.url.contains("/devices/queries/devices/v1") {
            ok_json(json!({ "resources": ["dev-web-01"] }))
        } else if req.url.contains("/devices/entities/devices/v2") {
            ok_json(json!({ "resources": [{ "device_id": "dev-web-01", "status": "contained" }] }))
        } else {
            status_json(404, json!({}))
        }
    });

    let runner = SecurityCaseStepCheckRunner::new(LiveEvidenceDeps {
        pool: pool.clone(),
        service: Arc::clone(&service),
        clickhouse: None,
        cache: None,
        clouds: Some(clouds),
        transport: Arc::clone(&transport) as Arc<dyn ConnectorTransport>,
        encryption_secret: Some(TEST_SECRET.to_string()),
        previous_encryption_secret: None,
    });

    let first = runner
        .check_case_now(seeded.project_id, case_id, now)
        .await?;
    assert!(first.is_claimed);
    assert!(first.is_contained);

    let check_states: BTreeMap<String, String> = sqlx::query(
        r#"SELECT "stepKey", "state" FROM "SecurityCaseStepCheck" WHERE "securityCaseId" = $1"#,
    )
    .bind(case_id)
    .fetch_all(&pool)
    .await?
    .into_iter()
    .map(|r| Ok::<_, sqlx::Error>((r.try_get("stepKey")?, r.try_get("state")?)))
    .collect::<Result<_, _>>()?;

    assert_eq!(
        check_states
            .get("contain:user:alice@acme.com")
            .map(String::as_str),
        Some("Verified")
    );
    assert_eq!(
        check_states.get("contain:host:web-01").map(String::as_str),
        Some("Verified")
    );
    assert_eq!(
        check_states.get("fix:credentials").map(String::as_str),
        Some("Verified")
    );
    assert_eq!(
        check_states.get("fix:account-changes").map(String::as_str),
        Some("Looks Done")
    );

    let mfa_run = runner
        .check_case_now(seeded.project_id, mfa_case_id, now)
        .await?;
    assert!(mfa_run.is_claimed);
    let mfa_state: String = sqlx::query_scalar(
        r#"SELECT "state" FROM "SecurityCaseStepCheck"
           WHERE "securityCaseId" = $1 AND "stepKey" = 'fix:brute-force'"#,
    )
    .bind(mfa_case_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(mfa_state, "Looks Done");
    let aws_actions = fake_aws.actions.lock().clone();
    assert!(aws_actions.iter().any(|a| a == "GetUser"));
    assert!(aws_actions.iter().any(|a| a == "ListAttachedUserPolicies"));
    assert!(!transport.recorded().is_empty());

    // Flip Okta user back to ACTIVE -> contain:user regresses, writes feed & queues StepRegressed!
    okta_suspended.store(false, Ordering::SeqCst);
    let t2 = now + Duration::minutes(10);
    let second = runner
        .check_case_now(seeded.project_id, case_id, t2)
        .await?;
    assert_eq!(
        second.regressed_step_keys,
        vec!["contain:user:alice@acme.com".to_string()]
    );

    let user_state: String = sqlx::query_scalar(
        r#"SELECT "state" FROM "SecurityCaseStepCheck"
           WHERE "securityCaseId" = $1 AND "stepKey" = 'contain:user:alice@acme.com'"#,
    )
    .bind(case_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(user_state, "Regressed");

    let regressed_jobs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs"
           WHERE "payload"->>'jobName' = 'SecurityCases:SendNotification'
             AND "payload"->'data'->>'kind' = 'StepRegressed'
             AND "payload"->'data'->>'securityCaseId' = $1"#,
    )
    .bind(case_id.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(regressed_jobs, 1);

    aws_server.abort();
    Ok(())
}

#[tokio::test]
async fn executor_dispatches_both_jobs_and_validates_payload() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let service = build_service(&pool).await?;
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(1024));
    let env = Arc::new(EnvSource::from_pairs([("ENCRYPTION_SECRET", TEST_SECRET)]));
    let deps =
        ExecutorDeps::new(pool.clone(), service, cache as Arc<dyn CacheBackend>).with_env(env);
    let executor = SecurityCaseStepCheckExecutor::new(deps);

    let sweep_spec =
        find_job_spec(CHECK_RESPONSE_STEPS_JOB, false).ok_or("missing CheckResponseSteps spec")?;
    let now_spec = find_job_spec(CHECK_RESPONSE_STEPS_NOW_JOB, false)
        .ok_or("missing CheckResponseStepsNow spec")?;

    // Sweep runs cleanly on an empty database.
    let sweep_ctx = WorkerJobContext::new(
        CHECK_RESPONSE_STEPS_JOB,
        sweep_spec.queue,
        json!({}),
        JobDeadline::none(),
    );
    executor.execute(sweep_spec, &sweep_ctx).await?;

    // CheckResponseStepsNow drops payloads missing IDs without failing/retrying forever.
    let bad_ctx = WorkerJobContext::new(
        CHECK_RESPONSE_STEPS_NOW_JOB,
        now_spec.queue,
        json!({}),
        JobDeadline::none(),
    );
    let dropped = executor.execute(now_spec, &bad_ctx).await?;
    assert_eq!(dropped.records_processed, 0);
    assert!(dropped.summary.contains("Dropped"));

    // CheckResponseStepsNow accepts valid UUIDs (even when case doesn't exist -> no-op).
    let ok_ctx = WorkerJobContext::new(
        CHECK_RESPONSE_STEPS_NOW_JOB,
        now_spec.queue,
        json!({ "jobName": CHECK_RESPONSE_STEPS_NOW_JOB, "data": {
            "projectId": Uuid::new_v4().to_string(),
            "securityCaseId": Uuid::new_v4().to_string()
        }}),
        JobDeadline::none(),
    );
    let checked = executor.execute(now_spec, &ok_ctx).await?;
    assert!(!checked.summary.contains("Dropped"), "{}", checked.summary);
    Ok(())
}

#[tokio::test]
async fn read_address_facts_queries_clickhouse_threat_intel_indicators_and_false_positive_step_check(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(CH_TABLES).await?);
    let service = build_service(&pool).await?;
    let seeded = seed_project_with_statuses(&pool, false).await?;
    let now = Utc::now();
    let opened_at = now - Duration::minutes(40);
    let ip = "198.51.100.42";

    let feed_a = Uuid::new_v4();
    let feed_b = Uuid::new_v4();
    let feed_revoked = Uuid::new_v4();
    let feed_expired = Uuid::new_v4();
    let ti_row =
        |feed_id: Uuid, feed_name: &str, value: &str, revoked: bool, valid_until: DateTime<Utc>| {
            json!({
                "projectId": seeded.project_id.to_string(),
                "feedId": feed_id.to_string(),
                "feedName": feed_name,
                "stixId": format!("indicator--{}", Uuid::new_v4()),
                "indicatorType": "ipv4-addr",
                "indicatorValue": value,
                "indicatorName": value,
                "confidence": 90,
                "revoked": revoked,
                "validFrom": format_clickhouse_datetime64(now - Duration::days(2)),
                "validUntil": format_clickhouse_datetime64(valid_until),
                "version": 1,
                "retentionDate": format_clickhouse_datetime(now + Duration::days(30)),
                "_id": Uuid::now_v7().to_string(),
                "createdAt": format_clickhouse_datetime(now),
            })
        };

    // Feed A matches twice (exact IP + covering /24 CIDR) -> counts once; Feed B matches once;
    // Feed C is revoked and Feed D is expired -> both excluded -> distinct feed count = 2.
    insert_ch_rows(
        &ch,
        "ThreatIntelIndicatorItemV1",
        &[
            ti_row(feed_a, "Feed A", ip, false, now + Duration::days(2)),
            ti_row(
                feed_a,
                "Feed A",
                "198.51.100.0/24",
                false,
                now + Duration::days(2),
            ),
            ti_row(feed_b, "Feed B", ip, false, now + Duration::days(2)),
            ti_row(feed_revoked, "Revoked", ip, true, now + Duration::days(2)),
            ti_row(
                feed_expired,
                "Expired",
                ip,
                false,
                now - Duration::minutes(5),
            ),
        ],
    )
    .await?;

    // One successful authentication sign-in from the address in the last 30 days.
    insert_ch_rows(
        &ch,
        "SecurityEventItemV1",
        &[json!({
            "projectId": seeded.project_id.to_string(),
            "primaryEntityId": Uuid::new_v4().to_string(),
            "time": format_clickhouse_datetime64(now - Duration::days(3)),
            "eventUid": "auth-success-1",
            "classUid": 3002,
            "className": "Authentication",
            "statusName": "Success",
            "principalIp": ip,
            "principalUser": "alice@acme.com",
            "retentionDate": format_clickhouse_datetime(now + Duration::days(30)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(now - Duration::days(3)),
        })],
    )
    .await?;

    let facts = read_address_facts(&pool, &service, &ch, seeded.project_id, ip, now)
        .await
        .map_err(|e| format!("read_address_facts failed: {e:?}"))?;
    assert_eq!(facts.threat_intel_feeds, 2);
    assert_eq!(facts.signed_in_users, 1);
    assert_eq!(facts.signed_in_user, "alice@acme.com");

    // End-to-end: DetectionRule + SecurityDetection ("Detection Rule") generates
    // confirm:false-positive:<rule_id> and runner persists threatIntelFeeds == 2.
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "version", "projectId", "name", "sigmaRuleYaml", "groupByField",
               "isEnabled", "isRealTime", "evaluationIntervalInMinutes", "matchCountThreshold",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, 'Brute Force IP',
               E'title: Brute Force IP\nid: 0d1a8d7e-4b3e-46f7-9a4e-333333333333\nlevel: high\ndetection:\n  selection:\n    className: Authentication\n  condition: selection\n',
               'principalIp', true, false, 5, 1, 'System', NOW(), NOW()
           )"#,
    )
    .bind(rule_id)
    .bind(seeded.project_id)
    .execute(&pool)
    .await?;

    let case_id = seed_security_case(
        &pool,
        CaseSeed {
            project_id: seeded.project_id,
            status_id: seeded.open_status_id,
            priority_id: seeded.priority_id,
            number: 30,
            grouping_key: "ip:198.51.100.42",
            entities: json!([{ "type": "IP Address", "value": ip }]),
            mitre_tactics: json!([]),
            mitre_techniques: json!([]),
            opened_at,
            next_step_check_at: Some(now - Duration::minutes(1)),
            closed_at: None,
            ai_response_state: None,
        },
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityDetection" (
               "_id", "version", "projectId", "securityCaseId", "title", "severity",
               "source", "fingerprint", "ruleName", "detectionRuleId", "groupValue",
               "eventCount", "fireCount", "firstSeenAt", "lastSeenAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, 'Brute Force IP', 'High',
               $4, 'fp-bf-1', 'Brute Force IP', $5, $6,
               3, 1, $7, $7, 'System', $7, $7
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(case_id)
    .bind(SOURCE_DETECTION_RULE)
    .bind(rule_id)
    .bind(ip)
    .bind(opened_at)
    .execute(&pool)
    .await?;

    let runner = SecurityCaseStepCheckRunner::new(LiveEvidenceDeps {
        pool: pool.clone(),
        service: Arc::clone(&service),
        clickhouse: Some(ch.clone()),
        cache: None,
        clouds: None,
        transport: ScriptedTransport::new(|_| status_json(404, json!({}))),
        encryption_secret: Some(TEST_SECRET.to_string()),
        previous_encryption_secret: None,
    });
    let outcome = runner
        .check_case_now(seeded.project_id, case_id, now)
        .await?;
    assert!(outcome.is_claimed);
    let fp_step_key = format!("confirm:false-positive:{rule_id}");
    assert!(
        outcome.checked_step_keys.contains(&fp_step_key),
        "expected false-positive check in {:?}",
        outcome.checked_step_keys
    );

    let fp_row = sqlx::query(
        r#"SELECT "state", "evidence" FROM "SecurityCaseStepCheck"
           WHERE "securityCaseId" = $1 AND "stepKey" = $2"#,
    )
    .bind(case_id)
    .bind(&fp_step_key)
    .fetch_one(&pool)
    .await?;
    let fp_state: String = fp_row.try_get("state")?;
    let fp_evidence: Value = fp_row.try_get("evidence")?;
    assert_eq!(fp_state, "Cannot Tell");
    assert_eq!(
        fp_evidence
            .pointer("/data/threatIntelFeeds")
            .and_then(Value::as_i64),
        Some(2)
    );
    assert_eq!(
        fp_evidence
            .pointer("/data/signedInUsers")
            .and_then(Value::as_i64),
        Some(1)
    );
    Ok(())
}

#[tokio::test]
async fn read_route_attacks_and_fix_changes_use_canonical_outcomes_and_lowercase_pr_states(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(CH_TABLES).await?);
    let service = build_service(&pool).await?;
    let seeded = seed_project_with_statuses(&pool, false).await?;
    let now = Utc::now();
    let opened_at = now - Duration::minutes(90);
    let deploy_at = now - Duration::minutes(40);
    let settled_at = deploy_at + Duration::minutes(FIX_ROUTE_ROLLOUT_GRACE_MINUTES);
    let route = "/api/orders";

    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Orders API', 'orders-api', NOW(), NOW())"#,
    )
    .bind(svc_id)
    .bind(seeded.project_id)
    .execute(&pool)
    .await?;

    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'orders-repo', 'orders-repo', 'GitHub', 'acme', 'orders', NOW(), NOW())"#,
    )
    .bind(repo_id)
    .bind(seeded.project_id)
    .execute(&pool)
    .await?;

    let case_open_pr = seed_security_case(
        &pool,
        CaseSeed {
            project_id: seeded.project_id,
            status_id: seeded.open_status_id,
            priority_id: seeded.priority_id,
            number: 40,
            grouping_key: "route:open-pr",
            entities: json!([{ "type": "IP Address", "value": "198.51.100.60" }]),
            mitre_tactics: json!(["TA0001"]),
            mitre_techniques: json!(["T1190"]),
            opened_at,
            next_step_check_at: Some(now - Duration::minutes(1)),
            closed_at: None,
            ai_response_state: None,
        },
    )
    .await?;

    let case_shipped_pr = seed_security_case(
        &pool,
        CaseSeed {
            project_id: seeded.project_id,
            status_id: seeded.open_status_id,
            priority_id: seeded.priority_id,
            number: 41,
            grouping_key: "route:shipped-pr",
            entities: json!([{ "type": "IP Address", "value": "198.51.100.61" }]),
            mitre_tactics: json!(["TA0001"]),
            mitre_techniques: json!(["T1190"]),
            opened_at,
            next_step_check_at: Some(now - Duration::minutes(1)),
            closed_at: None,
            ai_response_state: None,
        },
    )
    .await?;

    let matched_event = json!({
        "eventUid": "b-db-1",
        "time": opened_at.to_rfc3339(),
        "requestOutcome": SecurityEventRequestOutcome::ReachedDatabase.as_str(),
        "attributes": {
            "http.route": route,
            "web.attack.kind": "sqli",
            SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE: "OpenTelemetry",
            SECURITY_LOG_RESOURCE_ID_ATTRIBUTE: svc_id.to_string(),
        }
    });
    let matched_events_payload = json!({
        "events": [matched_event],
        "outcomes": {
            SecurityEventRequestOutcome::ReachedDatabase.as_str(): 2
        }
    });
    for (case_id, fp) in [
        (case_open_pr, "fp-route-open"),
        (case_shipped_pr, "fp-route-shipped"),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityDetection" (
                   "_id", "version", "projectId", "securityCaseId", "title", "severity",
                   "source", "fingerprint", "ruleName", "groupValue", "eventCount", "fireCount",
                   "firstSeenAt", "lastSeenAt", "matchedEvents",
                   "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, 1, $2, $3, 'SQL Injection', 'Critical',
                   $4, $5, 'SQL Injection', '198.51.100.60', 2, 1,
                   $6, $6, $7, 'System', $6, $6
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(seeded.project_id)
        .bind(case_id)
        .bind(SOURCE_DETECTION_RULE)
        .bind(fp)
        .bind(opened_at)
        .bind(&matched_events_payload)
        .execute(&pool)
        .await?;
    }

    // Open linked PR on case_open_pr (canonical lowercase "open"; deployedAt must be ignored).
    sqlx::query(
        r#"INSERT INTO "SecurityCasePullRequest" (
               "_id", "version", "projectId", "securityCaseId", "codeRepositoryId",
               "pullRequestUrl", "pullRequestNumber", "pullRequestState", "deployedAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, $4,
               'https://github.com/acme/orders/pull/42', 42, $5, $6,
               'System', NOW(), NOW()
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(case_open_pr)
    .bind(repo_id)
    .bind(PullRequestState::Open.as_str())
    .bind(deploy_at)
    .execute(&pool)
    .await?;

    // Merged & deployed AI PR on case_shipped_pr (canonical lowercase "merged").
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "securityCaseId", "codeRepositoryId",
               "title", "pullRequestUrl", "pullRequestNumber", "pullRequestState",
               "mergedAt", "deployedAt", "deployedVersion",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, $4,
               'Fix SQLi on /api/orders', 'https://github.com/acme/orders/pull/43', 43, $5,
               $6, $7, 'v2.4.0',
               'System', NOW(), NOW()
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(case_shipped_pr)
    .bind(repo_id)
    .bind(PullRequestState::Merged.as_str())
    .bind(deploy_at - Duration::minutes(5))
    .bind(deploy_at)
    .execute(&pool)
    .await?;

    let http_ev = |uid: &str, trace_id: &str, at: DateTime<Utc>, outcome: &str| {
        json!({
            "projectId": seeded.project_id.to_string(),
            "primaryEntityId": svc_id.to_string(),
            "time": format_clickhouse_datetime64(at),
            "eventUid": uid,
            "traceId": trace_id,
            "classUid": 4002,
            "className": "HTTP Activity",
            "requestOutcome": outcome,
            "attributes": {
                "http.route": route,
                "web.attack.kind": "sqli",
                SECURITY_LOG_RESOURCE_ID_ATTRIBUTE: svc_id.to_string(),
            },
            "retentionDate": format_clickhouse_datetime(now + Duration::days(30)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(at),
        })
    };

    // Before deploy: 2 Reached Database, 1 Reached App, 1 Rejected.
    // After rollout: 1 Reached Database (still vulnerable!), 1 Reached App, 3 Rejected.
    insert_ch_rows(
        &ch,
        "SecurityEventItemV1",
        &[
            http_ev(
                "b-db-1",
                "tr-b-1",
                opened_at + Duration::minutes(5),
                SecurityEventRequestOutcome::ReachedDatabase.as_str(),
            ),
            http_ev(
                "b-db-2",
                "tr-b-2",
                opened_at + Duration::minutes(10),
                SecurityEventRequestOutcome::ReachedDatabase.as_str(),
            ),
            http_ev(
                "b-app-1",
                "tr-b-3",
                opened_at + Duration::minutes(15),
                SecurityEventRequestOutcome::ReachedApp.as_str(),
            ),
            http_ev(
                "b-rej-1",
                "tr-b-4",
                opened_at + Duration::minutes(20),
                SecurityEventRequestOutcome::Rejected.as_str(),
            ),
            http_ev(
                "a-db-1",
                "tr-after-db",
                settled_at + Duration::minutes(2),
                SecurityEventRequestOutcome::ReachedDatabase.as_str(),
            ),
            http_ev(
                "a-app-1",
                "tr-after-app",
                settled_at + Duration::minutes(4),
                SecurityEventRequestOutcome::ReachedApp.as_str(),
            ),
            http_ev(
                "a-rej-1",
                "tr-after-r1",
                settled_at + Duration::minutes(6),
                SecurityEventRequestOutcome::Rejected.as_str(),
            ),
            http_ev(
                "a-rej-2",
                "tr-after-r2",
                settled_at + Duration::minutes(8),
                SecurityEventRequestOutcome::Rejected.as_str(),
            ),
            http_ev(
                "a-rej-3",
                "tr-after-r3",
                settled_at + Duration::minutes(10),
                SecurityEventRequestOutcome::Rejected.as_str(),
            ),
        ],
    )
    .await?;

    let scope = RouteAttackScope {
        route: route.to_string(),
        rule: RouteMatch {
            kind: RouteMatchKind::Exact,
            path: route.to_string(),
        },
        kinds: vec!["sqli".to_string()],
        service_ids: vec![svc_id.to_string()],
    };
    let reading = read_route_attacks(
        &ch,
        seeded.project_id,
        &scope,
        opened_at - Duration::minutes(10),
        now,
        Some(deploy_at),
        Some(settled_at),
    )
    .await
    .map_err(|e| format!("read_route_attacks failed: {e:?}"))?;
    assert_eq!(reading.before.reached_database, 2);
    assert_eq!(reading.before.reached_app, 1);
    assert_eq!(reading.before.rejected, 1);
    assert_eq!(reading.after.reached_database, 1);
    assert_eq!(reading.after.reached_app, 1);
    assert_eq!(reading.after.rejected, 3);
    assert!(reading.first_harm_after_at.is_some());
    assert!(reading
        .through_after_trace_ids
        .contains(&"tr-after-db".to_string()));
    assert!(reading
        .through_after_trace_ids
        .contains(&"tr-after-app".to_string()));

    let open_changes = read_fix_changes(
        &pool,
        &ch,
        seeded.project_id,
        case_open_pr,
        &[svc_id.to_string()],
        opened_at,
        now,
    )
    .await
    .map_err(|e| format!("read_fix_changes(open) failed: {e:?}"))?;
    assert_eq!(open_changes.pull_requests.len(), 1);
    assert_eq!(
        open_changes.pull_requests[0].state,
        PullRequestState::Open.as_str()
    );
    assert!(
        open_changes.pull_requests[0].deployed_at.is_none(),
        "open PR must not carry deployed_at"
    );

    let shipped_changes = read_fix_changes(
        &pool,
        &ch,
        seeded.project_id,
        case_shipped_pr,
        &[svc_id.to_string()],
        opened_at,
        now,
    )
    .await
    .map_err(|e| format!("read_fix_changes(shipped) failed: {e:?}"))?;
    assert_eq!(shipped_changes.pull_requests.len(), 1);
    assert_eq!(
        shipped_changes.pull_requests[0].state,
        PullRequestState::Merged.as_str()
    );
    assert!(shipped_changes.pull_requests[0].deployed_at.is_some());

    // Run FixRouteStepCheck end-to-end through the runner on both cases.
    let runner = SecurityCaseStepCheckRunner::new(LiveEvidenceDeps {
        pool: pool.clone(),
        service: Arc::clone(&service),
        clickhouse: Some(ch.clone()),
        cache: None,
        clouds: None,
        transport: ScriptedTransport::new(|_| status_json(404, json!({}))),
        encryption_secret: Some(TEST_SECRET.to_string()),
        previous_encryption_secret: None,
    });

    runner
        .check_case_now(seeded.project_id, case_open_pr, now)
        .await?;
    let open_fix_row = sqlx::query(
        r#"SELECT "state", "evidence" FROM "SecurityCaseStepCheck"
           WHERE "securityCaseId" = $1 AND "stepKey" = 'fix:public-app'"#,
    )
    .bind(case_open_pr)
    .fetch_one(&pool)
    .await?;
    assert_eq!(open_fix_row.try_get::<String, _>("state")?, "Not Done");
    let open_fix_ev: Value = open_fix_row.try_get("evidence")?;
    assert_eq!(
        open_fix_ev
            .pointer("/sentence/template")
            .and_then(Value::as_str),
        Some(words::CHECK_FIX_LINKED_PULL_REQUEST_OPEN)
    );

    runner
        .check_case_now(seeded.project_id, case_shipped_pr, now)
        .await?;
    let shipped_fix_row = sqlx::query(
        r#"SELECT "state", "evidence" FROM "SecurityCaseStepCheck"
           WHERE "securityCaseId" = $1 AND "stepKey" = 'fix:public-app'"#,
    )
    .bind(case_shipped_pr)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        shipped_fix_row.try_get::<String, _>("state")?,
        "Not Done",
        "must NOT verify fix while Reached Database attacks still arrive after rollout"
    );
    let shipped_fix_ev: Value = shipped_fix_row.try_get("evidence")?;
    assert_eq!(
        shipped_fix_ev
            .pointer("/data/criterion")
            .and_then(Value::as_str),
        Some("KeptOutOfDatabase")
    );
    Ok(())
}

#[tokio::test]
async fn runner_response_plan_wires_space_separated_playbooks_waiting_runs_and_crowdsec_connected_product(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let service = build_service(&pool).await?;
    let seeded = seed_project_with_statuses(&pool, false).await?;
    let now = Utc::now();
    let opened_at = now - Duration::minutes(30);

    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "version", "projectId", "name", "sigmaRuleYaml", "groupByField",
               "isEnabled", "isRealTime", "evaluationIntervalInMinutes", "matchCountThreshold",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, 'Account Takeover',
               E'title: Account Takeover\nid: 5f2a8d7e-4b3e-46f7-9a4e-444444444444\nlevel: high\ndetection:\n  selection:\n    className: Authentication\n  condition: selection\n',
               'principalUser', true, false, 5, 1, 'System', NOW(), NOW()
           )"#,
    )
    .bind(rule_id)
    .bind(seeded.project_id)
    .execute(&pool)
    .await?;

    let case_id = seed_security_case(
        &pool,
        CaseSeed {
            project_id: seeded.project_id,
            status_id: seeded.open_status_id,
            priority_id: seeded.priority_id,
            number: 50,
            grouping_key: "user:alice@acme.com",
            entities: json!([
                { "type": "User", "value": "alice@acme.com" },
                { "type": "Host", "value": "web-01" }
            ]),
            mitre_tactics: json!([]),
            mitre_techniques: json!([]),
            opened_at,
            next_step_check_at: Some(now - Duration::minutes(1)),
            closed_at: None,
            ai_response_state: None,
        },
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityDetection" (
               "_id", "version", "projectId", "securityCaseId", "title", "severity",
               "source", "fingerprint", "ruleName", "detectionRuleId", "groupValue",
               "eventCount", "fireCount", "firstSeenAt", "lastSeenAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, 'Account Takeover', 'High',
               $4, 'fp-ato-1', 'Account Takeover', $5, 'alice@acme.com',
               2, 1, $6, $6, 'System', $6, $6
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(case_id)
    .bind(SOURCE_DETECTION_RULE)
    .bind(rule_id)
    .bind(opened_at)
    .execute(&pool)
    .await?;

    // Enabled user & host containment playbooks with canonical space-separated actions.
    let user_pb_id = Uuid::new_v4();
    let host_pb_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybook" (
               "_id", "version", "projectId", "name", "isEnabled", "trigger", "steps",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES
               ($1, 1, $3, 'Suspend Okta Account', true, 'Manual', $4, 'System', NOW(), NOW()),
               ($2, 1, $3, 'Contain CrowdStrike Host', true, 'Manual', $5, 'System', NOW(), NOW())"#,
    )
    .bind(user_pb_id)
    .bind(host_pb_id)
    .bind(seeded.project_id)
    .bind(json!([{
        "id": "s1",
        "action": ContainmentAction::SuspendOktaUser.as_str(),
        "config": { "connectionId": Uuid::new_v4() }
    }]))
    .bind(json!([{
        "id": "s2",
        "action": ContainmentAction::ContainCrowdStrikeHost.as_str(),
        "config": { "connectionId": Uuid::new_v4() }
    }]))
    .execute(&pool)
    .await?;

    // Active run in canonical "Waiting for Approval" status for the user playbook.
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" (
               "_id", "version", "projectId", "securityCaseId", "securityPlaybookId",
               "playbookName", "trigger", "status", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, $4,
               'Suspend Okta Account', 'Manual', 'Waiting for Approval', 'System', NOW(), NOW()
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(case_id)
    .bind(user_pb_id)
    .execute(&pool)
    .await?;

    // Second case: Connected Product CrowdSec own-address ban.
    let own_ip = "198.51.100.99";
    let cs_case_id = seed_security_case(
        &pool,
        CaseSeed {
            project_id: seeded.project_id,
            status_id: seeded.open_status_id,
            priority_id: seeded.priority_id,
            number: 51,
            grouping_key: "crowdsec:own-ip",
            entities: json!([{ "type": "IP Address", "value": own_ip }]),
            mitre_tactics: json!([]),
            mitre_techniques: json!([]),
            opened_at,
            next_step_check_at: Some(now - Duration::minutes(1)),
            closed_at: None,
            ai_response_state: None,
        },
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityDetection" (
               "_id", "version", "projectId", "securityCaseId", "title", "severity",
               "source", "fingerprint", "ruleName", "groupValue",
               "eventCount", "fireCount", "firstSeenAt", "lastSeenAt",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, $5, 'High',
               $4, 'fp-cs-own-1', $5, $6,
               1, 1, $7, $7, 'System', $7, $7
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(cs_case_id)
    .bind(SOURCE_CONNECTED_PRODUCT)
    .bind(CROWDSEC_OWN_ADDRESS_RULE_NAME)
    .bind(own_ip)
    .bind(opened_at)
    .execute(&pool)
    .await?;

    let captured_plans: Arc<Mutex<BTreeMap<Uuid, ResponsePlan>>> =
        Arc::new(Mutex::new(BTreeMap::new()));
    let capture_clone = Arc::clone(&captured_plans);
    let live_deps = LiveEvidenceDeps {
        pool: pool.clone(),
        service: Arc::clone(&service),
        clickhouse: None,
        cache: None,
        clouds: None,
        transport: ScriptedTransport::new(|_| status_json(404, json!({}))),
        encryption_secret: Some(TEST_SECRET.to_string()),
        previous_encryption_secret: None,
    };
    let deps_for_factory = live_deps.clone();
    let runner = SecurityCaseStepCheckRunner::new(live_deps).with_evidence_factory(Arc::new(
        move |step_case| {
            capture_clone
                .lock()
                .insert(step_case.security_case_id, step_case.plan.clone());
            Arc::new(LiveStepCheckEvidence::new(
                deps_for_factory.clone(),
                step_case.clone(),
                now,
            )) as Arc<dyn StepCheckEvidence>
        },
    ));

    runner
        .check_case_now(seeded.project_id, case_id, now)
        .await?;
    runner
        .check_case_now(seeded.project_id, cs_case_id, now)
        .await?;

    let plans = captured_plans.lock();
    let ato_plan = plans.get(&case_id).ok_or("missing captured ATO plan")?;
    assert!(
        ato_plan
            .steps
            .iter()
            .any(|s| s.key == format!("confirm:false-positive:{rule_id}")
                && s.action
                    .as_ref()
                    .is_some_and(|a| a.kind == ResponseActionKind::AddRuleException)),
        "expected false-positive rule exception step for Detection Rule source"
    );
    let user_step = ato_plan
        .steps
        .iter()
        .find(|s| s.key == "contain:user:alice@acme.com")
        .ok_or("missing user contain step")?;
    assert!(!user_step.is_outside_oneuptime);
    assert!(
        user_step.action.is_none(),
        "Waiting for Approval run must hide RunPlaybook button"
    );
    assert!(user_step.detail.is_some());

    let host_step = ato_plan
        .steps
        .iter()
        .find(|s| s.key == "contain:host:web-01")
        .ok_or("missing host contain step")?;
    assert_eq!(
        host_step
            .action
            .as_ref()
            .and_then(|a| a.playbook_id.as_deref()),
        Some(host_pb_id.to_string().as_str())
    );

    let cs_plan = plans
        .get(&cs_case_id)
        .ok_or("missing captured CrowdSec plan")?;
    assert!(
        cs_plan
            .steps
            .iter()
            .any(|s| s.key == format!("contain:lift-crowdsec-ban:{own_ip}")),
        "expected lift-crowdsec-ban step for Connected Product detection"
    );
    assert!(
        !cs_plan
            .steps
            .iter()
            .any(|s| s.key == format!("contain:block-ip:{own_ip}")),
        "own IP banned by CrowdSec must not be offered as contain:block-ip"
    );
    Ok(())
}
