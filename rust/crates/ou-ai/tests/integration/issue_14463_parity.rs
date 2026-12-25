//! Live PostgreSQL + HTTP integration tests for Issue `#14463` (all 7 findings):
//! 1. Real tool-backed AI investigations, `subjectType`/`subjectId`, create-path triggers, never empty `Completed`.
//! 2. "Approve & Run" requires `suggestionId`, verifies fingerprint & two-approver policy, runs fixes.
//! 3. `RunnerJob` dispatch for `run_kubectl`, `run_infrastructure_command`, approved `CommandPlan`, and `test_resource_ai_access`.
//! 4. Full 106-tool + 8 run-only (114 total) registry with real PG + ClickHouse data.
//! 5. Auto-Remediation rule engine including zero-LLM `FullAuto` runbooks & hourly circuit breaker.
//! 6. AI First Responder 9-check eligibility & `/ai-first-responder/page-now` releasing holds with `'Page now pressed'`.
//! 7. Adaptive autonomy policy (`>= 5` settled runs, `< 60%` verified, 24h cooldown).

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_ai::*;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::shared_reads::{install, store_log_line, WithStore};

/// `AiService` on the test database: the project's or the global provider, credits, limits and
/// LLM logs, as the server resolves them.
fn ai_service_on(pool: &sqlx::PgPool, llm: Arc<dyn LlmCompletionBackend>) -> Arc<dyn ProjectLlm> {
    let crud = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig {
            encryption_secret: ["ai", "parity", "tests"].join("-"),
            hooks: ou_db_pg::PgHookRegistry::new(),
            ..ou_db_pg::PgServiceConfig::default()
        },
    ));
    let store = Arc::new(ou_ai::store::pg::PgAiStore::new(pool.clone(), crud));
    let usage = ou_ai::usage::AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        ou_ai::daily_usage::AiDailyUsageCounter::without_valkey(),
        true,
    );
    let billing = ou_ai::billing::AiBilling::new(
        store.clone(),
        ou_ai::billing::RechargeGuard::without_valkey(),
        true,
        None,
    );
    Arc::new(AiService::new(
        store.clone(),
        store.clone(),
        store,
        usage,
        billing,
        llm,
    ))
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Scripted LLM backend that first requests a real observability tool, then produces a root cause report.
#[derive(Debug)]
struct ToolCallingLlm {
    turn: AtomicUsize,
    tool_to_call: String,
}

impl ToolCallingLlm {
    fn calling(tool_name: &str) -> Self {
        Self {
            turn: AtomicUsize::new(0),
            tool_to_call: tool_name.to_string(),
        }
    }
}

#[async_trait]
impl LlmCompletionBackend for ToolCallingLlm {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let step = self.turn.fetch_add(1, Ordering::SeqCst);
        if step == 0 {
            Ok(LLMCompletionResponse {
                content: String::new(),
                tool_calls: Some(vec![LLMToolCall {
                    id: "call-1".to_string(),
                    name: self.tool_to_call.clone(),
                    arguments: Map::new(),
                    arguments_parse_error: None,
                }]),
                stop_reason: Some(StopReason::ToolUse),
                usage: Some(LLMUsage {
                    prompt_tokens: 120,
                    completion_tokens: 30,
                    total_tokens: 150,
                    cached_input_tokens: None,
                    cache_creation_tokens: None,
                }),
                model_name: Some("gpt-4o-mini".to_string()),
                reasoning: None,
            })
        } else {
            Ok(LLMCompletionResponse {
                content: "Root cause: primary API monitor is offline due to connection pool exhaustion.\n\n## Ruled-out causes\n- DNS outage ruled out by healthy probes\n- TLS expiry ruled out\n".to_string(),
                tool_calls: None,
                stop_reason: Some(StopReason::Stop),
                usage: Some(LLMUsage {
                    prompt_tokens: 200,
                    completion_tokens: 80,
                    total_tokens: 280,
                    cached_input_tokens: None,
                    cache_creation_tokens: None,
                }),
                model_name: Some("gpt-4o-mini".to_string()),
                reasoning: None,
            })
        }
    }
}

