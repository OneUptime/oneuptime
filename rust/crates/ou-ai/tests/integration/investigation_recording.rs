//! Live PostgreSQL integration tests for investigation recordings (`AIRunRecording`, #14717):
//! Brotli storage & retrieval, legacy jsonb fallback, sampling gate (`0%` vs `100%`), incident
//! and alert investigations, `readForItsReaders` fail-closed enforcement, non-investigation runs
//! (security case, insight triage), and lost-run attempts.

use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::investigation_recording::{
    get_for_run, save_for_run, InvestigationRecordedToolCall, InvestigationRecording,
    InvestigationRecordingInputs, InvestigationRecordingRunLimits, INVESTIGATION_RECORDING_VERSION,
};
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{
    execute_queued_ai_run, AIAgentRunLimits, AIRunTimeLimitSource, ClickHouseQueryClient,
    LLMToolCall, PgAiRunLimitsReader, QueuedRunServices, StopReason,
    AI_CONFIDENCE_CLASSIFICATION_FEATURE, AI_INVESTIGATION_TLDR_FEATURE,
};
use ou_db_pg::DbError;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::shared_reads::{install, store_log_line, WithStore};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const REPORT: &str = "**Summary** — Checkout pool exhausted [C1].\n\n**Most likely root cause** — Connection leak [C1].";
const TLDR: &str = "Checkout pool exhausted due to a connection leak.";

