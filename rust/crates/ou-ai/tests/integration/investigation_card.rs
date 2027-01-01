//! The AI investigation card of an incident or an alert and its buttons (#14462 finding 2), on
//! PostgreSQL: each route takes the body the Dashboard sends (`InvestigationPanel.tsx`,
//! `InvestigationHeaderReader.tsx`, `InvestigationEvidenceList.tsx`,
//! `useInvestigationConversation.ts`) and answers the keys it reads, from the runs the
//! investigation runner writes and the rows Node wrote, as the person asking may read them.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::{DateTime, Duration as ChronoDuration, SubsecRound, Utc};
use http_body_util::BodyExt as _;
use ou_ai::ask_ai::actions::ask_ai_action;
use ou_ai::setup_actions::plan_limits::PlanLimits;
use ou_ai::setup_actions::{ActionFailure, SetupActionContext};
use ou_ai::store::memory::InMemoryAiStore;
use ou_ai::*;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;

/// A model that asks for one tool, then answers with a root cause.
#[derive(Debug)]
struct ToolCallingLlm {
    turn: AtomicUsize,
    tool: String,
}

impl ToolCallingLlm {
    fn calling(tool: &str) -> Self {
        Self {
            turn: AtomicUsize::new(0),
            tool: tool.to_string(),
        }
    }
}

#[async_trait]
impl LlmCompletionBackend for ToolCallingLlm {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let usage = Some(LLMUsage {
            prompt_tokens: 100,
            completion_tokens: 20,
            total_tokens: 120,
            cached_input_tokens: None,
            cache_creation_tokens: None,
        });
        if self.turn.fetch_add(1, Ordering::SeqCst) == 0 {
            return Ok(LLMCompletionResponse {
                content: String::new(),
                tool_calls: Some(vec![LLMToolCall {
                    id: "call-1".to_string(),
                    name: self.tool.clone(),
                    arguments: Map::new(),
                    arguments_parse_error: None,
                }]),
                stop_reason: Some(StopReason::ToolUse),
                usage,
                model_name: Some("gpt-4o-mini".to_string()),
                reasoning: None,
            });
        }
        Ok(LLMCompletionResponse {
            content: "## Summary\nThe checkout API is down: its connection pool is exhausted [C1].\n\n## Ruled-out causes\n- DNS outage ruled out by healthy probes\n".to_string(),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            usage,
            model_name: Some("gpt-4o-mini".to_string()),
            reasoning: None,
        })
    }
}

fn provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("test-key".to_string()),
        base_url: None,
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

/// A signed-in person.
#[derive(Debug, Clone)]
struct Caller {
    user_id: Uuid,
    jwt: String,
    project: Uuid,
}

/// Two projects, the people in them, and the records the card is about.
struct Fixture {
    pool: PgPool,
    service: Arc<PgService>,
    resolver: Arc<InMemoryAuthResolver>,
    project: Uuid,
    other_project: Uuid,
    owner: Caller,
    member: Caller,
    viewer: Caller,
    outsider: Caller,
}

async fn fixture(pool: PgPool) -> AnyResult<Fixture> {
    crate::shared_reads::install();
    let project = seed_project(&pool, "Card").await?;
    let other_project = seed_project(&pool, "Other").await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let resolver = Arc::new(InMemoryAuthResolver::new("investigation-card-jwt-secret"));
    for project in [project, other_project] {
        resolver.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let owner = caller(&pool, &resolver, project, "Olivia Owner", "ProjectOwner").await?;
    let member = caller(&pool, &resolver, project, "Mo Member", "ProjectMember").await?;
    let viewer = caller(&pool, &resolver, project, "", "Viewer").await?;
    let outsider = caller(&pool, &resolver, other_project, "Otto", "ProjectOwner").await?;
    Ok(Fixture {
        pool,
        service,
        resolver,
        project,
        other_project,
        owner,
        member,
        viewer,
        outsider,
    })
}

impl Fixture {
    /// The server's routes, with these LLM providers (none: not read) and the products
    /// `SERVER_PRODUCTS` keeps on (empty: every product).
    fn app(&self, providers: Option<Arc<InMemoryAiStore>>, products_on: &str) -> axum::Router {
        let store: Arc<dyn AiPipelineStore> = Arc::new(PgAiPipelinesStore::with_service(
            self.pool.clone(),
            Arc::clone(&self.service),
        ));
        let mut state = AiState::over_store(
            provider(),
            Arc::new(ToolCallingLlm::calling("query_monitors")),
            store,
        )
        .with_auth_resolver(Arc::clone(&self.resolver) as Arc<dyn AuthResolver>)
        .with_server_products(ServerProducts::new(
            Arc::clone(&self.service),
            products_on,
            false,
        ));
        if let Some(providers) = providers {
            state =
                state.with_llm_provider_store(providers as Arc<dyn ou_ai::store::LlmProviderStore>);
        }
        build_app_pipelines_router(Arc::new(state))
    }

    /// The app with the project's AI service over `providers`, as the server wires both: what
    /// stops an investigation is read from them.
    fn app_on_providers(&self, providers: Arc<InMemoryAiStore>) -> axum::Router {
        let store: Arc<dyn AiPipelineStore> = Arc::new(PgAiPipelinesStore::with_service(
            self.pool.clone(),
            Arc::clone(&self.service),
        ));
        let state = AiState::over_store(
            provider(),
            Arc::new(ToolCallingLlm::calling("query_monitors")),
            store,
        )
        .with_auth_resolver(Arc::clone(&self.resolver) as Arc<dyn AuthResolver>)
        .with_server_products(ServerProducts::new(Arc::clone(&self.service), "", false))
        .with_project_llm(Arc::new(ProvidersOf(Arc::clone(&providers))) as Arc<dyn ProjectLlm>)
        .with_llm_provider_store(providers as Arc<dyn ou_ai::store::LlmProviderStore>);
        build_app_pipelines_router(Arc::new(state))
    }
}

/// The project's AI service as the card's checks read it, over the providers the test gives:
/// what stops OneUptime AI is a missing provider, as `AiService` says it. No model is called.
#[derive(Debug)]
struct ProvidersOf(Arc<InMemoryAiStore>);

#[async_trait]
impl ProjectLlm for ProvidersOf {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), ou_db_pg::DbError> {
        Ok(())
    }

    async fn execute_with_logging(
        &self,
        _request: AiLogRequest,
    ) -> Result<AiLogResponse, ou_db_pg::DbError> {
        Err(ou_db_pg::DbError::BadData(
            "no model is asked in this test".to_string(),
        ))
    }

    async fn automatic_work_blocker(
        &self,
        project_id: Uuid,
        llm_provider_id: Option<Uuid>,
    ) -> Result<Option<&'static str>, ou_db_pg::DbError> {
        let picked = llm_provider_id.map(|id| id.to_string());
        let provider =
            ou_ai::store::provider_for_chat(self.0.as_ref(), project_id, picked.as_deref()).await?;
        Ok(provider
            .is_none()
            .then_some(ou_ai::run_queue::PROVIDER_MISSING))
    }
}

/// The LLM providers of a server with one global provider.
fn with_a_provider() -> Arc<InMemoryAiStore> {
    let store = Arc::new(InMemoryAiStore::new());
    store.put_provider(ou_ai::store::LlmProviderRecord {
        id: Uuid::new_v4(),
        project_id: None,
        name: Some("Global provider".to_string()),
        llm_type: Some("OpenAI".to_string()),
        api_key: Some("sk-global".to_string()),
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_llm: true,
        ..ou_ai::store::LlmProviderRecord::default()
    });
    store
}

async fn seed_project(pool: &PgPool, name: &str) -> AnyResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug, "enableAi", "enableAutomaticIncidentInvestigation", "enableAutomaticAlertInvestigation")
           VALUES (1, $1, $2, TRUE, TRUE, TRUE) RETURNING "_id""#,
    )
    .bind(name)
    .bind(format!("card-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?)
}

async fn caller(
    pool: &PgPool,
    resolver: &InMemoryAuthResolver,
    project: Uuid,
    name: &str,
    permission: &str,
) -> AnyResult<Caller> {
    let permissions = vec![UserPermission::allow(permission)];
    caller_with(pool, resolver, project, name, permissions).await
}

/// A signed-in person who holds these permissions in the project.
async fn caller_with(
    pool: &PgPool,
    resolver: &InMemoryAuthResolver,
    project: Uuid,
    name: &str,
    permissions: Vec<UserPermission>,
) -> AnyResult<Caller> {
    let user_id = Uuid::new_v4();
    let email = format!("user-{user_id}@example.test");
    sqlx::query(
        r#"INSERT INTO "User" ("_id", version, email, slug, name) VALUES ($1, 1, $2, $2, NULLIF($3, ''))"#,
    )
    .bind(user_id)
    .bind(&email)
    .bind(name)
    .execute(pool)
    .await?;
    resolver.set_user_tenant_permissions(
        user_id.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions,
        },
        vec![],
    );
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: Some(format!("session-{user_id}")),
        is_master_admin: false,
        exp: Some(Utc::now().timestamp() + 3600),
    })?;
    Ok(Caller {
        user_id,
        jwt,
        project,
    })
}

