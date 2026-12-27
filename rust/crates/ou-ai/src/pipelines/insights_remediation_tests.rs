//! Behavioral HTTP router, mock-store, and live-PostgreSQL tests covering
//! `pipelines/insights_remediation.rs`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use chrono::Utc;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::{AtomicCacheBackend, CacheError};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::workspace_messaging::{WorkspaceMessaging, WorkspaceMessagingRelay};
use ou_db_pg::{
    PgService, PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use super::*;
use crate::code_webhooks::ProductNameSource;
use crate::governance::ProjectBillingState;
use crate::llm::{LLMProviderConfig, LlmType};
use crate::pipelines::{
    build_app_pipelines_router, build_test_pipelines_router_without_auth,
    AiFirstResponderHoldReleaser, AiState,
};
use crate::remediation::compute_remediation_plan_fingerprint;
use crate::store::{
    AiInsightRecord, AiPipelineStore, AiRunRecord, AppendRunEventInput,
    AutoRemediationSuggestionRecord, InMemoryAiPipelinesStore,
};
use crate::PgAiPipelinesStore;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn test_provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: None,
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

struct MockHoldReleaser(u64);

#[async_trait]
impl AiFirstResponderHoldReleaser for MockHoldReleaser {
    async fn release_holds(
        &self,
        _project_id: &str,
        _is_alert: bool,
        _record_id: &str,
        _reason: &str,
    ) -> Result<u64, AiError> {
        Ok(self.0)
    }
}

struct CountingAtomicCache {
    next_count: AtomicU64,
    fail: bool,
}

#[async_trait]
impl AtomicCacheBackend for CountingAtomicCache {
    async fn set_if_absent(
        &self,
        _key: &str,
        _value: String,
        _ttl: Duration,
    ) -> Result<bool, CacheError> {
        Ok(true)
    }

    async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Ok(None)
    }

    async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
        Ok(true)
    }

    async fn increment_by_with_expiry(
        &self,
        _key: &str,
        delta: u64,
        _ttl: Duration,
    ) -> Result<u64, CacheError> {
        if self.fail {
            return Err(CacheError::Backend("redis offline".to_string()));
        }
        Ok(self.next_count.fetch_add(delta, Ordering::SeqCst) + delta)
    }
}

async fn post_json(
    app: &axum::Router,
    uri: &str,
    body: Value,
    auth: Option<(&str, &str)>,
) -> Result<(StatusCode, Value, axum::http::HeaderMap), Box<dyn std::error::Error>> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some((token, tenant)) = auth {
        builder = builder
            .header("authorization", format!("Bearer {token}"))
            .header("tenantid", tenant);
    }
    let resp = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string()))?)
        .await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?;
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed, headers))
}

