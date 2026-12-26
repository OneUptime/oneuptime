//! Live PostgreSQL, ClickHouse, and mock code-host HTTP integration tests for Issue #14466:
//!   1. `InsightPriorityRanker` (all 7 real signals + per-scan cap + missing-signal neutrality)
//!   2. `InsightCorrelator` (1-hop Service Map episodes, primary promotion, open-insight refresh,
//!      duplicate triage suppression, fail-safe sibling promotion when primary is cooldown-suppressed)
//!   3. `ChangeRollback` + `DeployRegressionResponder` (Kubernetes rollout undo proposal, dedupe,
//!      refusal on later deploy)
//!   4. `DeployRegressionResponder` (non-K8s GitLab compare/PR resolution, PR comments with private
//!      Review vs public Link-only privacy contract, open-PR cap enforcement, opt-in auto-queued
//!      Git revert `CodeFix` `AIRun`)
//!   5. `POST /api/ai-insight/deploy-regression-revert` live HTTP route (auth/permissions, product
//!      switch, validation refusals, real `AIRun` creation, idempotent dedupe, hidden-task privacy)

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, Method, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt as _;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::insight_scan::change_rollback::{
    propose_kubernetes_rollback, KubernetesRollbackProposalStatus,
};
use ou_ai::insight_scan::deploy_regression_responder::respond_to_deploy_regression;
use ou_ai::insight_scan::priority_ranker::rank_candidates_for_scan;
use ou_ai::insight_scan::set_apart::SetApart;
use ou_ai::insight_scan::store::upsert_candidates;
use ou_ai::insight_scan::turns::StillFound;
use ou_ai::insight_scan::{InsightCandidate, InsightScanner};
use ou_ai::insight_triage::start_waiting_triages;
use ou_ai::investigation_start::InvestigationStarter;
use ou_ai::pipelines::{build_app_pipelines_router, AiState};
use ou_ai::store::pg::PgAiStore;
use ou_ai::store::PgAiPipelinesStore;
use ou_ai::usage::AiUsage;
use ou_ai::{AiLogRequest, AiLogResponse, LLMProviderConfig, LlmType, ProjectLlm};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::{AtomicCacheBackend, LocalCacheBackend};
use ou_code_host::hosts::http::UnguardedTransportForTests;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const ENCRYPTION_SECRET: &str = "test-encryption-secret-for-14466-live";
const JWT_SECRET: &str = "test-jwt-secret-for-14466-live";
const RUNNER_KEY: &str = "runner-key-14466-0123456789abcdef";

fn ch_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

fn ndjson(rows: &[Value]) -> String {
    let mut out = String::new();
    for row in rows {
        out.push_str(&row.to_string());
        out.push('\n');
    }
    out
}

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

fn products(pool: &PgPool, starting_value: &str) -> ServerProducts {
    ServerProducts::new(pg_service(pool), starting_value, false)
}

#[derive(Debug, Default)]
struct AiOn;

#[async_trait]
impl ProjectLlm for AiOn {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData(
            "no model is called in this test".to_string(),
        ))
    }
}