async fn seed_incident(
    pool: &PgPool,
    project: Uuid,
    title: &str,
    is_private: bool,
) -> AnyResult<Uuid> {
    let state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
           VALUES (1, $1, 'Created', $2, '#ef4444', 1, TRUE) RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("created-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let severity: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Sev1', $2, '#ef4444', 1) RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("sev-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "isPrivate")
           VALUES (1, $1, $2, $3, $4, $5, $6) RETURNING "_id""#,
    )
    .bind(project)
    .bind(title)
    .bind(format!("incident-{}", Uuid::new_v4().simple()))
    .bind(state)
    .bind(severity)
    .bind(is_private)
    .fetch_one(pool)
    .await?)
}

async fn seed_alert(pool: &PgPool, project: Uuid, title: &str) -> AnyResult<Uuid> {
    let state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertState" (version, "projectId", name, color, "order", "isCreatedState")
           VALUES (1, $1, 'Firing', '#ef4444', 1, TRUE) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let severity: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Critical', $2, '#ef4444', 1) RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("alert-sev-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "Alert" (version, "projectId", title, "currentAlertStateId", "alertSeverityId")
           VALUES (1, $1, $2, $3, $4) RETURNING "_id""#,
    )
    .bind(project)
    .bind(title)
    .bind(state)
    .bind(severity)
    .fetch_one(pool)
    .await?)
}

/// An investigation run of an incident or alert, as either server writes one.
async fn seed_run(
    pool: &PgPool,
    project: Uuid,
    incident: Option<Uuid>,
    alert: Option<Uuid>,
    status: &str,
    created_at: DateTime<Utc>,
) -> AnyResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId", "triggeredByAlertId", "createdAt", "startedAt", "completedAt")
           VALUES (1, $1, 'Investigation', $2, $3, $4, $5, $5,
                   CASE WHEN $2 IN ('Completed', 'Error', 'Stale', 'Cancelled') THEN $5 + INTERVAL '1 minute' END)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(status)
    .bind(incident)
    .bind(alert)
    .bind(created_at)
    .fetch_one(pool)
    .await?)
}

async fn post(
    app: &axum::Router,
    path: &str,
    caller: Option<&Caller>,
    body: Value,
) -> AnyResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(caller) = caller {
        builder = builder
            .header(header::AUTHORIZATION, format!("Bearer {}", caller.jwt))
            .header("tenantid", caller.project.to_string());
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(serde_json::to_vec(&body)?))?)
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

