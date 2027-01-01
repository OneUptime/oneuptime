//! Live PostgreSQL integration tests for `PgAiPipelinesStore` and the full
//! `ou_ai::pipelines::build_app_pipelines_router` HTTP pipeline stack backed by PostgreSQL.

// UX rule: Docs/ux/README.md#asking-people

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_ai::code_fix::run_outcome::read_code_task_outcome;
use ou_ai::store::{
    AiInsightAction, AiInsightRecord, AiPipelineStore, AiRunRecord, AiRunUpdate,
    AppendRunEventInput, ApprovalDecisionInput, AutoRemediationDecisionRecord,
    AutoRemediationSuggestionRecord, AutoRemediationSuggestionUpdate, BeginInvestigationInput,
    CodeFixClaimer, CodeFixRunEnd, CodeWorkerKind, CompleteInvestigationInput,
    CreateConversationMessageInput, PgAiPipelinesStore, PullRequestRecord,
    RepositoryRunnerDecision, SecurityCaseAiActionRecord, SecurityCaseEvidenceRecord,
    UpsertConversationInput,
};
use ou_ai::*;
use ou_db_pg::{DbError, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StaticLlm {
    reply: String,
}

#[async_trait]
impl LlmCompletionBackend for StaticLlm {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Ok(LLMCompletionResponse {
            content: self.reply.clone(),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            usage: Some(LLMUsage {
                prompt_tokens: 40,
                completion_tokens: 20,
                total_tokens: 60,
                cached_input_tokens: None,
                cache_creation_tokens: None,
            }),
            model_name: Some("gpt-4o-mini".to_string()),
            reasoning: None,
        })
    }
}

fn default_provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("sk-test".to_string()),
        base_url: Some("https://api.openai.com/v1".to_string()),
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

async fn seed_project(pool: &PgPool) -> Result<Uuid, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "aiCurrentBalanceInUSDCents")
           VALUES ($1, 1, 'AI Pipeline Test', $2, true, 10000)"#,
    )
    .bind(project_id)
    .bind(format!("ai-pipe-{project_id}"))
    .execute(pool)
    .await?;
    Ok(project_id)
}

async fn seed_user(pool: &PgPool, email_prefix: &str) -> Result<Uuid, Box<dyn std::error::Error>> {
    let user_id = Uuid::new_v4();
    let email = format!("{email_prefix}-{user_id}@example.test");
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $2)"#)
        .bind(user_id)
        .bind(&email)
        .execute(pool)
        .await?;
    Ok(user_id)
}

async fn seed_incident_and_alert(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<(Uuid, Uuid), Box<dyn std::error::Error>> {
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Investigating', $3, '#ff0000', 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .bind(format!("inc-state-{inc_state}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', $3, '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .bind(format!("inc-sev-{inc_sev}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order")
           VALUES ($1, 1, $2, 'Firing', '#ff0000', 1)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("alert-sev-{alert_sev}"))
    .execute(pool)
    .await?;

    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Database saturation', $3, $4, $5)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{incident_id}"))
    .bind(inc_state)
    .bind(inc_sev)
    .execute(pool)
    .await?;

    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId")
           VALUES ($1, 1, $2, 'High p99 latency', $3, $4)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(pool)
    .await?;

    Ok((incident_id, alert_id))
}

async fn seed_security_case(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let status_id = Uuid::new_v4();
    let priority_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'New', $3, '#3366ff', 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("sec-status-{status_id}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', $3, '#ff6600', 1)"#,
    )
    .bind(priority_id)
    .bind(project_id)
    .bind(format!("sec-prio-{priority_id}"))
    .execute(pool)
    .await?;
    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId")
           VALUES ($1, 1, $2, 'Suspicious credential stuffing', $3, $4)"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(status_id)
    .bind(priority_id)
    .execute(pool)
    .await?;
    Ok(case_id)
}

async fn seed_ai_agent(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let agent_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgent" ("_id", "version", "key", "name", "slug", "aiAgentVersion", "projectId")
           VALUES ($1, 1, $2, 'CodeFix Agent', $3, '1.0.0', $4)"#,
    )
    .bind(agent_id)
    .bind(format!("agent-key-{agent_id}"))
    .bind(format!("agent-{agent_id}"))
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(agent_id)
}

async fn seed_llm_provider(
    pool: &PgPool,
    project_id: Option<Uuid>,
    name: &str,
    llm_type: &str,
    model_name: &str,
    is_global: bool,
    is_default: bool,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "name", "slug", "llmType", "modelName", "projectId", "isGlobalLlm", "isDefault")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("llm-{id}"))
    .bind(llm_type)
    .bind(model_name)
    .bind(project_id)
    .bind(is_global)
    .bind(is_default)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    let req = if let Some(b) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        builder.body(Body::from(serde_json::to_vec(&b)?))?
    } else {
        builder.body(Body::empty())?
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed))
}

/// The pull requests runs were told to have opened, as they were first recorded.
#[derive(Default)]
struct OpenedPullRequests {
    told: parking_lot::Mutex<Vec<(String, String, String, String)>>,
}

#[async_trait::async_trait]
impl ou_ai::auto_remediation::pull_request_notes::PullRequestOpened for OpenedPullRequests {
    async fn opened(&self, project_id: &str, run_id: &str, pull_request_url: &str, title: &str) {
        self.told.lock().push((
            project_id.to_string(),
            run_id.to_string(),
            pull_request_url.to_string(),
            title.to_string(),
        ));
    }
}

/// A confidence of `evidence_count` pieces of evidence.
fn medium_confidence(evidence_count: usize) -> ConfidenceSignal {
    ConfidenceSignal {
        level: ConfidenceLevel::Medium,
        rationale: "The evidence agrees.".to_string(),
        evidence_count,
    }
}