async fn seed_project(pool: &PgPool, enable_insight_fix_tasks: bool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug",
               "enableAi", "enableAiInsights", "enableInsightFixTasks",
               "aiCurrentBalanceInUSDCents"
           ) VALUES ($1, 1, 'Insights 14466', $2, TRUE, TRUE, $3, 10000)"#,
    )
    .bind(id)
    .bind(format!("insights-14466-{id}"))
    .bind(enable_insight_fix_tasks)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_service(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    tier: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "serviceTier")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("{name}-{id}"))
    .bind(tier)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_inventory_service(
    pool: &PgPool,
    project_id: Uuid,
    service_id: Uuid,
    entity_key: &str,
    display_name: &str,
) -> Result<(), sqlx::Error> {
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "InventoryItem" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "entityType", "entityKey", "displayName",
               "identifyingAttributes", "descriptiveAttributes",
               "resourceType", "resourceId", "labels",
               "source", "firstSeenAt", "lastSeenAt", "coarseLastSeenAt",
               "isArchived", "createdByActorType"
           ) VALUES (
               $1, $6, $6, 1, $2,
               'service', $3, $4,
               '{}'::jsonb, '{}'::jsonb,
               'Service', $5, '[]'::jsonb,
               'discovered', $6, $6, $6,
               FALSE, 'System'
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(entity_key)
    .bind(display_name)
    .bind(service_id)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_depends_on_edge(
    pool: &PgPool,
    project_id: Uuid,
    from_key: &str,
    to_key: &str,
) -> Result<(), sqlx::Error> {
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "InventoryItemRelationship" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "fromEntityKey", "toEntityKey", "relationshipType",
               "source", "firstSeenAt", "lastSeenAt", "coarseLastSeenAt",
               "createdByActorType"
           ) VALUES (
               $1, $5, $5, 1, $2,
               $3, $4, 'depends-on',
               'discovered', $5, $5, $5,
               'System'
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(from_key)
    .bind(to_key)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_llm_and_runner(pool: &PgPool, project_id: Uuid) -> Result<(Uuid, Uuid), sqlx::Error> {
    let llm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (
               "_id", "version", "projectId", "name", "slug", "llmType", "modelName", "isDefault"
           ) VALUES ($1, 1, $2, 'Project Model', $3, 'OpenAI', 'gpt-4o-mini', TRUE)"#,
    )
    .bind(llm_id)
    .bind(project_id)
    .bind(format!("llm-{llm_id}"))
    .execute(pool)
    .await?;

    let runner_id = Uuid::new_v4();
    let encrypted_key = ou_crypto::encrypt(RUNNER_KEY, ENCRYPTION_SECRET);
    sqlx::query(
        r#"INSERT INTO "Runner" (
               "_id", "version", "projectId", "name", "slug", "key",
               "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive"
           ) VALUES ($1, 1, $2, 'CI Runner', $3, $4, FALSE, FALSE, TRUE, TRUE, NOW())"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("runner-{runner_id}"))
    .bind(encrypted_key)
    .execute(pool)
    .await?;

    Ok((llm_id, runner_id))
}

fn build_code_task_state(
    pool: &PgPool,
    clickhouse: Option<ClickHouseClient>,
    auth: Arc<InMemoryAuthResolver>,
    cache: Arc<dyn AtomicCacheBackend>,
    with_unguarded_hosts: bool,
) -> Arc<CodeTaskApiState> {
    let service = pg_service(pool);
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let usage = AiUsage::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(
        ai_store.clone(),
        RechargeGuard::without_valkey(),
        false,
        None,
    );
    let mut state = CodeTaskApiState::new(
        auth,
        Arc::clone(&service),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    )
    .with_server_products(products(pool, ""))
    .with_try_again_counters(cache)
    .with_dashboard_url("https://oneuptime.test/dashboard".to_string());
    if let Some(ch) = clickhouse {
        state = state.with_clickhouse(ch);
    }
    if with_unguarded_hosts {
        state = state.with_code_hosts(CodeHosts::new(
            Arc::clone(&service),
            Arc::new(UnguardedTransportForTests),
        ));
    }
    Arc::new(state)
}

#[allow(clippy::too_many_arguments)]
async fn seed_gitlab_repo(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    runner_id: Uuid,
    host_url: &str,
    org: &str,
    repo: &str,
    production_review_enabled: bool,
    max_open_prs: Option<i32>,
) -> Result<Uuid, Box<dyn std::error::Error + Send + Sync>> {
    let conn_id = Uuid::new_v4();
    let conn_row: Map<String, Value> = json!({
        "_id": conn_id.to_string(),
        "projectId": project_id.to_string(),
        "provider": "GitLab",
        "hostUrl": host_url,
        "accountLogin": "oneuptime-bot",
        "credentials": json!({ "token": "glpat-deploy-regression-test", "username": "oneuptime-bot" }).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let conn_table = ou_db_pg::metadata::find_table("CodeRepositoryConnection")
        .ok_or("CodeRepositoryConnection table metadata missing")?;
    service
        .create(conn_table, conn_row, &InteractionProps::root(), Vec::new())
        .await?;

    let repo_id = Uuid::new_v4();
    let repo_row: Map<String, Value> = json!({
        "_id": repo_id.to_string(),
        "projectId": project_id.to_string(),
        "name": repo,
        "slug": format!("{repo}-{repo_id}"),
        "repositoryHostedAt": "GitLab",
        "organizationName": org,
        "repositoryName": repo,
        "mainBranchName": "main",
        "codeRepositoryConnectionId": conn_id.to_string(),
        "runnerId": runner_id.to_string(),
        "isProductionReviewEnabled": production_review_enabled,
        "productionReviewPullRequestContent": "Review",
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let repo_table =
        ou_db_pg::metadata::find_table("CodeRepository").ok_or("CodeRepository table missing")?;
    service
        .create(repo_table, repo_row, &InteractionProps::root(), Vec::new())
        .await?;

    if let Some(limit) = max_open_prs {
        sqlx::query(
            r#"UPDATE "CodeRepository" SET "maxOpenFixPullRequests" = $2 WHERE "_id" = $1"#,
        )
        .bind(repo_id)
        .bind(limit)
        .execute(pool)
        .await?;
    }

    Ok(repo_id)
}

#[allow(clippy::too_many_arguments)]
async fn seed_deploy_regression_insight(
    pool: &PgPool,
    project_id: Uuid,
    service_id: Uuid,
    service_name: &str,
    change_id: &str,
    change_time: DateTime<Utc>,
    status: &str,
    commit_sha_in_evidence: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let insight_id = Uuid::new_v4();
    let mut deploy_ev = json!({
        "serviceId": service_id.to_string(),
        "changeId": change_id,
        "changeTitle": format!("Deploy {service_name} v2.4.1"),
        "changeTime": change_time.to_rfc3339(),
        "version": "v2.4.1",
        "previousVersion": "v2.4.0",
        "environment": "production",
        "reasons": ["Error rate increased from 0.2% to 18.5%"],
        "before": {
            "spanCount": 600,
            "errorSpanCount": 1,
            "p99Ms": 80.0,
            "exceptionCount": 0,
            "durationMinutes": 30
        },
        "after": {
            "spanCount": 600,
            "errorSpanCount": 111,
            "p99Ms": 420.0,
            "exceptionCount": 42,
            "durationMinutes": 30
        },
        "newExceptionTypes": [{ "exceptionType": "TypeError", "occurrenceCount": 42 }],
    });
    if let (Some(obj), Some(sha)) = (deploy_ev.as_object_mut(), commit_sha_in_evidence) {
        obj.insert(
            "response".to_string(),
            json!({
                "respondedAt": change_time.to_rfc3339(),
                "commitSha": sha,
            }),
        );
    }

    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "version", "projectId", "insightType", "status", "severity",
               "fingerprint", "title", "detailMarkdown", "evidence",
               "telemetryServiceId", "serviceName", "occurrenceCount",
               "firstSeenAt", "lastSeenAt", "createdByActorType"
           ) VALUES (
               $1, 1, $2, 'DeployRegression', $3, 'High',
               $4, $5, 'Regressed after deploy', $6,
               $7, $8, 1,
               NOW(), NOW(), 'System'
           )"#,
    )
    .bind(insight_id)
    .bind(project_id)
    .bind(status)
    .bind(format!("deploy-regression:{change_id}"))
    .bind(format!(
        "{service_name} got worse right after deploying v2.4.1"
    ))
    .bind(json!({ "deployRegression": deploy_ev }))
    .bind(service_id)
    .bind(service_name)
    .execute(pool)
    .await?;

    Ok(insight_id)
}

fn candidate(
    insight_type: &'static str,
    severity: &'static str,
    fingerprint: &str,
    title: &str,
    service_id: Uuid,
    service_name: &str,
    evidence: Value,
) -> InsightCandidate {
    InsightCandidate {
        insight_type,
        severity,
        fingerprint: fingerprint.to_string(),
        title: title.to_string(),
        detail_markdown: title.to_string(),
        evidence,
        resource_id: None,
        telemetry_service_id: Some(service_id),
        service_name: Some(service_name.to_string()),
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: None,
    }
}

/// 1. `InsightPriorityRanker`: verifies all 7 real Postgres + ClickHouse signals, missing-signal
/// neutrality, ignored paused SLOs & scrub placeholders, and that the per-scan cap keeps the
/// highest-impact findings rather than arbitrary input order.
#[tokio::test]
async fn priority_ranker_keeps_highest_impact_findings_under_cap_with_all_real_signals(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, false).await?;
    let now = Utc::now();

    // Seed 12 services: 10 low-tier workers + 1 Tier 2 orders + 1 Tier 1 payments.
    let mut worker_services = Vec::new();
    for i in 1..=10_u32 {
        let name = format!("worker-{i:02}");
        let id = seed_service(&pool, project_id, &name, Some("Tier 4 (Low)")).await?;
        worker_services.push((id, name));
    }
    let orders_id = seed_service(&pool, project_id, "orders", Some("Tier 2 (High)")).await?;
    let payments_id =
        seed_service(&pool, project_id, "payments", Some("Tier 1 (Critical)")).await?;

    // Service Map blast radius: 3 callers -> payments -> 1 callee (4 connected services),
    // and 1 caller -> orders.
    seed_inventory_service(&pool, project_id, payments_id, "svc:payments", "payments").await?;
    seed_inventory_service(&pool, project_id, orders_id, "svc:orders", "orders").await?;
    for (idx, (wid, wname)) in worker_services.iter().take(4).enumerate() {
        let key = format!("svc:{wname}");
        seed_inventory_service(&pool, project_id, *wid, &key, wname).await?;
        if idx < 3 {
            seed_depends_on_edge(&pool, project_id, &key, "svc:payments").await?;
        } else {
            seed_depends_on_edge(&pool, project_id, "svc:payments", &key).await?;
            seed_depends_on_edge(&pool, project_id, &key, "svc:orders").await?;
        }
    }

    // SLOs for payments:
    //   - Direct SLO: burn rate 6.0 (AtRisk)
    //   - Monitor SLO: burn rate 9.0 (Breached) -> must win max burn rate = 9.0!
    //   - Paused SLO: burn rate 50.0 (Paused) -> MUST be ignored!
    let direct_slo_id = Uuid::new_v4();
    let monitor_slo_id = Uuid::new_v4();
    let paused_slo_id = Uuid::new_v4();
    let monitor_status_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
               "_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority"
           ) VALUES ($1, 1, $2, 'Operational', $3, '#00ff00', TRUE, 1)"#,
    )
    .bind(monitor_status_id)
    .bind(project_id)
    .bind(format!("op-{monitor_status_id}"))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId"
           ) VALUES ($1, 1, $2, 'Payments API', $3, 'API', $4)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{monitor_id}"))
    .bind(monitor_status_id)
    .execute(&pool)
    .await?;

    sqlx::query(r#"INSERT INTO "MonitorService" ("monitorId", "serviceId") VALUES ($1, $2)"#)
        .bind(monitor_id)
        .bind(payments_id)
        .execute(&pool)
        .await?;

    for (slo_id, name, burn, rem, status) in [
        (
            direct_slo_id,
            "Direct Payments SLO",
            6.0_f64,
            15.0_f64,
            "At Risk",
        ),
        (
            monitor_slo_id,
            "Monitor Payments SLO",
            9.0_f64,
            0.0_f64,
            "Budget Exhausted",
        ),
        (
            paused_slo_id,
            "Paused Payments SLO",
            50.0_f64,
            0.0_f64,
            "Paused",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective" (
                   "_id", "version", "projectId", "name", "slug", "targetPercentage",
                   "isEnabled", "isArchived", "currentBurnRate",
                   "errorBudgetRemainingPercentage", "sloStatus"
               ) VALUES ($1, 1, $2, $3, $4, 99.9, TRUE, FALSE, $5, $6, $7)"#,
        )
        .bind(slo_id)
        .bind(project_id)
        .bind(name)
        .bind(format!("slo-{slo_id}"))
        .bind(burn)
        .bind(rem)
        .bind(status)
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId")
           VALUES ($1, $3), ($2, $3)"#,
    )
    .bind(direct_slo_id)
    .bind(paused_slo_id)
    .bind(payments_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
           VALUES ($1, $2)"#,
    )
    .bind(monitor_slo_id)
    .bind(monitor_id)
    .execute(&pool)
    .await?;

    // Seed TelemetryException for payments + a merged child exception so we verify both
    // merged-fingerprint aggregation AND scrub-placeholder filtering ([REDACTED], ***, duplicateOf)
    // AND hashed-user counting ([HASHED:...]).
    let payments_exc_id = Uuid::new_v4();
    let payments_merged_exc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "version", "projectId", "primaryEntityId",
               "message", "exceptionType", "stackTrace", "fingerprint",
               "occuranceCount", "firstSeenAt", "lastSeenAt", "mergedIntoTelemetryExceptionId"
           ) VALUES
               ($1, 1, $3, $4, 'boom', 'TypeError', 'at pay()', 'fp-payments', 199, NOW(), NOW(), NULL),
               ($2, 1, $3, $4, 'boom merged', 'TypeError', 'at pay()', 'fp-payments-merged', 1, NOW(), NOW(), $1)"#,
    )
    .bind(payments_exc_id)
    .bind(payments_merged_exc_id)
    .bind(project_id)
    .bind(payments_id)
    .execute(&pool)
    .await?;

    // ClickHouse ExceptionItemV3: 199 distinct real users on fp-payments + 1 hashed user on
    // fp-payments-merged = 200 total, plus scrub placeholders ([REDACTED], ***) and duplicateOf
    // rows that MUST be excluded.
    let mut exc_rows = Vec::new();
    for u in 0..199_u32 {
        exc_rows.push(json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": payments_id.to_string(),
            "primaryEntityType": "Service",
            "time": ch_time(now - Duration::minutes(15)),
            "timeUnixNano": (now - Duration::minutes(15)).timestamp_nanos_opt().unwrap_or(0).max(0) as u64,
            "userId": format!("user-{u}"),
            "duplicateOf": "",
            "fingerprint": "fp-payments",
            "sessionId": "",
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": now.format("%Y-%m-%d %H:%M:%S").to_string(),
        }));
    }
    exc_rows.push(json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project_id.to_string(),
        "primaryEntityId": payments_id.to_string(),
        "primaryEntityType": "Service",
        "time": ch_time(now - Duration::minutes(12)),
        "timeUnixNano": (now - Duration::minutes(12)).timestamp_nanos_opt().unwrap_or(0).max(0) as u64,
        "userId": "[HASHED:0123456789abcdef]",
        "duplicateOf": "",
        "fingerprint": "fp-payments-merged",
        "sessionId": "",
        "serviceEntityKey": "",
        "hostEntityKey": "",
        "k8sPodEntityKey": "",
        "k8sNodeEntityKey": "",
        "k8sClusterEntityKey": "",
        "containerEntityKey": "",
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": now.format("%Y-%m-%d %H:%M:%S").to_string(),
    }));
    for (bad_user, dup_of) in [
        ("[REDACTED]", ""),
        ("***", ""),
        ("user-dup-999", "parent-id"),
    ] {
        exc_rows.push(json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": payments_id.to_string(),
            "primaryEntityType": "Service",
            "time": ch_time(now - Duration::minutes(10)),
            "timeUnixNano": (now - Duration::minutes(10)).timestamp_nanos_opt().unwrap_or(0).max(0) as u64,
            "userId": bad_user,
            "duplicateOf": dup_of,
            "fingerprint": "fp-payments",
            "sessionId": "",
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": now.format("%Y-%m-%d %H:%M:%S").to_string(),
        }));
    }
    clickhouse
        .insert_json_each_row_bytes("ExceptionItemV3", ndjson(&exc_rows).as_bytes())
        .await?;

    // RUM application matched by service name "payments" + RumProductAnalyticsSessionV1 sessions
    // showing high frustration (50% frustrated) and conversion drop (baseline 80% -> recent 20%).
    let rum_app_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug", "appIdentifier")
           VALUES ($1, 1, $2, 'payments', $3, $3)"#,
    )
    .bind(rum_app_id)
    .bind(project_id)
    .bind(format!("payments-rum-{rum_app_id}"))
    .execute(&pool)
    .await?;

    let mut rum_sessions = Vec::new();
    for i in 0..30_i64 {
        let start = now - Duration::hours(48) + Duration::minutes(i);
        rum_sessions.push(json!({
            "projectId": project_id.to_string(),
            "rumApplicationId": rum_app_id.to_string(),
            "startTime": ch_time(start),
            "sessionId": format!("base-{i}"),
            "endTime": ch_time(start + Duration::minutes(2)),
            "durationMs": 120_000,
            "pageCount": if i < 24 { 4 } else { 1 },
            "errorCount": 0,
            "frustrationCount": 0,
            "identifiedUserKey": "",
            "visitorId": format!("v-base-{i}"),
            "deviceType": "desktop",
            "browserName": "Chrome",
            "osName": "Linux",
            "countryCode": "US",
            "appVersion": "1.0.0",
            "entryPage": "/pay",
            "pages": ["/pay"],
            "isFinalized": true,
            "replayRetentionDate": "2099-01-01 00:00:00",
        }));
    }
    for i in 0..20_i64 {
        let start = now - Duration::minutes(40) + Duration::minutes(i);
        rum_sessions.push(json!({
            "projectId": project_id.to_string(),
            "rumApplicationId": rum_app_id.to_string(),
            "startTime": ch_time(start),
            "sessionId": format!("recent-{i}"),
            "endTime": ch_time(start + Duration::minutes(1)),
            "durationMs": 60_000,
            "pageCount": if i < 4 { 3 } else { 1 },
            "errorCount": if i < 10 { 2 } else { 0 },
            "frustrationCount": if i < 10 { 3 } else { 0 },
            "identifiedUserKey": "",
            "visitorId": format!("v-recent-{i}"),
            "deviceType": "desktop",
            "browserName": "Chrome",
            "osName": "Linux",
            "countryCode": "US",
            "appVersion": "1.0.1",
            "entryPage": "/pay",
            "pages": ["/pay"],
            "isFinalized": true,
            "replayRetentionDate": "2099-01-01 00:00:00",
        }));
    }
    clickhouse
        .insert_json_each_row_bytes(
            "RumProductAnalyticsSessionV1",
            ndjson(&rum_sessions).as_bytes(),
        )
        .await?;

    // FinOps CloudAccount cost anomaly mentioning "payments" ($600/day increase).
    let account_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" (
               "_id", "version", "projectId", "name", "accountId", "provider", "costSummary"
           ) VALUES ($1, 1, $2, 'Prod AWS', '123456789012', 'AWS', $3)"#,
    )
    .bind(account_id)
    .bind(project_id)
    .bind(json!({
        "currency": "USD",
        "anomalies": [{
            "service": "payments",
            "day": now.format("%Y-%m-%d").to_string(),
            "amount": 1000.0,
            "usual": 400.0
        }]
    }))
    .execute(&pool)
    .await?;

    // Build 12 candidates (> cap of 10), putting low-impact workers FIRST and high-impact
    // payments + orders LAST to prove the ranker reorders before applying the per-scan cap!
    let mut candidates = Vec::new();
    for (wid, wname) in &worker_services {
        candidates.push(candidate(
            "ErrorLogSpike",
            "Low",
            &format!("fp:{wname}"),
            &format!("Minor error spike in {wname}"),
            *wid,
            wname,
            json!({}),
        ));
    }
    candidates.push(candidate(
        "NewException",
        "Medium",
        "fp:orders",
        "New exception in orders",
        orders_id,
        "orders",
        json!({}),
    ));
    let mut payments_candidate = candidate(
        "DeployRegression",
        "High",
        "fp:payments",
        "Payments regressed after deploy",
        payments_id,
        "payments",
        json!({}),
    );
    payments_candidate.telemetry_exception_id = Some(payments_exc_id);
    candidates.push(payments_candidate);

    let nothing_apart = SetApart::default();
    let ranked = rank_candidates_for_scan(
        &pool,
        Some(&clickhouse),
        project_id,
        &candidates,
        now,
        &nothing_apart,
    )
    .await;
    assert_eq!(ranked.len(), 12);
    assert_eq!(ranked[0].fingerprint, "fp:payments");
    assert_eq!(ranked[1].fingerprint, "fp:orders");

    let pay_priority = &ranked[0].evidence["impactPriority"];
    assert_eq!(pay_priority["band"], json!("Critical"), "{pay_priority}");
    assert_eq!(pay_priority["serviceTier"], json!("Tier 1 (Critical)"));
    assert_eq!(pay_priority["sloBurnRate"], json!(9.0));
    assert_eq!(pay_priority["connectedServiceCount"], json!(4));
    assert_eq!(pay_priority["affectedUsers"], json!(200));
    assert_eq!(pay_priority["dailyCostIncreaseUsd"], json!(600.0));
    assert_eq!(pay_priority["rumFrustratedSessionRatePercent"], json!(50.0));
    assert!(
        pay_priority["explanation"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "{pay_priority}"
    );

    // What is set apart from somebody counts for the order, and is not told (#18873): the SLO
    // that burns fastest, the application, the account and one of the four connected services.
    let neighbour = worker_services[0].0;
    let set_apart =
        SetApart::of([monitor_slo_id, rum_app_id, account_id, neighbour].map(|id| id.to_string()));
    let told = rank_candidates_for_scan(
        &pool,
        Some(&clickhouse),
        project_id,
        &candidates,
        now,
        &set_apart,
    )
    .await;
    let order = |ranked: &[InsightCandidate]| -> Vec<String> {
        ranked.iter().map(|it| it.fingerprint.clone()).collect()
    };
    assert_eq!(order(&told), order(&ranked));
    let told = &told[0].evidence["impactPriority"];
    assert_eq!(told["serviceTier"], json!("Tier 1 (Critical)"));
    assert_eq!(told["affectedUsers"], json!(200));
    assert_eq!(told["sloBurnRate"], json!(6.0));
    assert_eq!(told["connectedServiceCount"], json!(3));
    for key in [
        "dailyCostIncreaseUsd",
        "costIncreasePercent",
        "rumFrustratedSessionRatePercent",
        "rumConversionDropPercent",
    ] {
        assert!(told.get(key).is_none(), "{key}: {told}");
    }
    assert_ne!(told["score"], pay_priority["score"]);

    // Missing-signal neutrality: orders had no non-empty userIds, so affectedUsers must be omitted.
    let orders_priority = &ranked[1].evidence["impactPriority"];
    assert!(
        orders_priority.get("affectedUsers").is_none(),
        "missing userId must stay omitted, not 0: {orders_priority}"
    );

    // Upsert all 12 ranked candidates: per-scan cap (10) drops 2 lowest-tier workers and keeps
    // both payments and orders!
    let upsert = upsert_candidates(&pool, project_id, &ranked, now, &nothing_apart).await;
    assert_eq!(upsert.created.len(), 10, "{upsert:?}");
    assert_eq!(upsert.dropped_by_cap, 2, "{upsert:?}");

    let stored_fps: Vec<String> = sqlx::query_scalar(
        r#"SELECT "fingerprint" FROM "AIInsight" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert!(stored_fps.contains(&"fp:payments".to_string()));
    assert!(stored_fps.contains(&"fp:orders".to_string()));
    assert_eq!(stored_fps.len(), 10);

    // Project-wide missing-signal neutrality: when a project's exceptions carry NO userIds,
    // `affectedUsers` MUST be omitted rather than recorded as 0.
    let quiet_project_id = seed_project(&pool, false).await?;
    let quiet_svc_id =
        seed_service(&pool, quiet_project_id, "quiet-api", Some("Tier 2 (High)")).await?;
    let quiet_exc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "version", "projectId", "primaryEntityId",
               "message", "exceptionType", "stackTrace", "fingerprint",
               "occuranceCount", "firstSeenAt", "lastSeenAt"
           ) VALUES ($1, 1, $2, $3, 'err', 'Error', 'at f()', 'fp-quiet', 3, NOW(), NOW())"#,
    )
    .bind(quiet_exc_id)
    .bind(quiet_project_id)
    .bind(quiet_svc_id)
    .execute(&pool)
    .await?;
    clickhouse
        .insert_json_each_row_bytes(
            "ExceptionItemV3",
            ndjson(&[json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": quiet_project_id.to_string(),
                "primaryEntityId": quiet_svc_id.to_string(),
                "primaryEntityType": "Service",
                "time": ch_time(now - Duration::minutes(10)),
                "timeUnixNano": (now - Duration::minutes(10)).timestamp_nanos_opt().unwrap_or(0).max(0) as u64,
                "userId": "",
                "duplicateOf": "",
                "fingerprint": "fp-quiet",
                "sessionId": "",
                "serviceEntityKey": "",
                "hostEntityKey": "",
                "k8sPodEntityKey": "",
                "k8sNodeEntityKey": "",
                "k8sClusterEntityKey": "",
                "containerEntityKey": "",
                "retentionDate": "2099-01-01 00:00:00",
                "createdAt": now.format("%Y-%m-%d %H:%M:%S").to_string(),
            })])
            .as_bytes(),
        )
        .await?;
    let mut quiet_candidate = candidate(
        "NewException",
        "Medium",
        "fp:quiet",
        "Quiet exception",
        quiet_svc_id,
        "quiet-api",
        json!({}),
    );
    quiet_candidate.telemetry_exception_id = Some(quiet_exc_id);
    let quiet_ranked = rank_candidates_for_scan(
        &pool,
        Some(&clickhouse),
        quiet_project_id,
        &[quiet_candidate],
        now,
        &nothing_apart,
    )
    .await;
    assert!(
        quiet_ranked[0].evidence["impactPriority"]
            .get("affectedUsers")
            .is_none(),
        "project without userId instrumentation must keep affectedUsers omitted: {}",
        quiet_ranked[0].evidence["impactPriority"]
    );

    Ok(())
}