fn event_types(card: &Value) -> Vec<String> {
    card["events"]
        .as_array()
        .map(|events| {
            events
                .iter()
                .filter_map(|event| event["eventType"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn the_card_shows_the_run_the_runner_wrote_and_its_verdict_and_evidence_work() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool.clone()).await?;
    let incident = seed_incident(&pool, f.project, "Checkout API 503 spike", false).await?;
    let run = seed_run(
        &pool,
        f.project,
        Some(incident),
        None,
        "Running",
        Utc::now(),
    )
    .await?;
    run_agentic_investigation(
        &InvestigationServices {
            pool: pool.clone(),
            clickhouse: None,
            llm: Arc::new(ToolCallingLlm::calling("query_monitors")),
            provider_config: provider(),
            project_llm: None,
            run_limits: Arc::new(PgAiRunLimitsReader::new(pool.clone())),
            external_mcp: None,
            model_service: None,
            recording_sample_percent: 0,
        },
        InvestigationToRun {
            run_id: run,
            project_id: f.project,
            subject_kind: "incident",
            subject_id: incident,
            llm_provider_id: None,
            llm_provider_event: None,
        },
    )
    .await?;
    let app = f.app(Some(with_a_provider()), "");

    // The card, as InvestigationPanel reads it: `{ incidentId }`.
    let (status, card) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.owner),
        json!({ "incidentId": incident.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(card["run"]["_id"], json!(run.to_string()));
    assert_eq!(card["run"]["status"], json!("Completed"));
    assert_eq!(card["run"]["createdAt"]["_type"], json!("DateTime"));
    assert_eq!(card["run"]["toolCallCount"], json!(1));
    let tldr = card["run"]["analysisTldr"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(!tldr.is_empty(), "{card}");
    assert_eq!(card["analysisTldr"], json!(tldr));
    assert_eq!(
        event_types(&card),
        [
            "RunStarted",
            "LlmCallStarted",
            "LlmCallCompleted",
            "ToolCallStarted",
            "ToolCallCompleted",
            "LlmCallStarted",
            "LlmCallCompleted",
            "RunCompleted"
        ]
    );
    for event in card["events"].as_array().ok_or("events")? {
        assert!(event.get("toolArguments").is_none(), "{event}");
        assert!(event.get("citationId").is_none(), "{event}");
        assert!(event["_id"].is_string(), "{event}");
    }
    let completed = &card["events"][4];
    assert_eq!(completed["toolName"], json!("query_monitors"));
    assert!(
        completed["resultSummary"]["rowCount"].is_u64(),
        "{completed}"
    );
    assert!(
        completed["resultSummary"]["durationInMs"].is_u64(),
        "{completed}"
    );
    assert_eq!(card["hasEarlierEvents"], json!(false));
    let report = card["analysisMarkdown"].as_str().ok_or("report")?;
    assert!(
        report.starts_with("## 🧠 AI — Automated Root Cause Analysis\n\n"),
        "{report}"
    );
    assert!(
        report.contains("connection pool is exhausted [C1]"),
        "{report}"
    );
    assert!(
        report.contains("\n- **[C1]** Monitors (0 found) — "),
        "{report}"
    );
    let evidence = card["evidence"].as_array().ok_or("evidence")?;
    assert_eq!(evidence.len(), 1, "{card}");
    assert_eq!(evidence[0]["citationId"], json!("C1"));
    assert_eq!(evidence[0]["toolName"], json!("query_monitors"));
    assert_eq!(evidence[0]["label"], json!("Monitors (0 found)"));
    assert_eq!(evidence[0]["canLoadRows"], json!(true));
    assert!(evidence[0]["rowCount"].is_u64(), "{evidence:?}");
    assert!(evidence[0]["executedAt"].is_string(), "{evidence:?}");
    assert_eq!(card["references"], json!([]));
    assert_eq!(card["clusterAccess"], json!([]));
    assert_eq!(card["mayTryAgain"], json!(false));
    assert_eq!(card["isAnalysisPending"], json!(false));
    assert_eq!(card["notInvestigatedReason"], Value::Null);
    assert_eq!(card["waitingInvestigation"], Value::Null);

    // Polled again holding the report: only what is new, and the report is not sent again.
    let last_sequence = card["events"]
        .as_array()
        .and_then(|events| events.last())
        .and_then(|event| event["sequence"].as_i64())
        .ok_or("sequence")?;
    let held = json!({
        "runId": run.to_string().to_uppercase(),
        "runStatus": "Completed",
        "lastEventSequence": last_sequence,
        "hasReport": true,
    });
    let (status, polled) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.owner),
        json!({ "incidentId": incident.to_string(), "held": held }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{polled}");
    assert_eq!(polled["isReportUnchanged"], json!(true));
    assert!(polled.get("analysisMarkdown").is_none(), "{polled}");
    assert!(polled.get("evidence").is_none(), "{polled}");
    assert_eq!(polled["events"], json!([]));
    assert_eq!(polled["eventsAfterSequence"], json!(last_sequence));
    assert_eq!(polled["analysisTldr"], json!(tldr));

    // The page's header: `{ incidentId, summaryOnly: true }`.
    let (status, summary) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.member),
        json!({ "incidentId": incident.to_string(), "summaryOnly": true }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(
        summary,
        json!({
            "isSummary": true,
            "run": { "_id": run.to_string(), "status": "Completed", "humanVerdict": null },
            "hasReport": true,
            "isAnalysisPending": false,
            "analysisTldr": tldr,
            "reportSummary": null,
        })
    );

    // The verdict, as the card sends it, is stored on the run as Node stores it.
    let verdict_body = json!({
        "subjectType": "incident",
        "subjectId": incident.to_string(),
        "investigationRunId": run.to_string(),
        "verdict": "Confirmed",
    });
    let (status, answer) = post(
        &app,
        "/api/ai-investigation/verdict",
        Some(&f.member),
        verdict_body.clone(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer,
        json!({ "runId": run.to_string(), "verdict": "Confirmed" })
    );
    let (verdict, by, at): (Option<String>, Option<Uuid>, Option<DateTime<Utc>>) =
        sqlx::query_as(
            r#"SELECT "humanVerdict", "humanVerdictByUserId", "humanVerdictAt" FROM "AIRun" WHERE "_id" = $1"#,
        )
        .bind(run)
        .fetch_one(&pool)
        .await?;
    assert_eq!(verdict.as_deref(), Some("Confirmed"));
    assert_eq!(by, Some(f.member.user_id));
    assert!(at.is_some());
    let (_, card) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.owner),
        json!({ "incidentId": incident.to_string() }),
    )
    .await?;
    assert_eq!(card["run"]["humanVerdict"], json!("Confirmed"));
    assert_eq!(card["run"]["humanVerdictAt"]["_type"], json!("DateTime"));

    for (body, message) in [
        (
            json!({ "subjectType": "incident", "subjectId": incident.to_string(), "investigationRunId": run.to_string(), "verdict": "Maybe" }),
            r#"verdict must be "Confirmed" or "Rejected"."#.to_string(),
        ),
        (
            json!({ "subjectType": "incident", "subjectId": incident.to_string(), "investigationRunId": run.to_string(), "aiRunId": Uuid::new_v4().to_string(), "verdict": "Rejected" }),
            "aiRunId and investigationRunId must identify the same displayed investigation.".to_string(),
        ),
        (
            json!({ "subjectType": "incident", "subjectId": incident.to_string(), "verdict": "Rejected" }),
            "investigationRunId (or aiRunId) is required.".to_string(),
        ),
        (
            json!({ "subjectType": "monitor", "subjectId": incident.to_string(), "investigationRunId": run.to_string(), "verdict": "Rejected" }),
            r#"subjectType must be "incident" or "alert"."#.to_string(),
        ),
        (
            json!({ "subjectType": "incident", "subjectId": incident.to_string(), "investigationRunId": Uuid::new_v4().to_string(), "verdict": "Rejected" }),
            "The selected completed AI investigation does not exist for this subject — refresh the page before recording a verdict.".to_string(),
        ),
    ] {
        let (status, answer) =
            post(&app, "/api/ai-investigation/verdict", Some(&f.owner), body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["message"], json!(message));
    }
    // Another project's person does not find the incident, and changes nothing.
    let (status, answer) = post(
        &app,
        "/api/ai-investigation/verdict",
        Some(&f.outsider),
        json!({ "subjectType": "incident", "subjectId": incident.to_string(), "investigationRunId": run.to_string(), "verdict": "Rejected" }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        answer["message"],
        json!("Incident not found (or you do not have access to it).")
    );
    let verdict: Option<String> =
        sqlx::query_scalar(r#"SELECT "humanVerdict" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(run)
            .fetch_one(&pool)
            .await?;
    assert_eq!(verdict.as_deref(), Some("Confirmed"));

    // Reads every incident, and only the monitors with one label.
    let partly = caller(&pool, &f.resolver, f.project, "Pat", "ReadProjectIncident").await?;
    f.resolver.set_user_tenant_permissions(
        partly.user_id.to_string(),
        f.project.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![
                UserPermission::allow("ReadProjectIncident"),
                UserPermission::allow("ReadProjectMonitor")
                    .with_labels(vec![Uuid::new_v4().to_string()]),
            ],
        },
        vec![],
    );

    // A citation's rows, as InvestigationEvidenceList asks for them.
    let evidence_body = |citation: &str| {
        json!({
            "subjectType": "incident",
            "subjectId": incident.to_string(),
            "investigationRunId": run.to_string(),
            "citationId": citation,
        })
    };
    // Anyone who may read every monitor may load what the monitors' query returned.
    for reader in [&f.member, &f.owner] {
        let (status, rows) = post(
            &app,
            "/api/ai-investigation/evidence",
            Some(reader),
            evidence_body("C1"),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{rows}");
    }
    let (status, rows) = post(
        &app,
        "/api/ai-investigation/evidence",
        Some(&f.owner),
        evidence_body("C1"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{rows}");
    assert_eq!(rows["citationId"], json!("C1"));
    assert_eq!(rows["toolName"], json!("query_monitors"));
    assert_eq!(rows["label"], json!("Monitors (0 found)"));
    assert!(rows["rowCount"].is_u64(), "{rows}");
    assert_eq!(rows["isTruncated"], json!(false));
    assert_eq!(rows["isPinnedToInvestigationTime"], json!(false));
    assert!(rows["executedAt"].is_string(), "{rows}");
    assert!(rows["investigatedAt"].is_string(), "{rows}");
    assert!(rows["text"].is_string(), "{rows}");
    // Someone who may read only the monitors of one label is shown those of the query's: none
    // here (#14462, tests/evidence_for_viewer.rs).
    let (status, rows) = post(
        &app,
        "/api/ai-investigation/evidence",
        Some(&partly),
        evidence_body("C1"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{rows}");
    assert_eq!(rows["rowCount"], json!(0));
    assert_eq!(rows["text"], json!("Monitors (0 found)\n(no rows found)"));
    for (caller, citation, message) in [
        (&f.owner, "C7", "This evidence is no longer available."),
        (
            &f.owner,
            "row 1",
            r#"citationId must be a citation marker such as "C1"."#,
        ),
    ] {
        let (status, answer) = post(
            &app,
            "/api/ai-investigation/evidence",
            Some(caller),
            evidence_body(citation),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["message"], json!(message));
    }
    let (status, answer) = post(
        &app,
        "/api/ai-investigation/evidence",
        Some(&f.owner),
        json!({
            "subjectType": "incident",
            "subjectId": incident.to_string(),
            "investigationRunId": Uuid::new_v4().to_string(),
            "citationId": "C1",
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        answer["message"],
        json!("This investigation was not found for this incident.")
    );
    Ok(())
}

/// "Load rows" shows a source as Ask AI shows the same read under an answer, with what is there
/// now: its table, chart, list or card, and no rows as text beside it.
#[tokio::test]
async fn evidence_is_drawn_as_its_read_draws_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    crate::shared_reads::install();
    let f = fixture(pool.clone()).await?;
    let app = f.app(Some(with_a_provider()), "");
    let incident = seed_incident(&pool, f.project, "Payments timing out", false).await?;
    let created = Utc::now() - ChronoDuration::minutes(30);
    let run = seed_run(&pool, f.project, Some(incident), None, "Completed", created).await?;
    let call = |tool: &str, arguments: Value, label: &str| {
        let summary = json!({ "rowCount": 3, "durationInMs": 12, "citationLabel": label });
        (tool.to_owned(), arguments, summary)
    };
    let calls = [
        call(
            "query_incidents",
            json!({ "state": "active" }),
            "Active incidents (3 total)",
        ),
        call("query_runbooks", json!({}), "Runbooks (3 found)"),
    ];
    for (index, (tool, arguments, summary)) in (1_i32..).zip(calls) {
        sqlx::query(
            r#"INSERT INTO "AIRunEvent" (version, "projectId", "aiRunId", sequence, "eventType", "toolName", "toolArguments", "resultSummary", "citationId")
               VALUES (1, $1, $2, $3, 'ToolCallCompleted', $4, $5, $6, $7)"#,
        )
        .bind(f.project)
        .bind(run)
        .bind(index)
        .bind(tool)
        .bind(arguments)
        .bind(summary)
        .bind(format!("C{index}"))
        .execute(&pool)
        .await?;
    }
    let mut rows = Vec::new();
    for citation in ["C1", "C2"] {
        let (status, answer) = post(
            &app,
            "/api/ai-investigation/evidence",
            Some(&f.member),
            json!({
                "subjectType": "incident",
                "subjectId": incident.to_string(),
                "investigationRunId": run.to_string(),
                "citationId": citation,
            }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        rows.push(answer);
    }
    // One incident is active now, whatever was found then.
    assert_eq!(rows[0]["label"], json!("Active incidents (1 total)"));
    assert_eq!(rows[0]["rowCount"], json!(1));
    assert_eq!(rows[0].get("text"), None, "{}", rows[0]);
    let list = &rows[0]["widget"];
    assert_eq!(
        (&list["id"], &list["type"], &list["citationId"]),
        (&json!("W1"), &json!("IncidentList"), &json!("C1"))
    );
    assert_eq!(list["title"], json!("Active incidents (1)"));
    let shown = &list["data"]["items"][0];
    assert_eq!(
        (&shown["id"], &shown["title"]),
        (&json!(incident), &json!("Payments timing out"))
    );
    // A read that found nothing draws nothing, and says so.
    assert_eq!(rows[1].get("widget"), None, "{}", rows[1]);
    assert_eq!(rows[1]["label"], json!("Runbooks (0 found)"));
    assert_eq!(
        rows[1]["text"],
        json!("Runbooks (0 found)\n(no rows found)")
    );
    Ok(())
}

#[tokio::test]
async fn investigations_node_wrote_and_why_none_started_show_too() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool.clone()).await?;
    let app = f.app(Some(with_a_provider()), "");

    // A run Node wrote, its report posted before reports named their run.
    let incident = seed_incident(&pool, f.project, "Payments timing out", false).await?;
    let created = (Utc::now() - ChronoDuration::minutes(30)).trunc_subsecs(3);
    let run = seed_run(&pool, f.project, Some(incident), None, "Completed", created).await?;
    sqlx::query(r#"UPDATE "AIRun" SET "analysisTldr" = '  Pool exhausted.  ' WHERE "_id" = $1"#)
        .bind(run)
        .execute(&pool)
        .await?;
    let arguments = json!({ "serviceName": "payments", "severity": "Error" });
    for (sequence, event_type, tool, citation, summary) in [
        (0, "RunStarted", None, None, None),
        (1, "ToolCallStarted", Some("query_logs"), None, None),
        (
            2,
            "ToolCallCompleted",
            Some("query_logs"),
            Some("C1"),
            Some(json!({
                "rowCount": 3,
                "durationInMs": 12,
                "citationLabel": "Error logs for payments",
                "citationTarget": { "type": "Logs", "params": { "serviceName": "payments" } },
            })),
        ),
        (
            3,
            "ProgressLog",
            None,
            None,
            Some(
                json!({ "message": "This run stopped at this project's limit of 1 tool call per run.", "severity": "Warning" }),
            ),
        ),
        (4, "RunCompleted", None, None, None),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIRunEvent" (version, "projectId", "aiRunId", sequence, "eventType", "toolName", "toolArguments", "resultSummary", "citationId", "createdAt")
               VALUES (1, $1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
        )
        .bind(f.project)
        .bind(run)
        .bind(sequence)
        .bind(event_type)
        .bind(tool)
        .bind(tool.map(|_| arguments.clone()))
        .bind(summary)
        .bind(citation)
        .bind(created + ChronoDuration::seconds(i64::from(sequence)))
        .execute(&pool)
        .await?;
    }
    let report = "## 🧠 AI — Automated Root Cause Analysis\n\nThe pool is exhausted [C1].\n\n**Evidence checked**\n- **[C1]** Error logs for payments — 3 row(s)";
    sqlx::query(
        r#"INSERT INTO "IncidentFeed" (version, "projectId", "incidentId", "feedInfoInMarkdown", "incidentFeedEventType", "displayColor", "createdAt")
           VALUES (1, $1, $2, $3, 'RootCause', '#3b82f6', $4)"#,
    )
    .bind(f.project)
    .bind(incident)
    .bind(report)
    .bind(created + ChronoDuration::minutes(2))
    .execute(&pool)
    .await?;
    let (status, card) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.member),
        json!({ "incidentId": incident.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(card["analysisMarkdown"], json!(report));
    assert_eq!(card["analysisTldr"], json!("Pool exhausted."));
    assert_eq!(card["run"]["analysisTldr"], json!("Pool exhausted."));
    let evidence = &card["evidence"][0];
    assert_eq!(evidence["citationId"], json!("C1"));
    assert_eq!(evidence["label"], json!("Error logs for payments"));
    assert_eq!(evidence["rowCount"], json!(3));
    assert_eq!(evidence["durationInMs"], json!(12));
    assert_eq!(
        evidence["queryArguments"],
        json!({ "serviceName": "payments", "severity": "Error" })
    );
    assert_eq!(
        evidence["executedAt"],
        json!((created + ChronoDuration::seconds(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    );
    // The activity shows the warning of a limit that stopped the run, as Node did.
    let warning = card["events"]
        .as_array()
        .and_then(|events| {
            events
                .iter()
                .find(|event| event["eventType"] == "ProgressLog")
        })
        .ok_or("the warning")?;
    assert_eq!(warning["resultSummary"]["severity"], json!("Warning"));
    // A citation's own label and target are the evidence's, not the activity's.
    assert_eq!(
        card["events"][2]["resultSummary"],
        json!({ "rowCount": 3, "durationInMs": 12 })
    );

    // Why an incident has no investigation: as Node recorded it…
    let node_reason = json!({
        "code": "severity_below_threshold",
        "title": "Severity below threshold",
        "description": "Sev3 is below the project's minimum.",
        "nextStep": "Lower the minimum severity.",
        "source": "recorded",
        "evaluatedAt": "2026-12-01T10:00:00.000Z",
    });
    let skipped_by_node = seed_incident(&pool, f.project, "Disk 80%", false).await?;
    sqlx::query(r#"UPDATE "Incident" SET "aiInvestigationDecision" = $1 WHERE "_id" = $2"#)
        .bind(&node_reason)
        .bind(skipped_by_node)
        .execute(&pool)
        .await?;
    let (_, card) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.owner),
        json!({ "incidentId": skipped_by_node.to_string() }),
    )
    .await?;
    assert_eq!(card["run"], Value::Null);
    assert_eq!(card["notInvestigatedReason"], node_reason);
    assert_eq!(card["events"], json!([]));
    assert_eq!(card["mayTryAgain"], json!(false));
    assert_eq!(card["clusterAccess"], json!([]));

    // …as this server recorded it before it recorded Node's shape…
    let skipped_here = seed_incident(&pool, f.project, "Cooling down", false).await?;
    sqlx::query(r#"UPDATE "Incident" SET "aiInvestigationDecision" = $1 WHERE "_id" = $2"#)
        .bind(json!({ "code": "not_matched_by_investigation_rule", "reason": "Did not match.", "at": "2026-12-01T10:00:00+00:00" }))
        .bind(skipped_here)
        .execute(&pool)
        .await?;
    let (_, card) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.owner),
        json!({ "incidentId": skipped_here.to_string() }),
    )
    .await?;
    let reason = &card["notInvestigatedReason"];
    assert_eq!(reason["code"], json!("no_investigation_rule_matched"));
    assert_eq!(reason["source"], json!("recorded"));
    assert_eq!(reason["evaluatedAt"], json!("2026-12-01T10:00:00.000Z"));
    assert!(reason["title"]
        .as_str()
        .is_some_and(|title| !title.is_empty()));
    assert!(reason["nextStep"]
        .as_str()
        .is_some_and(|step| !step.is_empty()));

    // …and, with none recorded, what the project's settings say now.
    sqlx::query(
        r#"UPDATE "Project" SET "enableAutomaticIncidentInvestigation" = FALSE WHERE "_id" = $1"#,
    )
    .bind(f.project)
    .execute(&pool)
    .await?;
    let undecided = seed_incident(&pool, f.project, "Undecided", false).await?;
    let (_, card) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.owner),
        json!({ "incidentId": undecided.to_string() }),
    )
    .await?;
    assert_eq!(
        card["notInvestigatedReason"]["code"],
        json!("automatic_investigation_disabled")
    );
    assert_eq!(
        card["notInvestigatedReason"]["source"],
        json!("current_configuration")
    );

    // An alert's card reads the same.
    let alert = seed_alert(&pool, f.project, "High p99 latency").await?;
    let (status, card) = post(
        &app,
        "/api/ai-investigation/alert",
        Some(&f.viewer),
        json!({ "alertId": alert.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(card["run"], Value::Null);
    assert_eq!(card["hasEarlierEvents"], json!(false));
    assert!(card["notInvestigatedReason"]["code"].is_string(), "{card}");
    let alert_run = seed_run(&pool, f.project, None, Some(alert), "Running", Utc::now()).await?;
    let (_, card) = post(
        &app,
        "/api/ai-investigation/alert",
        Some(&f.viewer),
        json!({ "alertId": alert.to_string(), "summaryOnly": true }),
    )
    .await?;
    assert_eq!(card["run"]["_id"], json!(alert_run.to_string()));
    assert_eq!(card["run"]["status"], json!("Running"));
    assert_eq!(card["hasReport"], json!(false));
    Ok(())
}

#[tokio::test]
async fn who_may_read_the_card_and_press_its_buttons() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool.clone()).await?;
    let app = f.app(Some(with_a_provider()), "");
    let incident = seed_incident(&pool, f.project, "Public incident", false).await?;
    let private = seed_incident(&pool, f.project, "Private incident", true).await?;
    let elsewhere = seed_incident(&pool, f.other_project, "Another project's", false).await?;

    // No one signed in.
    let (status, _) = post(
        &app,
        "/api/ai-investigation/incident",
        None,
        json!({ "incidentId": incident.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, answer) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.owner),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer["message"], json!("incidentId is required."));

    // Another project's incident is not found, nor a private one the person does not own.
    for (caller, subject) in [(&f.owner, elsewhere), (&f.member, private)] {
        let (status, answer) = post(
            &app,
            "/api/ai-investigation/incident",
            Some(caller),
            json!({ "incidentId": subject.to_string() }),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(
            answer,
            json!({
                "message": "Incident not found (or you do not have access to it).",
                "refusalCode": "incident_not_found",
            })
        );
        for path in [
            "/api/ai-investigation/try-again",
            "/api/ai-investigation/investigate-now",
            "/api/ai-investigation/conversation",
        ] {
            let (status, answer) = post(
                &app,
                path,
                Some(caller),
                json!({ "subjectType": "incident", "subjectId": subject.to_string() }),
            )
            .await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {answer}");
            assert_eq!(answer["refusalCode"], json!("incident_not_found"), "{path}");
        }
    }
    let (status, card) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.owner),
        json!({ "incidentId": private.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{card}");

    // A subject that is not an id.
    let (status, answer) = post(
        &app,
        "/api/ai-investigation/try-again",
        Some(&f.owner),
        json!({ "subjectType": "incident", "subjectId": "not-an-id" }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        answer["message"]
            .as_str()
            .is_some_and(|message| message.starts_with(r#"Invalid ID format: "not-an-id"."#)),
        "{answer}"
    );

    // Questions under the investigation are for an incident or an alert only.
    for path in [
        "/api/ai-investigation/conversation/send-message",
        "/api/ai-investigation/conversation/respond-to-approval",
        "/api/ai-investigation/conversation/cancel-run",
    ] {
        let (status, answer) = post(
            &app,
            path,
            Some(&f.owner),
            json!({ "subjectType": "monitor", "subjectId": incident.to_string() }),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {answer}");
        assert_eq!(
            answer["message"],
            json!(r#"subjectType must be "incident" or "alert"."#)
        );
    }

    // While Incidents is switched off on the server, its buttons refuse; the card still reads.
    let off = f.app(Some(with_a_provider()), "monitors");
    for (path, body) in [
        (
            "/api/ai-investigation/investigate-now",
            json!({ "subjectType": "incident", "subjectId": incident.to_string() }),
        ),
        (
            "/api/ai-investigation/try-again",
            json!({ "subjectType": "incident", "subjectId": incident.to_string() }),
        ),
        (
            "/api/ai-investigation/verdict",
            json!({ "subjectType": "incident", "subjectId": incident.to_string(), "investigationRunId": Uuid::new_v4().to_string(), "verdict": "Confirmed" }),
        ),
        (
            "/api/ai-investigation/conversation/send-message",
            json!({ "subjectType": "incident", "subjectId": incident.to_string(), "content": "Why?" }),
        ),
    ] {
        let (status, answer) = post(&off, path, Some(&f.owner), body).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {answer}");
        assert!(
            answer["message"].as_str().is_some_and(
                |message| message.starts_with("Incidents is switched off on this server.")
            ),
            "{path}: {answer}"
        );
    }
    let (status, _) = post(
        &off,
        "/api/ai-investigation/incident",
        Some(&f.owner),
        json!({ "incidentId": incident.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    // Ask AI switched off refuses the thread's questions too.
    let (status, answer) = post(
        &f.app(Some(with_a_provider()), "incidents"),
        "/api/ai-investigation/conversation/send-message",
        Some(&f.owner),
        json!({ "subjectType": "incident", "subjectId": incident.to_string(), "content": "Why?" }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert!(
        answer["message"]
            .as_str()
            .is_some_and(|message| message.starts_with("Ask AI is switched off on this server.")),
        "{answer}"
    );
    Ok(())
}

/// Whoever reads a public incident or alert says whether its analysis was right. On a private one
/// it takes what every change of it takes, so that somebody who may only read it does not put
/// their verdict in the place of a responder's, and so does trying the investigation again.
#[tokio::test]
async fn a_private_records_verdict_takes_the_permission_to_change_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool.clone()).await?;
    let app = f.app(Some(with_a_provider()), "");

    // Two teams of one person: the one that owns the private records lets its people read them,
    // the other lets its people change the project's incidents and alerts.
    let mut teams = Vec::new();
    for name in ["Readers", "Engineers"] {
        let team: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Team" (version, "projectId", name, slug) VALUES (1, $1, $2, $3)
               RETURNING "_id""#,
        )
        .bind(f.project)
        .bind(name)
        .bind(format!("team-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await?;
        teams.push(team);
    }
    let in_teams = |as_reader: &str| {
        vec![
            UserPermission::allow(as_reader).with_team(teams[0].to_string(), Some("Readers")),
            UserPermission::allow("ProjectMember")
                .with_team(teams[1].to_string(), Some("Engineers")),
        ]
    };
    let mut people = Vec::new();
    for (name, as_reader) in [("Rita Reader", "Viewer"), ("Cho Changer", "ProjectMember")] {
        let held = in_teams(as_reader);
        let person = caller_with(&pool, &f.resolver, f.project, name, held).await?;
        for team in &teams {
            sqlx::query(
                r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES (1, $1, $2, $3, TRUE)"#,
            )
            .bind(f.project)
            .bind(team)
            .bind(person.user_id)
            .execute(&pool)
            .await?;
        }
        people.push(person);
    }
    let (reader, changer) = (&people[0], &people[1]);

    let give = |caller: &Caller, kind: &str, subject: Uuid, run: Uuid, verdict: &str| {
        let (app, caller) = (app.clone(), caller.clone());
        let body = json!({
            "subjectType": kind,
            "subjectId": subject.to_string(),
            "investigationRunId": run.to_string(),
            "verdict": verdict,
        });
        async move { post(&app, "/api/ai-investigation/verdict", Some(&caller), body).await }
    };
    let stored = |run: Uuid| {
        sqlx::query_as::<_, (Option<String>, Option<Uuid>)>(
            r#"SELECT "humanVerdict", "humanVerdictByUserId" FROM "AIRun" WHERE "_id" = $1"#,
        )
        .bind(run)
        .fetch_one(&pool)
    };
    let by = |verdict: &str, caller: &Caller| (Some(verdict.to_string()), Some(caller.user_id));

    for (kind, title) in [("incident", "Incident"), ("alert", "Alert")] {
        let subject = match kind {
            "incident" => seed_incident(&pool, f.project, "Checkout errors", false).await?,
            _ => seed_alert(&pool, f.project, "Checkout errors").await?,
        };
        let about = |its: &str| (kind == its).then_some(subject);
        let (incident, alert) = (about("incident"), about("alert"));
        let run = seed_run(&pool, f.project, incident, alert, "Completed", Utc::now()).await?;

        // While it is public, everybody who reads it gives one.
        for caller in [&f.viewer, reader] {
            let (status, answer) = give(caller, kind, subject, run, "Rejected").await?;
            assert_eq!(status, StatusCode::OK, "{kind}: {answer}");
            assert_eq!(stored(run).await?, by("Rejected", caller));
        }

        // It is private now, and their first team owns it: they read it, and change nothing of it.
        for sql in [
            format!(r#"UPDATE "{title}" SET "isPrivate" = TRUE WHERE "_id" = '{subject}'"#),
            format!(
                r#"INSERT INTO "{title}OwnerTeam" (version, "projectId", "{kind}Id", "teamId")
                   VALUES (1, '{}', '{subject}', '{}')"#,
                f.project, teams[0]
            ),
        ] {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(&pool)
                .await?;
        }
        let card_of = json!({ format!("{kind}Id"): subject.to_string() });
        let path = format!("/api/ai-investigation/{kind}");
        let (status, card) = post(&app, &path, Some(reader), card_of.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{kind}: {card}");

        let (status, answer) = give(&f.owner, kind, subject, run, "Confirmed").await?;
        assert_eq!(status, StatusCode::OK, "{kind}: {answer}");
        let (status, answer) = give(reader, kind, subject, run, "Rejected").await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{kind}: {answer}");
        assert_eq!(
            answer["message"],
            json!(format!(
                "This {kind} is private and you do not have permission to change it, so you cannot say whether its analysis was correct."
            ))
        );
        assert_eq!(stored(run).await?, by("Confirmed", &f.owner), "{kind}");

        // To somebody who may not read it, it is not there.
        let (status, answer) = give(&f.viewer, kind, subject, run, "Rejected").await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{kind}: {answer}");

        // The team that owns it lets its people change it: they say whether it was right.
        let (status, answer) = give(changer, kind, subject, run, "Rejected").await?;
        assert_eq!(status, StatusCode::OK, "{kind}: {answer}");
        assert_eq!(stored(run).await?, by("Rejected", changer), "{kind}");

        // Nor does the first start the next investigation, when one did not finish.
        seed_run(&pool, f.project, incident, alert, "Error", Utc::now()).await?;
        let again = json!({ "subjectType": kind, "subjectId": subject.to_string() });
        for (caller, may_try_again) in [(reader, false), (changer, true)] {
            let (_, card) = post(&app, &path, Some(caller), card_of.clone()).await?;
            assert_eq!(card["mayTryAgain"], json!(may_try_again), "{kind}: {card}");
            let route = "/api/ai-investigation/try-again";
            let (status, answer) = post(&app, route, Some(caller), again.clone()).await?;
            let expected = match may_try_again {
                true => StatusCode::OK,
                false => StatusCode::UNPROCESSABLE_ENTITY,
            };
            assert_eq!(status, expected, "{kind}: {answer}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn try_again_and_investigate_now_queue_their_runs_on_the_investigation_queue() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool.clone()).await?;
    let app = f.app(Some(with_a_provider()), "");
    let subject = |id: Uuid| json!({ "subjectType": "incident", "subjectId": id.to_string() });

    // An investigation that did not finish.
    let incident = seed_incident(&pool, f.project, "Checkout errors", false).await?;
    let failed = seed_run(&pool, f.project, Some(incident), None, "Error", Utc::now()).await?;
    let (_, card) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.member),
        json!({ "incidentId": incident.to_string() }),
    )
    .await?;
    assert_eq!(card["run"]["_id"], json!(failed.to_string()));
    assert_eq!(card["mayTryAgain"], json!(true));
    let (_, card) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.viewer),
        json!({ "incidentId": incident.to_string() }),
    )
    .await?;
    assert_eq!(card["mayTryAgain"], json!(false));

    // A person who may not change the incident is told so.
    let (status, answer) = post(
        &app,
        "/api/ai-investigation/try-again",
        Some(&f.viewer),
        subject(incident),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert_eq!(
        answer["message"],
        json!("You do not have permission to change this incident, so you cannot start its investigation again.")
    );

    // What stops OneUptime AI is said before anything is queued.
    let (status, answer) = post(
        &f.app_on_providers(Arc::new(InMemoryAiStore::new())),
        "/api/ai-investigation/try-again",
        Some(&f.member),
        subject(incident),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["refusalCode"], json!("no_provider_to_investigate"));
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(f.project)
        .execute(&pool)
        .await?;
    let (status, answer) = post(
        &app,
        "/api/ai-investigation/try-again",
        Some(&f.member),
        subject(incident),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["refusalCode"], json!("ai_off"));
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = TRUE WHERE "_id" = $1"#)
        .bind(f.project)
        .execute(&pool)
        .await?;
    let queued_before: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun" WHERE "triggeredByIncidentId" = $1"#)
            .bind(incident)
            .fetch_one(&pool)
            .await?;
    assert_eq!(queued_before, 1);

    // The run picks the provider of the rule the incident matches.
    let provider_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", version, name, slug, "llmType", "modelName", "projectId", "isGlobalLlm", "isDefault")
           VALUES ($1, 1, 'Rule provider', $2, 'OpenAI', 'gpt-4o-mini', $3, FALSE, FALSE)"#,
    )
    .bind(provider_id)
    .bind(format!("llm-{provider_id}"))
    .bind(f.project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType", investigates, "titlePattern", "llmProviderId")
           VALUES (1, $1, 'Checkout rule', 'Incident', TRUE, '^Checkout', $2),
                  (1, $1, 'A rule for others', 'Incident', TRUE, '^Payments', NULL)"#,
    )
    .bind(f.project)
    .bind(provider_id)
    .execute(&pool)
    .await?;

    // Try again: a Queued run, and the job its workers claim it from.
    let (status, answer) = post(
        &app,
        "/api/ai-investigation/try-again",
        Some(&f.member),
        subject(incident),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let run = Uuid::parse_str(answer["runId"].as_str().ok_or("runId")?)?;
    assert_eq!(answer, json!({ "runId": run.to_string() }));
    let (status_of_run, run_type, triggered_by, llm_provider, recommendation): (
        String,
        String,
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
    ) = sqlx::query_as(
        r#"SELECT status, "runType", "triggeredByIncidentId", "llmProviderId", "codeFixRecommendation" FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status_of_run, "Queued");
    assert_eq!(run_type, "Investigation");
    assert_eq!(triggered_by, Some(incident));
    assert_eq!(llm_provider, Some(provider_id));
    assert_eq!(recommendation.as_deref(), Some("NotRecommended"));
    let job: Value = sqlx::query_scalar(
        r#"SELECT payload FROM "ou_jobs" WHERE queue = 'AIInvestigation' AND idempotency_key = $1"#,
    )
    .bind(format!("ai-investigation:{run}"))
    .fetch_one(&pool)
    .await?;
    assert_eq!(job["runId"], json!(run.to_string()));
    assert_eq!(job["jobName"], json!("RunAIInvestigation"));
    let (_, card) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.member),
        json!({ "incidentId": incident.to_string() }),
    )
    .await?;
    assert_eq!(card["run"]["_id"], json!(run.to_string()));
    assert_eq!(card["run"]["status"], json!("Queued"));
    assert_eq!(card["mayTryAgain"], json!(false));

    // Not twice, nor an investigation that finished, nor one there never was.
    let finished_incident = seed_incident(&pool, f.project, "Finished", false).await?;
    seed_run(
        &pool,
        f.project,
        Some(finished_incident),
        None,
        "Completed",
        Utc::now(),
    )
    .await?;
    let never = seed_incident(&pool, f.project, "Never investigated", false).await?;
    for (id, code, message) in [
        (
            incident,
            "incident_investigation_running",
            "This incident's investigation is queued or running already.",
        ),
        (
            finished_incident,
            "investigation_finished",
            "Only an investigation that did not finish can be tried again.",
        ),
        (
            never,
            "incident_has_no_investigation",
            "This incident has no investigation to try again.",
        ),
    ] {
        let (status, answer) = post(
            &app,
            "/api/ai-investigation/try-again",
            Some(&f.member),
            subject(id),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer, json!({ "message": message, "refusalCode": code }));
    }

    // Investigate now: a rule makes OneUptime AI wait 30 minutes before it investigates the
    // incident of a monitor.
    let waiting = seed_incident(&pool, f.project, "Waiting incident", false).await?;
    let offline: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES (1, $1, 'Offline', 'offline-card', '#ef4444', FALSE, 2) RETURNING "_id""#,
    )
    .bind(f.project)
    .fetch_one(&pool)
    .await?;
    let monitor: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'Checkout API', 'checkout-api-card', 'API', $2) RETURNING "_id""#,
    )
    .bind(f.project)
    .bind(offline)
    .fetch_one(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(waiting)
        .bind(monitor)
        .execute(&pool)
        .await?;
    let wait_until: DateTime<Utc> = sqlx::query_scalar(
        r#"UPDATE "Incident" SET "aiInvestigationWaitUntil" = "createdAt" + INTERVAL '30 minutes'
            WHERE "_id" = $1 RETURNING "aiInvestigationWaitUntil""#,
    )
    .bind(waiting)
    .fetch_one(&pool)
    .await?;
    let (_, card) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.member),
        json!({ "incidentId": waiting.to_string() }),
    )
    .await?;
    assert_eq!(card["run"], Value::Null);
    assert_eq!(card["notInvestigatedReason"], Value::Null);
    assert_eq!(
        card["waitingInvestigation"],
        json!({
            "waitUntil": wait_until.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "waitMinutes": 30,
            "canStartNow": true,
        })
    );
    let (_, card) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.viewer),
        json!({ "incidentId": waiting.to_string() }),
    )
    .await?;
    assert_eq!(card["waitingInvestigation"]["canStartNow"], json!(false));
    let (status, answer) = post(
        &app,
        "/api/ai-investigation/investigate-now",
        Some(&f.viewer),
        subject(waiting),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert_eq!(
        answer["message"],
        json!("You do not have permission to change this incident, so you cannot start its investigation.")
    );
    let (status, answer) = post(
        &app,
        "/api/ai-investigation/investigate-now",
        Some(&f.owner),
        subject(waiting),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let started = Uuid::parse_str(answer["runId"].as_str().ok_or("runId")?)?;
    let (status_of_run, wait_minutes, monitor_of_run): (String, Option<i32>, Option<Uuid>) =
        sqlx::query_as(
            r#"SELECT status, "ruleWaitMinutes", "monitorId" FROM "AIRun" WHERE "_id" = $1 AND "triggeredByIncidentId" = $2"#,
        )
        .bind(started)
        .bind(waiting)
        .fetch_one(&pool)
        .await?;
    assert_eq!(status_of_run, "Queued");
    assert_eq!(wait_minutes, Some(30));
    assert_eq!(
        monitor_of_run,
        Some(monitor),
        "the incident's first monitor"
    );
    let still_waits: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "aiInvestigationWaitUntil" FROM "Incident" WHERE "_id" = $1"#)
            .bind(waiting)
            .fetch_one(&pool)
            .await?;
    assert_eq!(still_waits, None);
    for (id, code) in [(waiting, "already_investigated"), (never, "not_waiting")] {
        let (status, answer) = post(
            &app,
            "/api/ai-investigation/investigate-now",
            Some(&f.owner),
            subject(id),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["refusalCode"], json!(code), "{answer}");
    }

    // An alert's investigation is tried again the same way.
    let alert = seed_alert(&pool, f.project, "Queue depth").await?;
    seed_run(&pool, f.project, None, Some(alert), "Stale", Utc::now()).await?;
    let (status, answer) = post(
        &app,
        "/api/ai-investigation/try-again",
        Some(&f.owner),
        json!({ "subjectType": "alert", "subjectId": alert.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let alert_run = Uuid::parse_str(answer["runId"].as_str().ok_or("runId")?)?;
    let triggered_by: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "triggeredByAlertId" FROM "AIRun" WHERE "_id" = $1 AND status = 'Queued'"#,
    )
    .bind(alert_run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(triggered_by, Some(alert));
    Ok(())
}

/// The project's AI service with the daily token limit of incidents set to 0.
#[derive(Debug)]
struct PausedByLimit;

#[async_trait]
impl ProjectLlm for PausedByLimit {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), ou_db_pg::DbError> {
        Ok(())
    }

    async fn execute_with_logging(
        &self,
        _request: AiLogRequest,
    ) -> Result<AiLogResponse, ou_db_pg::DbError> {
        Err(ou_db_pg::DbError::BadData(
            "no model is asked in this test".to_string(),
        ))
    }

    async fn queueing_must_skip(
        &self,
        _project_id: Uuid,
        _incident_id: Option<Uuid>,
        _alert_id: Option<Uuid>,
    ) -> Option<ou_ai::run_queue::QueueingSkip> {
        Some(ou_ai::run_queue::QueueingSkip {
            code: ou_ai::run_queue::DAILY_BUDGET_EXHAUSTED,
            reason: "the limit is 0".to_string(),
            budget: Some(ou_ai::usage::AutonomousBudgetStatus {
                exhausted: true,
                limit_in_tokens: Some(0),
                used_tokens_today: 0,
            }),
        })
    }
}

/// Asked for in Ask AI, an investigation is started as the card starts it: at once when a rule
/// makes it wait, for everyone who can see the incident, and with what stops OneUptime AI said
/// to the person instead of a run that nothing ever starts.
#[tokio::test]
async fn ask_ai_starts_an_investigation_as_the_card_does() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool.clone()).await?;
    let ask = async |permissions: Vec<UserPermission>,
                     project_llm: Arc<dyn ProjectLlm>,
                     incident: Uuid| {
        let ctx = SetupActionContext {
            project_id: f.project,
            conversation: None,
            props: InteractionProps {
                user_tenant_access_permission: HashMap::from([(
                    f.project.to_string(),
                    UserTenantAccessPermission {
                        permissions,
                        is_sso_sign_in_awaited: false,
                    },
                )]),
                ..InteractionProps::for_user(
                    f.member.user_id.to_string(),
                    Some(f.project.to_string()),
                )
            },
            service: Arc::clone(&f.service),
            pool: f.pool.clone(),
            language: None,
            planned: Vec::new(),
            billing_enabled: false,
            products: None,
            public_origin: None,
            plan_limits: PlanLimits::default(),
            is_outside_chat: false,
            enterprise_features: None,
            page: None,
            project_llm: Some(project_llm),
            records_seen: None,
        };
        let args = Map::from_iter([("incidentId".to_string(), json!(incident.to_string()))]);
        match ask_ai_action("start_investigation") {
            Some(action) => action.execute(&args, &ctx).await,
            None => Err(ActionFailure::Failed("no such action".to_string())),
        }
    };
    let runs = async |incident: Uuid| {
        sqlx::query_as::<_, (String, Option<i32>, Option<Uuid>)>(
            r#"SELECT status, "ruleWaitMinutes", "userId" FROM "AIRun" WHERE "triggeredByIncidentId" = $1"#,
        )
        .bind(incident)
        .fetch_all(&pool)
        .await
    };
    let with_provider: Arc<dyn ProjectLlm> = Arc::new(ProvidersOf(with_a_provider()));
    let without: Arc<dyn ProjectLlm> = Arc::new(ProvidersOf(Arc::new(InMemoryAiStore::new())));
    let paused: Arc<dyn ProjectLlm> = Arc::new(PausedByLimit);

    let member = || vec![UserPermission::allow("ProjectMember")];
    let incident = seed_incident(&pool, f.project, "Checkout errors", false).await?;
    for (project_llm, why) in [
        (without, "could not be started: "),
        (
            paused,
            "could not be started: The Daily Incident AI Token Limit is set to 0, which pauses automatic AI work for incidents.",
        ),
    ] {
        let told = ask(member(), project_llm, incident)
            .await
            .map_err(|refused| format!("{refused:?}"))?;
        assert!(
            told.row_count == 0 && told.card.is_none() && told.text_for_llm.contains(why),
            "{told:?}"
        );
    }
    // Who changes no incident, and who changes only those with a label this one does not have.
    let viewer = || UserPermission::allow("Viewer");
    let of_a_label =
        UserPermission::allow("IncidentMember").with_labels([Uuid::new_v4().to_string()]);
    for (permissions, why) in [
        (
            vec![viewer()],
            "You do not have permission to update incidents.".to_string(),
        ),
        (
            vec![viewer(), of_a_label],
            format!("You do not have permission to change Incident {incident}, so you cannot start an AI investigation of it."),
        ),
    ] {
        let refused = ask(permissions, Arc::clone(&with_provider), incident).await;
        assert!(
            matches!(&refused, Err(ActionFailure::NotAuthorized(told)) if told.starts_with(&why)),
            "{refused:?}"
        );
    }
    assert!(runs(incident).await?.is_empty());

    // A rule makes it wait half an hour: the person who asks does not.
    sqlx::query(
        r#"UPDATE "Incident" SET "aiInvestigationWaitUntil" = "createdAt" + INTERVAL '30 minutes'
            WHERE "_id" = $1"#,
    )
    .bind(incident)
    .execute(&pool)
    .await?;
    let started = ask(member(), Arc::clone(&with_provider), incident)
        .await
        .map_err(|refused| format!("{refused:?}"))?;
    assert!(
        started
            .text_for_llm
            .starts_with("Queued AI investigation run "),
        "{started:?}"
    );
    // A run with a person on it is theirs alone; this one is everybody's.
    assert_eq!(
        runs(incident).await?,
        [("Queued".to_string(), Some(30), None)]
    );
    let again = ask(member(), with_provider, incident)
        .await
        .map_err(|refused| format!("{refused:?}"))?;
    assert!(
        again.text_for_llm.contains("already queued or running"),
        "{again:?}"
    );
    assert_eq!(runs(incident).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn the_conversation_shows_the_questions_asked_under_the_investigation() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool.clone()).await?;
    let app = f.app(Some(with_a_provider()), "");
    let incident = seed_incident(&pool, f.project, "Checkout errors", false).await?;
    let quiet = seed_incident(&pool, f.project, "No questions", false).await?;
    let body = |id: Uuid| json!({ "subjectType": "incident", "subjectId": id.to_string() });

    let (status, view) = post(
        &app,
        "/api/ai-investigation/conversation",
        Some(&f.owner),
        body(quiet),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(
        view,
        json!({
            "conversationId": null,
            "messages": [],
            "activeRun": null,
            "isBusy": false,
            "viewerUserId": f.owner.user_id.to_string(),
        })
    );

    let conversation: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIConversation" (version, "projectId", "incidentId", title) VALUES (1, $1, $2, 'Checkout errors') RETURNING "_id""#,
    )
    .bind(f.project)
    .bind(incident)
    .fetch_one(&pool)
    .await?;
    let answering: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "startedAt") VALUES (1, $1, 'Chat', 'Running', NOW()) RETURNING "_id""#,
    )
    .bind(f.project)
    .fetch_one(&pool)
    .await?;
    for (sequence, event_type) in [(0, "RunStarted"), (1, "ToolCallStarted")] {
        sqlx::query(
            r#"INSERT INTO "AIRunEvent" (version, "projectId", "aiRunId", sequence, "eventType", "toolArguments") VALUES (1, $1, $2, $3, $4, '{"secret": "kept"}')"#,
        )
        .bind(f.project)
        .bind(answering)
        .bind(sequence)
        .bind(event_type)
        .execute(&pool)
        .await?;
    }
    let now = Utc::now();
    let mut ids = Vec::new();
    for (minutes_ago, user, role, status, content, run) in [
        (
            3,
            Some(f.owner.user_id),
            "User",
            "Completed",
            Some("Why is checkout failing?"),
            None,
        ),
        (
            2,
            Some(f.member.user_id),
            "User",
            "Completed",
            Some("And payments?"),
            None,
        ),
        (1, None, "Assistant", "InProgress", None, Some(answering)),
    ] {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIConversationMessage" (version, "projectId", "conversationId", "userId", role, status, "contentInMarkdown", "aiRunId", widgets, "createdAt")
               VALUES (1, $1, $2, $3, $4, $5, $6, $7, '[{"id": "W1"}]', $8) RETURNING "_id""#,
        )
        .bind(f.project)
        .bind(conversation)
        .bind(user)
        .bind(role)
        .bind(status)
        .bind(content)
        .bind(run)
        .bind(now - ChronoDuration::minutes(minutes_ago))
        .fetch_one(&pool)
        .await?;
        ids.push(id);
    }

    let (status, view) = post(
        &app,
        "/api/ai-investigation/conversation",
        Some(&f.owner),
        json!({ "subjectType": "incident", "subjectId": incident.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["conversationId"], json!(conversation.to_string()));
    assert_eq!(view["viewerUserId"], json!(f.owner.user_id.to_string()));
    assert_eq!(view["isBusy"], json!(true));
    let messages = view["messages"].as_array().ok_or("messages")?;
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0]["_id"], json!(ids[0].to_string()));
    assert_eq!(messages[0]["role"], json!("User"));
    assert_eq!(
        messages[0]["contentInMarkdown"],
        json!("Why is checkout failing?")
    );
    assert_eq!(
        messages[0]["author"],
        json!({ "userId": f.owner.user_id.to_string(), "name": "Olivia Owner" })
    );
    // A chart drawn for one person is theirs.
    assert_eq!(messages[0]["widgets"], json!([{ "id": "W1" }]));
    assert_eq!(messages[1]["widgets"], json!([]));
    assert_eq!(messages[1]["author"]["name"], json!("Mo Member"));
    assert_eq!(messages[2]["contentInMarkdown"], json!(""));
    assert_eq!(messages[2]["author"]["name"], json!("A responder"));
    assert_eq!(messages[2]["aiRunId"], json!(answering.to_string()));
    let active = &view["activeRun"];
    assert_eq!(active["aiRunId"], json!(answering.to_string()));
    assert_eq!(active["assistantMessageId"], json!(ids[2].to_string()));
    assert_eq!(active["status"], json!("Running"));
    let events = active["events"].as_array().ok_or("events")?;
    assert_eq!(events.len(), 2);
    assert!(events[1].get("toolArguments").is_none(), "{events:?}");

    // Another project's person does not find the incident.
    let (status, answer) = post(
        &app,
        "/api/ai-investigation/conversation",
        Some(&f.outsider),
        json!({ "subjectType": "incident", "subjectId": incident.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["refusalCode"], json!("incident_not_found"));
    Ok(())
}

/// A report names other incidents and alerts by number: the card links those its reader may
/// read, with their title and state, and the page's header shows the report's own summary when
/// it has no shorter one.
#[tokio::test]
async fn a_reports_incidents_and_alerts_are_linked_for_whoever_may_read_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool.clone()).await?;
    let incident = seed_incident(&pool, f.project, "Checkout API 503 spike", false).await?;
    let earlier = seed_incident(&pool, f.project, "Checkout slow", false).await?;
    let private = seed_incident(&pool, f.project, "Payroll leak", true).await?;
    let alert = seed_alert(&pool, f.project, "Pool at 100%").await?;
    for (table, number, id) in [
        ("Incident", 12, earlier),
        ("Incident", 13, private),
        ("Alert", 3, alert),
    ] {
        let name = table.to_lowercase();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET "{name}Number" = $1, "{name}NumberWithPrefix" = $2 WHERE "_id" = $3"#
        )))
        .bind(number)
        .bind(format!("{}-{number}", table[..3].to_uppercase()))
        .bind(id)
        .execute(&pool)
        .await?;
    }
    let run = seed_run(
        &pool,
        f.project,
        Some(incident),
        None,
        "Completed",
        Utc::now(),
    )
    .await?;
    sqlx::query(
        r#"UPDATE "AIRun" SET "completedAt" = now(), "analysisTldr" = NULL WHERE "_id" = $1"#,
    )
    .bind(run)
    .execute(&pool)
    .await?;
    sqlx::query(
        r##"INSERT INTO "IncidentFeed" (version, "projectId", "incidentId", "aiRunId", "incidentFeedEventType", "feedInfoInMarkdown", "displayColor")
           VALUES (1, $1, $2, $3, 'RootCause', $4, '#3B82F6')"##,
    )
    .bind(f.project)
    .bind(incident)
    .bind(run)
    .bind("## 🧠 AI — Automated Root Cause Analysis\n\n**Summary**\nThe pool ran dry, as in #12 and #13.\n\n**Root cause**\nSee alert #3, PR #12 and incident #99.")
    .execute(&pool)
    .await?;
    let app = f.app(Some(with_a_provider()), "");

    let card_of = |reader: &'static str| {
        let (app, f) = (&app, &f);
        let caller = if reader == "owner" {
            &f.owner
        } else {
            &f.member
        };
        post(
            app,
            "/api/ai-investigation/incident",
            Some(caller),
            json!({ "incidentId": incident.to_string() }),
        )
    };
    let earlier_link = json!({
        "kind": "incident", "number": 12, "id": earlier.to_string(), "displayNumber": "INC-12",
        "title": "Checkout slow", "stateName": "Created", "stateColor": "#ef4444",
    });
    let (status, card) = card_of("owner").await?;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(
        card["references"],
        json!([
            {
                "kind": "incident", "number": 13, "id": private.to_string(), "displayNumber": "INC-13",
                "title": "Payroll leak", "stateName": "Created", "stateColor": "#ef4444",
            },
            {
                "kind": "alert", "number": 3, "id": alert.to_string(), "displayNumber": "ALE-3",
                "title": "Pool at 100%", "stateName": "Firing", "stateColor": "#ef4444",
            },
        ])
    );
    // The member does not see the private incident.
    let (_, card) = card_of("member").await?;
    let links = card["references"].as_array().ok_or("references")?;
    assert!(
        links.iter().all(|link| link["number"] != json!(13)),
        "{card}"
    );

    // Without the pull request of the same number, the earlier incident is linked too.
    sqlx::query(
        r#"UPDATE "IncidentFeed" SET "feedInfoInMarkdown" = replace("feedInfoInMarkdown", 'PR #12 and ', '') WHERE "aiRunId" = $1"#,
    )
    .bind(run)
    .execute(&pool)
    .await?;
    let (_, card) = card_of("member").await?;
    assert_eq!(card["references"][0], earlier_link, "{card}");

    let (_, summary) = post(
        &app,
        "/api/ai-investigation/incident",
        Some(&f.member),
        json!({ "incidentId": incident.to_string(), "summaryOnly": true }),
    )
    .await?;
    assert_eq!(
        summary["reportSummary"],
        json!("The pool ran dry, as in #12 and #13."),
        "{summary}"
    );
    Ok(())
}