#[tokio::test]
async fn pg_conversations_messages_runs_events_and_approvals() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let user_id = seed_user(&pool, "chat-user").await?;
    let (incident_id, _alert_id) = seed_incident_and_alert(&pool, project_id).await?;
    let store = PgAiPipelinesStore::new(pool.clone());

    // Invalid UUID handling: lookups return None/empty/false, writes return DbError::BadData.
    assert_eq!(store.get_conversation("not-a-uuid").await?, None);
    assert_eq!(store.get_run("not-a-uuid").await?, None);
    assert!(store.list_run_events("not-a-uuid").await?.is_empty());
    assert!(!store.is_run_cancelled("not-a-uuid").await?);
    assert!(matches!(
        store.rename_conversation("not-a-uuid", "Title").await,
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        store.record_message_feedback("not-a-uuid", "up").await,
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        store.cancel_run("not-a-uuid").await,
        Err(DbError::BadData(_))
    ));

    // Upsert conversation (create then follow-up upsert preserves title).
    let conv_id = Uuid::new_v4().to_string();
    let conv = store
        .upsert_conversation(UpsertConversationInput {
            conversation_id: conv_id.clone(),
            project_id: project_id.to_string(),
            title: Some("Initial latency investigation".to_string()),
            last_message_at: Some(Utc::now()),
            created_by_user_id: Some(user_id.to_string()),
            permission_mode: Some("AskForApproval".to_string()),
            page_context: Some(json!({"path": "/incidents"})),
            incident_id: Some(incident_id.to_string()),
            ..UpsertConversationInput::default()
        })
        .await?;
    assert_eq!(conv.title.as_deref(), Some("Initial latency investigation"));

    let conv_updated = store
        .upsert_conversation(UpsertConversationInput {
            conversation_id: conv_id.clone(),
            project_id: project_id.to_string(),
            title: Some("Follow-up should not clobber title".to_string()),
            ..UpsertConversationInput::default()
        })
        .await?;
    assert_eq!(
        conv_updated.title.as_deref(),
        Some("Initial latency investigation")
    );

    // Rename conversation (>100 chars truncated to varchar(100)).
    let long_title = "R".repeat(140);
    assert!(store.rename_conversation(&conv_id, &long_title).await?);
    let renamed = store
        .get_conversation(&conv_id)
        .await?
        .ok_or("missing conversation")?;
    assert_eq!(renamed.title.as_deref().map(str::len), Some(100));

    // Create AIRun + update metrics + append ordered AIRunEvents.
    let run_id = Uuid::new_v4().to_string();
    let mut run = AiRunRecord::new(run_id.clone(), project_id.to_string(), "Chat", "Running");
    run.user_id = Some(user_id.to_string());
    run.conversation_id = Some(conv_id.clone());
    run.started_at = Some(Utc::now());
    let created_run = store.create_run(run).await?;
    assert_eq!(created_run.status, "Running");

    let updated_run = store
        .update_run(
            &run_id,
            AiRunUpdate {
                llm_call_count: Some(2),
                tool_call_count: Some(3),
                total_tokens: Some(1500),
                total_cost_in_usd_cents: Some(12),
                analysis_tldr: Some("Pool exhausted".to_string()),
                ..AiRunUpdate::default()
            },
        )
        .await?
        .ok_or("missing updated run")?;
    assert_eq!(updated_run.llm_call_count, 2);
    assert_eq!(updated_run.tool_call_count, 3);
    assert_eq!(updated_run.total_tokens, 1500);
    assert_eq!(updated_run.total_cost_in_usd_cents, 12);

    let ev0 = store
        .append_run_event(AppendRunEventInput {
            project_id: project_id.to_string(),
            ai_run_id: run_id.clone(),
            user_id: Some(user_id.to_string()),
            event_type: "RunStarted".to_string(),
            ..AppendRunEventInput::default()
        })
        .await?;
    let ev1 = store
        .append_run_event(AppendRunEventInput {
            project_id: project_id.to_string(),
            ai_run_id: run_id.clone(),
            event_type: "ToolCallCompleted".to_string(),
            tool_name: Some("search_logs".to_string()),
            result_summary: Some(json!({"rows": 42})),
            ..AppendRunEventInput::default()
        })
        .await?;
    assert_eq!((ev0.sequence, ev1.sequence), (0, 1));

    // Create user & assistant messages + feedback + approval decisions.
    let user_msg = store
        .create_conversation_message(CreateConversationMessageInput {
            project_id: project_id.to_string(),
            conversation_id: conv_id.clone(),
            user_id: Some(user_id.to_string()),
            role: "User".to_string(),
            content_in_markdown: Some("Restart the worker pod?".to_string()),
            status: "Completed".to_string(),
            ai_run_id: Some(run_id.clone()),
            ..CreateConversationMessageInput::default()
        })
        .await?;
    let assistant_msg = store
        .create_conversation_message(CreateConversationMessageInput {
            project_id: project_id.to_string(),
            conversation_id: conv_id.clone(),
            role: "Assistant".to_string(),
            content_in_markdown: Some("Waiting for your approval.".to_string()),
            status: "WaitingForApproval".to_string(),
            ai_run_id: Some(run_id.clone()),
            tool_actions: Some(json!([
                {"id": "ap-1", "toolName": "restart_pod", "status": "pending"},
                {"id": "ap-2", "toolName": "scale_deploy", "status": "pending"}
            ])),
            ..CreateConversationMessageInput::default()
        })
        .await?;

    assert!(
        store
            .record_message_feedback(&assistant_msg.id, "up")
            .await?
    );
    let read_msg = store
        .get_conversation_message(&assistant_msg.id)
        .await?
        .ok_or("missing message")?;
    assert_eq!(read_msg.user_feedback.as_deref(), Some("up"));

    let approved = store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "ap-1".to_string(),
            decision: "approve".to_string(),
            project_id: Some(project_id.to_string()),
            ai_run_id: Some(run_id.clone()),
            message_id: Some(assistant_msg.id.clone()),
            tool_name: Some("restart_pod".to_string()),
            user_id: Some(user_id.to_string()),
        })
        .await?;
    assert_eq!(approved.event_type, "ActionExecuted");
    assert!(approved.event_id.is_some());
    assert!(approved.message_updated);

    let denied = store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "ap-2".to_string(),
            decision: "reject".to_string(),
            ai_run_id: Some(run_id.clone()),
            message_id: Some(assistant_msg.id.clone()),
            tool_name: Some("scale_deploy".to_string()),
            ..ApprovalDecisionInput::default()
        })
        .await?;
    assert_eq!(denied.event_type, "ActionDenied");
    assert!(denied.event_id.is_some());
    assert!(denied.message_updated);

    let other_project_id = seed_project(&pool).await?;
    // Cross-tenant record_approval_decision with another project's projectId is rejected with Forbidden
    // and leaves the victim's message toolActions and run events untouched.
    assert!(matches!(
        store
            .record_approval_decision(ApprovalDecisionInput {
                approval_id: "ap-1".to_string(),
                decision: "reject".to_string(),
                project_id: Some(other_project_id.to_string()),
                ai_run_id: None,
                message_id: Some(assistant_msg.id.clone()),
                tool_name: Some("restart_pod".to_string()),
                user_id: None,
            })
            .await,
        Err(DbError::Forbidden(_))
    ));
    assert!(matches!(
        store
            .record_approval_decision(ApprovalDecisionInput {
                approval_id: "ap-1".to_string(),
                decision: "reject".to_string(),
                project_id: Some(other_project_id.to_string()),
                ai_run_id: Some(run_id.clone()),
                message_id: Some(assistant_msg.id.clone()),
                tool_name: Some("restart_pod".to_string()),
                user_id: None,
            })
            .await,
        Err(DbError::Forbidden(_))
    ));

    let events = store.list_run_events(&run_id).await?;
    assert_eq!(events.len(), 4);
    assert_eq!(
        events
            .iter()
            .map(|e| (e.sequence, e.event_type.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (0, "RunStarted"),
            (1, "ToolCallCompleted"),
            (2, "ActionExecuted"),
            (3, "ActionDenied"),
        ]
    );

    let msg_after = store
        .get_conversation_message(&assistant_msg.id)
        .await?
        .ok_or("missing msg")?;
    let actions = msg_after
        .tool_actions
        .as_ref()
        .and_then(Value::as_array)
        .ok_or("missing toolActions")?;
    assert_eq!(actions[0]["status"], json!("approved"));
    assert_eq!(actions[1]["status"], json!("denied"));

    // Verify full conversation retrieval includes both messages and latest run/answer.
    let loaded_conv = store
        .get_conversation(&conv_id)
        .await?
        .ok_or("missing loaded conv")?;
    assert_eq!(loaded_conv.messages.len(), 2);
    assert_eq!(loaded_conv.messages[0].id, user_msg.id);
    assert_eq!(loaded_conv.messages[1].id, assistant_msg.id);
    assert_eq!(loaded_conv.last_run_id.as_deref(), Some(run_id.as_str()));
    assert_eq!(
        loaded_conv.last_answer.as_deref(),
        Some("Waiting for your approval.")
    );

    // Cancel run transitions AIRun -> Cancelled with completedAt, and cancels WaitingForApproval message.
    assert!(store.cancel_run(&run_id).await?);
    assert!(store.is_run_cancelled(&run_id).await?);
    let cancelled_run = store.get_run(&run_id).await?.ok_or("missing run")?;
    assert_eq!(cancelled_run.status, "Cancelled");
    assert!(cancelled_run.completed_at.is_some());
    let cancelled_msg = store
        .get_conversation_message(&assistant_msg.id)
        .await?
        .ok_or("missing msg")?;
    assert_eq!(cancelled_msg.status, "Cancelled");

    // Soft-deleted rows are filtered out.
    sqlx::query(r#"UPDATE "AIConversation" SET "deletedAt" = CURRENT_TIMESTAMP WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&conv_id)?)
        .execute(&pool)
        .await?;
    assert_eq!(store.get_conversation(&conv_id).await?, None);

    Ok(())
}

#[tokio::test]
async fn pg_investigations_locks_evidence_verdicts_and_remediation_cas() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let user_id = seed_user(&pool, "sre-user").await?;
    let (incident_id, alert_id) = seed_incident_and_alert(&pool, project_id).await?;
    let store = PgAiPipelinesStore::new(pool.clone());

    // Subject lock via active AIRun (runType = 'Investigation', status IN ('Queued', 'Running')).
    assert!(
        !store
            .has_active_investigation("incident", &incident_id.to_string())
            .await?
    );
    let started = store
        .try_begin_investigation(BeginInvestigationInput {
            id: None,
            project_id: project_id.to_string(),
            subject_kind: "incident".to_string(),
            subject_id: incident_id.to_string(),
            title: Some("Investigate DB saturation".to_string()),
        })
        .await?
        .ok_or("first begin should succeed")?;
    assert_eq!(started.status, "Running");
    assert!(
        store
            .has_active_investigation("incident", &incident_id.to_string())
            .await?
    );

    // Concurrent duplicate investigation for the same incident is refused.
    let duplicate = store
        .try_begin_investigation(BeginInvestigationInput {
            id: None,
            project_id: project_id.to_string(),
            subject_kind: "incident".to_string(),
            subject_id: incident_id.to_string(),
            title: Some("Duplicate".to_string()),
        })
        .await?;
    assert!(duplicate.is_none());

    // Different subject (alert) is not blocked.
    let alert_run = store
        .try_begin_investigation(BeginInvestigationInput {
            id: None,
            project_id: project_id.to_string(),
            subject_kind: "alert".to_string(),
            subject_id: alert_id.to_string(),
            title: Some("Investigate alert".to_string()),
        })
        .await?
        .ok_or("alert begin should succeed")?;

    // Failing releases the active lock.
    assert!(store.fail_investigation(&alert_run.id, "timeout").await?);
    assert!(
        !store
            .has_active_investigation("alert", &alert_id.to_string())
            .await?
    );

    // Complete incident investigation with evidence & TL;DR.
    let analysis = "Connection pool exhausted after v42 release.";
    let completed = store
        .complete_investigation(
            &started.id,
            CompleteInvestigationInput {
                analysis: analysis.to_string(),
                confidence: medium_confidence(2),
                tldr: InvestigationTldr::summarize(analysis),
                evidence: vec![
                    json!({"kind": "log", "message": "pool exhausted"}),
                    json!({"kind": "metric", "name": "pg_active_conns", "value": 200}),
                ],
            },
        )
        .await?
        .ok_or("complete_investigation returned None")?;
    assert_eq!(completed.status, "Completed");
    assert_eq!(completed.evidence.len(), 2);
    assert!(
        !store
            .has_active_investigation("incident", &incident_id.to_string())
            .await?
    );

    // Append additional evidence and verify ordered retrieval & find_by_subject.
    store
        .append_investigation_evidence(
            &started.id,
            &project_id.to_string(),
            json!({"kind": "deploy", "version": "v42"}),
        )
        .await?;
    let evidence = store
        .list_investigation_evidence(&started.id)
        .await?
        .ok_or("missing evidence")?;
    assert_eq!(evidence.len(), 3);
    assert_eq!(evidence[2]["version"], json!("v42"));

    // Record human verdict and confirm PG columns + version bump.
    assert!(
        store
            .record_investigation_verdict(&started.id, "Confirmed", Some(&user_id.to_string()))
            .await?
    );
    let found = store
        .find_investigation_by_subject("incident", &incident_id.to_string())
        .await?
        .ok_or("missing investigation by subject")?;
    assert_eq!(found.id, started.id);
    assert_eq!(found.verdict.as_deref(), Some("Confirmed"));
    assert_eq!(found.evidence.len(), 3);

    let db_row = sqlx::query(
        r#"SELECT "humanVerdict", "humanVerdictAt", "humanVerdictByUserId", "version"
           FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&started.id)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        db_row
            .try_get::<Option<String>, _>("humanVerdict")?
            .as_deref(),
        Some("Confirmed")
    );
    assert!(db_row
        .try_get::<Option<chrono::DateTime<Utc>>, _>("humanVerdictAt")?
        .is_some());
    assert_eq!(
        db_row.try_get::<Option<Uuid>, _>("humanVerdictByUserId")?,
        Some(user_id)
    );
    assert!(db_row.try_get::<i32, _>("version")? >= 3);

    // AutoRemediationSuggestion CRUD.
    let sug_id = Uuid::new_v4().to_string();
    let mut sug =
        AutoRemediationSuggestionRecord::new(sug_id.clone(), project_id.to_string(), "Suggested");
    sug.incident_id = Some(incident_id.to_string());
    sug.suggestion_type = "CommandPlan".to_string();
    sug.command_plan = Some(json!({"command": "kubectl rollout restart deploy/api"}));
    let created_sug = store.create_remediation_suggestion(sug).await?;
    assert_eq!(created_sug.status, "Suggested");

    let approved_sug = store
        .update_remediation_suggestion(
            &sug_id,
            AutoRemediationSuggestionUpdate {
                status: Some("Approved".to_string()),
                approved_by_user_id: Some(user_id.to_string()),
                approved_at: Some(Utc::now()),
                ..AutoRemediationSuggestionUpdate::default()
            },
        )
        .await?
        .ok_or("missing updated suggestion")?;
    assert_eq!(approved_sug.status, "Approved");
    assert!(approved_sug.approved_at.is_some());
    assert_eq!(
        store
            .get_remediation_suggestion(&sug_id)
            .await?
            .map(|s| s.status),
        Some("Approved".to_string())
    );

    // AutoRemediationDecision atomic settle-once CAS under concurrency.
    let decision_id = Uuid::new_v4().to_string();
    let now = Utc::now();
    store
        .create_remediation_decision(AutoRemediationDecisionRecord {
            id: decision_id.clone(),
            project_id: project_id.to_string(),
            incident_id: Some(incident_id.to_string()),
            alert_id: None,
            stage: "WaitingForInvestigation".to_string(),
            entries: Some(json!([])),
            created_at: now,
            updated_at: now,
        })
        .await?;

    let other_project_id = seed_project(&pool).await?;
    let project_id_str = project_id.to_string();
    let other_project_id_str = other_project_id.to_string();

    // Cross-tenant project CANNOT settle this decision!
    assert!(
        !store
            .try_settle_remediation_decision(
                &decision_id,
                &other_project_id_str,
                Some(json!([{"attacker": true}]))
            )
            .await?
    );
    assert_eq!(
        store
            .get_remediation_decision(&decision_id)
            .await?
            .map(|d| d.stage),
        Some("WaitingForInvestigation".to_string())
    );

    let (w1, w2, w3, w4, w5) = tokio::join!(
        store.try_settle_remediation_decision(
            &decision_id,
            &project_id_str,
            Some(json!([{"winner": 1}]))
        ),
        store.try_settle_remediation_decision(
            &decision_id,
            &project_id_str,
            Some(json!([{"winner": 2}]))
        ),
        store.try_settle_remediation_decision(
            &decision_id,
            &project_id_str,
            Some(json!([{"winner": 3}]))
        ),
        store.try_settle_remediation_decision(
            &decision_id,
            &project_id_str,
            Some(json!([{"winner": 4}]))
        ),
        store.try_settle_remediation_decision(
            &decision_id,
            &project_id_str,
            Some(json!([{"winner": 5}]))
        ),
    );
    let wins = [w1?, w2?, w3?, w4?, w5?].into_iter().filter(|&b| b).count();
    assert_eq!(wins, 1, "exactly one caller must win CAS settle-once");

    // Subsequent attempt must lose.
    assert!(
        !store
            .try_settle_remediation_decision(&decision_id, &project_id_str, None)
            .await?
    );
    let settled_dec = store
        .get_remediation_decision(&decision_id)
        .await?
        .ok_or("missing decision")?;
    assert_eq!(settled_dec.stage, "Evaluated");

    let dec_version: i32 =
        sqlx::query_scalar(r#"SELECT "version" FROM "AutoRemediationDecision" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&decision_id)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(dec_version, 2);

    Ok(())
}