/// 2. `InsightCorrelator` in `InsightStore`: verifies 1-hop Service Map episode grouping,
/// primary promotion even when siblings arrive first, open-insight correlation refresh,
/// duplicate triage suppression, and fail-safe sibling promotion on dismissed primary cooldown.
#[tokio::test]
async fn insight_correlator_groups_1_hop_episodes_promotes_primary_refreshes_and_fails_safe_on_cooldown(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, false).await?;
    let now = Utc::now();

    let checkout_id =
        seed_service(&pool, project_id, "checkout", Some("Tier 1 (Critical)")).await?;
    let inventory_id = seed_service(&pool, project_id, "inventory", Some("Tier 2 (High)")).await?;
    let analytics_id = seed_service(&pool, project_id, "analytics", Some("Tier 4 (Low)")).await?;

    // Service Map: checkout depends-on inventory (1-hop); analytics is disconnected.
    seed_inventory_service(&pool, project_id, checkout_id, "svc:checkout", "checkout").await?;
    seed_inventory_service(
        &pool,
        project_id,
        inventory_id,
        "svc:inventory",
        "inventory",
    )
    .await?;
    seed_inventory_service(
        &pool,
        project_id,
        analytics_id,
        "svc:analytics",
        "analytics",
    )
    .await?;
    seed_depends_on_edge(&pool, project_id, "svc:checkout", "svc:inventory").await?;

    // Pass secondary siblings BEFORE the DeployRegression primary!
    let batch_1 = vec![
        candidate(
            "ErrorLogSpike",
            "High",
            "fp:inv-logs",
            "Error log spike in inventory",
            inventory_id,
            "inventory",
            json!({}),
        ),
        candidate(
            "NewException",
            "High",
            "fp:chk-exc",
            "New exception in checkout",
            checkout_id,
            "checkout",
            json!({}),
        ),
        candidate(
            "DeployRegression",
            "High",
            "fp:chk-deploy",
            "Checkout regressed after deploy",
            checkout_id,
            "checkout",
            json!({
                "deployRegression": {
                    "serviceId": checkout_id.to_string(),
                    "changeId": "chg-1",
                    "changeTitle": "Deploy checkout v3.0.0",
                    "changeTime": now.to_rfc3339(),
                    "version": "v3.0.0",
                    "beforeWindowStart": (now - Duration::minutes(30)).to_rfc3339(),
                    "beforeWindowEnd": now.to_rfc3339(),
                    "afterWindowStart": now.to_rfc3339(),
                    "afterWindowEnd": (now + Duration::minutes(30)).to_rfc3339(),
                    "beforeSpanCount": 500,
                    "afterSpanCount": 500,
                    "beforeErrorRatePercent": 0.1,
                    "afterErrorRatePercent": 12.0,
                    "beforeP95DurationMs": 40.0,
                    "afterP95DurationMs": 200.0,
                    "errorRateRegressed": true,
                    "latencyRegressed": true,
                }
            }),
        ),
        candidate(
            "SlowOperation",
            "Medium",
            "fp:ana-slow",
            "Slow operation in analytics",
            analytics_id,
            "analytics",
            json!({}),
        ),
    ];

    let nothing_apart = SetApart::default();
    let res_1 = upsert_candidates(&pool, project_id, &batch_1, now, &nothing_apart).await;
    assert_eq!(res_1.created.len(), 4);
    // Primary MUST be promoted ahead of its siblings in creation order.
    let first_created_fp: String =
        sqlx::query_scalar(r#"SELECT "fingerprint" FROM "AIInsight" WHERE "_id" = $1"#)
            .bind(res_1.created[0])
            .fetch_one(&pool)
            .await?;
    assert_eq!(first_created_fp, "fp:chk-deploy");

    let rows = sqlx::query(
        r#"SELECT "fingerprint", "evidence" FROM "AIInsight"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;

    let mut by_fp = std::collections::HashMap::new();
    for row in rows {
        let fp: String = row.try_get("fingerprint")?;
        let ev: Value = row.try_get("evidence")?;
        by_fp.insert(fp, ev);
    }

    let deploy_corr = &by_fp["fp:chk-deploy"]["correlation"];
    let exc_corr = &by_fp["fp:chk-exc"]["correlation"];
    let logs_corr = &by_fp["fp:inv-logs"]["correlation"];
    let ep_key = deploy_corr["episodeKey"]
        .as_str()
        .ok_or("missing episodeKey on primary")?;
    assert!(ep_key.starts_with("ep-"), "{ep_key}");
    assert_eq!(deploy_corr["isPrimary"], json!(true));
    assert_eq!(deploy_corr["suppressDuplicateFixDispatch"], json!(false));
    assert_eq!(deploy_corr["correlatedCount"], json!(3));

    assert_eq!(exc_corr["episodeKey"], json!(ep_key));
    assert_eq!(exc_corr["isPrimary"], json!(false));
    assert_eq!(exc_corr["suppressDuplicateFixDispatch"], json!(true));
    assert_eq!(exc_corr["primaryFingerprint"], json!("fp:chk-deploy"));

    assert_eq!(logs_corr["episodeKey"], json!(ep_key));
    assert_eq!(logs_corr["isPrimary"], json!(false));
    assert_eq!(logs_corr["suppressDuplicateFixDispatch"], json!(true));
    assert_eq!(logs_corr["primaryFingerprint"], json!("fp:chk-deploy"));

    // Disconnected analytics service has NO correlation metadata.
    assert!(by_fp["fp:ana-slow"].get("correlation").is_none());

    // Part B: Second scan adds a 4th finding in the same episode -> existing open primary's
    // correlation metadata is refreshed in PG to correlatedCount == 4!
    let batch_2 = vec![candidate(
        "TraceLatencyRegression",
        "Medium",
        "fp:chk-lat",
        "Checkout latency regression",
        checkout_id,
        "checkout",
        json!({}),
    )];
    let later = now + Duration::minutes(2);
    let res_2 = upsert_candidates(&pool, project_id, &batch_2, later, &nothing_apart).await;
    assert_eq!(res_2.created.len(), 1);

    let refreshed_primary_ev: Value = sqlx::query_scalar(
        r#"SELECT "evidence" FROM "AIInsight" WHERE "projectId" = $1 AND "fingerprint" = 'fp:chk-deploy'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        refreshed_primary_ev["correlation"]["correlatedCount"],
        json!(4),
        "{refreshed_primary_ev}"
    );

    // Part C: Duplicate triage suppression — start_waiting_triages considers ActionRequired /
    // FixOpened insights and must queue triage ONLY for the primary (fp:chk-deploy) and unrelated
    // solo finding (fp:ana-slow), skipping the 3 correlated secondaries whose
    // `suppressDuplicateFixDispatch` is true!
    sqlx::query(r#"UPDATE "AIInsight" SET "status" = 'ActionRequired' WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let (_llm_id, _runner_id) = seed_llm_and_runner(&pool, project_id).await?;
    let llm = AiOn;
    let starter = InvestigationStarter {
        pool: &pool,
        project_llm: Some(&llm),
        server_products: None,
    };
    let triaged = start_waiting_triages(&starter, project_id, &StillFound::default()).await?;
    assert_eq!(
        triaged, 2,
        "expected only primary + solo finding to be triaged"
    );

    let triaged_fps: Vec<String> = sqlx::query_scalar(
        r#"SELECT "fingerprint" FROM "AIInsight"
           WHERE "projectId" = $1 AND "triageAiRunId" IS NOT NULL"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(triaged_fps.len(), 2, "{triaged_fps:?}");
    assert!(triaged_fps.contains(&"fp:chk-deploy".to_string()));
    assert!(triaged_fps.contains(&"fp:ana-slow".to_string()));

    // Part D: Fail-safe sibling promotion when primary is cooldown-suppressed (dismissed).
    let project_2 = seed_project(&pool, false).await?;
    let svc_2 = seed_service(&pool, project_2, "billing", Some("Tier 1 (Critical)")).await?;
    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "version", "projectId", "insightType", "status", "severity",
               "fingerprint", "title", "detailMarkdown", "evidence",
               "telemetryServiceId", "serviceName", "occurrenceCount",
               "firstSeenAt", "lastSeenAt", "humanVerdictAt", "createdByActorType"
           ) VALUES (
               $1, 1, $2, 'DeployRegression', 'Dismissed', 'High',
               'fp:bill-deploy', 'Dismissed deploy', 'Dismissed', '{}'::jsonb,
               $3, 'billing', 1, NOW() - INTERVAL '1 hour', NOW() - INTERVAL '1 hour',
               NOW() - INTERVAL '30 minutes', 'System'
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_2)
    .bind(svc_2)
    .execute(&pool)
    .await?;

    let cooldown_batch = vec![
        candidate(
            "DeployRegression",
            "High",
            "fp:bill-deploy",
            "Dismissed deploy",
            svc_2,
            "billing",
            json!({}),
        ),
        candidate(
            "NewException",
            "High",
            "fp:bill-exc",
            "Billing exception",
            svc_2,
            "billing",
            json!({}),
        ),
        candidate(
            "ErrorLogSpike",
            "Medium",
            "fp:bill-logs",
            "Billing error logs",
            svc_2,
            "billing",
            json!({}),
        ),
    ];

    let res_cd = upsert_candidates(&pool, project_2, &cooldown_batch, now, &nothing_apart).await;
    assert_eq!(
        res_cd.suppressed, 1,
        "primary should be cooldown-suppressed"
    );
    assert_eq!(res_cd.created.len(), 2);

    let promoted_exc_ev: Value = sqlx::query_scalar(
        r#"SELECT "evidence" FROM "AIInsight" WHERE "projectId" = $1 AND "fingerprint" = 'fp:bill-exc'"#,
    )
    .bind(project_2)
    .fetch_one(&pool)
    .await?;
    let sibling_logs_ev: Value = sqlx::query_scalar(
        r#"SELECT "evidence" FROM "AIInsight" WHERE "projectId" = $1 AND "fingerprint" = 'fp:bill-logs'"#,
    )
    .bind(project_2)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        promoted_exc_ev["correlation"]["isPrimary"],
        json!(true),
        "first live sibling must be promoted when primary is suppressed: {promoted_exc_ev}"
    );
    assert_eq!(
        promoted_exc_ev["correlation"]["suppressDuplicateFixDispatch"],
        json!(false)
    );
    assert_eq!(
        sibling_logs_ev["correlation"]["primaryFingerprint"],
        json!("fp:bill-exc")
    );
    assert_eq!(
        sibling_logs_ev["correlation"]["suppressDuplicateFixDispatch"],
        json!(true)
    );

    Ok(())
}

/// 2b. An insight tells of the others in its episode but for those of a service that is set apart
/// from somebody (#18873), also of the one that leads the fix in place of a dismissed one: the
/// episode keeps one fix.
#[tokio::test]
async fn an_insight_tells_of_its_episode_what_everybody_who_reads_it_may_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, false).await?;
    let payroll = seed_service(&pool, project_id, "payroll", None).await?;
    let shop = seed_service(&pool, project_id, "shop", None).await?;
    seed_inventory_service(&pool, project_id, payroll, "svc:payroll", "payroll").await?;
    seed_inventory_service(&pool, project_id, shop, "svc:shop", "shop").await?;
    seed_depends_on_edge(&pool, project_id, "svc:shop", "svc:payroll").await?;
    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "version", "projectId", "insightType", "status", "severity",
               "fingerprint", "title", "detailMarkdown", "evidence",
               "telemetryServiceId", "serviceName", "occurrenceCount",
               "firstSeenAt", "lastSeenAt", "humanVerdictAt", "createdByActorType"
           ) VALUES (
               $1, 1, $2, 'DeployRegression', 'Dismissed', 'High',
               'fp:payroll-deploy', 'Dismissed deploy', 'Dismissed', '{}'::jsonb,
               $3, 'payroll', 1, NOW() - INTERVAL '1 hour', NOW() - INTERVAL '1 hour',
               NOW() - INTERVAL '30 minutes', 'System'
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(payroll)
    .execute(&pool)
    .await?;

    let of = |insight_type, severity, fingerprint, title, service_id, service_name| {
        candidate(
            insight_type,
            severity,
            fingerprint,
            title,
            service_id,
            service_name,
            json!({}),
        )
    };
    let batch = [
        of(
            "DeployRegression",
            "High",
            "fp:payroll-deploy",
            "Payroll got worse after a deploy",
            payroll,
            "payroll",
        ),
        of(
            "NewException",
            "High",
            "fp:payroll-exc",
            "New exception in payroll",
            payroll,
            "payroll",
        ),
        of(
            "NewException",
            "Medium",
            "fp:shop-exc",
            "New exception in shop",
            shop,
            "shop",
        ),
        of(
            "ErrorLogSpike",
            "Medium",
            "fp:shop-logs",
            "Error log spike in shop",
            shop,
            "shop",
        ),
    ];
    let set_apart = SetApart::of([payroll.to_string()]);
    let filed = upsert_candidates(&pool, project_id, &batch, Utc::now(), &set_apart).await;
    assert_eq!((filed.created.len(), filed.suppressed), (3, 1), "{filed:?}");

    let mut told = std::collections::HashMap::new();
    for fingerprint in ["fp:payroll-exc", "fp:shop-exc", "fp:shop-logs"] {
        let evidence: Value = sqlx::query_scalar(
            r#"SELECT "evidence" FROM "AIInsight" WHERE "projectId" = $1 AND "fingerprint" = $2"#,
        )
        .bind(project_id)
        .bind(fingerprint)
        .fetch_one(&pool)
        .await?;
        told.insert(fingerprint, evidence["correlation"].clone());
    }
    let leading = &told["fp:payroll-exc"];
    assert_eq!(leading["isPrimary"], json!(true), "{leading}");
    assert_eq!(leading["primaryFingerprint"], json!("fp:payroll-exc"));
    assert_eq!(leading["correlatedCount"], json!(4));
    for fingerprint in ["fp:shop-exc", "fp:shop-logs"] {
        let correlation = &told[fingerprint];
        assert!(
            !correlation.to_string().contains("payroll"),
            "{correlation}"
        );
        assert_eq!(correlation["correlatedCount"], json!(2));
        assert_eq!(correlation["correlatedServices"], json!(["shop"]));
        assert_eq!(correlation["primaryFingerprint"], json!("fp:shop-exc"));
        // The fix is the leading insight's.
        assert_eq!(correlation["episodeKey"], leading["episodeKey"]);
        assert_eq!(correlation["isPrimary"], json!(false));
        assert_eq!(correlation["suppressDuplicateFixDispatch"], json!(true));
    }
    Ok(())
}