#[derive(Debug, Clone)]
enum ScriptedStep {
    Tool(&'static str, Value),
    Report,
    LoseRun,
}

#[derive(Debug)]
struct ScriptedLlm {
    pool: PgPool,
    steps: Mutex<VecDeque<ScriptedStep>>,
    provider_name: Option<String>,
    model_name: String,
}

impl ScriptedLlm {
    fn new(pool: &PgPool, steps: Vec<ScriptedStep>) -> Arc<Self> {
        Arc::new(Self {
            pool: pool.clone(),
            steps: Mutex::new(steps.into()),
            provider_name: Some("Anthropic".to_string()),
            model_name: "claude-sonnet-4-5".to_string(),
        })
    }
}

#[async_trait]
impl ProjectLlm for ScriptedLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let (content, tool_calls) = match request.feature.as_str() {
            AI_INVESTIGATION_TLDR_FEATURE => (TLDR.to_string(), None),
            AI_CONFIDENCE_CLASSIFICATION_FEATURE => ("NO_CODE_FIX".to_string(), None),
            _ => {
                let next = self
                    .steps
                    .lock()
                    .pop_front()
                    .unwrap_or(ScriptedStep::Report);
                if matches!(next, ScriptedStep::LoseRun) {
                    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Queued' WHERE "_id" = $1"#)
                        .bind(request.ai_run_id)
                        .execute(&self.pool)
                        .await
                        .map_err(|e| DbError::Database(e.to_string()))?;
                }
                match next {
                    ScriptedStep::Report => (REPORT.to_string(), None),
                    ScriptedStep::Tool(name, args) => (
                        String::new(),
                        Some(vec![LLMToolCall {
                            id: format!("call-{name}"),
                            name: name.to_string(),
                            arguments: args.as_object().cloned().unwrap_or_default(),
                            arguments_parse_error: None,
                        }]),
                    ),
                    ScriptedStep::LoseRun => (
                        String::new(),
                        Some(vec![LLMToolCall {
                            id: "call-lose".to_string(),
                            name: "query_monitors".to_string(),
                            arguments: Map::new(),
                            arguments_parse_error: None,
                        }]),
                    ),
                }
            }
        };

        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.total_tokens = 150;
        log.completion_tokens = 30;
        log.model_name = Some(self.model_name.clone());
        log.llm_provider_name = self.provider_name.clone();
        Ok(AiLogResponse {
            content,
            stop_reason: Some(if tool_calls.is_some() {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            }),
            tool_calls,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

async fn seed_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (
               version, name, slug, "enableAi", "aiContext",
               "aiRunMaxToolCalls", "incidentAiInvestigationTimeLimitInMinutes",
               "alertAiInvestigationTimeLimitInMinutes"
           )
           VALUES (1, 'Recording Test', $1, TRUE, 'Checkout runs on pg-primary.', 40, 25, 15)
           RETURNING "_id""#,
    )
    .bind(format!("rec-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

async fn seed_incident_run(pool: &PgPool, project_id: Uuid) -> Result<(Uuid, Uuid), sqlx::Error> {
    let state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
           VALUES (1, $1, 'Investigating', $2, '#ef4444', 1, TRUE) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("state-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let severity: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Sev1', $2, '#ef4444', 1) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("sev-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let embedded = format!(
        "5xx from eu-west-1\nScreenshot: data:image/png;base64,{}",
        "iVBORw0KGgo".repeat(200)
    );
    let incident: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" (
               version, "projectId", title, slug, description,
               "currentIncidentStateId", "incidentSeverityId"
           )
           VALUES (1, $1, 'Checkout returns 500s', $2, $3, $4, $5)
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("inc-{}", Uuid::new_v4().simple()))
    .bind(embedded)
    .bind(state)
    .bind(severity)
    .fetch_one(pool)
    .await?;
    let run: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId", "startedAt")
           VALUES (1, $1, 'Investigation', 'Running', $2, now()) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(incident)
    .fetch_one(pool)
    .await?;
    Ok((incident, run))
}

async fn seed_alert_run(pool: &PgPool, project_id: Uuid) -> Result<(Uuid, Uuid), sqlx::Error> {
    let state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertState" (version, "projectId", name, color, "order", "isCreatedState")
           VALUES (1, $1, 'Triggered', '#ef4444', 1, TRUE) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    let severity: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Critical', $2, '#ef4444', 1) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("asev-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    let alert: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Alert" (
               version, "projectId", title, description,
               "currentAlertStateId", "alertSeverityId"
           )
           VALUES (1, $1, 'High CPU on payments', 'CPU > 95% for 5m', $2, $3)
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(state)
    .bind(severity)
    .fetch_one(pool)
    .await?;
    let run: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByAlertId", "startedAt")
           VALUES (1, $1, 'Investigation', 'Running', $2, now()) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(alert)
    .fetch_one(pool)
    .await?;
    Ok((alert, run))
}

async fn recording_count(pool: &PgPool, run_id: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIRunRecording" WHERE "aiRunId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn pg_save_and_get_for_run_supports_brotli_nul_sanitization_legacy_jsonb_and_cascade(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let (_incident, run) = seed_incident_run(&pool, project).await?;

    let mut args = Map::new();
    args.insert("query\0".to_string(), json!("checkout"));
    let recording = InvestigationRecording {
        version: INVESTIGATION_RECORDING_VERSION,
        inputs: InvestigationRecordingInputs {
            context_text: "# Incident\nTitle: Checkout returns 500s".to_string(),
            additional_instructions: None,
            persona_override: None,
            question_override: None,
            ai_context: None,
            prompt_time: "2026-11-10T08:30:00.000Z".to_string(),
            run_limits: InvestigationRecordingRunLimits::from(&AIAgentRunLimits::default()),
            max_output_tokens: 4096,
            excluded_tool_names: vec![
                "get_ai_investigation".to_string(),
                "start_investigation".to_string(),
            ],
            extra_tools: Vec::new(),
            provider_name: Some("Anthropic".to_string()),
            model_name: Some("claude-sonnet-4-5".to_string()),
            read_for_its_readers: Some(true),
        },
        tool_calls: vec![InvestigationRecordedToolCall {
            tool_name: "search_logs".to_string(),
            arguments: args,
            success: true,
            text: Some("line one\0line two".to_string()),
            row_count: Some(2),
            citation_label: Some("Error logs".to_string()),
            citation_target: Some(json!({ "type": "Logs" })),
            is_truncated: Some(false),
            duration_ms: Some(33),
        }],
        tool_calls_not_kept: 0,
    };

    save_for_run(&pool, project, run, &recording).await?;

    // Verify stored as Brotli bytea with legacy `recording` jsonb left NULL.
    let row = sqlx::query(
        r#"SELECT "recording", "compressedRecording" FROM "AIRunRecording" WHERE "aiRunId" = $1"#,
    )
    .bind(run)
    .fetch_one(&pool)
    .await?;
    assert!(row.try_get::<Option<Value>, _>("recording")?.is_none());
    let compressed: Option<Vec<u8>> = row.try_get("compressedRecording")?;
    assert!(compressed.is_some_and(|bytes| !bytes.is_empty()));

    // Read back: NUL became U+FFFD in both text and argument keys, while caller was untouched.
    let loaded = get_for_run(&pool, project, run)
        .await?
        .ok_or("expected saved recording")?;
    assert_eq!(
        loaded.tool_calls[0].text.as_deref(),
        Some("line one\u{FFFD}line two")
    );
    assert_eq!(
        loaded.tool_calls[0].arguments.get("query\u{FFFD}"),
        Some(&json!("checkout"))
    );
    assert_eq!(
        recording.tool_calls[0].text.as_deref(),
        Some("line one\0line two")
    );

    // Corrupt compressed copy returns None and never falls back to legacy jsonb beside it.
    let legacy_json = serde_json::to_value(&loaded)?;
    sqlx::query(
        r#"INSERT INTO "AIRunRecording" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "aiRunId",
               "recording", "compressedRecording"
           )
           VALUES ($1, now() + interval '1 second', now(), 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(run)
    .bind(&legacy_json)
    .bind(b"not brotli".as_slice())
    .execute(&pool)
    .await?;
    assert_eq!(get_for_run(&pool, project, run).await?, None);

    // Pure legacy jsonb row (no compressed copy) is still readable.
    let (_inc2, run2) = seed_incident_run(&pool, project).await?;
    sqlx::query(
        r#"INSERT INTO "AIRunRecording" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "aiRunId", "recording"
           )
           VALUES ($1, now(), now(), 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(run2)
    .bind(&legacy_json)
    .execute(&pool)
    .await?;
    assert_eq!(get_for_run(&pool, project, run2).await?, Some(loaded));

    // Deleting the parent AIRun cascades to AIRunRecording.
    sqlx::query(r#"DELETE FROM "AIRun" WHERE "_id" = $1"#)
        .bind(run)
        .execute(&pool)
        .await?;
    assert_eq!(recording_count(&pool, run).await?, 0);
    Ok(())
}

/// Telemetry that holds one line of a log.
#[derive(Debug)]
struct OneLogLine(&'static str);

#[async_trait]
impl ClickHouseQueryClient for OneLogLine {
    async fn query_json_rows(&self, sql: &str) -> Result<Vec<Value>, String> {
        if sql.contains("LogItemV3") {
            return Ok(vec![
                json!({ "severityText": "Information", "body": self.0 }),
            ]);
        }
        Ok(Vec::new())
    }
}

/// `#17237`: anybody can send the web request that leaves this line in an access log.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_investigation_that_reads_two_files_back_to_back_comes_to_its_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, store) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["LogItemV3"]).await?);
    install();
    let project = seed_project(&pool).await?;
    let (incident, run) = seed_incident_run(&pool, project).await?;
    let line = "GET /?q=data:a/b;base64,AAAAdata:a/b;base64,BBBB HTTP/1.1";
    store_log_line(&store, project, Uuid::new_v4(), "Information", line).await?;
    sqlx::query(r#"UPDATE "Incident" SET description = $2 WHERE "_id" = $1"#)
        .bind(incident)
        .bind(format!("Someone sends {line}"))
        .execute(&pool)
        .await?;
    let services = QueuedRunServices {
        pool: pool.clone(),
        clickhouse: Some(Arc::new(WithStore(OneLogLine(line), store))),
        project_llm: ScriptedLlm::new(
            &pool,
            vec![
                ScriptedStep::Tool("search_logs", json!({})),
                ScriptedStep::Report,
            ],
        ),
        run_limits: Arc::new(PgAiRunLimitsReader::new(pool.clone())),
        external_mcp: None,
        model_service: None,
        remediation: None,
        recording_sample_percent: 100,
    };
    execute_queued_ai_run(&services, Some(run), None, Some(project)).await?;

    let status: String = sqlx::query_scalar(r#"SELECT status FROM "AIRun" WHERE "_id" = $1"#)
        .bind(run)
        .fetch_one(&pool)
        .await?;
    assert_eq!(status, "Completed");
    let recording = get_for_run(&pool, project, run)
        .await?
        .ok_or("expected a recording")?;
    let read = "GET /?q=[file omitted: a/b, 6 bytes][file omitted: a/b, 3 bytes] HTTP/1.1";
    let context = &recording.inputs.context_text;
    assert!(context.contains(read), "{context}");
    let logs = recording.tool_calls.first().ok_or("expected the search")?;
    assert!(
        logs.text.as_deref().is_some_and(|text| text.contains(read)),
        "{logs:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pg_investigation_records_when_sampled_and_honors_zero_percent_and_read_audience(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    install();
    let project = seed_project(&pool).await?;

    // 1. Sample 0% (shipped default): completed incident writes NO AIRunRecording row.
    let (_inc0, run0) = seed_incident_run(&pool, project).await?;
    let llm0 = ScriptedLlm::new(
        &pool,
        vec![
            ScriptedStep::Tool("query_incidents", json!({})),
            ScriptedStep::Report,
        ],
    );
    let services0 = QueuedRunServices {
        pool: pool.clone(),
        clickhouse: None,
        project_llm: llm0,
        run_limits: Arc::new(PgAiRunLimitsReader::new(pool.clone())),
        external_mcp: None,
        model_service: None,
        remediation: None,
        recording_sample_percent: 0,
    };
    execute_queued_ai_run(&services0, Some(run0), None, Some(project)).await?;
    assert_eq!(recording_count(&pool, run0).await?, 0);

    // 2. Sample 100%: completed incident investigation keeps compressed recording with
    //    starting context (embedded base64 omitted), AI context, lane limits, provider/model,
    //    readForItsReaders: true (project narrows nobody), and both successful and failed tool calls.
    let (_inc1, run1) = seed_incident_run(&pool, project).await?;
    let llm1 = ScriptedLlm::new(
        &pool,
        vec![
            ScriptedStep::Tool("query_incidents", json!({ "limit": 5 })),
            // A state there is none of -> tool returns failure, recorded as success=false.
            ScriptedStep::Tool("query_incidents", json!({ "state": "open" })),
            ScriptedStep::Report,
        ],
    );
    let services100 = QueuedRunServices {
        pool: pool.clone(),
        clickhouse: None,
        project_llm: llm1,
        run_limits: Arc::new(PgAiRunLimitsReader::new(pool.clone())),
        external_mcp: None,
        model_service: None,
        remediation: None,
        recording_sample_percent: 100,
    };
    execute_queued_ai_run(&services100, Some(run1), None, Some(project)).await?;
    assert_eq!(recording_count(&pool, run1).await?, 1);

    let rec = get_for_run(&pool, project, run1)
        .await?
        .ok_or("expected incident recording")?;
    assert_eq!(rec.version, INVESTIGATION_RECORDING_VERSION);
    assert!(rec.inputs.context_text.contains("Checkout returns 500s"));
    assert!(
        !rec.inputs.context_text.contains("base64,"),
        "embedded data must be omitted from recorded contextText"
    );
    assert_eq!(
        rec.inputs
            .ai_context
            .as_ref()
            .and_then(|v| v.pointer("/parts/0/text")),
        Some(&json!("Checkout runs on pg-primary."))
    );
    assert_eq!(rec.inputs.run_limits.max_tool_calls, Some(40));
    assert_eq!(rec.inputs.run_limits.max_wall_clock_ms, 25 * 60_000);
    assert_eq!(
        rec.inputs.run_limits.time_limit_source,
        AIRunTimeLimitSource::IncidentInvestigation
    );
    assert_eq!(rec.inputs.max_output_tokens, 4096);
    assert_eq!(
        rec.inputs.excluded_tool_names,
        vec!["get_ai_investigation", "start_investigation"]
    );
    assert_eq!(rec.inputs.provider_name.as_deref(), Some("Anthropic"));
    assert_eq!(rec.inputs.model_name.as_deref(), Some("claude-sonnet-4-5"));
    assert_eq!(rec.inputs.read_for_its_readers, Some(true));
    assert_eq!(rec.tool_calls_not_kept, 0);
    assert_eq!(rec.tool_calls.len(), 2);

    // First call succeeded: pre-framed text (no `<tool_result`), citation metadata present.
    assert_eq!(rec.tool_calls[0].tool_name, "query_incidents");
    assert!(rec.tool_calls[0].success);
    let text0 = rec.tool_calls[0]
        .text
        .as_deref()
        .ok_or("expected tool 0 text")?;
    assert!(
        !text0.contains("<tool_result"),
        "must record pre-framed text"
    );
    assert!(text0.contains("Checkout returns 500s"));
    assert!(rec.tool_calls[0].row_count.is_some());
    assert_eq!(
        rec.tool_calls[0].citation_label.as_deref(),
        Some("Incidents, last 168h (2 total)")
    );
    assert!(rec.tool_calls[0].duration_ms.is_some());

    // Second call failed: recorded as success=false with error text and no citation metadata.
    assert_eq!(rec.tool_calls[1].tool_name, "query_incidents");
    assert!(!rec.tool_calls[1].success);
    assert!(rec.tool_calls[1]
        .text
        .as_deref()
        .is_some_and(|t| t.contains("Use one of: active, resolved, any.")));
    assert_eq!(rec.tool_calls[1].row_count, None);
    assert_eq!(rec.tool_calls[1].citation_label, None);
    assert!(rec.tool_calls[1].duration_ms.is_some());

    // 3. Alert investigation at 100% also records with Alert lane time limit.
    let (_alert, alert_run) = seed_alert_run(&pool, project).await?;
    let alert_services = QueuedRunServices {
        project_llm: ScriptedLlm::new(&pool, vec![ScriptedStep::Report]),
        ..services100.clone()
    };
    execute_queued_ai_run(&alert_services, Some(alert_run), None, Some(project)).await?;
    let alert_rec = get_for_run(&pool, project, alert_run)
        .await?
        .ok_or("expected alert recording")?;
    assert!(alert_rec
        .inputs
        .context_text
        .contains("High CPU on payments"));
    assert_eq!(alert_rec.inputs.run_limits.max_wall_clock_ms, 15 * 60_000);
    assert_eq!(
        alert_rec.inputs.run_limits.time_limit_source,
        AIRunTimeLimitSource::AlertInvestigation
    );
    assert_eq!(alert_rec.inputs.read_for_its_readers, Some(true));

    // 4. Lost run (attempt superseded before Completed CAS): NO recording written.
    let (_inc_lost, run_lost) = seed_incident_run(&pool, project).await?;
    let lost_services = QueuedRunServices {
        project_llm: ScriptedLlm::new(&pool, vec![ScriptedStep::LoseRun, ScriptedStep::Report]),
        ..services100.clone()
    };
    let lost_res = execute_queued_ai_run(&lost_services, Some(run_lost), None, Some(project)).await;
    assert!(lost_res.is_err());
    assert_eq!(recording_count(&pool, run_lost).await?, 0);

    // 5. AI insight triage (not an incident/alert investigation): NO recording even at 100%.
    let exception_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "TelemetryException" (
               version, "projectId", "primaryEntityId", fingerprint, message,
               "errorClass", "errorClassSource"
           )
           VALUES (1, $1, $3, $2, 'Session expired', 'unknown', 'default')
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(Uuid::new_v4().simple().to_string())
    .bind(Uuid::new_v4())
    .fetch_one(&pool)
    .await?;
    let insight_run: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "startedAt")
           VALUES (1, $1, 'Investigation', 'Running', now()) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let insight_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIInsight" (
               version, "projectId", "insightType", status, severity, fingerprint, title,
               "detailMarkdown", "serviceName", "telemetryExceptionId", evidence,
               "firstSeenAt", "lastSeenAt", "occurrenceCount", "triageAiRunId"
           )
           VALUES (
               1, $1, 'NewException', 'ActionRequired', 'High', $2,
               'New exception: Session expired', 'Seen 12 times.', 'gateway', $3,
               '{"count": 12}', now(), now(), 2, $4
           )
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(Uuid::new_v4().simple().to_string())
    .bind(exception_id)
    .bind(insight_run)
    .fetch_one(&pool)
    .await?;
    sqlx::query(r#"UPDATE "AIRun" SET "triggeredByAiInsightId" = $2 WHERE "_id" = $1"#)
        .bind(insight_run)
        .bind(insight_id)
        .execute(&pool)
        .await?;
    let insight_services = QueuedRunServices {
        project_llm: ScriptedLlm::new(&pool, vec![ScriptedStep::Report]),
        ..services100.clone()
    };
    execute_queued_ai_run(&insight_services, Some(insight_run), None, Some(project)).await?;
    assert_eq!(recording_count(&pool, insight_run).await?, 0);

    // 6. Narrowed project (a TeamPermission with scope = 'Owned'): `readForItsReaders` is omitted
    //    (fail-closed) rather than falsely claiming the run read only for its readers.
    let team: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug)
           VALUES (1, $1, 'Restricted Team', $2) RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("team-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, scope, "isBlockPermission")
           VALUES (1, $1, $2, 'ReadIncident', 'Owned', FALSE)"#,
    )
    .bind(project)
    .bind(team)
    .execute(&pool)
    .await?;

    let (_inc_narrow, run_narrow) = seed_incident_run(&pool, project).await?;
    let narrow_services = QueuedRunServices {
        project_llm: ScriptedLlm::new(&pool, vec![ScriptedStep::Report]),
        ..services100
    };
    execute_queued_ai_run(&narrow_services, Some(run_narrow), None, Some(project)).await?;
    let narrow_rec = get_for_run(&pool, project, run_narrow)
        .await?
        .ok_or("expected narrowed project recording")?;
    assert_eq!(narrow_rec.inputs.read_for_its_readers, None);
    let raw_json = serde_json::to_value(&narrow_rec)?;
    assert!(
        raw_json.pointer("/inputs/readForItsReaders").is_none(),
        "readForItsReaders must be omitted when not true: {raw_json}"
    );
    Ok(())
}