#[tokio::test]
async fn pg_code_fix_tasks_pull_requests_cap_and_agent_heartbeat() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let agent_id = seed_ai_agent(&pool, project_id).await?;
    let store = PgAiPipelinesStore::new(pool.clone());

    let exc_id = Uuid::new_v4().to_string();
    let inc_id = Uuid::new_v4().to_string();

    let task1 = store
        .create_code_fix_task(CodeFixTaskRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            task_type: "FixException".to_string(),
            status: "Queued".to_string(),
            source_id: Some(exc_id.clone()),
            pull_request_url: None,
        })
        .await?;
    let task2 = store
        .create_code_fix_task(CodeFixTaskRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            task_type: "FixFromIncident".to_string(),
            status: "Queued".to_string(),
            source_id: Some(inc_id.clone()),
            pull_request_url: None,
        })
        .await?;

    // Find by source ID works for both exception and incident.
    assert_eq!(
        store
            .find_code_fix_task_by_source_id(&exc_id)
            .await?
            .map(|t| t.id),
        Some(task1.id.clone())
    );
    assert_eq!(
        store
            .find_code_fix_task_by_source_id(&inc_id)
            .await?
            .map(|t| t.id),
        Some(task2.id.clone())
    );

    // Peek pending task does not mutate status.
    let peeked = store
        .get_pending_code_fix_task(Some(&project_id.to_string()))
        .await?
        .ok_or("expected pending task")?;
    assert_eq!(peeked.id, task1.id);

    // Concurrent claims yield distinct tasks with zero double-claims.
    let agent_claimer = CodeFixClaimer {
        kind: CodeWorkerKind::ProjectAgent,
        worker_id: Some(agent_id.to_string()),
        project_id: Some(project_id.to_string()),
        claimable_task_types: vec!["FixException".to_string(), "FixFromIncident".to_string()],
        keeps_connection_repositories_off: false,
        pushes_with_run_tokens: false,
    };
    assert_eq!(
        store.count_claimable_code_fix_runs(&agent_claimer).await?,
        2
    );
    let (c1, c2) = tokio::join!(
        store.claim_next_code_fix_run(&agent_claimer),
        store.claim_next_code_fix_run(&agent_claimer),
    );
    let c1 = c1?.ok_or("first claim failed")?;
    let c2 = c2?.ok_or("second claim failed")?;
    assert_ne!(c1.id, c2.id);
    assert_eq!(c1.status, "Running");
    assert_eq!(c2.status, "Running");
    assert!(store
        .claim_next_code_fix_run(&agent_claimer)
        .await?
        .is_none());
    assert_eq!(
        store.count_claimable_code_fix_runs(&agent_claimer).await?,
        0
    );

    // Record PR with >100-char title truncation and bigint (>i32::MAX) pullRequestId.
    let mut pr = PullRequestRecord::new_open(
        Uuid::new_v4().to_string(),
        project_id.to_string(),
        "F".repeat(150),
    );
    pr.ai_agent_id = Some(agent_id.to_string());
    pr.ai_run_id = Some(task1.id.clone());
    pr.pull_request_url = Some("https://github.com/acme/api/pull/99".to_string());
    pr.pull_request_number = Some(99);
    pr.pull_request_id = Some(9_876_543_210_i64);
    pr.repo_organization_name = Some("acme".to_string());
    pr.repo_name = Some("api".to_string());
    let saved_pr = store.record_pull_request(pr).await?;
    assert_eq!(saved_pr.title.len(), 100);
    assert_eq!(saved_pr.pull_request_state, "open");
    assert_eq!(saved_pr.pull_request_id, Some(9_876_543_210_i64));
    assert_eq!(saved_pr.pull_request_number, Some(99));

    // Verify AIRun.taskOutcome carries pullRequestUrl.
    let task1_after = store
        .get_code_fix_task(&task1.id)
        .await?
        .ok_or("missing task1")?;
    assert_eq!(
        task1_after.pull_request_url.as_deref(),
        Some("https://github.com/acme/api/pull/99")
    );

    // The run ends once, and what it came to joins what is on it.
    let end = CodeFixRunEnd {
        status: "Completed".to_string(),
        outcome: read_code_task_outcome(Some(&json!({
            "summary": "Which of the two?",
            "needsInput": true,
            "filesChanged": [{ "path": "a.rs", "status": "Modified", "additions": 1, "deletions": 1 }],
            "changes": { "files": [{ "path": "a.rs", "status": "Modified", "additions": 1, "deletions": 1, "patch": "@@ -1 +1 @@" }] },
        }))),
        ..CodeFixRunEnd::default()
    };
    assert!(store.finish_code_fix_run(&task1.id, &end).await?);
    let late = CodeFixRunEnd {
        status: "Error".to_string(),
        error_message: Some("too late".to_string()),
        ..CodeFixRunEnd::default()
    };
    assert!(!store.finish_code_fix_run(&task1.id, &late).await?);
    let ended: Value = sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
                  'status', "status",
                  'errorMessage', "errorMessage",
                  'completed', "completedAt" IS NOT NULL,
                  'needsUserInput', "needsUserInput",
                  'summary', "taskOutcome" -> 'summary',
                  'pullRequestUrl', "taskOutcome" -> 'pullRequestUrl',
                  'patch', "codeChanges" #> '{files,0,patch}')
           FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&task1.id)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ended,
        json!({
            "status": "Completed",
            "errorMessage": null,
            "completed": true,
            "needsUserInput": true,
            "summary": "Which of the two?",
            "pullRequestUrl": "https://github.com/acme/api/pull/99",
            "patch": "@@ -1 +1 @@",
        })
    );

    // A pull request a code host opened is recorded once per run, repository and number:
    // asked to record it again, the row recorded is answered and nothing is written.
    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
           VALUES ($1, 1, $2, 'api', $3, 'GitHub', 'acme', 'api', 'main')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("repo-{repo_id}"))
    .execute(&pool)
    .await?;
    let opened = |number: i32| {
        let mut pr = PullRequestRecord::new_open(
            Uuid::new_v4().to_string(),
            project_id.to_string(),
            "Second PR",
        );
        pr.ai_run_id = Some(task2.id.clone());
        pr.code_repository_id = Some(repo_id.to_string());
        pr.pull_request_url = Some(format!("https://github.com/acme/api/pull/{number}"));
        pr.pull_request_number = Some(number);
        pr.pull_request_id = Some(5_000_000_002_i64);
        pr.head_ref_name = Some("fix/2".to_string());
        pr.base_ref_name = Some("main".to_string());
        pr.repo_organization_name = Some("acme".to_string());
        pr.repo_name = Some("api".to_string());
        pr
    };
    let (first, created) = store.record_opened_pull_request(opened(42)).await?;
    assert!(created);
    assert_eq!(
        first.pull_request_url.as_deref(),
        Some("https://github.com/acme/api/pull/42")
    );
    let (again, created_again) = store.record_opened_pull_request(opened(42)).await?;
    assert!(!created_again);
    assert_eq!(again.id, first.id);
    for (number, found) in [
        (None, Some(&first.id)),
        (Some(42), Some(&first.id)),
        (Some(43), None),
    ] {
        let recorded = store
            .find_recorded_pull_request(&task2.id, &repo_id.to_string(), number)
            .await?
            .map(|pr| pr.id);
        assert_eq!(recorded.as_ref(), found, "{number:?}");
    }
    let rows: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIAgentTaskPullRequest" WHERE "aiRunId" = $1"#)
            .bind(Uuid::parse_str(&task2.id)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(rows, 1);
    // The run names the pull request, and the repository it is in.
    let (run_repository, outcome_url): (Option<Uuid>, Option<String>) = sqlx::query_as(
        r#"SELECT "codeRepositoryId", "taskOutcome"->>'pullRequestUrl' FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&task2.id)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(run_repository, Some(repo_id));
    assert_eq!(
        outcome_url.as_deref(),
        Some("https://github.com/acme/api/pull/42")
    );
    assert_eq!(
        store
            .count_open_pull_requests_for_repo(Some(&project_id.to_string()), "acme", "api")
            .await?,
        2
    );

    // Merging one PR frees a slot.
    assert!(
        store
            .update_pull_request_state(&saved_pr.id, "merged")
            .await?
    );
    assert_eq!(
        store
            .count_open_pull_requests_for_repo(Some(&project_id.to_string()), "acme", "api")
            .await?,
        1
    );

    // An AIAgent's heartbeat updates lastAlive alone: AIAgent:UpdateConnectionStatus marks it
    // connected, and tells its owners.
    let beat_at = Utc::now();
    assert!(
        store
            .heartbeat_ai_agent(&agent_id.to_string(), beat_at)
            .await?
    );
    let agent_row = sqlx::query(
        r#"SELECT "lastAlive", "connectionStatus", "version" FROM "AIAgent" WHERE "_id" = $1"#,
    )
    .bind(agent_id)
    .fetch_one(&pool)
    .await?;
    assert!(agent_row
        .try_get::<Option<chrono::DateTime<Utc>>, _>("lastAlive")?
        .is_some());
    assert_eq!(
        agent_row.try_get::<Option<String>, _>("connectionStatus")?,
        None
    );
    assert_eq!(agent_row.try_get::<i32, _>("version")?, 1);

    Ok(())
}

/// A Runner of `project_id` (or a global one, with none), named `name`.
async fn seed_runner(
    pool: &PgPool,
    project_id: Option<Uuid>,
    name: &str,
    is_project_default: bool,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let runner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key",
                                 "isGlobalRunner", "isProjectDefault")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("runner-{runner_id}"))
    // Each Runner's key is unique.
    .bind(format!("hashed-key-{runner_id}"))
    .bind(project_id.is_none())
    .bind(is_project_default)
    .execute(pool)
    .await?;
    Ok(runner_id)
}

/// A GitHub repository of `project_id` that picks `runner_id`, if any.
async fn seed_repository(
    pool: &PgPool,
    project_id: Uuid,
    runner_id: Option<Uuid>,
    hosted_at: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let repository_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
                                         "repositoryHostedAt", "organizationName",
                                         "repositoryName", "mainBranchName", "runnerId")
           VALUES ($1, 1, $2, 'web', $3, $4, 'acme', 'web', 'main', $5)"#,
    )
    .bind(repository_id)
    .bind(project_id)
    .bind(format!("repo-{repository_id}"))
    .bind(hosted_at)
    .bind(runner_id)
    .execute(pool)
    .await?;
    Ok(repository_id)
}

/// A queued fix of `project_id` in `repository_id`, made `age_minutes` ago.
async fn seed_queued_fix(
    pool: &PgPool,
    project_id: Uuid,
    repository_id: Option<Uuid>,
    age_minutes: i64,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
                                "codeFixTaskType", "codeRepositoryId", "createdAt")
           VALUES ($1, 1, $2, 'CodeFix', 'Queued', 'FixException', $3,
                   now() - make_interval(mins => $4::int))"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(repository_id)
    .bind(i32::try_from(age_minutes)?)
    .execute(pool)
    .await?;
    Ok(run_id)
}