/// 3. `ChangeRollback` + `DeployRegressionResponder`: proposes deterministic `kubectl rollout undo`
/// in `Suggest` mode (`RequiresApproval`, `wasAutoExecuted = false`), dedupes repeat runs, and
/// refuses when a later non-failed change touched the same Deployment.
#[tokio::test]
async fn deploy_regression_responder_proposes_k8s_rollback_dedupes_and_refuses_later_deploy(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, false).await?;
    let (_llm_id, _runner_id) = seed_llm_and_runner(&pool, project_id).await?;
    let checkout_id =
        seed_service(&pool, project_id, "checkout", Some("Tier 1 (Critical)")).await?;
    let now = Utc::now();
    let deployed = now - Duration::minutes(40);

    // Seed KubernetesCluster + connected in-cluster KubernetesAiAgent with write permission in `prod`.
    // Keep `isAiInvestigationEnabled = FALSE` so the test does not block waiting on an offline
    // agent process to answer a live GitOps `kubectl get deployment` probe.
    let cluster_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" (
               "_id", "version", "projectId", "name", "slug", "clusterIdentifier",
               "isAiInvestigationEnabled", "aiRemediationMode"
           ) VALUES ($1, 1, $2, 'Prod US', $3, 'prod-us', FALSE, 'RequireApproval')"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .bind(format!("prod-us-{cluster_id}"))
    .execute(&pool)
    .await?;

    let agent_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" (
               "_id", "version", "projectId", "kubernetesClusterId",
               "connectionStatus", "lastAliveAt", "agentVersion", "posture"
           ) VALUES ($1, 1, $2, $3, 'connected', NOW(), '18.8.0', $4)"#,
    )
    .bind(agent_id)
    .bind(project_id)
    .bind(cluster_id)
    .bind(json!({
        "clusterIdentifier": "prod-us",
        "inCluster": true,
        "allowWrites": true,
        "writeNamespaces": ["prod"],
        "podNamespace": "oneuptime"
    }))
    .execute(&pool)
    .await?;

    let change_id = Uuid::new_v4().to_string();
    clickhouse
        .insert_json_each_row_bytes(
            "ChangeEventV1",
            ndjson(&[json!({
                "_id": change_id,
                "projectId": project_id.to_string(),
                "primaryEntityId": checkout_id.to_string(),
                "primaryEntityType": "Service",
                "time": ch_time(deployed),
                "eventType": "deployment",
                "title": "Rollout checkout-api v2.4.1",
                "attributes": {
                    "service.version": "v2.4.1",
                    "oneuptime.kubernetes.cluster.id": cluster_id.to_string(),
                    "k8s.namespace.name": "prod",
                    "k8s.deployment.name": "checkout-api",
                },
                "retentionDate": "2099-01-01 00:00:00",
                "createdAt": deployed.format("%Y-%m-%d %H:%M:%S").to_string(),
            })])
            .as_bytes(),
        )
        .await?;

    let insight_id = seed_deploy_regression_insight(
        &pool,
        project_id,
        checkout_id,
        "checkout",
        &change_id,
        deployed,
        "Detected",
        None,
    )
    .await?;

    let res = respond_to_deploy_regression(
        &pool,
        Some(&clickhouse),
        None,
        None,
        project_id,
        insight_id,
        true,
        false,
        now,
    )
    .await;

    let rb = res
        .response
        .as_ref()
        .and_then(|r| r.kubernetes_rollback.as_ref())
        .ok_or("expected kubernetesRollback evidence")?;
    assert_eq!(rb.status, "Proposed", "{rb:?}");
    assert_eq!(
        rb.command.as_deref(),
        Some("kubectl rollout undo deployment/checkout-api -n prod")
    );
    let suggestion_id =
        Uuid::parse_str(rb.suggestion_id.as_deref().ok_or("missing suggestion_id")?)?;
    let ai_run_id = Uuid::parse_str(rb.ai_run_id.as_deref().ok_or("missing ai_run_id")?)?;

    // Verify AutoRemediationSuggestion row in PG.
    let sug_row = sqlx::query(
        r#"SELECT "suggestionType", "status", "executionMode",
                  "kubernetesClusterId", "commandPlan", "aiRunId"
           FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(suggestion_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        sug_row.try_get::<String, _>("suggestionType")?,
        "CommandPlan"
    );
    assert_eq!(sug_row.try_get::<String, _>("status")?, "Suggested");
    assert_eq!(sug_row.try_get::<String, _>("executionMode")?, "Suggest");
    assert_eq!(
        sug_row.try_get::<Uuid, _>("kubernetesClusterId")?,
        cluster_id
    );
    assert_eq!(
        sug_row.try_get::<Option<Uuid>, _>("aiRunId")?,
        Some(ai_run_id)
    );
    let plan: Value = sug_row.try_get("commandPlan")?;
    assert_eq!(
        plan["commands"][0]["command"],
        json!("kubectl rollout undo deployment/checkout-api -n prod")
    );
    assert_eq!(plan["commands"][0]["wasAutoExecuted"], json!(false));
    assert_eq!(
        plan["commands"][0]["policyVerdict"],
        json!("RequiresApproval")
    );

    // Verify AIRun is linked back to the suggestion.
    let run_linked: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "triggeredByAutoRemediationSuggestionId" FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(ai_run_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(run_linked, Some(suggestion_id));

    // Verify evidence persisted onto AIInsight.
    let stored_ev: Value =
        sqlx::query_scalar(r#"SELECT "evidence" FROM "AIInsight" WHERE "_id" = $1"#)
            .bind(insight_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        stored_ev["deployRegression"]["response"]["kubernetesRollback"]["status"],
        json!("Proposed")
    );

    // Second invocation dedupes as AlreadyProposed with no duplicate row!
    let res_dup = respond_to_deploy_regression(
        &pool,
        Some(&clickhouse),
        None,
        None,
        project_id,
        insight_id,
        true,
        false,
        now,
    )
    .await;
    assert_eq!(
        res_dup
            .response
            .as_ref()
            .and_then(|r| r.kubernetes_rollback.as_ref())
            .map(|r| r.status.as_str()),
        Some("AlreadyProposed")
    );
    let sug_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AutoRemediationSuggestion" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(sug_count, 1);

    // Cancel the existing suggestion and insert a LATER rollout touching the same Deployment ->
    // ChangeRollback must refuse to roll back over the newer deployment!
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "status" = 'Cancelled' WHERE "_id" = $1"#,
    )
    .bind(suggestion_id)
    .execute(&pool)
    .await?;

    let later_time = deployed + Duration::minutes(10);
    clickhouse
        .insert_json_each_row_bytes(
            "ChangeEventV1",
            ndjson(&[json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": checkout_id.to_string(),
                "primaryEntityType": "Service",
                "time": ch_time(later_time),
                "eventType": "deployment",
                "title": "Rollout checkout-api v2.4.2",
                "attributes": {
                    "service.version": "v2.4.2",
                    "oneuptime.kubernetes.cluster.id": cluster_id.to_string(),
                    "k8s.namespace.name": "prod",
                    "k8s.deployment.name": "checkout-api",
                },
                "retentionDate": "2099-01-01 00:00:00",
                "createdAt": later_time.format("%Y-%m-%d %H:%M:%S").to_string(),
            })])
            .as_bytes(),
        )
        .await?;

    let refused = propose_kubernetes_rollback(
        &pool,
        Some(&clickhouse),
        None,
        project_id,
        &change_id,
        Some(insight_id),
        Some("Deploy regression"),
        None,
        false,
        now,
    )
    .await
    .map_err(|e| format!("propose_kubernetes_rollback err: {e}"))?;
    assert_eq!(refused.status, KubernetesRollbackProposalStatus::Refused);
    assert!(
        refused
            .refusal
            .as_deref()
            .is_some_and(|r| r.contains("changed again after this change")),
        "{refused:?}"
    );

    Ok(())
}