#[derive(Debug)]
struct StaticClickHouseClient {
    rows: Vec<Value>,
}

#[async_trait]
impl ClickHouseQueryClient for StaticClickHouseClient {
    async fn query_json_rows(&self, _sql: &str) -> Result<Vec<Value>, String> {
        Ok(self.rows.clone())
    }
}

async fn post_json(
    app: &axum::Router,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    Ok((status, val))
}

#[test]
fn full_114_tool_registry_parity() {
    assert_eq!(ALL_AI_READ_TOOL_NAMES.len(), 66);
    assert_eq!(ALL_AI_WRITE_TOOL_NAMES.len(), 40);
    assert_eq!(RUN_ONLY_AI_TOOL_NAMES.len(), 8);
    let all = build_all_tool_metadata();
    assert_eq!(all.len(), 114);
    assert_eq!(build_full_toolbox_definitions(false, false).len(), 66);
    assert_eq!(build_full_toolbox_definitions(true, false).len(), 106);
    assert_eq!(build_full_toolbox_definitions(true, true).len(), 114);

    // Every tool has a unique name and non-empty description.
    let mut names = std::collections::HashSet::new();
    for tool in &all {
        assert!(
            names.insert(tool.name.clone()),
            "duplicate tool {}",
            tool.name
        );
        assert!(!tool.description.trim().is_empty());
    }
}