#[tokio::test]
async fn pg_queued_fixes_go_only_to_a_worker_their_repository_lets_work_once_due() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgAiPipelinesStore::new(pool.clone());
    let project_id = seed_project(&pool).await?;
    let picked = seed_runner(&pool, Some(project_id), "build-box", false).await?;
    let other = seed_runner(&pool, Some(project_id), "other-box", false).await?;
    let global = seed_runner(&pool, None, "global", false).await?;
    let picks_runner = seed_repository(&pool, project_id, Some(picked), "GitHub").await?;
    let picks_none = seed_repository(&pool, project_id, None, "GitHub").await?;
    let forgejo = seed_repository(&pool, project_id, None, "Forgejo").await?;
    let picked_fix = seed_queued_fix(&pool, project_id, Some(picks_runner), 3).await?;
    let open_fix = seed_queued_fix(&pool, project_id, Some(picks_none), 2).await?;
    let forgejo_fix = seed_queued_fix(&pool, project_id, Some(forgejo), 1).await?;

    let claimer = |kind: CodeWorkerKind, worker: Uuid, project: Option<Uuid>| CodeFixClaimer {
        kind,
        worker_id: Some(worker.to_string()),
        project_id: project.map(|id| id.to_string()),
        claimable_task_types: vec!["FixException".to_string()],
        keeps_connection_repositories_off: false,
        pushes_with_run_tokens: false,
    };
    let picked_runner = claimer(CodeWorkerKind::ProjectRunner, picked, Some(project_id));
    let other_runner = claimer(CodeWorkerKind::ProjectRunner, other, Some(project_id));
    let mut global_runner = claimer(CodeWorkerKind::GlobalRunner, global, None);
    global_runner.keeps_connection_repositories_off = true;

    // Another Runner of the project never takes the fix of a repository that picks one.
    assert_eq!(store.count_claimable_code_fix_runs(&other_runner).await?, 0);
    assert!(store
        .claim_next_code_fix_run(&other_runner)
        .await?
        .is_none());
    // A global Runner takes those that pick none - not a Forgejo one where it is kept off
    // connections' tokens - and only while the project uses global Runners.
    assert_eq!(
        store.count_claimable_code_fix_runs(&global_runner).await?,
        1
    );
    sqlx::query(r#"UPDATE "Project" SET "useGlobalRunners" = false WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    assert_eq!(
        store.count_claimable_code_fix_runs(&global_runner).await?,
        0
    );
    sqlx::query(r#"UPDATE "Project" SET "useGlobalRunners" = true WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    // Who works in each repository, for its token and its pull request.
    assert_eq!(
        store
            .repository_runner_decision(&picks_runner.to_string())
            .await?,
        Some(RepositoryRunnerDecision::Custom(picked.to_string()))
    );
    assert_eq!(
        store
            .repository_runner_decision(&picks_none.to_string())
            .await?,
        Some(RepositoryRunnerDecision::Global)
    );
    // While the project has a default Runner, the repositories that pick none follow it.
    sqlx::query(r#"UPDATE "Runner" SET "isProjectDefault" = true WHERE "_id" = $1"#)
        .bind(other)
        .execute(&pool)
        .await?;
    assert_eq!(
        store
            .repository_runner_decision(&picks_none.to_string())
            .await?,
        Some(RepositoryRunnerDecision::ProjectDefault(other.to_string()))
    );
    assert_eq!(
        store.count_claimable_code_fix_runs(&global_runner).await?,
        0
    );
    assert_eq!(store.count_claimable_code_fix_runs(&other_runner).await?, 2);
    sqlx::query(r#"UPDATE "Runner" SET "isProjectDefault" = false WHERE "_id" = $1"#)
        .bind(other)
        .execute(&pool)
        .await?;

    // The Runner the repository picks takes its fix, once, whoever asks at the same time.
    let (first, second) = tokio::join!(
        store.claim_next_code_fix_run(&picked_runner),
        store.claim_next_code_fix_run(&picked_runner),
    );
    let claimed: Vec<String> = [first?, second?]
        .into_iter()
        .flatten()
        .map(|task| task.id)
        .collect();
    assert_eq!(claimed, vec![picked_fix.to_string()]);
    let (status, agent): (String, Option<Uuid>) =
        sqlx::query_as(r#"SELECT "status", "aiAgentId" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(picked_fix)
            .fetch_one(&pool)
            .await?;
    assert_eq!((status.as_str(), agent), ("Running", Some(picked)));

    // A fix waiting for its next attempt is not taken before it is due, then is.
    sqlx::query(
        r#"UPDATE "AIRun" SET "nextAttemptAt" = now() + interval '4 minutes' WHERE "_id" = $1"#,
    )
    .bind(open_fix)
    .execute(&pool)
    .await?;
    assert!(store
        .claim_next_code_fix_run(&global_runner)
        .await?
        .is_none());
    sqlx::query(
        r#"UPDATE "AIRun" SET "nextAttemptAt" = now() - interval '1 minute' WHERE "_id" = $1"#,
    )
    .bind(open_fix)
    .execute(&pool)
    .await?;
    let taken = store
        .claim_next_code_fix_run(&global_runner)
        .await?
        .ok_or("the due fix is taken")?;
    assert_eq!(taken.id, open_fix.to_string());
    let next_attempt: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "nextAttemptAt" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(open_fix)
            .fetch_one(&pool)
            .await?;
    assert_eq!(next_attempt, None, "a taken turn waits for nothing");

    // The Forgejo fix is kept off global Runners that stay out of connections' tokens, and
    // a project Runner it does not pick, with no default Runner, does not take it either.
    assert!(store
        .claim_next_code_fix_run(&global_runner)
        .await?
        .is_none());
    assert!(store
        .claim_next_code_fix_run(&other_runner)
        .await?
        .is_none());
    let mut uncapped = global_runner.clone();
    uncapped.keeps_connection_repositories_off = false;
    assert_eq!(
        store
            .claim_next_code_fix_run(&uncapped)
            .await?
            .map(|task| task.id),
        Some(forgejo_fix.to_string())
    );
    Ok(())
}

#[tokio::test]
async fn pg_insights_security_cases_and_global_llms() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let other_project_id = seed_project(&pool).await?;
    let user_id = seed_user(&pool, "sec-user").await?;
    let case_id = seed_security_case(&pool, project_id).await?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "pipeline-pg-test-secret".to_string(),
            hooks: PgHookRegistry::new(),
            ..PgServiceConfig::default()
        },
    ));
    let store = PgAiPipelinesStore::with_service(pool.clone(), service);
    assert!(store.service().is_some());

    // AIInsight lifecycle (`AIInsightService`): create -> confirm -> triage -> dismiss (closes)
    // -> confirm (reopens) -> resolve (closes) -> resolve again (unchanged) -> reopen (clears the
    // verdict), each read back from the row.
    let now = Utc::now();
    let insight_id = Uuid::new_v4().to_string();
    let created_insight = store
        .create_insight(AiInsightRecord {
            id: insight_id.clone(),
            project_id: project_id.to_string(),
            insight_type: "DeployRegression".to_string(),
            status: "ActionRequired".to_string(),
            severity: "High".to_string(),
            fingerprint: "fp-checkout-500".to_string(),
            title: "500 spike after deploy v42".to_string(),
            detail_markdown: "Error rate rose from 0.1% to 14%.".to_string(),
            service_name: Some("checkout".to_string()),
            evidence: Some(json!({"deploy": "v42"})),
            first_seen_at: now,
            last_seen_at: now,
            occurrence_count: 3,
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
    assert_eq!(created_insight.status, "ActionRequired");
    let stored_status = |id: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(r#"SELECT "status" FROM "AIInsight" WHERE "_id" = $1"#)
                .bind(Uuid::parse_str(&id)?)
                .fetch_one(&pool)
                .await
                .map_err(|e| -> Box<dyn std::error::Error> { Box::new(e) })
        }
    };

    let after_verdict = store
        .apply_insight_action(
            &insight_id,
            AiInsightAction::Verdict {
                verdict: "Confirmed".to_string(),
                user_id: Some(user_id.to_string()),
            },
        )
        .await?
        .ok_or("missing insight")?;
    assert_eq!(after_verdict.human_verdict.as_deref(), Some("Confirmed"));
    assert_eq!(after_verdict.status, "ActionRequired");

    let after_triage = store
        .apply_insight_action(
            &insight_id,
            AiInsightAction::RecordTriage {
                triage_ai_run_id: None,
                summary_markdown: "Confirmed null dereference in v42.".to_string(),
            },
        )
        .await?
        .ok_or("missing insight")?;
    assert!(after_triage.triage_completed_at.is_some());

    let dismissed = store
        .apply_insight_action(
            &insight_id,
            AiInsightAction::Verdict {
                verdict: "Dismissed".to_string(),
                user_id: Some(user_id.to_string()),
            },
        )
        .await?
        .ok_or("missing insight")?;
    assert_eq!(dismissed.status, "Dismissed");
    assert_eq!(stored_status(insight_id.clone()).await?, "Dismissed");

    let confirmed_again = store
        .apply_insight_action(
            &insight_id,
            AiInsightAction::Verdict {
                verdict: "Confirmed".to_string(),
                user_id: Some(user_id.to_string()),
            },
        )
        .await?
        .ok_or("missing insight")?;
    assert_eq!(confirmed_again.status, "ActionRequired");
    assert_eq!(stored_status(insight_id.clone()).await?, "ActionRequired");

    let resolved = store
        .apply_insight_action(
            &insight_id,
            AiInsightAction::Resolve {
                user_id: Some(user_id.to_string()),
            },
        )
        .await?
        .ok_or("missing insight")?;
    assert_eq!(resolved.status, "Resolved");
    assert_eq!(resolved.human_verdict.as_deref(), Some("Confirmed"));
    assert_eq!(stored_status(insight_id.clone()).await?, "Resolved");

    let reopened = store
        .apply_insight_action(&insight_id, AiInsightAction::Reopen { as_noted: false })
        .await?
        .ok_or("missing insight")?;
    assert_eq!(reopened.status, "ActionRequired");
    assert_eq!(reopened.human_verdict, None);
    assert_eq!(reopened.human_verdict_by_user_id, None);
    // It says when: what a person brought back is not set aside by its triage.
    assert!(reopened.human_verdict_at > resolved.human_verdict_at);

    // Reopening one that is in front of people changes nothing.
    let still_open = store
        .apply_insight_action(&insight_id, AiInsightAction::Reopen { as_noted: false })
        .await?
        .ok_or("missing insight")?;
    assert_eq!(still_open, reopened);

    // One that is only noted, or that OneUptime closed, comes in front of people, and waits behind
    // no other one from then on. Where its closing is undone it stays behind that one.
    let evidence = json!({ "exception": { "exceptionType": "TypeError" } });
    let mut behind_another = evidence.clone();
    behind_another["relatedTo"] = json!(Uuid::new_v4());
    let mut closed = behind_another.clone();
    closed["closedBecause"] = json!("NotFound");
    for (was, held) in [("Detected", &behind_another), ("Resolved", &closed)] {
        for (as_noted, status, left) in [
            (true, "Detected", &behind_another),
            (false, "ActionRequired", &evidence),
        ] {
            sqlx::query(
                r#"UPDATE "AIInsight"
                   SET "status" = $3, "humanVerdictAt" = NULL, "evidence" = $2
                   WHERE "_id" = $1"#,
            )
            .bind(Uuid::parse_str(&insight_id)?)
            .bind(held)
            .bind(was)
            .execute(&pool)
            .await?;
            let brought_forward = store
                .apply_insight_action(&insight_id, AiInsightAction::Reopen { as_noted })
                .await?
                .ok_or("missing insight")?;
            assert_eq!(brought_forward.status, status, "{was}");
            assert_eq!(brought_forward.human_verdict_at.is_some(), !as_noted);
            assert_eq!(brought_forward.evidence.as_ref(), Some(left), "{was}");
        }
    }

    // Resolving an insight with no verdict stamps Confirmed (at, by); resolving a closed one
    // leaves it as it is.
    let resolved = store
        .apply_insight_action(
            &insight_id,
            AiInsightAction::Resolve {
                user_id: Some(user_id.to_string()),
            },
        )
        .await?
        .ok_or("missing insight")?;
    assert_eq!(resolved.status, "Resolved");
    assert_eq!(resolved.human_verdict.as_deref(), Some("Confirmed"));
    assert!(resolved.human_verdict_at.is_some());
    assert_eq!(resolved.human_verdict_by_user_id, Some(user_id.to_string()));
    sqlx::query(r#"UPDATE "AIInsight" SET "status" = 'Dismissed' WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&insight_id)?)
        .execute(&pool)
        .await?;
    let unchanged = store
        .apply_insight_action(&insight_id, AiInsightAction::Resolve { user_id: None })
        .await?
        .ok_or("missing insight")?;
    assert_eq!(unchanged.status, "Dismissed");

    // An insight whose AI fix was opened reopens to FixOpened.
    sqlx::query(r#"UPDATE "AIInsight" SET "fixAiRunId" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&insight_id)?)
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await?;
    let fix_reopened = store
        .apply_insight_action(&insight_id, AiInsightAction::Reopen { as_noted: false })
        .await?
        .ok_or("missing insight")?;
    assert_eq!(fix_reopened.status, "FixOpened");
    assert_eq!(stored_status(insight_id.clone()).await?, "FixOpened");

    // The closing of a noted insight is undone: it is noted again, unless its fix is on its way.
    for (has_fix, status) in [(true, "FixOpened"), (false, "Detected")] {
        sqlx::query(
            r#"UPDATE "AIInsight"
               SET "status" = 'Dismissed', "humanVerdict" = 'Dismissed',
                   "fixAiRunId" = CASE WHEN $2 THEN "fixAiRunId" END
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(&insight_id)?)
        .bind(has_fix)
        .execute(&pool)
        .await?;
        let undone = store
            .apply_insight_action(&insight_id, AiInsightAction::Reopen { as_noted: true })
            .await?
            .ok_or("missing insight")?;
        assert_eq!(undone.status, status);
        assert_eq!(
            (undone.human_verdict, undone.human_verdict_at),
            (None, None)
        );
        assert_eq!(stored_status(insight_id.clone()).await?, status);
    }

    // SecurityCase triage, evidence, action approval/denial, take-over, and page-now.
    assert!(
        store
            .record_security_case_triage(
                &case_id.to_string(),
                &other_project_id.to_string(),
                "Cross-tenant overwrite attempt",
                Some("Benign"),
            )
            .await?
            .is_none(),
        "cross-project record_security_case_triage must not update another tenant's SecurityCase"
    );
    let triaged = store
        .record_security_case_triage(
            &case_id.to_string(),
            &project_id.to_string(),
            "Likely credential stuffing from 198.51.100.10.",
            Some("LikelyMalicious"),
        )
        .await?
        .ok_or("missing security case")?;
    assert!(triaged.triage_summary.contains("198.51.100.10"));
    assert!(store
        .record_security_case_triage(
            &case_id.to_string(),
            &other_project_id.to_string(),
            "Second cross-tenant overwrite attempt",
            Some("Benign"),
        )
        .await?
        .is_none());
    let intact_case = store
        .get_security_case_ai(&case_id.to_string())
        .await?
        .ok_or("missing intact security case")?;
    assert!(intact_case.triage_summary.contains("198.51.100.10"));

    store
        .add_security_case_evidence(SecurityCaseEvidenceRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            security_case_id: case_id.to_string(),
            kind: "LogQuery".to_string(),
            name: "Failed logins spike".to_string(),
            description: Some("240 failures in 60s".to_string()),
            url: None,
            event_uid: Some("evt-001".to_string()),
            event_time: Some(now),
            event_snapshot: Some(json!({"ip": "198.51.100.10"})),
            created_at: now,
        })
        .await?;
    let sec_ev = store
        .list_security_case_evidence(&case_id.to_string())
        .await?;
    assert_eq!(sec_ev.len(), 1);
    assert_eq!(sec_ev[0].name, "Failed logins spike");

    let action_approve_id = Uuid::new_v4().to_string();
    let action_reject_id = Uuid::new_v4().to_string();
    for (aid, target) in [
        (&action_approve_id, "198.51.100.10"),
        (&action_reject_id, "198.51.100.11"),
    ] {
        store
            .create_security_case_ai_action(SecurityCaseAiActionRecord {
                id: aid.clone(),
                project_id: project_id.to_string(),
                security_case_id: case_id.to_string(),
                ai_run_id: None,
                kind: "BlockAddress".to_string(),
                area: Some("Edge".to_string()),
                mode: Some("Ask".to_string()),
                status: "Asked".to_string(),
                reason: "SettingAsks".to_string(),
                step_key: Some("edge:block".to_string()),
                target: Some(target.to_string()),
                evidence: None,
                report: None,
                asked_at: Some(now),
                decided_at: None,
                decided_by_user_id: None,
                done_at: None,
            })
            .await?;
    }

    let approved_act = store
        .decide_security_case_ai_action(
            &case_id.to_string(),
            &action_approve_id,
            "approve",
            Some(&user_id.to_string()),
        )
        .await?
        .ok_or("missing approved action")?;
    assert_eq!(approved_act.status, "Done");
    assert_eq!(approved_act.reason, "Approved");
    assert!(approved_act.done_at.is_some());

    let rejected_act = store
        .decide_security_case_ai_action(
            &case_id.to_string(),
            &action_reject_id,
            "reject",
            Some(&user_id.to_string()),
        )
        .await?
        .ok_or("missing rejected action")?;
    assert_eq!(rejected_act.status, "Declined");
    assert_eq!(rejected_act.reason, "DeclinedByPerson");

    assert!(
        store
            .take_over_security_case(&case_id.to_string(), Some(&user_id.to_string()))
            .await?
    );
    let after_take_over = store
        .get_security_case_ai(&case_id.to_string())
        .await?
        .ok_or("missing case")?;
    assert!(after_take_over.taken_over);
    assert_eq!(
        after_take_over
            .actions
            .get(&action_approve_id)
            .map(String::as_str),
        Some("Done")
    );

    assert!(
        store
            .page_now_security_case(&case_id.to_string(), Some(&user_id.to_string()))
            .await?
    );
    let after_page = store
        .get_security_case_ai(&case_id.to_string())
        .await?
        .ok_or("missing case")?;
    assert!(after_page.paged);

    // LlmProvider global list & project-scoped chat provider list.
    seed_llm_provider(
        &pool,
        None,
        "Global Claude",
        "Anthropic",
        "claude-sonnet-5-5",
        true,
        true,
    )
    .await?;
    seed_llm_provider(
        &pool,
        Some(project_id),
        "Project GPT",
        "OpenAI",
        "gpt-5.1",
        false,
        true,
    )
    .await?;
    seed_llm_provider(
        &pool,
        Some(other_project_id),
        "Other Private",
        "Groq",
        "llama-3.3-70b-versatile",
        false,
        false,
    )
    .await?;
    // One that has a project is that project's own, whatever it is marked as.
    seed_llm_provider(
        &pool,
        Some(other_project_id),
        "Other Marked",
        "Groq",
        "llama-3.3-70b-versatile",
        true,
        false,
    )
    .await?;

    let globals = store.list_global_llms().await?;
    assert_eq!(globals.len(), 1);
    assert_eq!(globals[0].name, "Global Claude");
    assert_eq!(globals[0].llm_type, LlmType::Anthropic);

    let chat_providers = store
        .list_chat_providers(Some(&project_id.to_string()))
        .await?;
    assert_eq!(
        chat_providers
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Project GPT", "Global Claude"]
    );

    Ok(())
}

/// A code fix of `project_id` a worker is working on, started by `task_context`.
async fn seed_running_fix(
    pool: &PgPool,
    project_id: Uuid,
    task_context: Option<Value>,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
                                "codeFixTaskType", "taskContext", "startedAt", "lastHeartbeatAt")
           VALUES ($1, 1, $2, 'CodeFix', 'Running', 'FixException', $3,
                   now() - interval '10 minutes', now() - interval '10 minutes')"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(task_context)
    .execute(pool)
    .await?;
    Ok(run_id)
}