/// Mock GitLab HTTP server for live DeployRegressionResponder tests.
#[derive(Clone)]
struct MockGitLab {
    is_public: Arc<AtomicBool>,
    posted_notes: Arc<Mutex<Vec<(String, String)>>>,
    head_sha: String,
    pr_url: String,
}

impl MockGitLab {
    fn new(head_sha: &str) -> Self {
        Self {
            is_public: Arc::new(AtomicBool::new(false)),
            posted_notes: Arc::new(Mutex::new(Vec::new())),
            head_sha: head_sha.to_string(),
            pr_url: "https://gitlab.test/acme/checkout/-/merge_requests/42".to_string(),
        }
    }

    async fn serve(&self) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        let router = Router::new()
            .fallback(mock_gitlab_handler)
            .with_state(self.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(format!("http://{addr}"))
    }
}

async fn mock_gitlab_handler(
    State(state): State<MockGitLab>,
    method: Method,
    uri: Uri,
    body: axum::body::Bytes,
) -> Response {
    let path = uri.path();

    // Repository visibility check: GET /api/v4/projects/acme%2Fcheckout
    if method == Method::GET && path.ends_with("/projects/acme%2Fcheckout") {
        let visibility = if state.is_public.load(Ordering::SeqCst) {
            "public"
        } else {
            "private"
        };
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            json!({ "id": 101, "visibility": visibility }).to_string(),
        )
            .into_response();
    }

    // Compare commits: GET /api/v4/projects/.../repository/compare
    if method == Method::GET && path.ends_with("/repository/compare") {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            json!({
                "commits": [{
                    "id": state.head_sha,
                    "title": "Refactor checkout validation",
                    "message": "Refactor checkout validation",
                    "author_name": "Ada",
                    "created_at": "2026-12-20T00:00:00Z"
                }],
                "diffs": [{ "new_path": "src/checkout.ts", "old_path": "src/checkout.ts" }]
            })
            .to_string(),
        )
            .into_response();
    }

    // Merge requests for commit: GET /api/v4/projects/.../repository/commits/{sha}/merge_requests
    if method == Method::GET && path.ends_with("/merge_requests") && path.contains("/commits/") {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            json!([{
                "iid": 42,
                "title": "Refactor checkout validation",
                "author": { "username": "ada" },
                "merged_at": "2026-12-20T00:00:00Z",
                "web_url": state.pr_url
            }])
            .to_string(),
        )
            .into_response();
    }

    // List notes: GET /api/v4/projects/.../merge_requests/42/notes
    if method == Method::GET && path.ends_with("/merge_requests/42/notes") {
        let existing: Vec<Value> = state
            .posted_notes
            .lock()
            .iter()
            .enumerate()
            .map(|(idx, (_, text))| json!({ "id": 9000 + idx, "body": text }))
            .collect();
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            Value::Array(existing).to_string(),
        )
            .into_response();
    }

    // Post note: POST /api/v4/projects/.../merge_requests/42/notes
    if method == Method::POST && path.ends_with("/merge_requests/42/notes") {
        let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let note_body = parsed
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        state
            .posted_notes
            .lock()
            .push((path.to_string(), note_body.clone()));
        let id = 9000 + state.posted_notes.lock().len();
        return (
            StatusCode::CREATED,
            [(header::CONTENT_TYPE, "application/json")],
            json!({ "id": id, "body": note_body }).to_string(),
        )
            .into_response();
    }

    (
        StatusCode::NOT_FOUND,
        format!("unhandled mock GitLab request: {method} {uri}"),
    )
        .into_response()
}

