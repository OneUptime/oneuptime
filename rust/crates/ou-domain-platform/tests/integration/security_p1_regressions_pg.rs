//! Live PostgreSQL + Axum regression tests for Audit Round 2 Track 4 P1 fixes:
//! - `#16397` (`R2-T4-05`): Full Dashboard wire contracts (`SecurityCaseTriageStatusView`,
//!   `rerunInvestigationEvidence`, `SecurityCaseAiResponseView`) and label-scoped RBAC on
//!   `POST /security-case/{caseId}/{ai-triage, ai-triage/evidence, ai-response}`.
//! - `#16398` (`R2-T4-06`): Exact `riskiestEntities` (`threshold`, `total`, `entities[{value,
//!   type, score}]`) and `aiMeasures` (`casesWorkedByAi`, `casesResolvedByAi`, MTTR/MTTC splits,
//!   `approvalsAsked`, `approvalsAnswered`, `medianTimeToAnswerInMinutes`, `stepsUndone`,
//!   `hasActivity`), `{ timezone }` calendar-day bucketing, and label-scoped RBAC on
//!   `POST /security-case/overview`.
//! - `#20489`: that overview counts a case whatever became of its status and priority.
//! - `#16399` (`R2-T4-07`): `take-over` (`aiHandOffReason = 'TakenOver'`, refuses non-AI cases),
//!   `page-now` (pages only when held, refuses non-held cases without enqueueing jobs), and
//!   `playbook-run/{runId}/approval` (`ProductKey::SecurityEvents` gate + full
//!   `SecurityPlaybookApprovalText` fields for mobile approval cards).
//! - `#16401` (`R2-T4-09`): Atomic single-statement `rotate-secret` / `revoke-secret` with
//!   `PgService` audit logging, `Cache-Control: no-store`, and `400` on malformed feed UUIDs.

use crate::common::{self, send, send_json, TestResult};
use async_trait::async_trait;
use axum::http::{header, Method, StatusCode};
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_ai::shared_tool_reads::{install_shared_tool_reader, SharedRead, SharedToolReader};
use ou_ai::ToolExecutionOutcome;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_crypto::legacy_hash_bare;
use ou_db_pg::server_products::{ProductKey, ServerProductOffReason};
use ou_db_pg::{
    AuditEmitter, AuditEvent, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UserPermission,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_data_hooks::{
    register_model_hooks as register_security_hooks, SecurityDataHookDeps,
};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig, PlatformDomainState,
    PlatformStore,
};
use ou_jobs::PgJobQueue;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

const TEST_SECRET: &str = "r2-t4-p1-regressions-test-secret-0123456789abcdef";

#[derive(Debug, Default, Clone)]
struct RecordingAuditEmitter {
    events: Arc<Mutex<Vec<AuditEvent>>>,
}

#[async_trait]
impl AuditEmitter for RecordingAuditEmitter {
    async fn emit_audit(&self, event: AuditEvent) {
        self.events.lock().push(event);
    }
}

/// The reads of security cases, which the server's app installs: here for one person alone.
#[derive(Debug)]
struct ReadsFor(String);

#[async_trait]
impl SharedToolReader for ReadsFor {
    async fn read(&self, read: SharedRead<'_>) -> Result<ToolExecutionOutcome, String> {
        if read.props.user_id.as_ref() != Some(&self.0) {
            return Err("Read as somebody else.".to_string());
        }
        Ok(ToolExecutionOutcome {
            success: true,
            text: "Security cases (open) - 2 found".to_string(),
            row_count: Some(2),
            error_message: None,
            details: None,
        })
    }
}

async fn seed_project_and_user(pool: &PgPool, name: &str) -> TestResult<(Uuid, Uuid)> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("user-{}@example.com", user_id.simple()))
    .bind(format!("Alice {name}"))
    .bind(format!("user-{}", user_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug", "createdByUserId",
               "createdByActorType", "incidentNumberPrefix", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, $3, $4, 'User', 'INC-', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(format!("proj-{}", project_id.simple()))
    .bind(user_id)
    .execute(pool)
    .await?;

    Ok((project_id, user_id))
}

async fn seed_label(pool: &PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" (
               "_id", "version", "projectId", "name", "slug", "color",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, $3, $4, '#3b82f6', 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("lbl-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_incident_taxonomy(pool: &PgPool, project_id: Uuid) -> TestResult<(Uuid, Uuid)> {
    let sev_id = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, 'SEV1', $3, '#ef4444', 1, 'System', NOW(), NOW())"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .bind(format!("sev1-{}", sev_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "isCreatedState", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, 'Investigating', $3, '#f59e0b', 1, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(state_id)
    .bind(project_id)
    .bind(format!("created-{}", state_id.simple()))
    .execute(pool)
    .await?;
    Ok((sev_id, state_id))
}

async fn seed_labelled_incident(
    pool: &PgPool,
    project_id: Uuid,
    severity_id: Uuid,
    state_id: Uuid,
    label_id: Uuid,
    number: i32,
    title: &str,
) -> TestResult<Uuid> {
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId",
               "incidentNumber", "incidentNumberWithPrefix",
               "declaredAt", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES (
               $1, 1, $2, $3, $4,
               $5, $6,
               $7, $8,
               NOW(), 'System', NOW(), NOW()
           )"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(title)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(state_id)
    .bind(severity_id)
    .bind(number)
    .bind(format!("INC-P1-{number}"))
    .execute(pool)
    .await?;

    sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
        .bind(incident_id)
        .bind(label_id)
        .execute(pool)
        .await?;

    Ok(incident_id)
}

async fn seed_case_taxonomy(
    pool: &PgPool,
    project_id: Uuid,
) -> TestResult<(Uuid, Uuid, Uuid, Uuid)> {
    let status_open = Uuid::new_v4();
    let status_closed = Uuid::new_v4();
    let priority_crit = Uuid::new_v4();
    let priority_high = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "isNewStatus", "isClosedStatus", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES
               ($1, 1, $3, 'New', $4, '#3b82f6', 1, TRUE, FALSE, 'System', NOW(), NOW()),
               ($2, 1, $3, 'Closed', $5, '#22c55e', 2, FALSE, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(status_open)
    .bind(status_closed)
    .bind(project_id)
    .bind(format!("new-{}", status_open.simple()))
    .bind(format!("closed-{}", status_closed.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "isCriticalPriority", "isHighPriority", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES
               ($1, 1, $3, 'Critical', $4, '#dc2626', 1, TRUE, FALSE, 'System', NOW(), NOW()),
               ($2, 1, $3, 'High', $5, '#f97316', 2, FALSE, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(priority_crit)
    .bind(priority_high)
    .bind(project_id)
    .bind(format!("crit-{}", priority_crit.simple()))
    .bind(format!("high-{}", priority_high.simple()))
    .execute(pool)
    .await?;

    Ok((status_open, status_closed, priority_crit, priority_high))
}

fn build_pg_state(
    pool: PgPool,
    audit: Option<Arc<RecordingAuditEmitter>>,
    fixed_now: Option<DateTime<Utc>>,
) -> TestResult<Arc<PlatformDomainState>> {
    let cfg = PlatformConfig {
        encryption_secret: TEST_SECRET.to_string(),
        ..PlatformConfig::default()
    };
    if let Some(now) = fixed_now {
        cfg.set_now(Some(now));
    }
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1024));
    let mut hooks = PgHookRegistry::new();
    register_security_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), Some(cache)),
    )?;
    let service_cfg = PgServiceConfig {
        encryption_secret: TEST_SECRET.to_owned(),
        hooks,
        audit_emitter: audit
            .as_ref()
            .map(|e| Arc::clone(e) as Arc<dyn AuditEmitter>),
        ..PgServiceConfig::default()
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        service_cfg,
    ));
    let pg_store = Arc::new(PgPlatformStore::new(pool, &cfg));
    let mut state = PlatformDomainState::with_components(
        cfg,
        pg_store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    )
    .with_hooked_service(service);
    if let Some(emitter) = audit {
        state = state.with_audit_emitter(emitter);
    }
    Ok(Arc::new(state))
}