/// The run `run_id` as it is, with its trail.
async fn run_as_json(pool: &PgPool, run_id: Uuid) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
                  'status', run."status",
                  'errorMessage', run."errorMessage",
                  'completed', run."completedAt" IS NOT NULL,
                  'retries', run."autoRetryCount",
                  'retryReason', run."retryReason",
                  'waits', COALESCE(run."nextAttemptAt" > now(), false),
                  'alive', run."lastHeartbeatAt" > now() - interval '1 minute',
                  'taskContext', run."taskContext",
                  'events', (SELECT COALESCE(jsonb_agg(
                                 jsonb_build_array(event."eventType", event."resultSummary" ->> 'message')
                                 ORDER BY event."sequence"), '[]'::jsonb)
                             FROM "AIRunEvent" event WHERE event."aiRunId" = run."_id"))
           FROM "AIRun" run WHERE run."_id" = $1"#,
    )
    .bind(run_id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn pg_a_run_ends_once_and_a_passing_failure_is_tried_again_while_nothing_was_written(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let state = Arc::new(AiState::over_store(
        default_provider(),
        Arc::new(StaticLlm {
            reply: String::new(),
        }),
        Arc::new(PgAiPipelinesStore::new(pool.clone())),
    ));
    let app = pipelines::build_test_pipelines_router_without_auth(state);
    let report = |run_id: Uuid, fields: Value| {
        let mut body = fields;
        body["taskId"] = json!(run_id.to_string());
        let app = app.clone();
        async move {
            send_json(
                &app,
                Method::POST,
                "/api/ai-agent-task/update-task-status",
                Some(body),
            )
            .await
        }
    };
    const OVERLOADED: &str = "The AI could not finish: the provider is overloaded (529)";

    // A passing failure goes back to the queue, and its conversation says so.
    let run_id = seed_running_fix(&pool, project_id, None).await?;
    let (st, answer) = report(
        run_id,
        json!({ "status": "Error", "statusMessage": OVERLOADED }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{answer}");
    assert_eq!(answer["willRetry"], json!(true), "{answer}");
    let run = run_as_json(&pool, run_id).await?;
    assert_eq!(run["status"], json!("Queued"), "{run}");
    assert_eq!(run["retries"], json!(1));
    assert_eq!(run["retryReason"], json!(OVERLOADED));
    assert_eq!(run["waits"], json!(true));
    assert_eq!(run["completed"], json!(false));
    assert_eq!(
        run["events"],
        json!([[
            "ProgressLog",
            format!("Attempt 1 of 3 failed: {OVERLOADED}. Trying again by itself in 1 minute.")
        ]])
    );

    // One that may have pushed already, one out of attempts and one that will fail the same
    // way again fail now, saying why.
    let pushed = seed_running_fix(&pool, project_id, None).await?;
    let (st, logged) = send_json(
        &app,
        Method::POST,
        "/api/ai-agent-task-log/create-log",
        Some(json!({
            "taskId": pushed.to_string(),
            "severity": "Information",
            "message": "[INFORMATION] [Fix Exception] Pushing branch oneuptime-fix-exception-0f8fad5b...",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{logged}");
    let tired = seed_running_fix(&pool, project_id, None).await?;
    sqlx::query(r#"UPDATE "AIRun" SET "autoRetryCount" = 2 WHERE "_id" = $1"#)
        .bind(tired)
        .execute(&pool)
        .await?;
    let refused = seed_running_fix(&pool, project_id, None).await?;
    for (run_id, message) in [
        (pushed, OVERLOADED),
        (tired, OVERLOADED),
        (refused, "Invalid API key (401)"),
    ] {
        let (st, answer) = report(
            run_id,
            json!({ "status": "Error", "statusMessage": message }),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{answer}");
        assert_eq!(answer["willRetry"], Value::Null, "{answer}");
        let run = run_as_json(&pool, run_id).await?;
        assert_eq!(run["status"], json!("Error"), "{run}");
        assert_eq!(run["errorMessage"], json!(message));
        assert_eq!(run["completed"], json!(true));
        let events = run["events"].as_array().cloned().unwrap_or_default();
        assert_eq!(events.last(), Some(&json!(["RunFailed", message])), "{run}");
    }

    // A run with no fix to propose keeps its reason, where its pages read it.
    let no_fix = seed_running_fix(&pool, project_id, None).await?;
    report(
        no_fix,
        json!({ "status": "NoFixFound", "statusMessage": "The cause is in another repository." }),
    )
    .await?;
    let run = run_as_json(&pool, no_fix).await?;
    assert_eq!(run["status"], json!("NoFixFound"), "{run}");
    assert_eq!(
        run["errorMessage"],
        json!("The cause is in another repository.")
    );
    assert_eq!(
        run["events"],
        json!([["RunCompleted", "The cause is in another repository."]])
    );

    // A run someone cancelled stays cancelled, whatever its worker says after, and a worker
    // that is still on its way does not make it look alive.
    let cancelled = seed_running_fix(&pool, project_id, None).await?;
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Cancelled' WHERE "_id" = $1"#)
        .bind(cancelled)
        .execute(&pool)
        .await?;
    for fields in [
        json!({ "status": "InProgress" }),
        json!({ "status": "Error", "statusMessage": OVERLOADED }),
        json!({ "status": "Completed", "outcome": { "summary": "Done." } }),
    ] {
        let (st, answer) = report(cancelled, fields).await?;
        assert_eq!(st, StatusCode::OK, "{answer}");
    }
    let run = run_as_json(&pool, cancelled).await?;
    assert_eq!(run["status"], json!("Cancelled"), "{run}");
    assert_eq!(run["alive"], json!(false));
    assert_eq!(run["events"], json!([]));

    // A run that is working is kept alive, and one started from GitHub keeps the pull
    // requests it opened in its thread's repository, for the answer there.
    let from_github = seed_running_fix(
        &pool,
        project_id,
        Some(json!({
            "traceId": "t-1",
            "github": {
                "codeRepositoryId": Uuid::new_v4().to_string(),
                "installationId": "4242",
                "commandType": "fix",
                "issueNumber": 7,
                "organizationName": "acme",
                "repositoryName": "web",
                "acknowledgementCommentId": 9,
            },
        })),
    )
    .await?;
    report(from_github, json!({ "status": "InProgress" })).await?;
    let run = run_as_json(&pool, from_github).await?;
    assert_eq!(run["status"], json!("Running"), "{run}");
    assert_eq!(run["alive"], json!(true));
    report(
        from_github,
        json!({
            "status": "Completed",
            "pullRequestUrls": [
                "https://github.com/acme/web/pull/41",
                "https://github.com/evil/web/pull/1",
            ],
        }),
    )
    .await?;
    let run = run_as_json(&pool, from_github).await?;
    assert_eq!(run["status"], json!("Completed"), "{run}");
    assert_eq!(run["taskContext"]["traceId"], json!("t-1"));
    assert_eq!(
        run["taskContext"]["github"]["openedPullRequestUrls"],
        json!(["https://github.com/acme/web/pull/41"])
    );
    assert_eq!(
        run["taskContext"]["github"]["acknowledgementCommentId"],
        json!(9)
    );
    Ok(())
}

#[tokio::test]
async fn pg_pipelines_http_router_end_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let project_id = seed_project(&pool).await?;
    let (incident_id, alert_id) = seed_incident_and_alert(&pool, project_id).await?;
    let case_id = seed_security_case(&pool, project_id).await?;
    let agent_id = seed_ai_agent(&pool, project_id).await?;
    seed_llm_provider(
        &pool,
        None,
        "Global OpenAI",
        "OpenAI",
        "gpt-5.1",
        true,
        true,
    )
    .await?;

    let pg_store = Arc::new(PgAiPipelinesStore::new(pool.clone()));
    let llm = Arc::new(StaticLlm {
        reply: "- Connection pool limit hit on primary DB".to_string(),
    });
    let dns = Arc::new(StaticDnsLookup::new());
    dns.insert(
        "mcp.example.com",
        vec![std::net::IpAddr::V4(std::net::Ipv4Addr::new(
            93, 184, 216, 34,
        ))],
    );
    let opened = Arc::new(OpenedPullRequests::default());
    let state = Arc::new(
        AiState::over_store(default_provider(), llm, pg_store.clone())
            .with_dns_lookup(dns)
            .with_pull_request_opened(opened.clone()),
    );
    let app = pipelines::build_test_pipelines_router_without_auth(Arc::clone(&state));

    // 2. The investigation card and its buttons are read and pressed by a signed-in person
    // (`tests/investigation_card.rs`): on this harness, with no one signed in, each says so.
    for (path, body) in [
        (
            "/api/ai-investigation/conversation",
            json!({"subjectType": "incident", "subjectId": incident_id.to_string()}),
        ),
        (
            "/api/ai-investigation/investigate-now",
            json!({"subjectType": "incident", "subjectId": incident_id.to_string()}),
        ),
        (
            "/api/ai-investigation/try-again",
            json!({"subjectType": "alert", "subjectId": alert_id.to_string()}),
        ),
        (
            "/api/ai-investigation/incident",
            json!({"incidentId": incident_id.to_string()}),
        ),
        (
            "/api/ai-investigation/alert",
            json!({"alertId": alert_id.to_string()}),
        ),
    ] {
        let (st, answer) = send_json(&app, Method::POST, path, Some(body)).await?;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{path}: {answer}");
    }

    // A WaitingForInvestigation decision settles once, in its own project only.
    let decision_id = Uuid::new_v4().to_string();
    pg_store
        .create_remediation_decision(AutoRemediationDecisionRecord {
            id: decision_id.clone(),
            project_id: project_id.to_string(),
            incident_id: Some(incident_id.to_string()),
            alert_id: None,
            stage: "WaitingForInvestigation".to_string(),
            entries: Some(json!([])),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .await?;
    assert!(
        !pg_store
            .try_settle_remediation_decision(&decision_id, &Uuid::new_v4().to_string(), None)
            .await?
    );
    assert!(
        pg_store
            .try_settle_remediation_decision(&decision_id, &project_id.to_string(), None)
            .await?
    );
    assert!(
        !pg_store
            .try_settle_remediation_decision(&decision_id, &project_id.to_string(), None)
            .await?
    );
    let settled_dec = pg_store
        .get_remediation_decision(&decision_id)
        .await?
        .ok_or("missing decision")?;
    assert_eq!(settled_dec.stage, "Evaluated");

    // 3. Auto-Remediation HTTP routes persisted to AutoRemediationSuggestion (#14463 #2:
    //    must require an existing suggestionId and never insert a stray row), for a cluster
    //    whose AI fixes are on, through the agent the plan was made for.
    sqlx::query(
        r#"WITH cluster AS (
               INSERT INTO "KubernetesCluster" ("_id", version, "projectId", name, slug,
                   "clusterIdentifier", "aiRemediationMode")
               VALUES ('8f2c1f6a-0000-4000-8000-000000000002', 1, $1, 'shop', 'shop', 'shop',
                   'RequireApproval')
               RETURNING "_id"
           )
           INSERT INTO "KubernetesAiAgent" ("_id", version, "projectId", "kubernetesClusterId",
               "connectionStatus", "lastAliveAt", "agentVersion")
           SELECT '8f2c1f6a-0000-4000-8000-000000000001', 1, $1, "_id", 'connected', NOW(), '18.7.0'
             FROM cluster"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let rem_id = Uuid::new_v4().to_string();
    let mut seeded_sug =
        AutoRemediationSuggestionRecord::new(rem_id.clone(), project_id.to_string(), "Suggested");
    seeded_sug.incident_id = Some(incident_id.to_string());
    seeded_sug.suggestion_type = "CommandPlan".to_string();
    seeded_sug.command_plan = Some(json!({"commands": [{
        "sequence": 1,
        "stepType": "Kubectl",
        "runnerId": "8f2c1f6a-0000-4000-8000-000000000001",
        "runnerNameSnapshot": "production agent",
        "kubernetesClusterId": "8f2c1f6a-0000-4000-8000-000000000002",
        "command": "kubectl rollout restart deployment/api -n shop",
        "policyVerdict": "RequiresApproval"
    }]}));
    pg_store.create_remediation_suggestion(seeded_sug).await?;

    let (st, rem_resp) = send_json(
        &app,
        Method::POST,
        "/api/auto-remediation/approve",
        Some(json!({
            "projectId": project_id.to_string(),
            "suggestionId": rem_id
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{rem_resp}");
    assert_eq!(rem_resp["suggestionId"], json!(rem_id));
    assert_eq!(
        pg_store
            .get_remediation_suggestion(&rem_id)
            .await?
            .map(|s| s.status),
        Some("Approved".to_string())
    );

    // Seed a second suggestion to test dismiss (only Suggested/Planning can be dismissed).
    let dismiss_id = Uuid::new_v4().to_string();
    let mut seeded_dismiss = AutoRemediationSuggestionRecord::new(
        dismiss_id.clone(),
        project_id.to_string(),
        "Suggested",
    );
    seeded_dismiss.incident_id = Some(incident_id.to_string());
    pg_store
        .create_remediation_suggestion(seeded_dismiss)
        .await?;
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/auto-remediation/dismiss",
        Some(json!({
            "projectId": project_id.to_string(),
            "suggestionId": dismiss_id
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        pg_store
            .get_remediation_suggestion(&dismiss_id)
            .await?
            .map(|s| s.status),
        Some("Dismissed".to_string())
    );

    // Only a fix that worked is saved as a runbook: this one was never verified. A verified
    // fix is saved, with its project's label and owner rules, in
    // `tests/auto_remediation/fix_card.rs`.
    let (st, saved) = send_json(
        &app,
        Method::POST,
        "/api/auto-remediation/save-as-runbook",
        Some(json!({
            "projectId": project_id.to_string(),
            "suggestionId": rem_id
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{saved}");
    let runbooks: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Runbook""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(runbooks, 0);

    // 4. AI Insights persisted to AIInsight.
    let insight_id = Uuid::new_v4().to_string();
    let now = Utc::now();
    pg_store
        .create_insight(AiInsightRecord {
            id: insight_id.clone(),
            project_id: project_id.to_string(),
            insight_type: "LatencyAnomaly".to_string(),
            status: "ActionRequired".to_string(),
            severity: "High".to_string(),
            fingerprint: "fp-http-1".to_string(),
            title: "p99 latency spike".to_string(),
            detail_markdown: "Latency jumped 5x.".to_string(),
            service_name: Some("api".to_string()),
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
    let insight_row = |id: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (String, Option<String>, Option<Value>)>(
                r#"SELECT "status", "humanVerdict", "evidence" FROM "AIInsight" WHERE "_id" = $1"#,
            )
            .bind(Uuid::parse_str(&id)?)
            .fetch_one(&pool)
            .await
            .map_err(|e| -> Box<dyn std::error::Error> { Box::new(e) })
        }
    };

    // Dismiss closes the insight, and the row says so after a reload.
    let (st, resp) = send_json(
        &app,
        Method::POST,
        "/api/ai-insight/verdict",
        Some(json!({"insightId": insight_id, "verdict": "Dismissed"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(
        resp,
        json!({"insightId": insight_id, "verdict": "Dismissed", "status": "Dismissed"})
    );
    assert_eq!(insight_row(insight_id.clone()).await?.0, "Dismissed");

    // Confirm on a dismissed insight reopens it.
    let (st, resp) = send_json(
        &app,
        Method::POST,
        "/api/ai-insight/verdict",
        Some(json!({"insightId": insight_id, "verdict": "Confirmed"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["status"], json!("ActionRequired"));
    let (status, verdict, _) = insight_row(insight_id.clone()).await?;
    assert_eq!(status, "ActionRequired");
    assert_eq!(verdict.as_deref(), Some("Confirmed"));

    // A verdict the inbox does not know is refused and changes nothing.
    let (st, resp) = send_json(
        &app,
        Method::POST,
        "/api/ai-insight/verdict",
        Some(json!({"insightId": insight_id, "verdict": "confirmed"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(
        resp["message"],
        json!("verdict must be \"Confirmed\" or \"Dismissed\".")
    );

    let (st, resp) = send_json(
        &app,
        Method::POST,
        "/api/ai-insight/triage-run",
        Some(json!({"projectId": project_id.to_string(), "insightId": insight_id})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{resp}");

    // The inbox leads with the open insight.
    let (st, highlights) = send_json(
        &app,
        Method::POST,
        "/api/ai-insight/highlights",
        Some(json!({"projectId": project_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{highlights}");
    assert_eq!(highlights["openCount"], json!(1));
    assert_eq!(highlights["topFinding"]["id"], json!(insight_id));
    assert_eq!(highlights["topFinding"]["severity"], json!("High"));
    assert_eq!(highlights["isPartial"], json!(false));

    let (st, resp) = send_json(
        &app,
        Method::POST,
        "/api/ai-insight/resolve",
        Some(json!({"insightId": insight_id})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp, json!({"insightId": insight_id, "status": "Resolved"}));
    assert_eq!(insight_row(insight_id.clone()).await?.0, "Resolved");

    // A resolved insight is not resolved again.
    let (st, resp) = send_json(
        &app,
        Method::POST,
        "/api/ai-insight/resolve",
        Some(json!({"insightId": insight_id})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(
        resp["message"],
        json!("This AI insight is already resolved and cannot be resolved again.")
    );
    assert_eq!(resp["refusalCode"], json!("insight_already_resolved"));

    // Nothing is open any more.
    let (st, highlights) = send_json(
        &app,
        Method::POST,
        "/api/ai-insight/highlights",
        Some(json!({"projectId": project_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{highlights}");
    assert_eq!(highlights["openCount"], json!(0));
    assert!(highlights.get("topFinding").is_none());

    let (st, resp) = send_json(
        &app,
        Method::POST,
        "/api/ai-insight/reopen",
        Some(json!({"insightId": insight_id})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(
        resp,
        json!({"insightId": insight_id, "status": "ActionRequired"})
    );
    let (status, verdict, _) = insight_row(insight_id.clone()).await?;
    assert_eq!(status, "ActionRequired");
    assert_eq!(verdict, None);

    // Opening a revert pull request on a non-DeployRegression insight is refused in Node's words,
    // and the insight is left as it was.
    let (st, resp) = send_json(
        &app,
        Method::POST,
        "/api/ai-insight/deploy-regression-revert",
        Some(json!({"insightId": insight_id, "sha": "deadbeef"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(
        resp["message"],
        json!("A Git revert pull request can only be started from a deploy regression insight.")
    );
    let (status, _, evidence) = insight_row(insight_id.clone()).await?;
    assert_eq!(status, "ActionRequired");
    assert!(evidence
        .as_ref()
        .and_then(|e| e.get("deployRegressionRevert"))
        .is_none());

    // An insight that does not exist is refused in Node's words.
    let (st, resp) = send_json(
        &app,
        Method::POST,
        "/api/ai-insight/reopen",
        Some(json!({"insightId": Uuid::new_v4().to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(
        resp["message"],
        json!("AI insight not found (or you do not have access to it).")
    );
    let final_insight = pg_store
        .get_insight(&insight_id)
        .await?
        .ok_or("missing insight")?;
    assert_eq!(final_insight.status, "ActionRequired");
    // Reading the triage panel runs no triage, so no summary is claimed.
    assert!(final_insight.triage_summary_markdown.is_none());

    // 5. Code-Fix Tasks, Heartbeat, and PR Cap persisted to PostgreSQL.
    let exc_id = Uuid::new_v4().to_string();
    let task_id = pg_store
        .create_code_fix_task(CodeFixTaskRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            task_type: "FixException".to_string(),
            status: "Queued".to_string(),
            source_id: Some(exc_id.clone()),
            pull_request_url: None,
        })
        .await?
        .id;
    let found = pg_store.find_code_fix_task_by_source_id(&exc_id).await?;
    assert_eq!(found.map(|task| task.id), Some(task_id.clone()));

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/ai-agent/alive",
        Some(json!({"aiAgentId": agent_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, claimed) = send_json(
        &app,
        Method::POST,
        "/api/ai-agent-task/get-pending-task",
        Some(json!({"projectId": project_id.to_string(), "aiAgentId": agent_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(claimed["task"]["id"], json!(task_id));

    // Second claim sees empty queue.
    let (st, empty_claim) = send_json(
        &app,
        Method::POST,
        "/api/ai-agent-task/get-pending-task",
        Some(json!({"projectId": project_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(empty_claim["task"].is_null());

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/ai-agent-task/update-task-status",
        Some(json!({"taskId": task_id, "status": "Completed"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // A pull (or merge) request the worker opened itself is recorded on the run, in a
    // repository of the run's project, with what the worker said of its build and tests -
    // once, however often the worker asks (Node's `CodeFixPullRequestRecord`).
    let repository_id = seed_repository(&pool, project_id, None, "GitLab").await?;
    let reproduction = json!({
        "status": "VerifiedRedToGreen",
        "reproductionTestFile": "tests/total.test.ts",
        "reproductionCommand": "npx jest tests/total.test.ts",
        "redPhase": { "confirmed": true, "exitCode": 1, "summary": "1 failed", "ranOnBaseCode": true },
        "greenPhase": { "confirmed": true, "exitCode": 0, "summary": "1 passed" },
    });
    let record = json!({
        "taskId": task_id,
        "codeRepositoryId": repository_id.to_string(),
        "pullRequestUrl": "https://gitlab.example.com/acme/web/-/merge_requests/10",
        "title": "Fix nil pointer",
        "description": "Guards the nil.",
        "pullRequestNumber": 10,
        "pullRequestId": 7000000001_i64,
        "headRefName": "oneuptime/fix-0f8fad5b",
        "baseRefName": "main",
        "runnerVerificationStatus": "Passed",
        "runnerVerificationSummary": "Setup, build and test all passed.",
        "reproductionEvidence": reproduction,
    });
    let (st, first) = send_json(
        &app,
        Method::POST,
        "/api/ai-agent-data/record-pull-request",
        Some(record.clone()),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{first}");
    assert_eq!(first["success"], json!(true));
    let (st, again) = send_json(
        &app,
        Method::POST,
        "/api/ai-agent-data/record-pull-request",
        Some(record.clone()),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{again}");
    assert_eq!(again["pullRequestId"], first["pullRequestId"]);
    // Told once, as it was first recorded: a fix the run was asked from links it.
    assert_eq!(
        opened.told.lock().clone(),
        [(
            project_id.to_string(),
            task_id.clone(),
            "https://gitlab.example.com/acme/web/-/merge_requests/10".to_string(),
            "Fix nil pointer".to_string(),
        )]
    );
    let row: Value = sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
                  'pullRequestUrl', "pullRequestUrl",
                  'pullRequestNumber', "pullRequestNumber",
                  'pullRequestId', "pullRequestId",
                  'pullRequestState', "pullRequestState",
                  'repoOrganizationName', "repoOrganizationName",
                  'repoName', "repoName",
                  'headRefName', "headRefName",
                  'baseRefName', "baseRefName",
                  'runnerVerificationStatus', "runnerVerificationStatus",
                  'runnerVerificationSummary', "runnerVerificationSummary",
                  'productionBaseline', "productionBaseline",
                  'title', "title")
           FROM "AIAgentTaskPullRequest"
           WHERE "projectId" = $1 AND "codeRepositoryId" = $2 AND "aiRunId" = $3"#,
    )
    .bind(project_id)
    .bind(repository_id)
    .bind(Uuid::parse_str(&task_id)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        row,
        json!({
            "pullRequestUrl": "https://gitlab.example.com/acme/web/-/merge_requests/10",
            "pullRequestNumber": 10,
            "pullRequestId": 7000000001_i64,
            "pullRequestState": "open",
            "repoOrganizationName": "acme",
            "repoName": "web",
            "headRefName": "oneuptime/fix-0f8fad5b",
            "baseRefName": "main",
            "runnerVerificationStatus": "Passed",
            "runnerVerificationSummary": "Setup, build and test all passed.",
            // Where Node keeps it, and the watch of the fix finds it.
            "productionBaseline": { "reproduction": reproduction },
            "title": "Fix nil pointer",
        })
    );
    // A repository of another project, and a run that is not there, record nothing.
    let other_project = seed_project(&pool).await?;
    let foreign_repository = seed_repository(&pool, other_project, None, "GitLab").await?;
    let mut foreign = record.clone();
    foreign["codeRepositoryId"] = json!(foreign_repository.to_string());
    foreign["pullRequestNumber"] = json!(11);
    let (st, refused) = send_json(
        &app,
        Method::POST,
        "/api/ai-agent-data/record-pull-request",
        Some(foreign),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["message"], json!("Code repository not found"));
    let mut no_run = record.clone();
    no_run["taskId"] = json!(Uuid::new_v4().to_string());
    let (st, refused) = send_json(
        &app,
        Method::POST,
        "/api/ai-agent-data/record-pull-request",
        Some(no_run),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["message"], json!("Task not found"));
    // One the worker could not record goes with its Completed status, and is recorded then;
    // one without its number, which cannot be told from one recorded already, is not.
    let mut unrecorded = record.clone();
    unrecorded["pullRequestUrl"] = json!("https://gitlab.example.com/acme/web/-/merge_requests/12");
    unrecorded["pullRequestNumber"] = json!(12);
    let mut numberless = record.clone();
    numberless["pullRequestUrl"] = json!("https://gitlab.example.com/acme/web/-/merge_requests/13");
    numberless
        .as_object_mut()
        .ok_or("record is an object")?
        .remove("pullRequestNumber");
    let (st, reported) = send_json(
        &app,
        Method::POST,
        "/api/ai-agent-task/update-task-status",
        Some(json!({
            "taskId": task_id,
            "status": "Completed",
            "unrecordedPullRequests": [unrecorded, numberless, "not a pull request"]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{reported}");
    let recorded_urls: Vec<String> = sqlx::query_scalar(
        r#"SELECT "pullRequestUrl" FROM "AIAgentTaskPullRequest"
           WHERE "projectId" = $1 ORDER BY "pullRequestNumber""#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        recorded_urls,
        vec![
            "https://gitlab.example.com/acme/web/-/merge_requests/10".to_string(),
            "https://gitlab.example.com/acme/web/-/merge_requests/12".to_string(),
        ]
    );

    // No pull request is made up: an ask that names no run's branch, repository and title
    // opens none on any host and records none.
    let (st, refused) = send_json(
        &app,
        Method::POST,
        "/api/ai-agent-data/open-pull-request",
        Some(json!({
            "projectId": project_id.to_string(),
            "repository": "org/svc",
            "title": "Fix #0"
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["message"],
        json!("The request names no task. Send the taskId of the run this pull request is for.")
    );
    let (st, refused) = send_json(
        &app,
        Method::POST,
        "/api/ai-agent-data/open-pull-request",
        Some(json!({
            "taskId": task_id,
            "repository": "org/svc",
            "title": "Fix #1"
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["message"],
        json!("The request names no code repository. Send the codeRepositoryId of the repository to open the pull request in.")
    );
    let recorded: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIAgentTaskPullRequest" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        recorded, 2,
        "only the pull requests the worker reported are recorded"
    );

    // 6. Security Case AI routes persisted to SecurityCase / SecurityCaseAiAction / SecurityCaseEvidence.
    let action_id = Uuid::new_v4().to_string();
    pg_store
        .create_security_case_ai_action(SecurityCaseAiActionRecord {
            id: action_id.clone(),
            project_id: project_id.to_string(),
            security_case_id: case_id.to_string(),
            ai_run_id: None,
            kind: "BlockAddress".to_string(),
            area: Some("Edge".to_string()),
            mode: Some("Ask".to_string()),
            status: "Asked".to_string(),
            reason: "SettingAsks".to_string(),
            step_key: None,
            target: Some("203.0.113.5".to_string()),
            evidence: None,
            report: None,
            asked_at: Some(now),
            decided_at: None,
            decided_by_user_id: None,
            done_at: None,
        })
        .await?;
    pg_store
        .add_security_case_evidence(SecurityCaseEvidenceRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            security_case_id: case_id.to_string(),
            kind: "Alert".to_string(),
            name: "WAF block event".to_string(),
            description: None,
            url: None,
            event_uid: None,
            event_time: Some(now),
            event_snapshot: None,
            created_at: now,
        })
        .await?;

    // Security-case AI HTTP routes live in `ou-domain-platform` and global LLMs live in
    // `ou_ai::api::build_ai_api_router`: exercise PG store persistence directly here and verify
    // the legacy stub routes are not mounted on the pipelines router.
    pg_store
        .record_security_case_triage(
            &case_id.to_string(),
            &project_id.to_string(),
            "PG triage summary",
            Some("Confirmed"),
        )
        .await?;
    let sec_ev = pg_store
        .list_security_case_evidence(&case_id.to_string())
        .await?;
    assert_eq!(sec_ev.len(), 1);
    pg_store
        .decide_security_case_ai_action(&case_id.to_string(), &action_id, "approve", None)
        .await?;
    pg_store
        .take_over_security_case(&case_id.to_string(), None)
        .await?;
    pg_store
        .page_now_security_case(&case_id.to_string(), None)
        .await?;
    let sec_state = pg_store
        .get_security_case_ai(&case_id.to_string())
        .await?
        .ok_or("missing sec case")?;
    assert!(sec_state.paged);
    assert_eq!(
        sec_state.actions.get(&action_id).map(String::as_str),
        Some("Done")
    );

    let global_llms = pg_store.list_global_llms().await?;
    assert_eq!(global_llms[0].name, "Global OpenAI");

    for unmounted in [
        format!("/api/security-case/{case_id}/ai-triage/start"),
        "/api/llm-provider/global-llms".to_string(),
        "/api/external-mcp-server/discover".to_string(),
    ] {
        let (st, _) = send_json(&app, Method::POST, &unmounted, Some(json!({}))).await?;
        assert_eq!(st, StatusCode::NOT_FOUND, "{unmounted}");
    }

    Ok(())
}

#[tokio::test]
async fn pg_soft_deletes_error_paths_and_builder_wiring() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let (incident_id, alert_id) = seed_incident_and_alert(&pool, project_id).await?;
    let case_id = seed_security_case(&pool, project_id).await?;
    let agent_id = seed_ai_agent(&pool, project_id).await?;
    let store = PgAiPipelinesStore::new(pool.clone());
    assert!(!store.pool().is_closed());

    // Verify both export paths (ou_ai::PgAiPipelinesStore and ou_ai::store::PgAiPipelinesStore)
    // and the AiState::with_store builder method.
    let pg_store: Arc<dyn ou_ai::AiPipelineStore> =
        Arc::new(ou_ai::PgAiPipelinesStore::new(pool.clone()));
    let state = AiState::new(default_provider()).with_store(pg_store);
    assert!(format!("{state:?}").contains("PgAiPipelinesStore"));

    // Error paths: invalid decisions, invalid subject kind.
    assert!(matches!(
        store
            .record_approval_decision(ApprovalDecisionInput {
                approval_id: "a1".to_string(),
                decision: "maybe".to_string(),
                ..ApprovalDecisionInput::default()
            })
            .await,
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        store
            .decide_security_case_ai_action(
                &case_id.to_string(),
                &Uuid::new_v4().to_string(),
                "maybe",
                None,
            )
            .await,
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        store
            .try_begin_investigation(BeginInvestigationInput {
                id: None,
                project_id: project_id.to_string(),
                subject_kind: "monitor".to_string(),
                subject_id: Uuid::new_v4().to_string(),
                title: None,
            })
            .await,
        Err(DbError::BadData(_))
    ));

    // Direct create_investigation + get_investigation + alert subject lookup + soft-delete.
    let inv_id = Uuid::new_v4().to_string();
    let created_inv = store
        .create_investigation(InvestigationRecord {
            id: inv_id.clone(),
            project_id: project_id.to_string(),
            subject_kind: "alert".to_string(),
            subject_id: alert_id.to_string(),
            status: "Completed".to_string(),
            analysis: "CPU throttling observed.".to_string(),
            confidence: medium_confidence(1),
            tldr: InvestigationTldr::summarize("CPU throttling observed."),
            evidence: vec![json!({"kind": "metric", "cpu": 0.99})],
            verdict: None,
            created_at: Utc::now(),
        })
        .await?;
    assert_eq!(created_inv.evidence.len(), 1);
    assert_eq!(
        store
            .find_investigation_by_subject("alert", &alert_id.to_string())
            .await?
            .map(|i| i.id),
        Some(inv_id.clone())
    );
    assert!(store.get_investigation(&inv_id).await?.is_some());
    sqlx::query(r#"UPDATE "AIRun" SET "deletedAt" = CURRENT_TIMESTAMP WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&inv_id)?)
        .execute(&pool)
        .await?;
    assert!(store.get_investigation(&inv_id).await?.is_none());
    assert_eq!(store.list_investigation_evidence(&inv_id).await?, None);

    // Alert AutoRemediationDecision lookup, update, and soft-delete isolation.
    let dec_id = Uuid::new_v4().to_string();
    let now = Utc::now();
    store
        .create_remediation_decision(AutoRemediationDecisionRecord {
            id: dec_id.clone(),
            project_id: project_id.to_string(),
            incident_id: None,
            alert_id: Some(alert_id.to_string()),
            stage: "WaitingForInvestigation".to_string(),
            entries: None,
            created_at: now,
            updated_at: now,
        })
        .await?;
    let updated_dec = store
        .update_remediation_decision(
            &dec_id,
            "Evaluated",
            Some(json!([{"reason": "NoRuleMatched"}])),
        )
        .await?
        .ok_or("missing updated decision")?;
    assert_eq!(updated_dec.stage, "Evaluated");
    assert_eq!(
        store
            .find_latest_remediation_decision_for_subject("alert", &alert_id.to_string())
            .await?
            .map(|d| d.id),
        Some(dec_id.clone())
    );
    sqlx::query(
        r#"UPDATE "AutoRemediationDecision" SET "deletedAt" = CURRENT_TIMESTAMP WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&dec_id)?)
    .execute(&pool)
    .await?;
    assert_eq!(store.get_remediation_decision(&dec_id).await?, None);

    // Soft-deleted AIAgent returns false on heartbeat; soft-deleted suggestion/PR/insight/MCP are invisible.
    let sug_id = Uuid::new_v4().to_string();
    let mut sug =
        AutoRemediationSuggestionRecord::new(sug_id.clone(), project_id.to_string(), "Suggested");
    sug.incident_id = Some(incident_id.to_string());
    store.create_remediation_suggestion(sug).await?;
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "deletedAt" = CURRENT_TIMESTAMP WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&sug_id)?)
    .execute(&pool)
    .await?;
    assert_eq!(store.get_remediation_suggestion(&sug_id).await?, None);

    let mut pr = PullRequestRecord::new_open(
        Uuid::new_v4().to_string(),
        project_id.to_string(),
        "Temp PR",
    );
    pr.repo_organization_name = Some("acme".to_string());
    pr.repo_name = Some("softdel".to_string());
    let pr = store.record_pull_request(pr).await?;
    assert_eq!(
        store
            .count_open_pull_requests_for_repo(Some(&project_id.to_string()), "acme", "softdel")
            .await?,
        1
    );
    sqlx::query(
        r#"UPDATE "AIAgentTaskPullRequest" SET "deletedAt" = CURRENT_TIMESTAMP WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&pr.id)?)
    .execute(&pool)
    .await?;
    assert_eq!(
        store
            .count_open_pull_requests_for_repo(Some(&project_id.to_string()), "acme", "softdel")
            .await?,
        0
    );

    sqlx::query(r#"UPDATE "AIAgent" SET "deletedAt" = CURRENT_TIMESTAMP WHERE "_id" = $1"#)
        .bind(agent_id)
        .execute(&pool)
        .await?;
    assert!(!store.heartbeat_ai_agent(&agent_id.to_string(), now).await?);

    Ok(())
}

/// Regression for #21751 Part 4: code-fix task status completion (`finish_code_fix_run`) and
/// progress logs (`append_run_event`) clean NUL bytes before binding to PostgreSQL so a worker
/// reporting binary/NUL output does not get 500 and leave the run stuck in `Running`.
#[tokio::test]
async fn code_fix_finish_and_logs_with_nul_bytes_succeed_on_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'AiNul', 'ai-nul')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status")
           VALUES ($1, 1, $2, 'CodeFix', 'Running')"#,
    )
    .bind(run_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let store = PgAiPipelinesStore::new(pool.clone());
    let event = store
        .append_run_event(AppendRunEventInput {
            id: None,
            project_id: project_id.to_string(),
            ai_run_id: run_id.to_string(),
            event_type: "ProgressLog".to_string(),
            sequence: None,
            tool_name: Some("bash\0tool".to_string()),
            tool_arguments: Some(json!({ "cmd": "cat bin\0file" })),
            result_summary: Some(json!({ "message": "stdout: \0 ok" })),
            content_payload: Some(json!({ "toolResult": "line\0end" })),
            citation_id: None,
            user_id: None,
        })
        .await?;
    assert_eq!(event.tool_name.as_deref(), Some("bash\u{FFFD}tool"));
    assert_eq!(
        event.result_summary,
        Some(json!({ "message": "stdout: \u{FFFD} ok" }))
    );

    let finished = store
        .finish_code_fix_run(
            &run_id.to_string(),
            &CodeFixRunEnd {
                status: "Error".to_string(),
                error_message: Some("tests failed: \0 exit 1".to_string()),
                ..CodeFixRunEnd::default()
            },
        )
        .await?;
    assert!(finished);

    let (status, error_message): (String, Option<String>) =
        sqlx::query_as(r#"SELECT "status", "errorMessage" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(run_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status, "Error");
    assert_eq!(
        error_message.as_deref(),
        Some("tests failed: \u{FFFD} exit 1")
    );
    Ok(())
}