/// 4. Non-K8s `DeployRegressionResponder` against a real local mock GitLab HTTP server:
/// verifies offending MR resolution, private Review comment + dedupe, public repo Link-only
/// privacy downgrade, open-PR cap enforcement, and opt-in automatic Git revert `AIRun` creation!
#[tokio::test]
async fn deploy_regression_responder_non_k8s_pr_comments_privacy_and_auto_revert() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, false).await?;
    let (_llm_id, runner_id) = seed_llm_and_runner(&pool, project_id).await?;
    let checkout_id =
        seed_service(&pool, project_id, "checkout", Some("Tier 1 (Critical)")).await?;

    let prev_sha = "1111111111111111111111111111111111111111";
    let head_sha = "2222222222222222222222222222222222222222";
    let mock_gitlab = MockGitLab::new(head_sha);
    let host_url = mock_gitlab.serve().await?;

    let service = pg_service(&pool);
    let repo_id = seed_gitlab_repo(
        &service, &pool, project_id, runner_id, &host_url, "acme", "checkout", true, None,
    )
    .await?;

    let auth = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let cache: Arc<dyn AtomicCacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let code_tasks = build_code_task_state(
        &pool,
        Some(clickhouse.clone()),
        auth,
        Arc::clone(&cache),
        true,
    );

    let now = Utc::now();
    let prev_time = now - Duration::minutes(120);
    let head_time = now - Duration::minutes(40);
    let change_1_id = Uuid::new_v4().to_string();
    let change_2_id = Uuid::new_v4().to_string();
    let change_3_id = Uuid::new_v4().to_string();
    let change_4_id = Uuid::new_v4().to_string();

    let mut ch_rows = vec![json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project_id.to_string(),
        "primaryEntityId": checkout_id.to_string(),
        "primaryEntityType": "Service",
        "time": ch_time(prev_time),
        "eventType": "deployment",
        "title": "Deploy checkout v2.4.0",
        "attributes": {
            "service.version": "v2.4.0",
            "git.commit.sha": prev_sha,
            "git.repository.url": format!("{host_url}/acme/checkout"),
        },
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": prev_time.format("%Y-%m-%d %H:%M:%S").to_string(),
    })];
    for cid in [&change_1_id, &change_2_id, &change_3_id, &change_4_id] {
        ch_rows.push(json!({
            "_id": cid,
            "projectId": project_id.to_string(),
            "primaryEntityId": checkout_id.to_string(),
            "primaryEntityType": "Service",
            "time": ch_time(head_time),
            "eventType": "deployment",
            "title": "Deploy checkout v2.4.1",
            "attributes": {
                "service.version": "v2.4.1",
                "git.commit.sha": head_sha,
                "git.repository.url": format!("{host_url}/acme/checkout"),
            },
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": head_time.format("%Y-%m-%d %H:%M:%S").to_string(),
        }));
    }
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1", ndjson(&ch_rows).as_bytes())
        .await?;

    // Subcase A: Private repo + enableInsightFixTasks = false -> full Review comment posted,
    // gitRevert is Available (NOT auto-queued), and re-running dedupes the comment!
    let insight_1 = seed_deploy_regression_insight(
        &pool,
        project_id,
        checkout_id,
        "checkout",
        &change_1_id,
        head_time,
        "Detected",
        None,
    )
    .await?;

    let res_a = respond_to_deploy_regression(
        &pool,
        Some(&clickhouse),
        Some(&code_tasks),
        Some(cache.as_ref()),
        project_id,
        insight_1,
        true,
        false,
        now,
    )
    .await;

    let ev_a = res_a
        .response
        .as_ref()
        .ok_or("expected response evidence A")?;
    assert_eq!(ev_a.offending_pull_requests.len(), 1, "{ev_a:?}");
    assert_eq!(ev_a.offending_pull_requests[0].number, 42);
    assert_eq!(ev_a.commented_pull_requests.len(), 1, "{ev_a:?}");
    assert_eq!(ev_a.commented_pull_requests[0].posting, "Review");
    assert_eq!(
        ev_a.git_revert.as_ref().map(|g| g.status.as_str()),
        Some("Available"),
        "{ev_a:?}"
    );
    assert!(ev_a
        .git_revert
        .as_ref()
        .and_then(|g| g.ai_run_id.as_ref())
        .is_none());

    {
        let notes = mock_gitlab.posted_notes.lock();
        assert_eq!(notes.len(), 1);
        let body = &notes[0].1;
        assert!(body.contains("<!-- oneuptime-deploy-regression:"), "{body}");
        assert!(
            body.contains("**checkout** regressed after deploy"),
            "{body}"
        );
        assert!(body.contains("| Error rate |"), "{body}");
        assert!(body.contains("`TypeError` (42)"), "{body}");
    }

    // Re-running on same insight dedupes the MR comment (still only 1 note posted).
    let _ = respond_to_deploy_regression(
        &pool,
        Some(&clickhouse),
        Some(&code_tasks),
        Some(cache.as_ref()),
        project_id,
        insight_1,
        true,
        false,
        now,
    )
    .await;
    assert_eq!(mock_gitlab.posted_notes.lock().len(), 1);

    // Subcase B: Public repository -> MUST downgrade to Link-only with ZERO production telemetry!
    mock_gitlab.is_public.store(true, Ordering::SeqCst);
    let insight_2 = seed_deploy_regression_insight(
        &pool,
        project_id,
        checkout_id,
        "checkout",
        &change_2_id,
        head_time,
        "Detected",
        None,
    )
    .await?;

    let res_b = respond_to_deploy_regression(
        &pool,
        Some(&clickhouse),
        Some(&code_tasks),
        Some(cache.as_ref()),
        project_id,
        insight_2,
        true,
        false,
        now,
    )
    .await;
    let ev_b = res_b
        .response
        .as_ref()
        .ok_or("expected response evidence B")?;
    assert_eq!(ev_b.commented_pull_requests.len(), 1, "{ev_b:?}");
    assert_eq!(ev_b.commented_pull_requests[0].posting, "Link");
    {
        let notes = mock_gitlab.posted_notes.lock();
        assert_eq!(notes.len(), 2);
        let public_body = &notes[1].1;
        assert!(
            public_body.contains("<!-- oneuptime-deploy-regression:"),
            "{public_body}"
        );
        assert!(
            public_body.contains("https://oneuptime.test/dashboard"),
            "{public_body}"
        );
        assert!(
            !public_body.contains("checkout")
                && !public_body.contains("18.5%")
                && !public_body.contains("TypeError"),
            "public repo comment MUST NOT leak service name or telemetry: {public_body}"
        );
    }

    // Subcase C: Turn on Project.enableInsightFixTasks = true, but hit per-repository open PR cap
    // (maxOpenFixPullRequests = 1 with 1 open AIAgentTaskPullRequest) -> blocked!
    mock_gitlab.is_public.store(false, Ordering::SeqCst);
    sqlx::query(r#"UPDATE "Project" SET "enableInsightFixTasks" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "CodeRepository" SET "maxOpenFixPullRequests" = 1 WHERE "_id" = $1"#)
        .bind(repo_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "codeRepositoryId",
               "title", "pullRequestUrl", "pullRequestNumber", "pullRequestState",
               "headRefName", "baseRefName", "repoOrganizationName", "repoName"
           ) VALUES (
               $1, 1, $2, $3,
               'Existing open AI PR', 'https://gitlab.test/acme/checkout/-/merge_requests/1',
               1, 'open', 'fix/old', 'main', 'acme', 'checkout'
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(repo_id)
    .execute(&pool)
    .await?;

    let insight_3 = seed_deploy_regression_insight(
        &pool,
        project_id,
        checkout_id,
        "checkout",
        &change_3_id,
        head_time,
        "Detected",
        None,
    )
    .await?;
    let res_cap = respond_to_deploy_regression(
        &pool,
        Some(&clickhouse),
        Some(&code_tasks),
        Some(cache.as_ref()),
        project_id,
        insight_3,
        true,
        true,
        now,
    )
    .await;
    let ev_cap = res_cap
        .response
        .as_ref()
        .ok_or("expected response evidence cap")?;
    assert_eq!(
        ev_cap.git_revert.as_ref().map(|g| g.status.as_str()),
        Some("Available"),
        "{ev_cap:?}"
    );
    assert!(
        ev_cap
            .git_revert
            .as_ref()
            .and_then(|g| g.reason.as_deref())
            .is_some_and(|r| r.contains("open AI fix pull request cap")),
        "{ev_cap:?}"
    );

    // Raise the cap to 5 -> automatic Git revert CodeFix AIRun is queued and linked!
    sqlx::query(r#"UPDATE "CodeRepository" SET "maxOpenFixPullRequests" = 5 WHERE "_id" = $1"#)
        .bind(repo_id)
        .execute(&pool)
        .await?;

    let insight_4 = seed_deploy_regression_insight(
        &pool,
        project_id,
        checkout_id,
        "checkout",
        &change_4_id,
        head_time,
        "Detected",
        None,
    )
    .await?;
    let res_queued = respond_to_deploy_regression(
        &pool,
        Some(&clickhouse),
        Some(&code_tasks),
        Some(cache.as_ref()),
        project_id,
        insight_4,
        true,
        true,
        now,
    )
    .await;
    let git_revert = res_queued
        .response
        .as_ref()
        .and_then(|r| r.git_revert.as_ref())
        .ok_or("expected gitRevert evidence")?;
    assert_eq!(git_revert.status, "Queued", "{git_revert:?}");
    let run_id = Uuid::parse_str(git_revert.ai_run_id.as_deref().ok_or("missing ai_run_id")?)?;

    let run_row = sqlx::query(
        r#"SELECT "runType", "userId", "codeRepositoryId", "triggeredByAiInsightId"
           FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(run_row.try_get::<String, _>("runType")?, "CodeFix");
    assert_eq!(run_row.try_get::<Option<Uuid>, _>("userId")?, None);
    assert_eq!(
        run_row.try_get::<Option<Uuid>, _>("codeRepositoryId")?,
        Some(repo_id)
    );
    assert_eq!(
        run_row.try_get::<Option<Uuid>, _>("triggeredByAiInsightId")?,
        Some(insight_4)
    );

    assert_eq!(res_queued.fix_ai_run_id, Some(run_id));

    // Also verify end-to-end `InsightScanner::scan_all_projects` routing of a `Detected`
    // DeployRegression insight moves it from `Detected` -> `FixOpened` with `fixAiRunId` linked!
    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    )
    .with_code_fixes(Arc::clone(&code_tasks))
    .with_look_claims(Arc::clone(&cache));
    let _summary = scanner.scan_all_projects(&|| false).await;

    let insight_row =
        sqlx::query(r#"SELECT "status", "fixAiRunId" FROM "AIInsight" WHERE "_id" = $1"#)
            .bind(insight_4)
            .fetch_one(&pool)
            .await?;
    assert_eq!(insight_row.try_get::<String, _>("status")?, "FixOpened");
    assert_eq!(
        insight_row.try_get::<Option<Uuid>, _>("fixAiRunId")?,
        Some(run_id)
    );

    Ok(())
}

async fn post_json(
    app: &Router,
    uri: &str,
    tenant_id: Option<&str>,
    jwt: Option<&str>,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error + Send + Sync>> {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(tid) = tenant_id {
        req = req.header("tenantid", tid);
    }
    if let Some(token) = jwt {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app
        .clone()
        .oneshot(req.body(Body::from(body.to_string()))?)
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let json_val: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    Ok((status, json_val))
}

/// 5. Live HTTP route `POST /api/ai-insight/deploy-regression-revert`:
/// verifies auth/permissions, product toggle, validation refusals, real `CodeFix` `AIRun`
/// creation + insight `ActionRequired -> FixOpened` transition, idempotent dedupe, and
/// private-record hidden-task protection without leaking `runId`.
#[tokio::test]
async fn deploy_regression_revert_http_route_enforces_permissions_creates_run_is_idempotent_and_hides_private_tasks(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, false).await?;
    let (_llm_id, runner_id) = seed_llm_and_runner(&pool, project_id).await?;
    let checkout_id =
        seed_service(&pool, project_id, "checkout", Some("Tier 1 (Critical)")).await?;

    let owner_id = Uuid::new_v4();
    let viewer_id = Uuid::new_v4();
    let member_id = Uuid::new_v4();
    for (uid, prefix) in [
        (owner_id, "owner"),
        (viewer_id, "viewer"),
        (member_id, "member"),
    ] {
        let email = format!("{prefix}-{uid}@example.test");
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $2)"#,
        )
        .bind(uid)
        .bind(&email)
        .execute(&pool)
        .await?;
    }

    let head_sha = "3333333333333333333333333333333333333333";
    let mock_gitlab = MockGitLab::new(head_sha);
    let host_url = mock_gitlab.serve().await?;
    let service = pg_service(&pool);
    let repo_id = seed_gitlab_repo(
        &service, &pool, project_id, runner_id, &host_url, "acme", "checkout", false, None,
    )
    .await?;

    let auth = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    for (uid, perms) in [
        (owner_id, vec![UserPermission::allow("ProjectOwner")]),
        (viewer_id, vec![UserPermission::allow("ReadAIInsight")]),
        (
            member_id,
            vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::allow("ReadAIInsight"),
                UserPermission::allow("EditAIInsight"),
                UserPermission::allow("ReadCodeRepository"),
            ],
        ),
    ] {
        auth.set_user_tenant_permissions(
            uid.to_string(),
            project_id.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: perms,
            },
            vec![],
        );
    }

    let exp = Some(Utc::now().timestamp() + 3600);
    let mint_jwt =
        |uid: Uuid, sid: &str| -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
            let token = auth
                .sign_user_jwt(&UserSessionClaims {
                    user_id: uid.to_string(),
                    session_id: Some(sid.to_string()),
                    is_master_admin: false,
                    exp,
                })
                .map_err(|e| format!("jwt sign error: {e}"))?;
            Ok(token)
        };
    let owner_jwt = mint_jwt(owner_id, "sess-owner")?;
    let viewer_jwt = mint_jwt(viewer_id, "sess-viewer")?;
    let member_jwt = mint_jwt(member_id, "sess-member")?;

    let cache: Arc<dyn AtomicCacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let code_tasks = build_code_task_state(
        &pool,
        Some(clickhouse.clone()),
        Arc::clone(&auth),
        Arc::clone(&cache),
        true,
    );

    let pg_pipelines = Arc::new(PgAiPipelinesStore::new(pool.clone()));
    let provider_cfg = LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("sk-test".to_string()),
        base_url: Some("https://api.openai.com/v1".to_string()),
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    };
    let ai_state = Arc::new(
        AiState::new(provider_cfg.clone())
            .with_store(pg_pipelines.clone())
            .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
            .with_server_products(products(&pool, ""))
            .with_code_tasks(Arc::clone(&code_tasks)),
    );
    let app = build_app_pipelines_router(ai_state);

    let now = Utc::now();
    let change_ok_id = Uuid::new_v4().to_string();
    let change_no_sha_id = Uuid::new_v4().to_string();
    clickhouse
        .insert_json_each_row_bytes(
            "ChangeEventV1",
            ndjson(&[
                json!({
                    "_id": change_ok_id,
                    "projectId": project_id.to_string(),
                    "primaryEntityId": checkout_id.to_string(),
                    "primaryEntityType": "Service",
                    "time": ch_time(now - Duration::minutes(30)),
                    "eventType": "deployment",
                    "title": "Deploy checkout v2.4.1",
                    "attributes": {
                        "service.version": "v2.4.1",
                        "git.commit.sha": head_sha,
                        "git.repository.url": format!("{host_url}/acme/checkout"),
                    },
                    "retentionDate": "2099-01-01 00:00:00",
                    "createdAt": now.format("%Y-%m-%d %H:%M:%S").to_string(),
                }),
                json!({
                    "_id": change_no_sha_id,
                    "projectId": project_id.to_string(),
                    "primaryEntityId": checkout_id.to_string(),
                    "primaryEntityType": "Service",
                    "time": ch_time(now - Duration::minutes(20)),
                    "eventType": "deployment",
                    "title": "Deploy checkout no sha",
                    "attributes": {
                        "service.version": "v2.4.2",
                    },
                    "retentionDate": "2099-01-01 00:00:00",
                    "createdAt": now.format("%Y-%m-%d %H:%M:%S").to_string(),
                }),
            ])
            .as_bytes(),
        )
        .await?;

    let insight_ok = seed_deploy_regression_insight(
        &pool,
        project_id,
        checkout_id,
        "checkout",
        &change_ok_id,
        now - Duration::minutes(30),
        "ActionRequired",
        None,
    )
    .await?;

    let insight_no_sha = seed_deploy_regression_insight(
        &pool,
        project_id,
        checkout_id,
        "checkout",
        &change_no_sha_id,
        now - Duration::minutes(20),
        "ActionRequired",
        None,
    )
    .await?;

    let tid = project_id.to_string();

    // 1. Unauthenticated -> 401.
    let (st, _) = post_json(
        &app,
        "/api/ai-insight/deploy-regression-revert",
        Some(&tid),
        None,
        json!({ "insightId": insight_ok }),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 2. Viewer without EditAIInsight -> 422.
    let (st, _) = post_json(
        &app,
        "/api/ai-insight/deploy-regression-revert",
        Some(&tid),
        Some(&viewer_jwt),
        json!({ "insightId": insight_ok }),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 3. Invalid codeRepositoryId -> 400 exact Node message.
    let (st, body) = post_json(
        &app,
        "/api/ai-insight/deploy-regression-revert",
        Some(&tid),
        Some(&owner_jwt),
        json!({ "insightId": insight_ok, "codeRepositoryId": "not-a-uuid" }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        json!("The codeRepositoryId must be a valid repository identifier.")
    );

    // 4. Deploy regression with no commit SHA -> 400 exact Node message.
    let (st, body) = post_json(
        &app,
        "/api/ai-insight/deploy-regression-revert",
        Some(&tid),
        Some(&owner_jwt),
        json!({ "insightId": insight_no_sha, "codeRepositoryId": repo_id }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        json!("This deploy recorded no commit SHA, so a Git revert pull request cannot be built.")
    );

    // 5. Product AIInsights switched off -> refused!
    let ai_state_off = Arc::new(
        AiState::new(provider_cfg)
            .with_store(pg_pipelines)
            .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
            .with_server_products(products(&pool, "monitors"))
            .with_code_tasks(Arc::clone(&code_tasks)),
    );
    let app_off = build_app_pipelines_router(ai_state_off);
    let (st, _) = post_json(
        &app_off,
        "/api/ai-insight/deploy-regression-revert",
        Some(&tid),
        Some(&owner_jwt),
        json!({ "insightId": insight_ok }),
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 6. Valid POST by owner -> 200 { runId, alreadyExisted: false }, AIRun created & insight moved to FixOpened!
    let (st, body) = post_json(
        &app,
        "/api/ai-insight/deploy-regression-revert",
        Some(&tid),
        Some(&owner_jwt),
        json!({ "insightId": insight_ok }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["alreadyExisted"], json!(false), "{body}");
    let run_id_str = body["runId"].as_str().ok_or("missing runId")?;
    let run_id = Uuid::parse_str(run_id_str)?;

    let run_row = sqlx::query(
        r#"SELECT "runType", "userId", "codeRepositoryId", "triggeredByAiInsightId"
           FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(run_row.try_get::<String, _>("runType")?, "CodeFix");
    assert_eq!(
        run_row.try_get::<Option<Uuid>, _>("userId")?,
        Some(owner_id)
    );
    assert_eq!(
        run_row.try_get::<Option<Uuid>, _>("codeRepositoryId")?,
        Some(repo_id)
    );
    assert_eq!(
        run_row.try_get::<Option<Uuid>, _>("triggeredByAiInsightId")?,
        Some(insight_ok)
    );

    let insight_row = sqlx::query(
        r#"SELECT "status", "fixAiRunId", "evidence" FROM "AIInsight" WHERE "_id" = $1"#,
    )
    .bind(insight_ok)
    .fetch_one(&pool)
    .await?;
    assert_eq!(insight_row.try_get::<String, _>("status")?, "FixOpened");
    assert_eq!(
        insight_row.try_get::<Option<Uuid>, _>("fixAiRunId")?,
        Some(run_id)
    );
    let ev: Value = insight_row.try_get("evidence")?;
    assert_eq!(
        ev["deployRegression"]["response"]["gitRevert"]["status"],
        json!("Queued")
    );

    // 7. Second POST by owner -> idempotent 200 { runId: same, alreadyExisted: true }!
    let (st, body_dup) = post_json(
        &app,
        "/api/ai-insight/deploy-regression-revert",
        Some(&tid),
        Some(&owner_jwt),
        json!({ "insightId": insight_ok }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body_dup}");
    assert_eq!(body_dup["runId"], json!(run_id_str));
    assert_eq!(body_dup["alreadyExisted"], json!(true));

    let run_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun" WHERE "triggeredByAiInsightId" = $1"#)
            .bind(insight_ok)
            .fetch_one(&pool)
            .await?;
    assert_eq!(run_count, 1);

    // 8. Hidden-task privacy check: attach a private Incident to the existing AIRun so `member_jwt`
    // (who has EditAIInsight + ReadCodeRepository, NOT ProjectOwner) cannot read the task ->
    // route MUST refuse with 400 and exact Node message WITHOUT leaking `runId`!
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let private_inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Investigating', $3, '#ff0000', 1)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(format!("inc-state-{inc_state_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', $3, '#ff0000', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("inc-sev-{inc_sev_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "isPrivate"
           ) VALUES ($1, 1, $2, 'Private Security Incident', $3, $4, $5, TRUE)"#,
    )
    .bind(private_inc_id)
    .bind(project_id)
    .bind(format!("inc-priv-{private_inc_id}"))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "AIRun" SET "carriedIncidentIds" = jsonb_build_array($2::text) WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .bind(private_inc_id)
    .execute(&pool)
    .await?;

    let (st, body_hidden) = post_json(
        &app,
        "/api/ai-insight/deploy-regression-revert",
        Some(&tid),
        Some(&member_jwt),
        json!({ "insightId": insight_ok }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body_hidden}");
    assert_eq!(
        body_hidden["message"],
        json!("A Git revert pull request was already asked for this deploy regression.")
    );
    assert!(
        body_hidden.get("runId").is_none(),
        "hidden task id MUST NOT leak: {body_hidden}"
    );

    Ok(())
}