fn label_scoped_headers<'a>(
    user_id: &'a str,
    project_id: &'a str,
    permissions: &[&str],
    label_id: Uuid,
) -> Vec<(&'a str, &'a str)> {
    let labels = [label_id.to_string()];
    let grants: Vec<(&str, &[String])> = permissions.iter().map(|p| (*p, &labels[..])).collect();
    common::member_with_grants(user_id, project_id, &grants)
}

// ============================================================================
// #16397 (R2-T4-05): ai-triage, ai-triage/evidence, ai-response contracts & RBAC
// ============================================================================

#[tokio::test]
async fn p1_16397_ai_triage_evidence_and_response_contracts_and_label_rbac() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (project_id, user_id) = seed_project_and_user(&pool, "P1-16397").await?;
    let other_user = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Bob Responder', $3, NOW(), NOW())"#,
    )
    .bind(other_user)
    .bind(format!("bob-{}@example.com", other_user.simple()))
    .bind(format!("bob-{}", other_user.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"UPDATE "Project"
           SET "enableAutomaticSecurityCaseTriage" = TRUE,
               "enableAutomaticSecurityCaseResponse" = TRUE,
               "securityCaseAiCaseMode" = 'OnItsOwn',
               "securityCaseAiEdgeMode" = 'Ask',
               "securityCaseAiAccountsMode" = 'Off',
               "securityCaseAiCloseMode" = 'Ask'
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let (status_open, _status_closed, priority_crit, _priority_high) =
        seed_case_taxonomy(&pool, project_id).await?;
    let (inc_sev, inc_state) = seed_incident_taxonomy(&pool, project_id).await?;
    let label_a = seed_label(&pool, project_id, "Team Alpha").await?;
    let label_b = seed_label(&pool, project_id, "Team Beta").await?;
    let inc_a = seed_labelled_incident(
        &pool,
        project_id,
        inc_sev,
        inc_state,
        label_a,
        1,
        "Alpha Inc",
    )
    .await?;
    let inc_b = seed_labelled_incident(
        &pool, project_id, inc_sev, inc_state, label_b, 2, "Beta Inc",
    )
    .await?;

    let case_a = Uuid::new_v4();
    let case_b = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "version", "projectId", "caseNumber", "caseNumberWithPrefix",
               "title", "description", "entities",
               "securityCaseStatusId", "securityCasePriorityId", "incidentId",
               "aiTriagedAt", "aiTriageReport",
               "aiResponseState", "aiTookCaseAt", "aiHoldOutcome", "aiHoldUntil",
               "aiHoldEndedByUserId",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES
               ($1, 1, $3, 1, 'SEC-1', 'Alpha Breach', 'notes', '[]'::jsonb,
                $4, $5, $6, $8, 'Observed suspicious cases [C1].',
                'Working', $8, 'Holding', $9, $10, 'System', $8, $8),
               ($2, 1, $3, 2, 'SEC-2', 'Beta Breach', 'notes', '[]'::jsonb,
                $4, $5, $7, NULL, NULL,
                NULL, NULL, NULL, NULL, NULL, 'System', $8, $8)"#,
    )
    .bind(case_a)
    .bind(case_b)
    .bind(project_id)
    .bind(status_open)
    .bind(priority_crit)
    .bind(inc_a)
    .bind(inc_b)
    .bind(now)
    .bind(now + Duration::minutes(15))
    .bind(other_user)
    .execute(&pool)
    .await?;

    // Seed Investigation AIRun + cited tool call C1 (`query_security_cases`)
    let triage_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "triggeredBySecurityCaseId", "toolCallCount", "totalTokens",
               "startedAt", "completedAt", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, 'Investigation', 'Completed', $3, 1, 320, $4, $4, 'System', $4, $4)"#,
    )
    .bind(triage_run_id)
    .bind(project_id)
    .bind(case_a)
    .bind(now)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIRunEvent" (
               "_id", "version", "projectId", "aiRunId", "sequence",
               "eventType", "toolName", "toolArguments", "resultSummary", "citationId",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES
               ($1, 1, $4, $5, 1, 'ToolCallStarted', 'query_security_cases', '{"limit":5}'::jsonb, NULL, 'C1', 'System', $6, $6),
               ($2, 1, $4, $5, 2, 'ToolCallCompleted', 'query_security_cases', '{"limit":5}'::jsonb, '{"rowCount":2,"durationInMs":45}'::jsonb, 'C1', 'System', $6, $6),
               ($3, 1, $4, $5, 3, 'RunCompleted', NULL, NULL, NULL, NULL, 'System', $6, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(triage_run_id)
    .bind(now)
    .execute(&pool)
    .await?;

    // Seed SecurityCaseResponse AIRun + SecurityCaseAiAction rows
    let response_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "triggeredBySecurityCaseId", "completedAt", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, 'SecurityCaseResponse', 'Completed', $3, $4, 'System', $4, $4)"#,
    )
    .bind(response_run_id)
    .bind(project_id)
    .bind(case_a)
    .bind(now)
    .execute(&pool)
    .await?;

    let action_asked_id = Uuid::new_v4();
    let action_close_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseAiAction" (
               "_id", "version", "projectId", "securityCaseId",
               "kind", "status", "reason", "area", "mode", "stepKey",
               "evidence", "report", "askedAt", "decidedAt", "decidedByUserId",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES
               ($1, 1, $3, $4, 'TakeCase', 'Asked', 'NeedsApproval', 'Case', 'Ask', 'take-case',
                '{"note":"confirm"}'::jsonb, 'ignored-non-close', $5, NULL, NULL, 'System', $5, $5),
               ($2, 1, $3, $4, 'CloseCase', 'Done', 'Resolved', 'Close', 'Ask', 'close-case',
                '{}'::jsonb, 'Closing report summary.', $5, $5, $6, 'System', $5 + INTERVAL '1 second', $5 + INTERVAL '1 second')"#,
    )
    .bind(action_asked_id)
    .bind(action_close_id)
    .bind(project_id)
    .bind(case_a)
    .bind(now)
    .bind(other_user)
    .execute(&pool)
    .await?;

    let events_pool = pool.clone();
    let state = build_pg_state(pool, None, Some(now))?;
    let router = common::router(state);
    let pid_str = project_id.to_string();
    let uid_str = user_id.to_string();
    let other_uid_str = other_user.to_string();
    let owner_hdrs = common::member_headers(&uid_str, &pid_str, "ProjectOwner");
    install_shared_tool_reader(Arc::new(ReadsFor(uid_str.clone())));
    let label_b_hdrs = label_scoped_headers(
        &other_uid_str,
        &pid_str,
        &["SecurityViewer", "ReadSecurityCase", "ReadIncident"],
        label_b,
    );

    // 1. POST /ai-triage returns full SecurityCaseTriageStatusView shape
    let triage_resp = send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_a}/ai-triage"),
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(
        triage_resp.status,
        StatusCode::OK,
        "{}",
        triage_resp.text()?
    );
    let triage_json = triage_resp.json()?;
    assert_eq!(triage_json["run"]["_id"], triage_run_id.to_string());
    assert_eq!(triage_json["run"]["status"], "Completed");
    assert_eq!(triage_json["run"]["toolCallCount"], 1);
    assert_eq!(triage_json["run"]["totalTokens"], 320);
    assert_eq!(triage_json["isReportPending"], false);
    assert_eq!(triage_json["finishedWithoutReport"], false);
    assert_eq!(triage_json["isAutomaticTriageOn"], true);
    let ev_arr = triage_json["evidence"]
        .as_array()
        .ok_or("missing evidence array")?;
    assert_eq!(ev_arr.len(), 1);
    assert_eq!(ev_arr[0]["citationId"], "C1");
    assert_eq!(ev_arr[0]["toolName"], "query_security_cases");

    // 2. POST /ai-triage/evidence validates body & re-runs cited tool under viewer props
    let bad_run = send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_a}/ai-triage/evidence"),
        &owner_hdrs,
        &json!({ "runId": "not-a-uuid", "citationId": "C1" }),
    )
    .await?;
    assert_eq!(bad_run.status, StatusCode::BAD_REQUEST);

    let bad_cit = send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_a}/ai-triage/evidence"),
        &owner_hdrs,
        &json!({ "runId": triage_run_id.to_string(), "citationId": "bad" }),
    )
    .await?;
    assert_eq!(bad_cit.status, StatusCode::BAD_REQUEST);

    // Cross-case run replay must be rejected (400)
    let cross_case = send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_b}/ai-triage/evidence"),
        &owner_hdrs,
        &json!({ "runId": triage_run_id.to_string(), "citationId": "C1" }),
    )
    .await?;
    assert_eq!(cross_case.status, StatusCode::BAD_REQUEST);

    let rerun_ok = send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_a}/ai-triage/evidence"),
        &owner_hdrs,
        &json!({ "runId": triage_run_id.to_string(), "citationId": "C1" }),
    )
    .await?;
    assert_eq!(rerun_ok.status, StatusCode::OK, "{}", rerun_ok.text()?);
    let rerun_json = rerun_ok.json()?;
    assert_eq!(rerun_json["citationId"], "C1");
    assert_eq!(rerun_json["toolName"], "query_security_cases");
    assert_eq!(rerun_json["text"], "Security cases (open) - 2 found");
    assert_eq!(rerun_json["rowCount"], 2);
    assert!(rerun_json["executedAt"].as_str().is_some());

    // 3. POST /ai-response returns full SecurityCaseAiResponseView shape
    let resp_view = send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_a}/ai-response"),
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(resp_view.status, StatusCode::OK, "{}", resp_view.text()?);
    let resp_json = resp_view.json()?;
    assert_eq!(resp_json["isOn"], true);
    assert_eq!(resp_json["modes"]["Case"], "OnItsOwn");
    assert_eq!(resp_json["modes"]["Edge"], "Ask");
    assert_eq!(resp_json["modes"]["Close"], "Ask");
    assert_eq!(resp_json["modes"]["Accounts"], "Off");
    assert_eq!(resp_json["state"], "Working");
    assert_eq!(resp_json["run"]["_id"], response_run_id.to_string());
    assert_eq!(resp_json["hold"]["outcome"], "Holding");
    assert_eq!(resp_json["hold"]["endedByName"], "Bob Responder");
    let actions = resp_json["actions"]
        .as_array()
        .ok_or("actions must be an array")?;
    assert_eq!(actions.len(), 2);
    assert_eq!(actions[0]["_id"], action_close_id.to_string());
    assert_eq!(actions[0]["report"], "Closing report summary.");
    assert_eq!(actions[0]["decidedByName"], "Bob Responder");
    assert_eq!(actions[0]["isDecidedOnCard"], false);
    assert_eq!(actions[1]["_id"], action_asked_id.to_string());
    assert_eq!(actions[1]["isDecidedOnCard"], true);
    assert!(actions[1]["report"].is_null());

    // 4. Label-B-only caller is denied (404) on all 3 endpoints for Label-A case
    for (uri, body) in [
        (format!("/api/security-case/{case_a}/ai-triage"), None),
        (
            format!("/api/security-case/{case_a}/ai-triage/evidence"),
            Some(json!({ "runId": triage_run_id.to_string(), "citationId": "C1" })),
        ),
        (format!("/api/security-case/{case_a}/ai-response"), None),
    ] {
        let denied = match body {
            Some(payload) => {
                send_json(&router, Method::POST, &uri, &label_b_hdrs, &payload).await?
            }
            None => send(&router, Method::POST, &uri, &label_b_hdrs, None).await?,
        };
        assert_eq!(
            denied.status,
            StatusCode::NOT_FOUND,
            "expected 404 on {uri}"
        );
    }

    // 5. Someone who may open the case has only those reads run again that they may use
    // themselves: the cases (C1) reach the reader, which answers the owner alone here, while the
    // incidents (C2) are refused before anything is read.
    sqlx::query(
        r#"INSERT INTO "AIRunEvent" (
               "_id", "version", "projectId", "aiRunId", "sequence",
               "eventType", "toolName", "toolArguments", "resultSummary", "citationId",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES
               ($1, 1, $3, $4, 4, 'ToolCallStarted', 'query_incidents', '{}'::jsonb, NULL, 'C2', 'System', $5, $5),
               ($2, 1, $3, $4, 5, 'ToolCallCompleted', 'query_incidents', '{}'::jsonb, '{"rowCount":1,"durationInMs":45}'::jsonb, 'C2', 'System', $5, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(triage_run_id)
    .bind(now)
    .execute(&events_pool)
    .await?;
    let viewer_hdrs = common::member_headers(&other_uid_str, &pid_str, "SecurityViewer");
    for (citation, told) in [
        ("C1", "Read as somebody else."),
        ("C2", "Permission denied for tool: query_incidents"),
    ] {
        let refused = send_json(
            &router,
            Method::POST,
            &format!("/api/security-case/{case_a}/ai-triage/evidence"),
            &viewer_hdrs,
            &json!({ "runId": triage_run_id.to_string(), "citationId": citation }),
        )
        .await?;
        let text = refused.text()?;
        assert_eq!(
            refused.status,
            StatusCode::BAD_REQUEST,
            "{citation}: {text}"
        );
        assert!(text.contains(told), "{citation}: {text}");
    }

    Ok(())
}

// ============================================================================
// #16398 (R2-T4-06): overview riskiestEntities, aiMeasures, timezone & RBAC
// ============================================================================

#[tokio::test]
async fn p1_16398_overview_riskiest_entities_ai_measures_timezone_and_label_rbac() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (project_id, user_id) = seed_project_and_user(&pool, "P1-16398").await?;
    sqlx::query(r#"UPDATE "Project" SET "securityRiskCaseThreshold" = 150 WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    let (status_open, status_closed, priority_crit, priority_high) =
        seed_case_taxonomy(&pool, project_id).await?;
    let (inc_sev, inc_state) = seed_incident_taxonomy(&pool, project_id).await?;
    let label_a = seed_label(&pool, project_id, "Scope A").await?;
    let label_b = seed_label(&pool, project_id, "Scope B").await?;
    let inc_a =
        seed_labelled_incident(&pool, project_id, inc_sev, inc_state, label_a, 10, "Inc A").await?;
    let inc_b =
        seed_labelled_incident(&pool, project_id, inc_sev, inc_state, label_b, 11, "Inc B").await?;

    // Fixed timestamp: 2026-04-10 15:00:00 UTC.
    // Case A1 opened at 2026-04-10 02:30:00 UTC -> UTC day 2026-04-10, New York day 2026-04-09!
    let now = Utc
        .with_ymd_and_hms(2026, 4, 10, 15, 0, 0)
        .single()
        .ok_or("bad date")?;
    let case_a1_at = Utc
        .with_ymd_and_hms(2026, 4, 10, 2, 30, 0)
        .single()
        .ok_or("bad date")?;
    let case_a2_at = Utc
        .with_ymd_and_hms(2026, 4, 10, 10, 0, 0)
        .single()
        .ok_or("bad date")?;

    let case_a1 = Uuid::new_v4();
    let case_a2 = Uuid::new_v4();
    let case_b1 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "version", "projectId", "caseNumber", "caseNumberWithPrefix",
               "title", "entities", "securityCaseStatusId", "securityCasePriorityId", "incidentId",
               "aiTookCaseAt", "containedAt", "closedAt", "aiClosedAt",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES
               ($1, 1, $4, 1, 'SEC-1', 'AI Case A1', '[]'::jsonb, $6, $7, $9,
                $11 + INTERVAL '5 minutes', $11 + INTERVAL '15 minutes', $11 + INTERVAL '35 minutes', $11 + INTERVAL '35 minutes',
                'System', $11, $11),
               ($2, 1, $4, 2, 'SEC-2', 'Human Case A2', '[]'::jsonb, $6, $8, $9,
                NULL, $12 + INTERVAL '60 minutes', $12 + INTERVAL '120 minutes', NULL,
                'System', $12, $12),
               ($3, 1, $4, 3, 'SEC-3', 'Hidden Open Case B1', '[]'::jsonb, $5, $7, $10,
                $12, NULL, NULL, NULL,
                'System', $12, $12)"#,
    )
    .bind(case_a1)
    .bind(case_a2)
    .bind(case_b1)
    .bind(project_id)
    .bind(status_open)
    .bind(status_closed)
    .bind(priority_crit)
    .bind(priority_high)
    .bind(inc_a)
    .bind(inc_b)
    .bind(case_a1_at)
    .bind(case_a2_at)
    .execute(&pool)
    .await?;

    // AI actions: 2 asked on Case A1 (1 answered in 10m, 1 pending), 1 undone on Case A1;
    // plus 1 asked on Case B1 (must be hidden from Label-A-only caller).
    sqlx::query(
        r#"INSERT INTO "SecurityCaseAiAction" (
               "_id", "version", "projectId", "securityCaseId",
               "kind", "status", "reason", "askedAt", "decidedAt", "undoneAt",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES
               ($1, 1, $5, $6, 'TakeCase', 'Done', 'Approved', $8, $8 + INTERVAL '10 minutes', NULL, 'System', $8, $8),
               ($2, 1, $5, $6, 'BlockAddress', 'Asked', 'NeedsApproval', $8, NULL, NULL, 'System', $8, $8),
               ($3, 1, $5, $6, 'BlockAddress', 'Undone', 'OnItsOwn', NULL, NULL, $8 + INTERVAL '20 minutes', 'System', $8, $8),
               ($4, 1, $5, $7, 'TakeCase', 'Asked', 'NeedsApproval', $8, NULL, NULL, 'System', $8, $8)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(case_a1)
    .bind(case_b1)
    .bind(case_a2_at)
    .execute(&pool)
    .await?;

    // Playbook run waiting for approval on Label-B case (must be hidden from Label-A-only caller).
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" (
               "_id", "version", "projectId", "securityCaseId", "playbookName",
               "status", "trigger", "steps", "stepResults", "currentStepIndex",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, $3, 'Beta PB', 'Waiting for Approval', 'Manual', '[]'::jsonb, '[]'::jsonb, 0, 'System', $4, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(case_b1)
    .bind(case_a2_at)
    .execute(&pool)
    .await?;

    // Entity risk rows (2 active + 1 zero-score excluded)
    sqlx::query(
        r#"INSERT INTO "SecurityEntityRisk" (
               "_id", "version", "projectId", "entityKey", "entityType", "entityValue",
               "riskScore", "contributorCount",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES
               ($1, 1, $4, 'user:alice@example.com', 'User', 'alice@example.com', 240, 3, 'System', $5, $5),
               ($2, 1, $4, 'ip:203.0.113.7', 'IP Address', '203.0.113.7', 120, 2, 'System', $5, $5),
               ($3, 1, $4, 'host:quiet-box', 'Host', 'quiet-box', 0, 0, 'System', $5, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(now)
    .execute(&pool)
    .await?;

    let state = build_pg_state(pool, None, Some(now))?;
    let router = common::router(state);
    let pid_str = project_id.to_string();
    let uid_str = user_id.to_string();
    let owner_hdrs = common::member_headers(&uid_str, &pid_str, "ProjectOwner");

    // 1. ProjectOwner overview in America/New_York
    let ny_resp = send_json(
        &router,
        Method::POST,
        "/api/security-case/overview",
        &owner_hdrs,
        &json!({ "timezone": "America/New_York" }),
    )
    .await?;
    assert_eq!(ny_resp.status, StatusCode::OK, "{}", ny_resp.text()?);
    let ny = ny_resp.json()?;

    // Exact riskiestEntities contract
    assert_eq!(ny["riskiestEntities"]["threshold"], 150);
    assert_eq!(ny["riskiestEntities"]["total"], 2);
    let entities = ny["riskiestEntities"]["entities"]
        .as_array()
        .ok_or("missing riskiestEntities.entities")?;
    assert_eq!(entities.len(), 2);
    assert_eq!(entities[0]["value"], "alice@example.com");
    assert_eq!(entities[0]["type"], "User");
    assert_eq!(entities[0]["score"], 240);
    assert_eq!(entities[1]["value"], "203.0.113.7");
    assert_eq!(entities[1]["type"], "IP Address");
    assert_eq!(entities[1]["score"], 120);

    // Exact aiMeasures contract (ProjectOwner sees all 3 cases & 4 actions)
    assert_eq!(ny["aiMeasures"]["hasActivity"], true);
    assert_eq!(ny["aiMeasures"]["casesWorkedByAi"], 2);
    assert_eq!(ny["aiMeasures"]["casesResolvedByAi"], 1);
    assert_eq!(ny["aiMeasures"]["meanTimeToContainWithAiInMinutes"], 15);
    assert_eq!(ny["aiMeasures"]["meanTimeToContainWithoutAiInMinutes"], 60);
    assert_eq!(ny["aiMeasures"]["meanTimeToCloseWithAiInMinutes"], 35);
    assert_eq!(ny["aiMeasures"]["meanTimeToCloseWithoutAiInMinutes"], 120);
    assert_eq!(ny["aiMeasures"]["approvalsAsked"], 3);
    assert_eq!(ny["aiMeasures"]["approvalsAnswered"], 1);
    assert_eq!(ny["aiMeasures"]["medianTimeToAnswerInMinutes"], 10);
    assert_eq!(ny["aiMeasures"]["stepsUndone"], 1);
    assert_eq!(ny["runsWaitingForApproval"], 1);

    // Timezone bucketing: Case A1 (2026-04-10 02:30Z) falls on 2026-04-09 in New York
    let bucket_count = |body: &Value, day: &str| -> u64 {
        body["metrics"]["casesOpenedPerDay"]
            .as_array()
            .and_then(|arr| arr.iter().find(|d| d["day"].as_str() == Some(day)))
            .and_then(|d| d["total"].as_u64())
            .unwrap_or(0)
    };
    assert_eq!(bucket_count(&ny, "2026-04-09"), 1);
    assert_eq!(bucket_count(&ny, "2026-04-10"), 2);

    // In UTC, all 3 cases fall on 2026-04-10!
    let utc_resp = send_json(
        &router,
        Method::POST,
        "/api/security-case/overview",
        &owner_hdrs,
        &json!({ "timezone": "UTC" }),
    )
    .await?;
    assert_eq!(utc_resp.status, StatusCode::OK);
    let utc = utc_resp.json()?;
    assert_eq!(bucket_count(&utc, "2026-04-09"), 0);
    assert_eq!(bucket_count(&utc, "2026-04-10"), 3);

    // 2. Label-A-only caller must NOT see Label-B case, its waiting run, or its AI action
    let scoped_uid_str = Uuid::new_v4().to_string();
    let label_a_hdrs = label_scoped_headers(
        &scoped_uid_str,
        &pid_str,
        &[
            "SecurityViewer",
            "ReadSecurityCase",
            "ReadSecurityDetection",
            "ReadSecurityPlaybookRun",
            "ReadSecurityCaseAiAction",
            "ReadIncident",
        ],
        label_a,
    );
    let scoped_resp = send_json(
        &router,
        Method::POST,
        "/api/security-case/overview",
        &label_a_hdrs,
        &json!({ "timezone": "UTC" }),
    )
    .await?;
    assert_eq!(
        scoped_resp.status,
        StatusCode::OK,
        "{}",
        scoped_resp.text()?
    );
    let scoped = scoped_resp.json()?;
    assert_eq!(scoped["metrics"]["openCases"], 0);
    assert_eq!(scoped["metrics"]["casesOpenedInWindow"], 2);
    assert_eq!(scoped["runsWaitingForApproval"], 0);
    assert_eq!(scoped["aiMeasures"]["casesWorkedByAi"], 1);
    assert_eq!(scoped["aiMeasures"]["approvalsAsked"], 2);

    Ok(())
}

// ============================================================================
// #20489: the overview counts a case whatever became of its status and priority
// ============================================================================

#[tokio::test]
async fn overview_counts_the_cases_of_archived_statuses_and_priorities() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (project_id, user_id) = seed_project_and_user(&pool, "Overview").await?;
    let (new, closed, critical, high) = seed_case_taxonomy(&pool, project_id).await?;
    // Both lists hold one more, which the project no longer offers.
    let (vendor, urgent, team) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let sql = format!(
        r#"UPDATE "SecurityCaseStatus" SET "order" = 3 WHERE "_id" = '{closed}';
           UPDATE "SecurityCasePriority" SET "order" = 3 WHERE "_id" = '{high}';
           INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug",
               "color", "order", "isArchived")
           VALUES ('{vendor}', 1, '{project_id}', 'With a vendor', '{vendor}', '#a855f7', 2, TRUE);
           INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug",
               "color", "order", "isArchived")
           VALUES ('{urgent}', 1, '{project_id}', 'Urgent', '{urgent}', '#fb923c', 2, TRUE);
           INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{team}', 1, '{project_id}', 'Security', '{team}');
           INSERT INTO "SecurityCase" ("_id", "version", "projectId", "caseNumber",
               "caseNumberWithPrefix", "title", "entities", "securityCaseStatusId",
               "securityCasePriorityId", "assignedToUserId", "assignedToTeamId", "closedAt")
           VALUES
               (gen_random_uuid(), 1, '{project_id}', 1, 'SEC-1', 'Web shell', '[]',
                '{vendor}', '{critical}', '{user_id}', NULL, NULL),
               (gen_random_uuid(), 1, '{project_id}', 2, 'SEC-2', 'Password spray', '[]',
                '{new}', '{urgent}', NULL, '{team}', NULL),
               (gen_random_uuid(), 1, '{project_id}', 3, 'SEC-3', 'Port scan', '[]',
                '{closed}', '{high}', NULL, NULL, NOW());"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&pool)
        .await?;

    let router = common::router(build_pg_state(pool, None, None)?);
    let (pid, uid) = (project_id.to_string(), user_id.to_string());
    let overview = async |headers: &[(&str, &str)]| {
        let path = "/api/security-case/overview";
        send_json(&router, Method::POST, path, headers, &json!({})).await
    };
    let answer = overview(&common::member_headers(&uid, &pid, "ProjectOwner")).await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    let answer = answer.json()?;
    let figures = &answer["metrics"];
    assert_eq!(answer["myOpenCases"], 1);
    for (figure, count) in [
        ("openCases", 2),
        ("criticalOpenCases", 1),
        // Urgent stands between Critical and High.
        ("highOpenCases", 1),
        // The team's case is still nobody's.
        ("unassignedOpenCases", 1),
        ("casesOpenedInWindow", 3),
        ("casesClosedInWindow", 1),
    ] {
        assert_eq!(figures[figure], count, "{figure}");
    }
    assert_eq!(
        figures["openByStatus"],
        json!({ new.to_string(): 1, vendor.to_string(): 1 })
    );
    assert_eq!(
        figures["openByPriority"],
        json!({ critical.to_string(): 1, urgent.to_string(): 1, high.to_string(): 0 })
    );
    assert_eq!(
        figures["verdictsInWindow"],
        json!({ "True Positive": 0, "Benign Positive": 0, "False Positive": 0, "Undetermined": 1 })
    );
    let archived = |list: &str| -> Vec<(Value, Value)> {
        let rows = answer[list].as_array().into_iter().flatten();
        rows.map(|row| (row["name"].clone(), row["isArchived"].clone()))
            .collect()
    };
    let named = |name: &str, is_archived: bool| (json!(name), json!(is_archived));
    assert_eq!(
        archived("statuses"),
        [
            named("New", false),
            named("With a vendor", true),
            named("Closed", false)
        ]
    );
    assert_eq!(
        archived("priorities"),
        [
            named("Critical", false),
            named("Urgent", true),
            named("High", false)
        ]
    );

    // Who may not read the detections is told so, and not that there are none.
    let reader = Uuid::new_v4().to_string();
    let refused = overview(&common::member_headers(&reader, &pid, "ReadSecurityCase")).await?;
    assert_eq!(
        refused.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        refused.text()?
    );
    Ok(())
}

// ============================================================================
// #16399 (R2-T4-07): take-over enum/guards, page-now hold guard, approval text
// ============================================================================

#[tokio::test]
async fn p1_16399_take_over_page_now_and_approval_readout_state_machine_and_payload() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (project_id, user_id) = seed_project_and_user(&pool, "P1-16399").await?;
    let (status_open, _status_closed, priority_crit, _priority_high) =
        seed_case_taxonomy(&pool, project_id).await?;

    let non_ai_case = Uuid::new_v4();
    let ai_working_case = Uuid::new_v4();
    let held_case = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "version", "projectId", "caseNumber", "caseNumberWithPrefix",
               "title", "entities", "securityCaseStatusId", "securityCasePriorityId",
               "aiResponseState", "aiHoldOutcome", "aiHoldUntil",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES
               ($1, 1, $4, 1, 'SEC-1', 'Human Only Case', '[]'::jsonb, $5, $6,
                NULL, NULL, NULL, 'System', $7, $7),
               ($2, 1, $4, 2, 'SEC-2', 'AI Working Case', '[]'::jsonb, $5, $6,
                'Working', 'Holding', $7 + INTERVAL '10 minutes', 'System', $7, $7),
               ($3, 1, $4, 3, 'SEC-3', 'Held Case', '[]'::jsonb, $5, $6,
                'Working', 'Holding', $7 + INTERVAL '10 minutes', 'System', $7, $7)"#,
    )
    .bind(non_ai_case)
    .bind(ai_working_case)
    .bind(held_case)
    .bind(project_id)
    .bind(status_open)
    .bind(priority_crit)
    .bind(now)
    .execute(&pool)
    .await?;

    let state = build_pg_state(pool.clone(), None, Some(now))?;
    let router = common::router(Arc::clone(&state));
    let pid_str = project_id.to_string();
    let uid_str = user_id.to_string();
    let owner_hdrs = common::member_headers(&uid_str, &pid_str, "ProjectOwner");

    // 1. take-over on non-AI case MUST return 400 and leave aiResponseState NULL
    let take_non_ai = send(
        &router,
        Method::POST,
        &format!("/api/security-case/{non_ai_case}/ai-response/take-over"),
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(take_non_ai.status, StatusCode::BAD_REQUEST);
    let non_ai_state: Option<String> =
        sqlx::query_scalar(r#"SELECT "aiResponseState" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(non_ai_case)
            .fetch_one(&pool)
            .await?;
    assert!(non_ai_state.is_none());

    // 2. take-over on AI Working case MUST succeed, store 'TakenOver' (not 'TakenOverByPerson'),
    // and transition aiHoldOutcome -> 'TakenByPerson'; second call returns 400.
    let take_ok = send(
        &router,
        Method::POST,
        &format!("/api/security-case/{ai_working_case}/ai-response/take-over"),
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(take_ok.status, StatusCode::OK, "{}", take_ok.text()?);
    let row = sqlx::query(
        r#"SELECT "aiResponseState", "aiHandOffReason", "aiHoldOutcome"
           FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(ai_working_case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<String>, _>("aiResponseState")?
            .as_deref(),
        Some("HandedToPeople")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("aiHandOffReason")?
            .as_deref(),
        Some("TakenOver")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("aiHoldOutcome")?
            .as_deref(),
        Some("TakenByPerson")
    );

    let take_again = send(
        &router,
        Method::POST,
        &format!("/api/security-case/{ai_working_case}/ai-response/take-over"),
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(take_again.status, StatusCode::BAD_REQUEST);

    // 3. page-now on non-held case MUST return 400 and enqueue zero jobs
    let jobs_before: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs""#)
        .fetch_one(&pool)
        .await?;
    let page_non_held = send(
        &router,
        Method::POST,
        &format!("/api/security-case/{non_ai_case}/ai-response/page-now"),
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(page_non_held.status, StatusCode::BAD_REQUEST);
    let jobs_after: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(jobs_before, jobs_after);

    // 4. page-now on held case succeeds, sets 'PageNow', and second call returns 400
    let page_ok = send(
        &router,
        Method::POST,
        &format!("/api/security-case/{held_case}/ai-response/page-now"),
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(page_ok.status, StatusCode::OK, "{}", page_ok.text()?);
    let hold_after: Option<String> =
        sqlx::query_scalar(r#"SELECT "aiHoldOutcome" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(held_case)
            .fetch_one(&pool)
            .await?;
    assert_eq!(hold_after.as_deref(), Some("PageNow"));
    let page_again = send(
        &router,
        Method::POST,
        &format!("/api/security-case/{held_case}/ai-response/page-now"),
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(page_again.status, StatusCode::BAD_REQUEST);

    // 5. Playbook run approval readout: product gate + full SecurityPlaybookApprovalText fields
    let conn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "config", "secrets",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, 'Prod Cloudflare', 'Cloudflare', '{}'::jsonb, '{}'::jsonb, 'System', $3, $3)"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .bind(now)
    .execute(&pool)
    .await?;

    let playbook_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybook" (
               "_id", "version", "projectId", "name", "trigger", "steps",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, 'Edge Block Playbook', 'Manual', '[]'::jsonb, 'System', $3, $3)"#,
    )
    .bind(playbook_id)
    .bind(project_id)
    .bind(now)
    .execute(&pool)
    .await?;

    let run_id = Uuid::new_v4();
    let steps = json!([{
        "id": "step-block",
        "action": "Block Address",
        "requiresApproval": true,
        "config": { "connectionId": conn_id.to_string() }
    }]);
    let step_results = json!([{
        "stepId": "step-block",
        "status": "Waiting for Approval",
        "targets": [
            { "value": "203.0.113.55", "reason": "ThreatIntel", "state": "Proposed" },
            { "value": "198.51.100.1", "reason": "OnTheCase", "state": "Protected", "protectedBy": "198.51.100.0/24" }
        ]
    }]);
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" (
               "_id", "version", "projectId", "securityCaseId", "securityPlaybookId", "playbookName",
               "status", "trigger", "steps", "stepResults", "currentStepIndex",
               "triggeredByUserId", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, $3, $4, 'Edge Block Playbook', 'Waiting for Approval', 'Manual', $5, $6, 0, $7, 'System', $8, $8)"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(held_case)
    .bind(playbook_id)
    .bind(&steps)
    .bind(&step_results)
    .bind(user_id)
    .bind(now)
    .execute(&pool)
    .await?;

    // Gate: SecurityEvents product off -> 403
    state.set_product_off(
        ProductKey::SecurityEvents,
        ServerProductOffReason::SwitchedOff,
    );
    let off_resp = send(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/approval"),
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(off_resp.status, StatusCode::FORBIDDEN);
    state.clear_disabled_products();

    // Product ON -> full SecurityPlaybookApprovalText payload
    let approval_resp = send(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/approval"),
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(
        approval_resp.status,
        StatusCode::OK,
        "{}",
        approval_resp.text()?
    );
    let readout = approval_resp.json()?;
    assert_eq!(readout["runId"], run_id.to_string());
    assert_eq!(readout["stepIndex"], 0);
    assert_eq!(readout["stepId"], "step-block");
    assert_eq!(readout["standing"], "Waiting");
    assert!(readout["headline"]
        .as_str()
        .is_some_and(|h| h.contains("SEC-3") && h.contains("Held Case")));
    assert!(readout["action"]
        .as_str()
        .is_some_and(|a| a.contains("Prod Cloudflare")));
    let targets = readout["targets"].as_array().ok_or("missing targets")?;
    assert_eq!(targets.len(), 1);
    assert!(targets[0]
        .as_str()
        .is_some_and(|t| t.contains("203.0.113.55")));
    let left_alone = readout["leftAlone"].as_array().ok_or("missing leftAlone")?;
    assert_eq!(left_alone.len(), 1);
    assert!(left_alone[0]
        .as_str()
        .is_some_and(|t| t.contains("198.51.100.1")));
    assert!(readout["source"]
        .as_str()
        .is_some_and(|s| s.contains("Edge Block Playbook")));
    assert!(readout["evidence"]
        .as_array()
        .is_some_and(|e| !e.is_empty()));
    assert!(readout["undo"].as_str().is_some_and(|u| !u.is_empty()));

    Ok(())
}

// ============================================================================
// #16401 (R2-T4-09): atomic blocklist feed secret rotate/revoke + audit + 400
// ============================================================================

/// A security case, what the AI and the playbooks do on it and the secret of a blocklist feed are
/// for the Security roles. Who holds none is refused each of their routes, and who may only read
/// them each change, also one that writes nothing but columns the server sets.
#[tokio::test]
async fn cases_runs_and_feed_secrets_are_refused_to_who_may_not_read_or_change_them() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (project, _) = seed_project_and_user(&pool, "Cases and feeds").await?;
    let (open, _, critical, _) = seed_case_taxonomy(&pool, project).await?;
    let (severity, _) = seed_incident_taxonomy(&pool, project).await?;
    let [case, action, run, feed] = [(); 4].map(|()| Uuid::new_v4());
    let secret = legacy_hash_bare("what-every-firewall-reads-it-with", TEST_SECRET);
    let steps = json!([{ "id": "block", "action": "Block Address", "requiresApproval": true, "config": {} }]);
    let results = json!([{
        "stepId": "block", "status": "Waiting for Approval",
        "targets": [{ "value": "203.0.113.7", "reason": "On the Case", "state": "Proposed" }],
    }]);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "caseNumberWithPrefix",
               "title", "securityCaseStatusId", "securityCasePriorityId", "aiResponseState",
               "aiHoldOutcome")
           VALUES ('{case}', 1, '{project}', 'SEC-1', 'Payroll export by jane.doe', '{open}',
               '{critical}', 'Working', 'Holding');
           INSERT INTO "SecurityCaseEvidence" ("_id", "version", "projectId", "securityCaseId",
               "kind", "name", "eventUid", "eventSnapshot")
           VALUES (gen_random_uuid(), 1, '{project}', '{case}', 'Event', 'jane.doe read payroll',
               'evt-1', '{snapshot}');
           INSERT INTO "SecurityCaseAiAction" ("_id", "version", "projectId", "securityCaseId",
               "kind", "status", "reason", "askedAt")
           VALUES ('{action}', 1, '{project}', '{case}', 'TakeCase', 'Asked', 'SettingAsks', NOW());
           INSERT INTO "SecurityPlaybookRun" ("_id", "version", "projectId", "securityCaseId",
               "playbookName", "status", "trigger", "steps", "stepResults")
           VALUES ('{run}', 1, '{project}', '{case}', 'Contain jane.doe', 'Waiting for Approval',
               'Manual', '{steps}', '{results}');
           INSERT INTO "SecurityBlocklistFeed" ("_id", "version", "projectId", "name", "firewall",
               "secret", "secretHint", "secretMadeAt")
           VALUES ('{feed}', 1, '{project}', 'Edge firewalls', 'PaloAlto', '{secret}', 'with', NOW());"#,
        snapshot = json!({ "eventUid": "evt-1", "message": "jane.doe read payroll" }),
    )))
    .execute(&pool)
    .await?;

    let audit = Arc::new(RecordingAuditEmitter::default());
    let state = build_pg_state(pool.clone(), Some(Arc::clone(&audit)), None)?;
    let router = common::router(state);
    let project = project.to_string();
    let [viewer, reader, worker, key] = [(); 4].map(|()| Uuid::new_v4().to_string());
    let viewer = common::member_headers(&viewer, &project, "Viewer");
    let reader = common::member_headers(&reader, &project, "SecurityViewer");
    let worker = common::member_headers(&worker, &project, "SecurityMember");
    let labels_alone = vec![UserPermission::allow("ReadProjectLabel")];
    let key = common::api_key_holding(&project, &key, labels_alone, false);

    let of_case = |route: &str| format!("/api/security-case/{case}/{route}");
    let of_run = |route: &str| format!("/api/security-playbook-run/{route}");
    let of_feed = |route: &str| format!("/api/security-blocklist-feed/{feed}/{route}");
    let block =
        json!({ "securityCaseId": case, "value": "203.0.113.7", "values": ["203.0.113.8"] });
    let event = json!({ "eventUid": "evt-2", "time": Utc::now().to_rfc3339() });
    let reads = [
        ("/api/security-case/overview".to_string(), json!({})),
        (of_case("ai-triage"), json!({})),
        (
            of_case("ai-triage/evidence"),
            json!({ "runId": Uuid::new_v4(), "citationId": "C1" }),
        ),
        (of_case("ai-response"), json!({})),
        (of_run(&format!("{run}/approval")), json!({})),
    ];
    let changes = [
        (of_case("ai-triage/start"), json!({})),
        (of_case("ai-response/start"), json!({})),
        (of_case("ai-response/take-over"), json!({})),
        (of_case("ai-response/page-now"), json!({})),
        (
            of_case(&format!("ai-response/actions/{action}/approve")),
            json!({}),
        ),
        (
            of_case(&format!("ai-response/actions/{action}/decline")),
            json!({}),
        ),
        (
            of_case("declare-incident"),
            json!({ "incidentSeverityId": severity }),
        ),
        (
            "/api/security-case-evidence/add-events".to_string(),
            json!({ "securityCaseId": case, "events": [event] }),
        ),
        (of_run(&format!("{run}/approve")), json!({})),
        (of_run(&format!("{run}/reject")), json!({})),
        (
            of_run(&format!("{run}/undo")),
            json!({ "stepId": "block", "value": "203.0.113.7" }),
        ),
        (of_run("block-address"), block.clone()),
        (of_run("block-campaign"), block),
    ];
    let secrets = ["rotate-secret", "revoke-secret"].map(|route| (of_feed(route), json!({})));

    let stored = async || -> TestResult<Vec<Value>> {
        let mut rows = Vec::new();
        for table in [
            "SecurityCase",
            "SecurityCaseEvidence",
            "SecurityCaseAiAction",
            "SecurityCaseFeed",
            "SecurityPlaybookRun",
            "SecurityBlocklistFeed",
            "Incident",
            "AIRun",
        ] {
            let of_table = format!(r#"SELECT to_jsonb(r) FROM "{table}" r ORDER BY r."_id""#);
            let of_table = sqlx::query_scalar(sqlx::AssertSqlSafe(of_table));
            rows.extend(of_table.fetch_all(&pool).await?);
        }
        Ok(rows)
    };
    let before = stored().await?;
    let mut let_through = Vec::new();
    for (who, headers, refused) in [
        (
            "a viewer",
            &viewer,
            [&reads[..], &changes, &secrets].concat(),
        ),
        ("a key", &key, [&reads[..], &changes, &secrets].concat()),
        (
            "a security viewer",
            &reader,
            [&changes[..], &secrets].concat(),
        ),
        ("a security member", &worker, secrets.to_vec()),
    ] {
        for (path, body) in refused {
            let answer = send_json(&router, Method::POST, &path, headers, &body).await?;
            let said = answer.text()?;
            let is_refused = answer.status == StatusCode::UNPROCESSABLE_ENTITY;
            if !is_refused || said.contains("jane.doe") {
                let_through.push(format!("{who} at {path}: {} {said}", answer.status));
            }
        }
    }
    assert!(let_through.is_empty(), "{let_through:#?}");
    assert_eq!(stored().await?, before);
    assert_eq!(audit.events.lock().len(), 0);

    // Who may read them does, and is told that there is no such triage.
    for (path, body) in reads {
        let answer = send_json(&router, Method::POST, &path, &reader, &body).await?;
        let expected = if path.ends_with("/evidence") {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::OK
        };
        assert_eq!(answer.status, expected, "{path}: {}", answer.text()?);
    }
    Ok(())
}

#[tokio::test]
async fn p1_16401_blocklist_feed_rotate_and_revoke_atomic_audit_and_validation() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (project_id, user_id) = seed_project_and_user(&pool, "P1-16401").await?;
    let audit = Arc::new(RecordingAuditEmitter::default());
    let now = Utc::now();
    let state = build_pg_state(pool.clone(), Some(Arc::clone(&audit)), Some(now))?;
    let router = common::router(state);

    let feed_id = Uuid::new_v4();
    let initial_hash = legacy_hash_bare("initial-plaintext-secret-0123456789", TEST_SECRET);
    sqlx::query(
        r#"INSERT INTO "SecurityBlocklistFeed" (
               "_id", "version", "projectId", "name", "firewall", "family",
               "secret", "secretHint", "secretMadeAt",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, 'Edge Palo Alto', 'PaloAlto', 'Both', $3, '6789', $4, 'System', $4, $4)"#,
    )
    .bind(feed_id)
    .bind(project_id)
    .bind(&initial_hash)
    .bind(now)
    .execute(&pool)
    .await?;

    let pid_str = project_id.to_string();
    let uid_str = user_id.to_string();
    let admin_hdrs = common::member_headers(&uid_str, &pid_str, "SecurityAdmin");

    // 1. Malformed feed UUID -> 400 "Name the feed by its ID." on both endpoints
    for action in ["rotate-secret", "revoke-secret"] {
        let bad = send(
            &router,
            Method::POST,
            &format!("/api/security-blocklist-feed/not-a-uuid/{action}"),
            &admin_hdrs,
            None,
        )
        .await?;
        assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{action}");
        assert_eq!(bad.json()?["message"], "Name the feed by its ID.");
    }

    // 2. Rotate secret: atomic PG update + Cache-Control: no-store + audit log event
    let rot = send(
        &router,
        Method::POST,
        &format!("/api/security-blocklist-feed/{feed_id}/rotate-secret"),
        &admin_hdrs,
        None,
    )
    .await?;
    assert_eq!(rot.status, StatusCode::OK, "{}", rot.text()?);
    assert_eq!(rot.header(header::CACHE_CONTROL.as_str()), Some("no-store"));
    let rot_json = rot.json()?;
    let new_secret = rot_json["secret"].as_str().ok_or("missing secret")?;
    let expected_hint = &new_secret[new_secret.len().saturating_sub(4)..];
    assert_eq!(rot_json["secretHint"], expected_hint);
    assert!(rot_json["previousSecretExpiresAt"].as_str().is_some());

    let rot_row = sqlx::query(
        r#"SELECT "secret", "secretHint", "secretMadeAt", "previousSecret",
                  "previousSecretExpiresAt", "revokedAt", "version"
           FROM "SecurityBlocklistFeed" WHERE "_id" = $1"#,
    )
    .bind(feed_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        rot_row.try_get::<Option<String>, _>("secret")?.as_deref(),
        Some(legacy_hash_bare(new_secret, TEST_SECRET).as_str())
    );
    assert_eq!(
        rot_row
            .try_get::<Option<String>, _>("secretHint")?
            .as_deref(),
        Some(expected_hint)
    );
    assert!(rot_row
        .try_get::<Option<DateTime<Utc>>, _>("secretMadeAt")?
        .is_some());
    assert_eq!(
        rot_row
            .try_get::<Option<String>, _>("previousSecret")?
            .as_deref(),
        Some(initial_hash.as_str())
    );
    assert!(rot_row
        .try_get::<Option<DateTime<Utc>>, _>("previousSecretExpiresAt")?
        .is_some());
    assert!(rot_row
        .try_get::<Option<DateTime<Utc>>, _>("revokedAt")?
        .is_none());
    // Exactly ONE atomic UPDATE bumped version from 1 to 2!
    assert_eq!(rot_row.try_get::<i32, _>("version")?, 2);

    // 3. Revoke secret: atomic PG update + Cache-Control: no-store + audit log event
    let rev = send(
        &router,
        Method::POST,
        &format!("/api/security-blocklist-feed/{feed_id}/revoke-secret"),
        &admin_hdrs,
        None,
    )
    .await?;
    assert_eq!(rev.status, StatusCode::OK, "{}", rev.text()?);
    assert_eq!(rev.header(header::CACHE_CONTROL.as_str()), Some("no-store"));

    let rev_row = sqlx::query(
        r#"SELECT "secret", "secretHint", "secretMadeAt", "previousSecret",
                  "previousSecretExpiresAt", "revokedAt", "version"
           FROM "SecurityBlocklistFeed" WHERE "_id" = $1"#,
    )
    .bind(feed_id)
    .fetch_one(&pool)
    .await?;
    assert!(rev_row.try_get::<Option<String>, _>("secret")?.is_none());
    assert!(rev_row
        .try_get::<Option<String>, _>("secretHint")?
        .is_none());
    assert!(rev_row
        .try_get::<Option<DateTime<Utc>>, _>("secretMadeAt")?
        .is_none());
    assert!(rev_row
        .try_get::<Option<String>, _>("previousSecret")?
        .is_none());
    assert!(rev_row
        .try_get::<Option<DateTime<Utc>>, _>("previousSecretExpiresAt")?
        .is_none());
    assert!(rev_row
        .try_get::<Option<DateTime<Utc>>, _>("revokedAt")?
        .is_some());
    // Exactly ONE atomic UPDATE bumped version from 2 to 3!
    assert_eq!(rev_row.try_get::<i32, _>("version")?, 3);

    // Verify audit log recorded BOTH rotate and revoke updates!
    let logged = audit.events.lock();
    let feed_audits: Vec<&AuditEvent> = logged
        .iter()
        .filter(|e| e.table_name == "SecurityBlocklistFeed" && e.record_id == feed_id.to_string())
        .collect();
    assert_eq!(
        feed_audits.len(),
        2,
        "expected 2 audit events: {feed_audits:?}"
    );
    assert!(feed_audits.iter().all(|e| e.operation == "update"));

    Ok(())
}