#[tokio::test]
async fn covers_in_memory_first_responder_insights_remediation_and_rate_limits() -> TestResult {
    let project_id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &test_provider(),
    ));
    let state = Arc::new(AiState::new(test_provider()).with_store(store.clone()));
    state
        .billing
        .upsert_project(ProjectBillingState::enabled(&project_id, 10_000));
    let app = build_test_pipelines_router_without_auth(Arc::clone(&state));

    // 1. first_responder_page_now: both IDs, neither ID, fallback without PG/releaser, and custom releaser
    let (st, _, _) = post_json(
        &app,
        "/api/ai-first-responder/page-now",
        json!({ "projectId": project_id, "incidentId": Uuid::new_v4(), "alertId": Uuid::new_v4() }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, body, _) = post_json(
        &app,
        "/api/ai-first-responder/page-now",
        json!({ "projectId": project_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Send one of incidentId or alertId.");

    let inc_id = Uuid::new_v4().to_string();
    let (st, body, _) = post_json(
        &app,
        "/api/ai-first-responder/page-now",
        json!({ "projectId": project_id, "incidentId": inc_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["startedRuns"], 0);
    assert_eq!(body["paged"], false);

    let state_releaser = Arc::new(
        AiState::new(test_provider())
            .with_store(store.clone())
            .with_first_responder_hold_releaser(Arc::new(MockHoldReleaser(2))),
    );
    let app_releaser = build_test_pipelines_router_without_auth(state_releaser);
    let (st, body, _) = post_json(
        &app_releaser,
        "/api/ai-first-responder/page-now",
        json!({ "projectId": project_id, "alertId": Uuid::new_v4(), "reason": "Urgent" }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["startedRuns"], 2);
    assert_eq!(body["paged"], true);

    // 2. AI insight verdict, resolve (including already Resolved/Dismissed), reopen, and triage-run
    let insight_id = Uuid::new_v4().to_string();
    let run_id = Uuid::new_v4().to_string();
    let now = Utc::now();
    let mut triage_run = AiRunRecord::new(&run_id, &project_id, "InsightTriage", "Error");
    triage_run.started_at = Some(now);
    triage_run.error_message = Some("timed out".to_string());
    store.create_run(triage_run).await?;
    store
        .append_run_event(AppendRunEventInput {
            id: None,
            project_id: project_id.clone(),
            ai_run_id: run_id.clone(),
            event_type: "ProgressLog".to_string(),
            sequence: Some(1),
            tool_name: None,
            tool_arguments: None,
            result_summary: Some(json!({ "message": "Checking logs" })),
            content_payload: None,
            citation_id: None,
            user_id: None,
        })
        .await?;

    store
        .create_insight(AiInsightRecord {
            id: insight_id.clone(),
            project_id: project_id.clone(),
            insight_type: "NewException".to_string(),
            status: "Open".to_string(),
            severity: "High".to_string(),
            fingerprint: "fp-ir-1".to_string(),
            title: "NPE".to_string(),
            detail_markdown: "details".to_string(),
            service_name: Some("api".to_string()),
            evidence: None,
            first_seen_at: now,
            last_seen_at: now,
            occurrence_count: 3,
            triage_ai_run_id: Some(run_id.clone()),
            fix_ai_run_id: None,
            triage_summary_markdown: None,
            triage_completed_at: None,
            human_verdict: None,
            human_verdict_at: None,
            human_verdict_by_user_id: None,
            classification: None,
        })
        .await?;

    // Invalid verdict -> 400
    let (st, _, _) = post_json(
        &app,
        "/api/ai-insight/verdict",
        json!({ "projectId": project_id, "insightId": insight_id, "verdict": "Maybe" }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Valid verdict Confirmed -> 200
    let (st, body, _) = post_json(
        &app,
        "/api/ai-insight/verdict",
        json!({ "projectId": project_id, "insightId": insight_id, "verdict": "Confirmed" }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["verdict"], "Confirmed");

    // Triage run with events & Error status -> mayTryAgain = true
    let (st, body, _) = post_json(
        &app,
        "/api/ai-insight/triage-run",
        json!({ "projectId": project_id, "insightId": insight_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["mayTryAgain"], true);
    assert_eq!(body["events"].as_array().map(Vec::len), Some(1));

    // Missing insightId -> 400; missing insight -> 404
    let (st, _, _) = post_json(
        &app,
        "/api/ai-insight/triage-run",
        json!({ "projectId": project_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = post_json(
        &app,
        "/api/ai-insight/triage-run",
        json!({ "projectId": project_id, "insightId": Uuid::new_v4() }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Insight without triage_ai_run_id -> run: null
    let insight_no_run = Uuid::new_v4().to_string();
    store
        .create_insight(AiInsightRecord {
            id: insight_no_run.clone(),
            project_id: project_id.clone(),
            insight_type: "NewException".to_string(),
            status: "Dismissed".to_string(),
            severity: "Low".to_string(),
            fingerprint: "fp-ir-2".to_string(),
            title: "Dismissed one".to_string(),
            detail_markdown: "details".to_string(),
            service_name: None,
            evidence: None,
            first_seen_at: now,
            last_seen_at: now,
            occurrence_count: 1,
            triage_ai_run_id: None,
            fix_ai_run_id: None,
            triage_summary_markdown: None,
            triage_completed_at: None,
            human_verdict: None,
            human_verdict_at: None,
            human_verdict_by_user_id: None,
            classification: None,
        })
        .await?;
    let (st, body, _) = post_json(
        &app,
        "/api/ai-insight/triage-run",
        json!({ "projectId": project_id, "insightId": insight_no_run }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["run"], Value::Null);

    // Resolve dismissed insight -> 400; resolve open -> 200; resolve again -> 400; reopen -> 200
    let (st, _, _) = post_json(
        &app,
        "/api/ai-insight/resolve",
        json!({ "projectId": project_id, "insightId": insight_no_run }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, body, _) = post_json(
        &app,
        "/api/ai-insight/resolve",
        json!({ "projectId": project_id, "insightId": insight_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], "Resolved");

    let (st, _, _) = post_json(
        &app,
        "/api/ai-insight/resolve",
        json!({ "projectId": project_id, "insightId": insight_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, body, _) = post_json(
        &app,
        "/api/ai-insight/reopen",
        json!({ "projectId": project_id, "insightId": insight_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], "ActionRequired");

    // The closing of a noted insight is undone: it is noted again and asks for nothing.
    let (st, _, _) = post_json(
        &app,
        "/api/ai-insight/resolve",
        json!({ "projectId": project_id, "insightId": insight_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, body, _) = post_json(
        &app,
        "/api/ai-insight/reopen",
        json!({ "projectId": project_id, "insightId": insight_id, "asNoted": true }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], "Detected");

    // A person has a noted insight ask for attention.
    let (st, body, _) = post_json(
        &app,
        "/api/ai-insight/reopen",
        json!({ "projectId": project_id, "insightId": insight_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], "ActionRequired");

    // 3. Auto-remediation approve, dry-run, dismiss, save-as-runbook, try-again, round, round-try-again (in-memory)
    let sugg_id = Uuid::new_v4().to_string();
    let mut sugg = AutoRemediationSuggestionRecord::new(&sugg_id, &project_id, "Suggested");
    sugg.incident_id = Some(inc_id.clone());
    sugg.runbook_id = Some(Uuid::new_v4().to_string());
    sugg.ai_run_id = Some(run_id.clone());
    let fp = compute_remediation_plan_fingerprint(
        &sugg.suggestion_type,
        sugg.runbook_id.as_deref(),
        None,
        None,
    );
    store.create_remediation_suggestion(sugg).await?;

    // Missing suggestionId -> 400; unknown suggestionId -> 404
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/approve",
        json!({ "projectId": project_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/approve",
        json!({ "projectId": project_id, "suggestionId": Uuid::new_v4() }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Fingerprint mismatch -> 409 Conflict
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/approve",
        json!({ "projectId": project_id, "suggestionId": sugg_id, "expectedPlanFingerprint": "0000000000000000" }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::CONFLICT);

    // Dry-run on Runbook suggestion -> 400
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/dry-run",
        json!({ "projectId": project_id, "suggestionId": sugg_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Save-as-runbook without PG -> 500
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/save-as-runbook",
        json!({ "projectId": project_id, "suggestionId": sugg_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // Approve with matching fingerprint -> 200; approve again (Approved != Suggested) -> 400
    let (st, body, _) = post_json(
        &app,
        "/api/auto-remediation/approve",
        json!({ "projectId": project_id, "suggestionId": sugg_id, "expectedPlanFingerprint": fp }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], "Approved");

    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/approve",
        json!({ "projectId": project_id, "suggestionId": sugg_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Dismiss Approved -> 400
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/dismiss",
        json!({ "projectId": project_id, "suggestionId": sugg_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Dismiss Suggested: fingerprint mismatch -> 409; valid -> 200
    let sugg2_id = Uuid::new_v4().to_string();
    let mut sugg2 = AutoRemediationSuggestionRecord::new(&sugg2_id, &project_id, "Suggested");
    sugg2.suggestion_type = "CommandPlan".to_string();
    sugg2.command_plan = Some(json!({
        "commands": [{ "stepType": "shell", "command": "rm -rf /", "tier": "Destructive" }]
    }));
    store.create_remediation_suggestion(sugg2).await?;

    // Dry-run with no cloud changes -> 400
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/dry-run",
        json!({ "projectId": project_id, "suggestionId": sugg2_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Dismiss fingerprint mismatch -> 409; valid dismiss -> 200
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/dismiss",
        json!({ "projectId": project_id, "suggestionId": sugg2_id, "expectedPlanFingerprint": "bad" }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, body, _) = post_json(
        &app,
        "/api/auto-remediation/dismiss",
        json!({ "projectId": project_id, "suggestionId": sugg2_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], "Dismissed");

    // Try again: about one record, and never said to be done where no decision is kept.
    for asked_about in [
        json!({ "projectId": project_id, "incidentId": inc_id, "alertId": Uuid::new_v4() }),
        json!({ "projectId": project_id }),
    ] {
        let (st, body, _) =
            post_json(&app, "/api/auto-remediation/try-again", asked_about, None).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(
            body["message"],
            "Send exactly one of incidentId and alertId."
        );
    }
    let (st, body, _) = post_json(
        &app,
        "/api/auto-remediation/try-again",
        json!({ "projectId": project_id, "incidentId": inc_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{body}");

    // round & round-try-again on Planning + failed AIRun
    let sugg3_id = Uuid::new_v4().to_string();
    let mut sugg3 = AutoRemediationSuggestionRecord::new(&sugg3_id, &project_id, "Planning");
    sugg3.incident_id = Some(inc_id.clone());
    sugg3.ai_run_id = Some(run_id.clone());
    store.create_remediation_suggestion(sugg3).await?;

    let (st, body, _) = post_json(
        &app,
        "/api/auto-remediation/round",
        json!({ "projectId": project_id, "suggestionId": sugg3_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["mayTryAgain"], true);

    let (st, body, _) = post_json(
        &app,
        "/api/auto-remediation/round-try-again",
        json!({ "projectId": project_id, "suggestionId": sugg3_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(body["runId"].is_string());

    // 4. count_round_request: failing backend fails open; over-limit returns 429 with Retry-After!
    let auth = Arc::new(InMemoryAuthResolver::new("round-rl-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.clone(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.clone(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    auth.set_user_tenant_permissions(
        user_id.clone(),
        project_id.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    let state_fail_rl = Arc::new(
        AiState::new(test_provider())
            .with_store(store.clone())
            .with_auth_resolver(auth.clone())
            .with_remediation_round_counters(Arc::new(CountingAtomicCache {
                next_count: AtomicU64::new(0),
                fail: true,
            })),
    );
    let app_fail_rl = build_app_pipelines_router(state_fail_rl);
    let (st, _, _) = post_json(
        &app_fail_rl,
        "/api/auto-remediation/round",
        json!({ "projectId": project_id, "suggestionId": sugg3_id }),
        Some((&token, &project_id)),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let state_over_rl = Arc::new(
        AiState::new(test_provider())
            .with_store(store)
            .with_auth_resolver(auth)
            .with_remediation_round_counters(Arc::new(CountingAtomicCache {
                next_count: AtomicU64::new(RoundBucket::TryAgain.per_user_limit()),
                fail: false,
            })),
    );
    state_over_rl
        .billing
        .upsert_project(ProjectBillingState::enabled(&project_id, 10_000));
    let app_over_rl = build_app_pipelines_router(state_over_rl);
    let (st, _, headers) = post_json(
        &app_over_rl,
        "/api/auto-remediation/try-again",
        json!({ "projectId": project_id, "incidentId": inc_id }),
        Some((&token, &project_id)),
    )
    .await?;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.get(header::RETRY_AFTER).is_some());

    // Direct RoundBucket::Read refusal check too
    assert!(RoundBucket::Read.refusal().contains("too often"));
    assert_eq!(js_trim_lowercase("  Fix API  "), "fix api");

    Ok(())
}

#[tokio::test]
async fn covers_live_postgres_page_now_dismiss_dry_run_save_runbook_and_round_retry() -> TestResult
{
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let pipeline_store = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&db),
    ));

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let inc_state_open = Uuid::new_v4();
    let inc_state_resolved = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'Rem Co', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("rem-co-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Grace Hopper', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("grace-{}@rem.co", user_id.simple()))
    .bind(format!("grace-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isResolvedState", "isArchived")
           VALUES ($1, 1, $2, 'Investigating', 'inv', '#ffaa00', 1, FALSE, FALSE),
                  ($3, 1, $2, 'Resolved', 'res', '#00aa00', 2, TRUE, FALSE)"#,
    )
    .bind(inc_state_open)
    .bind(project_id)
    .bind(inc_state_resolved)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug", "incidentNumber",
               "currentIncidentStateId", "incidentSeverityId", "declaredAt",
               "isOwnerNotifiedOfResourceCreation", "isScopedToStatusPages",
               "linkedAlertCount", "pauseMonitoring"
           )
           VALUES ($1, 1, $2, 'API crash', 'api-crash', 7, $3, $4, NOW(), FALSE, FALSE, 0, FALSE)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state_open)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isArchived")
           VALUES ($1, 1, $2, 'Open', '#ff0000', 1, FALSE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "version", "projectId", "title", "currentAlertStateId",
               "alertSeverityId", "isOwnerNotifiedOfAlertCreation"
           )
           VALUES ($1, 1, $2, 'CPU high', $3, $4, FALSE)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;

    // Waiting AI hold on inc_id for first_responder_page_now
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "version", "projectId", "triggeredByIncidentId", "status",
               "statusMessage", "aiHoldOutcome", "userNotificationEventType",
               "isObserverPage", "onCallPolicyExecutionRepeatCount",
               "scheduleGapRetryCount", "testPageWalksEscalation"
           )
           VALUES ($1, 1, $2, $3, 'Waiting', 'Holding', 'Holding', 'IncidentCreated', FALSE, 0, 0, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    let auth = Arc::new(InMemoryAuthResolver::new("pg-rem-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    auth.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    let state = Arc::new(
        AiState::new(test_provider())
            .with_store(pipeline_store.clone())
            .with_auth_resolver(auth.clone()),
    );
    state
        .billing
        .upsert_project(ProjectBillingState::enabled(project_id.to_string(), 10_000));
    let app = build_app_pipelines_router(Arc::clone(&state));
    let auth_hdr = Some((token.as_str(), project_id.to_string()));
    let hdr_ref = auth_hdr.as_ref().map(|(t, p)| (*t, p.as_str()));

    // 1. Page now resolves Grace Hopper's name and releases the hold in PG!
    let (st, body, _) = post_json(
        &app,
        "/api/ai-first-responder/page-now",
        json!({ "projectId": project_id, "incidentId": inc_id }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["startedRuns"], 1);
    assert_eq!(body["holdReleased"], true);
    let why_early = r#"SELECT "pagingStartedEarlyReason" FROM "OnCallDutyPolicyExecutionLog"
        WHERE "triggeredByIncidentId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#;
    let reason: Option<String> = sqlx::query_scalar(why_early)
        .bind(inc_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(reason.as_deref(), Some("Grace Hopper pressed Page now."));

    // Somebody without a name is named by the part of their address before the "@", and what
    // the request gives as a reason is not read (#17296).
    sqlx::query(
        r#"UPDATE "User" SET "name" = NULL, "email" = 'grace@example.com' WHERE "_id" = $1"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "version", "projectId", "triggeredByIncidentId", "status",
               "statusMessage", "aiHoldOutcome", "userNotificationEventType",
               "isObserverPage", "onCallPolicyExecutionRepeatCount",
               "scheduleGapRetryCount", "testPageWalksEscalation"
           )
           VALUES ($1, 1, $2, $3, 'Waiting', 'Holding', 'Holding', 'IncidentCreated', FALSE, 0, 0, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    let (st, body, _) = post_json(
        &app,
        "/api/ai-first-responder/page-now",
        json!({ "projectId": project_id, "incidentId": inc_id, "reason": "Everything is on fire" }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["startedRuns"], 1);
    let reason: Option<String> = sqlx::query_scalar(why_early)
        .bind(inc_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(reason.as_deref(), Some("grace pressed Page now."));
    // What a press says of the runs it started is told by each run, and by nothing else.
    let entries: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "IncidentFeed" WHERE "incidentId" = $1"#)
            .bind(inc_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(entries, 0);

    // 2. Verified CommandPlan suggestion -> save_as_runbook creates disabled Runbook + posts feed!
    let verified_sugg_id = Uuid::new_v4();
    let command_plan = json!({
        "executionStatus": "Succeeded",
        "commands": [{
            "sequence": 1,
            "stepType": "Kubectl",
            "command": "kubectl rollout restart deployment/api -n prod",
            "runnerId": Uuid::new_v4().to_string(),
            "kubernetesClusterId": Uuid::new_v4().to_string(),
            "policyVerdict": "AutoApproved",
            "tier": "SafeWrite",
            "rationale": "Restart stuck pods",
            "expectedEffect": "Fresh healthy pods",
            "execution": { "status": "Succeeded" }
        }]
    });
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "status", "executionMode",
               "suggestionType", "verificationStatus", "commandPlan"
           )
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Verified', $4)"#,
    )
    .bind(verified_sugg_id)
    .bind(project_id)
    .bind(inc_id)
    .bind(&command_plan)
    .execute(&pool)
    .await?;

    // With Runbooks product off (only `code` enabled in SERVER_PRODUCTS) -> refused
    let products_off = ServerProducts::new(Arc::clone(&db), "code", false);
    let app_rb_off = build_app_pipelines_router(Arc::new(
        (*state).clone().with_server_products(products_off),
    ));
    let (st, _, _) = post_json(
        &app_rb_off,
        "/api/auto-remediation/save-as-runbook",
        json!({ "projectId": project_id, "suggestionId": verified_sugg_id }),
        hdr_ref,
    )
    .await?;
    assert!(st.is_client_error());

    // Save as runbook succeeds first time, refuses second time (already saved)!
    let (st, body, _) = post_json(
        &app,
        "/api/auto-remediation/save-as-runbook",
        json!({ "projectId": project_id, "suggestionId": verified_sugg_id }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let saved_runbook_id = Uuid::parse_str(
        body["runbookId"]
            .as_str()
            .ok_or("expected runbookId string")?,
    )?;

    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/save-as-runbook",
        json!({ "projectId": project_id, "suggestionId": verified_sugg_id }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 3. PG CAS dismiss + feed post
    let dismiss_sugg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "status", "executionMode",
               "suggestionType", "runbookNameSnapshot"
           )
           VALUES ($1, 1, $2, $3, 'Suggested', 'Suggest', 'Runbook', 'Recycle Pool')"#,
    )
    .bind(dismiss_sugg_id)
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    let (st, body, _) = post_json(
        &app,
        "/api/auto-remediation/dismiss",
        json!({ "projectId": project_id, "suggestionId": dismiss_sugg_id, "from": "Slack" }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], "Dismissed");

    // 4. Try again on an incident and an alert: decided once, and not again a moment later.
    let (st, body, _) = post_json(
        &app,
        "/api/auto-remediation/try-again",
        json!({ "projectId": project_id, "incidentId": inc_id }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["result"], "Evaluated");

    let (st, body, _) = post_json(
        &app,
        "/api/auto-remediation/try-again",
        json!({ "projectId": project_id, "incidentId": inc_id }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "OneUptime AI has just checked this incident. Try again in a moment."
    );

    let (st, body, _) = post_json(
        &app,
        "/api/auto-remediation/try-again",
        json!({ "projectId": project_id, "alertId": alert_id }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["result"], "Evaluated");

    // 5. PG round & round-try-again creates Queued AIRun and moves suggestion back to Planning!
    let failed_run_id = Uuid::new_v4();
    let retry_sugg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "triggeredByIncidentId")
           VALUES ($1, 1, $2, 'RemediationExecution', 'Error', $3)"#,
    )
    .bind(failed_run_id)
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "status", "executionMode",
               "suggestionType", "aiRunId"
           )
           VALUES ($1, 1, $2, $3, 'Planning', 'Suggest', 'CommandPlan', $4)"#,
    )
    .bind(retry_sugg_id)
    .bind(project_id)
    .bind(inc_id)
    .bind(failed_run_id)
    .execute(&pool)
    .await?;

    let (st, body, _) = post_json(
        &app,
        "/api/auto-remediation/round",
        json!({ "projectId": project_id, "suggestionId": retry_sugg_id }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["mayTryAgain"], true);

    let (st, body, _) = post_json(
        &app,
        "/api/auto-remediation/round-try-again",
        json!({ "projectId": project_id, "suggestionId": retry_sugg_id }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(body["runId"].is_string());

    // Resolve incident -> round shows mayTryAgain = false, and round-try-again refuses with IncidentResolved!
    sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1"#)
        .bind(inc_id)
        .bind(inc_state_resolved)
        .execute(&pool)
        .await?;
    let failed_run_2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "triggeredByIncidentId")
           VALUES ($1, 1, $2, 'RemediationPlan', 'Error', $3)"#,
    )
    .bind(failed_run_2)
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "aiRunId" = $2, "status" = 'Planning' WHERE "_id" = $1"#,
    )
    .bind(retry_sugg_id)
    .bind(failed_run_2)
    .execute(&pool)
    .await?;
    let (st, body, _) = post_json(
        &app,
        "/api/auto-remediation/round",
        json!({ "projectId": project_id, "suggestionId": retry_sugg_id }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["mayTryAgain"], false);
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/round-try-again",
        json!({ "projectId": project_id, "suggestionId": retry_sugg_id }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 6. Live PG approve (Runbook suggestion using valid saved Runbook -> RunbookExecution) + ServerProducts off refusal!
    sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1"#)
        .bind(inc_id)
        .bind(inc_state_open)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "Runbook" SET "isEnabled" = TRUE WHERE "_id" = $1"#)
        .bind(saved_runbook_id)
        .execute(&pool)
        .await?;
    let approve_sugg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "status", "executionMode",
               "suggestionType", "runbookId", "runbookNameSnapshot"
           )
           VALUES ($1, 1, $2, $3, 'Suggested', 'Suggest', 'Runbook', $4, 'Restart API')"#,
    )
    .bind(approve_sugg_id)
    .bind(project_id)
    .bind(inc_id)
    .bind(saved_runbook_id)
    .execute(&pool)
    .await?;
    let (st, _, _) = post_json(
        &app_rb_off,
        "/api/auto-remediation/approve",
        json!({ "projectId": project_id, "suggestionId": approve_sugg_id }),
        hdr_ref,
    )
    .await?;
    assert!(st.is_client_error());
    let (st, appr_body, _) = post_json(
        &app,
        "/api/auto-remediation/approve",
        json!({ "projectId": project_id, "suggestionId": approve_sugg_id }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(appr_body["ok"], true);

    // 7. Live PG dry-run on a Cloud CommandPlan suggestion (Started -> Busy + Cloud off refusal!)
    let cloud_account_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" (
               "_id", "version", "projectId", "name", "provider", "accountId",
               "environment", "aiRemediationMode", "isAiInvestigationEnabled", "isAiLogReadEnabled"
           )
           VALUES ($1, 1, $2, 'Prod AWS', 'aws', '123456789012', 'Production', 'Suggest', TRUE, TRUE)"#,
    )
    .bind(cloud_account_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let cloud_sugg_id = Uuid::new_v4();
    let cloud_plan = json!({
        "commands": [{
            "sequence": 1,
            "stepType": "ResourceCommand",
            "runnerId": Uuid::new_v4().to_string(),
            "resourceType": "AwsAccount",
            "resourceId": cloud_account_id.to_string(),
            "resourceCommandTier": "SafeWrite",
            "command": "cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/web --count 4",
            "policyVerdict": "RequiresApproval"
        }]
    });
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "alertId", "status", "executionMode",
               "suggestionType", "commandPlan"
           )
           VALUES ($1, 1, $2, $3, 'Suggested', 'Suggest', 'CommandPlan', $4)"#,
    )
    .bind(cloud_sugg_id)
    .bind(project_id)
    .bind(alert_id)
    .bind(&cloud_plan)
    .execute(&pool)
    .await?;
    let (st, _, _) = post_json(
        &app_rb_off,
        "/api/auto-remediation/dry-run",
        json!({ "projectId": project_id, "suggestionId": cloud_sugg_id }),
        hdr_ref,
    )
    .await?;
    assert!(st.is_client_error());
    let (st, dry1, _) = post_json(
        &app,
        "/api/auto-remediation/dry-run",
        json!({ "projectId": project_id, "suggestionId": cloud_sugg_id }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dry1["started"], true);

    // Deterministic Busy check: suggestion whose command already has an in-flight dryRun ("Running")!
    let busy_cloud_sugg_id = Uuid::new_v4();
    let busy_cloud_plan = json!({
        "commands": [{
            "sequence": 1,
            "stepType": "ResourceCommand",
            "runnerId": Uuid::new_v4().to_string(),
            "resourceType": "AwsAccount",
            "resourceId": cloud_account_id.to_string(),
            "resourceCommandTier": "SafeWrite",
            "command": "cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/web --count 4",
            "policyVerdict": "RequiresApproval",
            "dryRun": { "status": "Running", "checkedAt": Utc::now().to_rfc3339() }
        }]
    });
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "alertId", "status", "executionMode",
               "suggestionType", "commandPlan"
           )
           VALUES ($1, 1, $2, $3, 'Suggested', 'Suggest', 'CommandPlan', $4)"#,
    )
    .bind(busy_cloud_sugg_id)
    .bind(project_id)
    .bind(alert_id)
    .bind(&busy_cloud_plan)
    .execute(&pool)
    .await?;
    let (st, dry2, _) = post_json(
        &app,
        "/api/auto-remediation/dry-run",
        json!({ "projectId": project_id, "suggestionId": busy_cloud_sugg_id }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dry2["started"], false);

    // 8. Live PG save-as-runbook on an Alert fix + invalid UUID checks on page-now/try-again/round
    let alert_verified_sugg = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "alertId", "status", "executionMode",
               "suggestionType", "verificationStatus", "commandPlan"
           )
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Verified', $4)"#,
    )
    .bind(alert_verified_sugg)
    .bind(project_id)
    .bind(alert_id)
    .bind(&command_plan)
    .execute(&pool)
    .await?;
    let (st, alert_rb, _) = post_json(
        &app,
        "/api/auto-remediation/save-as-runbook",
        json!({ "projectId": project_id, "suggestionId": alert_verified_sugg }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(alert_rb["runbookId"].is_string());

    // Invalid UUIDs on page-now, try-again, round
    let (st, _, _) = post_json(
        &app,
        "/api/ai-first-responder/page-now",
        json!({ "projectId": project_id, "incidentId": "bad-uuid" }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/try-again",
        json!({ "projectId": project_id, "incidentId": "bad-uuid" }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/round",
        json!({ "projectId": project_id, "suggestionId": "bad-uuid" }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Somebody who may only read the incident does not try again.
    let viewer_id = Uuid::new_v4();
    let viewer_token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: viewer_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    auth.set_user_tenant_permissions(
        viewer_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "Viewer".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let viewer_hdr = (viewer_token.as_str(), project_id.to_string());
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/try-again",
        json!({ "projectId": project_id, "incidentId": inc_id }),
        Some((viewer_hdr.0, viewer_hdr.1.as_str())),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 9. Additional insights_remediation.rs branches:
    //    - 404 NotFound across status, approve, dry-run, dismiss, reject, save-as-runbook, round
    //    - InMemory dry-run (no PG pool -> 500) & invalid suggestionId on PG dry-run -> 400
    //    - dry-run on non-waiting (AutoExecuted) suggestion -> 400
    //    - dismiss on non-dismissable (AutoExecuted) suggestion -> 400
    //    - WorkspaceMessaging attached -> refresh_kept_messages on approve & dismiss
    //    - save-as-runbook without caller (unauthenticated router -> root props) AND without PgService (-> 500)
    //    - approve without PgService (-> 500)
    //    - round (retry) on viewer (-> 422), with Incidents/Alerts/Runbooks product off (-> 4xx),
    //      on Runbook suggestion (-> RemediationPlan runType), on Alert suggestion (-> Subject::Alert),
    //      and on Planning suggestion (-> AlreadyStarted)!
    let missing_sugg = Uuid::new_v4();
    for (uri, expected) in [
        ("/api/auto-remediation/approve", StatusCode::NOT_FOUND),
        ("/api/auto-remediation/dry-run", StatusCode::NOT_FOUND),
        ("/api/auto-remediation/dismiss", StatusCode::NOT_FOUND),
        (
            "/api/auto-remediation/save-as-runbook",
            StatusCode::NOT_FOUND,
        ),
        ("/api/auto-remediation/round", StatusCode::BAD_REQUEST),
    ] {
        let (st, _, _) = post_json(
            &app,
            uri,
            json!({ "projectId": project_id, "suggestionId": missing_sugg }),
            hdr_ref,
        )
        .await?;
        assert_eq!(st, expected, "uri={uri}");
    }

    // dry-run without PG pool (InMemory store) -> 500!
    let mem_store = Arc::new(InMemoryAiPipelinesStore::new());
    let mem_sugg_id = Uuid::new_v4().to_string();
    let mut mem_sugg =
        AutoRemediationSuggestionRecord::new(&mem_sugg_id, project_id.to_string(), "Suggested");
    mem_sugg.suggestion_type = "CommandPlan".to_string();
    mem_sugg.command_plan = Some(cloud_plan.clone());
    mem_store.create_remediation_suggestion(mem_sugg).await?;
    let mem_state = Arc::new(AiState::new(test_provider()).with_store(mem_store));
    mem_state
        .billing
        .upsert_project(ProjectBillingState::enabled(project_id.to_string(), 10_000));
    let mem_app = build_test_pipelines_router_without_auth(mem_state);
    let (st, _, _) = post_json(
        &mem_app,
        "/api/auto-remediation/dry-run",
        json!({ "projectId": project_id, "suggestionId": mem_sugg_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // dry-run on already-AutoExecuted suggestion -> 400 ("no longer waits for approval")!
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/dry-run",
        json!({ "projectId": project_id, "suggestionId": alert_verified_sugg }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // dismiss on AutoExecuted suggestion -> 400 ("Only suggested or planning ...")!
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/dismiss",
        json!({ "projectId": project_id, "suggestionId": alert_verified_sugg }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // With a chat app, a dashboard address and a name of the installation's own, the messages kept
    // about a fix are refreshed when it is approved and when it is dismissed.
    #[derive(Debug)]
    struct CustomEnterpriseBrand;
    #[async_trait]
    impl ProductNameSource for CustomEnterpriseBrand {
        async fn product_name(&self) -> Option<String> {
            Some("Acme Status".to_string())
        }
    }
    let messaging: Arc<dyn WorkspaceMessaging> = Arc::new(WorkspaceMessagingRelay::default());
    let dyn_store: Arc<dyn AiPipelineStore> = pipeline_store.clone();
    let dyn_auth: Arc<dyn ou_base_api::AuthResolver> = auth.clone();
    let state_msg = Arc::new(
        AiState::new(test_provider())
            .with_store(Arc::clone(&dyn_store))
            .with_auth_resolver(Arc::clone(&dyn_auth))
            .with_dashboard_url("https://ops.acme.example/dashboard")
            .with_product_name(Arc::new(CustomEnterpriseBrand))
            .with_workspace_messaging(messaging),
    );
    state_msg
        .billing
        .upsert_project(ProjectBillingState::enabled(project_id.to_string(), 10_000));
    let app_msg = build_app_pipelines_router(state_msg);
    let msg_approve_sugg = Uuid::new_v4();
    let msg_dismiss_sugg = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "status", "executionMode",
               "suggestionType", "runbookId", "runbookNameSnapshot"
           )
           VALUES ($1, 1, $2, $3, 'Suggested', 'Suggest', 'Runbook', $4, 'Restart API'),
                  ($5, 1, $2, $3, 'Suggested', 'Suggest', 'Runbook', $4, 'Restart API')"#,
    )
    .bind(msg_approve_sugg)
    .bind(project_id)
    .bind(inc_id)
    .bind(saved_runbook_id)
    .bind(msg_dismiss_sugg)
    .execute(&pool)
    .await?;
    let (st, _, _) = post_json(
        &app_msg,
        "/api/auto-remediation/approve",
        json!({ "projectId": project_id, "suggestionId": msg_approve_sugg }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = post_json(
        &app_msg,
        "/api/auto-remediation/dismiss",
        json!({ "projectId": project_id, "suggestionId": msg_dismiss_sugg, "reason": "No longer needed" }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // save-as-runbook without caller (uses root props!) AND without PgService (returns 500)!
    let app_pg_no_auth = build_test_pipelines_router_without_auth(Arc::new(
        AiState::new(test_provider()).with_store(Arc::clone(&dyn_store)),
    ));
    let no_auth_sugg = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "status", "executionMode",
               "suggestionType", "verificationStatus", "commandPlan"
           )
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Verified', $4)"#,
    )
    .bind(no_auth_sugg)
    .bind(project_id)
    .bind(inc_id)
    .bind(&command_plan)
    .execute(&pool)
    .await?;
    let (st, _, _) = post_json(
        &app_pg_no_auth,
        "/api/auto-remediation/save-as-runbook",
        json!({ "projectId": project_id, "suggestionId": no_auth_sugg }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Store WITHOUT PgService -> save-as-runbook (fresh suggestion) and authenticated approve return 500 Internal!
    let no_svc_sugg = Uuid::new_v4();
    let no_svc_approve_sugg = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "status", "executionMode",
               "suggestionType", "verificationStatus", "commandPlan"
           )
           VALUES ($1, 1, $2, $3, 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Verified', $4)"#,
    )
    .bind(no_svc_sugg)
    .bind(project_id)
    .bind(inc_id)
    .bind(&command_plan)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "status", "executionMode",
               "suggestionType", "runbookId", "runbookNameSnapshot"
           )
           VALUES ($1, 1, $2, $3, 'Suggested', 'Suggest', 'Runbook', $4, 'Restart API')"#,
    )
    .bind(no_svc_approve_sugg)
    .bind(project_id)
    .bind(inc_id)
    .bind(saved_runbook_id)
    .execute(&pool)
    .await?;
    let bare_pg_store: Arc<dyn AiPipelineStore> = Arc::new(PgAiPipelinesStore::new(pool.clone()));
    let bare_pg_app = build_test_pipelines_router_without_auth(Arc::new(
        AiState::new(test_provider()).with_store(Arc::clone(&bare_pg_store)),
    ));
    let (st, _, _) = post_json(
        &bare_pg_app,
        "/api/auto-remediation/save-as-runbook",
        json!({ "projectId": project_id, "suggestionId": no_svc_sugg }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let bare_pg_auth_state = Arc::new(
        AiState::new(test_provider())
            .with_store(bare_pg_store)
            .with_auth_resolver(Arc::clone(&dyn_auth)),
    );
    bare_pg_auth_state
        .billing
        .upsert_project(ProjectBillingState::enabled(project_id.to_string(), 10_000));
    let bare_pg_auth_app = build_app_pipelines_router(bare_pg_auth_state);
    let (st, _, _) = post_json(
        &bare_pg_auth_app,
        "/api/auto-remediation/approve",
        json!({ "projectId": project_id, "suggestionId": no_svc_approve_sugg }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // round-try-again branches:
    // - member blocked from EditIncident -> 422 (L1437)
    // - ServerProducts off for Incidents, Alerts, and Runbooks -> 4xx (L1446-1453)
    // - Runbook suggestion with aiRunId pointing to missing run -> chooses "RemediationPlan" via L1516-1521!
    // - Alert CommandPlan suggestion with prior Failed RemediationPlan run -> hits L1513-1514 & Subject::Alert (L1299-1304)!
    let round_rb_sugg = Uuid::new_v4();
    let round_alert_sugg = Uuid::new_v4();
    let alert_prior_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status", "attemptCount", "handedBackCount"
           )
           VALUES ($1, 1, $2, 'RemediationPlan', 'Error', 1, 0)"#,
    )
    .bind(alert_prior_run)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "aiRunId", "status", "executionMode",
               "suggestionType", "runbookId", "runbookNameSnapshot"
           )
           VALUES ($1, 1, $2, $3, $5, 'Planning', 'Suggest', 'Runbook', $4, 'Restart API')"#,
    )
    .bind(round_rb_sugg)
    .bind(project_id)
    .bind(inc_id)
    .bind(saved_runbook_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "alertId", "aiRunId", "status", "executionMode",
               "suggestionType"
           )
           VALUES ($1, 1, $2, $3, $4, 'Planning', 'Suggest', 'CommandPlan')"#,
    )
    .bind(round_alert_sugg)
    .bind(project_id)
    .bind(alert_id)
    .bind(alert_prior_run)
    .execute(&pool)
    .await?;

    // Unauthenticated missing suggestion hits NotFound on round & round-try-again (no viewer gate)!
    for uri in [
        "/api/auto-remediation/round",
        "/api/auto-remediation/round-try-again",
    ] {
        let (st, _, _) = post_json(
            &app_pg_no_auth,
            uri,
            json!({ "projectId": project_id, "suggestionId": missing_sugg }),
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::NOT_FOUND, "no-auth uri={uri}");
    }

    // Soft-deleted incident linked to an active suggestion:
    // - viewer can read AutoRemediationSuggestion, cannot update the soft-deleted Incident -> 422 (L1437-1440)!
    let deleted_inc_id = Uuid::new_v4();
    let deleted_inc_sugg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug", "incidentNumber",
               "currentIncidentStateId", "incidentSeverityId", "declaredAt",
               "isOwnerNotifiedOfResourceCreation", "isScopedToStatusPages",
               "linkedAlertCount", "pauseMonitoring", "deletedAt"
           )
           VALUES ($1, 1, $2, 'Archived crash', 'archived-crash', 8, $3, $4, NOW(), FALSE, FALSE, 0, FALSE, NOW())"#,
    )
    .bind(deleted_inc_id)
    .bind(project_id)
    .bind(inc_state_open)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "aiRunId", "status", "executionMode",
               "suggestionType", "runbookId", "runbookNameSnapshot"
           )
           VALUES ($1, 1, $2, $3, $5, 'Planning', 'Suggest', 'Runbook', $4, 'Restart API')"#,
    )
    .bind(deleted_inc_sugg_id)
    .bind(project_id)
    .bind(deleted_inc_id)
    .bind(saved_runbook_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let (st, ro_body, _) = post_json(
        &app,
        "/api/auto-remediation/round-try-again",
        json!({ "projectId": project_id, "suggestionId": deleted_inc_sugg_id }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "ro_body={ro_body}");
    // Products off checks on round-try-again (Incidents off, Alerts off, Runbooks off)!
    for sugg in [round_rb_sugg, round_alert_sugg] {
        let (st, _, _) = post_json(
            &app_rb_off,
            "/api/auto-remediation/round-try-again",
            json!({ "projectId": project_id, "suggestionId": sugg }),
            hdr_ref,
        )
        .await?;
        assert!(st.is_client_error());
    }
    let state_inc_on_rb_off = Arc::new(
        AiState::new(test_provider())
            .with_store(Arc::clone(&dyn_store))
            .with_auth_resolver(Arc::clone(&dyn_auth))
            .with_server_products(ServerProducts::new(
                Arc::clone(&db),
                "incidents,alerts",
                false,
            )),
    );
    let app_inc_on_rb_off = build_app_pipelines_router(state_inc_on_rb_off);
    let (st, _, _) = post_json(
        &app_inc_on_rb_off,
        "/api/auto-remediation/round-try-again",
        json!({ "projectId": project_id, "suggestionId": round_rb_sugg }),
        hdr_ref,
    )
    .await?;
    assert!(st.is_client_error());

    // Real retry on Runbook suggestion (creates RemediationPlan AIRun) and Alert suggestion (Subject::Alert)!
    let (st, round_rb_res, _) = post_json(
        &app,
        "/api/auto-remediation/round-try-again",
        json!({ "projectId": project_id, "suggestionId": round_rb_sugg }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(round_rb_res["runId"].is_string());
    let (st, round_al_res, _) = post_json(
        &app,
        "/api/auto-remediation/round-try-again",
        json!({ "projectId": project_id, "suggestionId": round_alert_sugg }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(round_al_res["runId"].is_string());

    // Trigger AIRun INSERT failure during retry to exercise the rollback UPDATE (L1574-1591)!
    let rollback_sugg = Uuid::new_v4();
    let prior_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status", "attemptCount", "handedBackCount"
           )
           VALUES ($1, 1, $2, 'RemediationPlan', 'Error', 1, 0)"#,
    )
    .bind(prior_run)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "aiRunId", "status", "executionMode",
               "suggestionType"
           )
           VALUES ($1, 1, $2, $3, $4, 'NoneApplicable', 'Suggest', 'CommandPlan')"#,
    )
    .bind(rollback_sugg)
    .bind(project_id)
    .bind(inc_id)
    .bind(prior_run)
    .execute(&pool)
    .await?;
    // Install a temporary trigger that raises an error on the next AIRun insert for rollback_sugg
    // so the compensation UPDATE restores the suggestion to 'NoneApplicable' cleanly!
    let trigger_sql = format!(
        r#"CREATE OR REPLACE FUNCTION fail_test_retry_run() RETURNS trigger AS $$
           BEGIN
               IF NEW."triggeredByAutoRemediationSuggestionId" = '{rollback_sugg}'::uuid THEN
                   RAISE EXCEPTION 'simulated AIRun insert failure';
               END IF;
               RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#
    );
    sqlx::query(sqlx::AssertSqlSafe(trigger_sql))
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_fail_test_retry_run
           BEFORE INSERT ON "AIRun"
           FOR EACH ROW EXECUTE FUNCTION fail_test_retry_run()"#,
    )
    .execute(&pool)
    .await?;
    let (st, _, _) = post_json(
        &app,
        "/api/auto-remediation/round-try-again",
        json!({ "projectId": project_id, "suggestionId": rollback_sugg }),
        hdr_ref,
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    // Verify the rollback put the suggestion back to 'NoneApplicable'!
    let restored_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#)
            .bind(rollback_sugg)
            .fetch_one(&pool)
            .await?;
    assert_eq!(restored_status, "NoneApplicable");

    Ok(())
}