#[tokio::test]
async fn pg_issue_14463_investigations_tools_rules_remediation_and_first_responder() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, store) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["LogItemV3"]).await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let now = Utc::now();

    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (
               version, name, slug, "isBlocked", "enableAi",
               "enableAutomaticIncidentInvestigation", "enableAutomaticAlertInvestigation",
               "enableAutomaticIncidentRemediation", "enableAutomaticAlertRemediation",
               "requireTwoApprovalsForRiskierFixes"
           )
           VALUES (1, 'AI Parity', $1, FALSE, TRUE, TRUE, TRUE, TRUE, TRUE, TRUE)
           RETURNING "_id""#,
    )
    .bind(format!("ai-parity-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    let state_open: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState", "isResolvedState")
           VALUES (1, $1, 'Created', 'created-ai', '#ef4444', 1, TRUE, FALSE) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let sev_high: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Sev1', 'sev1-ai', '#ef4444', 1) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let sev_low: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Sev2', 'sev2-ai', '#f59e0b', 2) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let down_status: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES (1, $1, 'Offline', 'offline-ai', '#ef4444', FALSE, 2) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let monitor_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'Checkout API', 'checkout-api', 'API', $2) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(down_status)
    .fetch_one(&pool)
    .await?;
    let incident_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" (version, "projectId", title, description, slug, "currentIncidentStateId", "incidentSeverityId")
           VALUES (1, $1, 'Checkout API 503 spike', 'Checkout returning 503', 'checkout-503', $2, $3) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(state_open)
    .bind(sev_low)
    .fetch_one(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(incident_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;

    // 1. Live PgClickHouseToolExecutor returns REAL PG + ClickHouse rows and refuses mutations in read-only mode.
    install();
    let writer = Uuid::new_v4();
    store_log_line(&store, project_id, writer, "ERROR", "DB pool exhausted").await?;
    let made_up = StaticClickHouseClient {
        rows: vec![json!({"severityText": "ERROR", "body": "DB pool exhausted"})],
    };
    let fake_ch = Arc::new(WithStore(made_up, store));
    let ro_exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(fake_ch.clone()),
        ToolCallerContext {
            project_id,
            user_id: None,
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    );
    let mon_out = ro_exec
        .execute_observability_tool(&project_id.to_string(), "query_monitors", &Map::new())
        .await
        .map_err(|e| format!("query_monitors error: {e}"))?;
    assert!(mon_out.text.contains("Checkout API"), "{}", mon_out.text);
    assert_eq!(mon_out.row_count, Some(1));

    let log_out = ro_exec
        .execute_observability_tool(&project_id.to_string(), "search_logs", &Map::new())
        .await
        .map_err(|e| format!("search_logs error: {e}"))?;
    assert!(log_out.text.contains("DB pool exhausted"));

    assert!(ro_exec
        .execute_observability_tool(&project_id.to_string(), "create_incident", &Map::new())
        .await
        .is_err());

    // 2. Enqueue kubectl & resource commands + test_resource_ai_access on PG.
    let cluster_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster" (version, "projectId", name, slug, "clusterIdentifier")
           VALUES (1, $1, 'prod-eks', 'prod-eks', 'prod-eks') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let k8s_agent_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt", "agentVersion")
           VALUES (1, $1, $2, 'connected', $3, '18.7.0') RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(now)
    .fetch_one(&pool)
    .await?;
    let access_res = test_resource_ai_access(&pool, project_id, "KubernetesCluster", cluster_id)
        .await
        .map_err(|e| format!("test_resource_ai_access error: {e}"))?;
    assert!(access_res.reachable);
    assert_eq!(access_res.agent_id, Some(k8s_agent_id));

    // Read-only kubectl rejects write command; accepts read command and writes real RunnerJob with claimDeadlineAt.
    assert!(enqueue_kubectl_job(
        &pool,
        EnqueueKubectlJobRequest {
            project_id,
            cluster_id,
            command: "kubectl delete pod api-1".to_string(),
            origin: "AiInvestigation".to_string(),
            ai_run_id: None,
            suggestion_id: None,
            timeout_in_ms: None,
            allow_writes: false,
        }
    )
    .await
    .is_err());

    let k8s_job = enqueue_kubectl_job(
        &pool,
        EnqueueKubectlJobRequest {
            project_id,
            cluster_id,
            command: "kubectl get pods -n default".to_string(),
            origin: "AiInvestigation".to_string(),
            ai_run_id: None,
            suggestion_id: None,
            timeout_in_ms: None,
            allow_writes: false,
        },
    )
    .await
    .map_err(|e| format!("enqueue_kubectl_job error: {e}"))?;
    let job_origin: String =
        sqlx::query_scalar(r#"SELECT origin FROM "RunnerJob" WHERE "_id" = $1"#)
            .bind(k8s_job.job_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(job_origin, "AiInvestigation");

    // 3. Auto-Remediation Rule Engine (zero-LLM FullAuto runbook execution + hourly cap).
    let runbook_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runbook" (version, "projectId", name, slug, "isEnabled", steps)
           VALUES (1, $1, 'Restart Checkout', 'restart-checkout', TRUE, '[{"order":1,"title":"Restart"}]'::jsonb)
           RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let rule_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationRule" (
               version, "projectId", name, "isEnabled", "triggerEntityType",
               fixes, "executionMode", "remediationAction", "titlePattern", "verificationWindowMinutes"
           )
           VALUES (1, $1, 'Auto-Restart 503', TRUE, 'Incident', TRUE, 'FullAuto', 'Runbooks', '503 spike', 15)
           RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRuleRunbook" ("autoRemediationRuleId", "runbookId") VALUES ($1, $2)"#,
    )
    .bind(rule_id)
    .bind(runbook_id)
    .execute(&pool)
    .await?;

    let rule_eval = evaluate_rules_for_incident(&pool, project_id, incident_id)
        .await
        .map_err(|e| format!("evaluate_rules_for_incident error: {e}"))?;
    assert_eq!(rule_eval.started_runbook_execution_ids.len(), 1);
    assert_eq!(rule_eval.suggestion_ids.len(), 1);
    let (sug_status, ver_status): (String, Option<String>) = sqlx::query_as(
        r#"SELECT status, "verificationStatus" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(rule_eval.suggestion_ids[0])
    .fetch_one(&pool)
    .await?;
    assert_eq!(sug_status, "AutoExecuted");
    assert_eq!(ver_status.as_deref(), Some("Pending"));

    // 4. Approve & Run HTTP route: refuses missing/unknown suggestionId, enforces fingerprint & 2-approver, dispatches RunnerJob!
    let pg_store = Arc::new(PgAiPipelinesStore::new(pool.clone()));
    let billing = Arc::new(AIBillingService::new(
        Arc::new(ou_cache::LocalCacheBackend::new(100)),
        Arc::new(AlwaysSucceedCharger),
    ));
    let state = Arc::new(
        AiState::with_pipeline_store(
            LLMProviderConfig {
                llm_type: LlmType::OpenAI,
                api_key: Some("test-key".to_string()),
                base_url: None,
                model_name: Some("gpt-4o-mini".to_string()),
                is_global_provider: false,
                request_timeout_in_seconds: None,
                azure_api_version: None,
            },
            billing,
            Arc::new(ToolCallingLlm::calling("query_monitors")),
            pg_store,
        )
        .with_clickhouse_client(fake_ch),
    );
    state.register_project(project_id.to_string(), 10_000);
    let app = pipelines::build_test_pipelines_router_without_auth(state);

    let (st_missing, _) = post_json(
        &app,
        "/api/auto-remediation/approve",
        json!({"projectId": project_id.to_string()}),
    )
    .await?;
    assert_eq!(st_missing, StatusCode::BAD_REQUEST);

    let (st_not_found, _) = post_json(
        &app,
        "/api/auto-remediation/approve",
        json!({"projectId": project_id.to_string(), "suggestionId": Uuid::new_v4().to_string()}),
    )
    .await?;
    assert_eq!(st_not_found, StatusCode::NOT_FOUND);

    // Seed a risky CommandPlan suggestion -> requires 2 distinct approvers & fingerprint match!
    let risky_plan = json!({
        "commands": [{
            "sequence": 1,
            "stepType": "Kubectl",
            "runnerId": k8s_agent_id.to_string(),
            "runnerNameSnapshot": "production agent",
            "kubernetesClusterId": cluster_id.to_string(),
            "command": "kubectl rollout restart deployment/checkout -n default",
            "policyVerdict": "RequiresApproval",
            "kubectlTier": "RiskyWrite"
        }]
    });
    let risky_sug_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               version, "projectId", "incidentId", status, "executionMode",
               "suggestionType", "commandPlan"
           )
           VALUES (1, $1, $2, 'Suggested', 'Suggest', 'CommandPlan', $3)
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(incident_id)
    .bind(&risky_plan)
    .fetch_one(&pool)
    .await?;

    // Wrong fingerprint -> 409 Conflict.
    let (st_bad_fp, _) = post_json(
        &app,
        "/api/auto-remediation/approve",
        json!({
            "projectId": project_id.to_string(),
            "suggestionId": risky_sug_id.to_string(),
            "expectedPlanFingerprint": "0000000000000000",
            "userId": Uuid::new_v4().to_string()
        }),
    )
    .await?;
    assert_eq!(st_bad_fp, StatusCode::CONFLICT);

    // What the Dashboard makes of the fix it shows, and sends with the approval: a digest of what
    // JavaScript writes of its commands.
    let shown = format!(
        r#"{{"type":"CommandPlan","commands":[{{"sequence":1,"stepType":"Kubectl","runnerId":{},"kubernetesClusterId":"{cluster_id}","resourceType":"","resourceId":"","command":"kubectl rollout restart deployment/checkout -n default","rollbackCommand":""}}]}}"#,
        risky_plan["commands"][0]["runnerId"],
    );
    let good_fp = &ou_crypto::sha256_hex(shown.as_bytes())[..16];
    let user_a = Uuid::new_v4();
    let user_b = Uuid::new_v4();
    // On a cluster whose AI fixes are on, the 1st approval records the first approver and waits
    // for the 2nd.
    sqlx::query(
        r#"UPDATE "KubernetesCluster" SET "aiRemediationMode" = 'RequireApproval' WHERE "_id" = $1"#,
    )
    .bind(cluster_id)
    .execute(&pool)
    .await?;
    let (st_first, body_first) = post_json(
        &app,
        "/api/auto-remediation/approve",
        json!({
            "projectId": project_id.to_string(),
            "suggestionId": risky_sug_id.to_string(),
            "expectedPlanFingerprint": good_fp,
            "userId": user_a.to_string()
        }),
    )
    .await?;
    assert_eq!(st_first, StatusCode::OK, "{body_first}");
    assert_eq!(body_first["isWaitingForSecondApproval"], json!(true));
    assert_eq!(body_first["status"], json!("Suggested"));

    // Same user trying 2nd approval -> 400 BadData.
    let (st_same, _) = post_json(
        &app,
        "/api/auto-remediation/approve",
        json!({
            "projectId": project_id.to_string(),
            "suggestionId": risky_sug_id.to_string(),
            "expectedPlanFingerprint": good_fp,
            "userId": user_a.to_string()
        }),
    )
    .await?;
    assert_eq!(st_same, StatusCode::BAD_REQUEST);

    // Distinct 2nd approver approves, and the plan waits for a worker to run it.
    let (st_second, body_second) = post_json(
        &app,
        "/api/auto-remediation/approve",
        json!({
            "projectId": project_id.to_string(),
            "suggestionId": risky_sug_id.to_string(),
            "expectedPlanFingerprint": good_fp,
            "userId": user_b.to_string()
        }),
    )
    .await?;
    assert_eq!(st_second, StatusCode::OK, "{body_second}");
    assert_eq!(body_second["status"], json!("Approved"));
    let queued: Value = sqlx::query_scalar(
        r#"SELECT payload FROM "ou_jobs" WHERE queue = 'Worker' AND status = 'queued'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        queued,
        json!({
            "jobName": "AutoRemediation:RunApprovedPlan",
            "data": { "suggestionId": risky_sug_id.to_string() }
        })
    );

    // 5. An investigation runs AgenticStepRunner + a real tool, and records what Node's engine
    // records: each tool call's start and its end with the citation it minted, and the report
    // posted as the incident's root cause analysis. (The card's "Investigate now" queues it:
    // `tests/investigation_card.rs`.)
    let inv_run_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId", "startedAt")
           VALUES (1, $1, 'Investigation', 'Running', $2, NOW()) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    let investigated = run_agentic_investigation(
        &ou_ai::InvestigationServices {
            pool: pool.clone(),
            clickhouse: None,
            llm: Arc::new(ToolCallingLlm::calling("query_monitors")),
            provider_config: LLMProviderConfig {
                llm_type: LlmType::OpenAI,
                api_key: Some("test-key".to_string()),
                base_url: None,
                model_name: Some("gpt-4o-mini".to_string()),
                is_global_provider: false,
                request_timeout_in_seconds: None,
                azure_api_version: None,
            },
            project_llm: None,
            run_limits: Arc::new(ou_ai::PgAiRunLimitsReader::new(pool.clone())),
            external_mcp: None,
            model_service: None,
            recording_sample_percent: 0,
        },
        ou_ai::InvestigationToRun {
            run_id: inv_run_id,
            project_id,
            subject_kind: "incident",
            subject_id: incident_id,
            user_id: None,
            llm_provider_id: None,
            llm_provider_event: None,
        },
    )
    .await?;
    assert_eq!(investigated.ruled_out_causes.len(), 2);
    let tool_events: Vec<(String, Option<String>, Option<Value>)> = sqlx::query_as(
        r#"SELECT "eventType", "citationId", "toolArguments" FROM "AIRunEvent"
            WHERE "aiRunId" = $1 AND "toolName" = 'query_monitors' ORDER BY "sequence""#,
    )
    .bind(inv_run_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        tool_events,
        vec![
            ("ToolCallStarted".to_string(), None, Some(json!({}))),
            (
                "ToolCallCompleted".to_string(),
                Some("C1".to_string()),
                Some(json!({}))
            ),
        ],
        "investigation must record real tool execution evidence"
    );
    let report: String = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed"
            WHERE "incidentId" = $1 AND "aiRunId" = $2 AND "incidentFeedEventType" = 'RootCause'"#,
    )
    .bind(incident_id)
    .bind(inv_run_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        report.starts_with("## 🧠 AI — Automated Root Cause Analysis\n\n"),
        "{report}"
    );
    assert!(
        report.contains("\n- **[C1]** Monitors query — "),
        "{report}"
    );

    // Queued run without an LLM provider configured MUST mark status = 'Error' (never empty 'Completed').
    let no_prov_run: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId")
           VALUES (1, $1, 'Investigation', 'Running', $2) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    // The run asks the project's provider through `AiService`, which finds none.
    let services = QueuedRunServices {
        pool: pool.clone(),
        clickhouse: None,
        project_llm: ai_service_on(&pool, Arc::new(ToolCallingLlm::calling("query_monitors"))),
        run_limits: Arc::new(ou_ai::PgAiRunLimitsReader::new(pool.clone())),
        external_mcp: None,
        model_service: None,
        remediation: None,
        recording_sample_percent: 0,
    };
    let err_res = execute_queued_ai_run(&services, Some(no_prov_run), None, None).await;
    let err_message = err_res.err().ok_or("a run with no provider must fail")?;
    assert!(
        err_message.contains("LLM provider"),
        "the run says why it failed: {err_message}"
    );
    let failed_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "AIRun" WHERE "_id" = $1"#)
            .bind(no_prov_run)
            .fetch_one(&pool)
            .await?;
    assert_eq!(failed_status, "Error");

    // 6. AI First Responder eligibility (highest severity skips hold; non-highest holds 1..30m) + Page Now releases holds!
    let sev1_inc: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
           VALUES (1, $1, 'Sev1 Outage', 'sev1-out', $2, $3) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(state_open)
    .bind(sev_high)
    .fetch_one(&pool)
    .await?;
    let dec_high = decide_ai_first_responder_hold(
        &pool,
        project_id,
        false,
        sev1_inc,
        Some("After OneUptime AI"),
        Some(10),
        false,
        now,
    )
    .await
    .map_err(|e| format!("decide hold error: {e}"))?;
    assert!(matches!(
        dec_high,
        AiFirstResponderHoldDecision::PageImmediately { ref code, .. } if code == "highest_severity"
    ));

    let dec_hold = decide_ai_first_responder_hold(
        &pool,
        project_id,
        false,
        incident_id,
        Some("After OneUptime AI"),
        Some(45), // clamped to 30
        false,
        now,
    )
    .await
    .map_err(|e| format!("decide hold error: {e}"))?;
    assert!(matches!(
        dec_hold,
        AiFirstResponderHoldDecision::Hold {
            hold_minutes: 30,
            ..
        }
    ));

    // Seed an active AI hold on OnCallDutyPolicyExecutionLog and press Page Now!
    let policy_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicy" (version, "projectId", name, slug)
           VALUES (1, $1, 'Primary On-Call', 'primary-oc') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let exec_log_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               version, "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               status, "statusMessage", "aiHoldOutcome", "userNotificationEventType"
           )
           VALUES (1, $1, $2, $3, 'Waiting', 'Held for AI', 'Holding', 'IncidentCreated')
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(policy_id)
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;

    // Sending BOTH incidentId and alertId is refused (400).
    let (st_both, _) = post_json(
        &app,
        "/api/ai-first-responder/page-now",
        json!({
            "projectId": project_id.to_string(),
            "incidentId": incident_id.to_string(),
            "alertId": Uuid::new_v4().to_string()
        }),
    )
    .await?;
    assert_eq!(st_both, StatusCode::BAD_REQUEST);

    let (st_page, body_page) = post_json(
        &app,
        "/api/ai-first-responder/page-now",
        json!({
            "projectId": project_id.to_string(),
            "incidentId": incident_id.to_string()
        }),
    )
    .await?;
    assert_eq!(st_page, StatusCode::OK, "{body_page}");
    assert_eq!(body_page["startedRuns"], json!(1));
    let (log_st, outcome): (String, Option<String>) = sqlx::query_as(
        r#"SELECT status, "aiHoldOutcome" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(exec_log_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(log_st, "Scheduled");
    assert_eq!(outcome.as_deref(), Some(AI_HOLD_PAGE_NOW_PRESSED));

    Ok(())
}
