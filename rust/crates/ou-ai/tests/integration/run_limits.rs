//! A project's limits per run reach every OneUptime AI run (Node's `AIRunLimitsReader`,
//! #14466 finding 1): read from the project when a run starts, the lane's time limit first for
//! an investigation, and a stop note that links the setting that stopped the run.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::run_limits::{run_limits_settings_url, AiRunLimitsSource, PgAiRunLimitsReader};
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::pg::PgAiStore;
use ou_ai::store::{LlmLogRecord, LlmLogStatus, ProjectAiStore};
use ou_ai::*;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DASHBOARD: &str = "https://oneuptime.example.com/dashboard";

/// A source that answers `limits` and notes each read.
#[derive(Debug)]
struct FixedLimits {
    limits: AIAgentRunLimits,
    reads: Mutex<Vec<(String, Option<AIRunLane>)>>,
}

impl FixedLimits {
    fn new(limits: AIAgentRunLimits) -> Arc<Self> {
        Arc::new(Self {
            limits,
            reads: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl AiRunLimitsSource for FixedLimits {
    async fn read(&self, project_id: &str, lane: Option<AIRunLane>) -> AIAgentRunLimits {
        self.reads.lock().push((project_id.to_string(), lane));
        self.limits.clone()
    }

    fn settings_url(
        &self,
        project_id: &str,
        reason: AIRunStopReason,
        limits: &AIAgentRunLimits,
    ) -> Option<String> {
        run_limits_settings_url(Some(DASHBOARD), project_id, reason, limits)
    }
}

/// A model that asks for a tool whenever it is offered one, a new question each time, and
/// answers once it is offered none.
#[derive(Debug, Default)]
struct AlwaysAsksForATool {
    calls: AtomicUsize,
}

#[async_trait]
impl LlmCompletionBackend for AlwaysAsksForATool {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let offered_tools = request
            .tools
            .as_ref()
            .is_some_and(|tools| !tools.is_empty());
        let usage = Some(LLMUsage {
            prompt_tokens: 100,
            completion_tokens: 10,
            total_tokens: 110,
            cached_input_tokens: None,
            cache_creation_tokens: None,
        });
        if offered_tools {
            let mut arguments = Map::new();
            arguments.insert("query".to_string(), json!(format!("question {call}")));
            return Ok(LLMCompletionResponse {
                content: String::new(),
                tool_calls: Some(vec![LLMToolCall {
                    id: format!("call-{call}"),
                    name: "query_monitors".to_string(),
                    arguments,
                    arguments_parse_error: None,
                }]),
                stop_reason: Some(StopReason::ToolUse),
                usage,
                model_name: Some("test-model".to_string()),
                reasoning: None,
            });
        }
        Ok(LLMCompletionResponse {
            content: "What I found so far.".to_string(),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            usage,
            model_name: Some("test-model".to_string()),
            reasoning: None,
        })
    }
}

/// The provider a request names; the backends here answer whatever it is.
fn provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: None,
        base_url: None,
        model_name: None,
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

fn settings(
    max_tool_calls: Option<f64>,
    time_limit: Option<f64>,
    incident_time_limit: Option<f64>,
) -> AiRunLimitSettings {
    AiRunLimitSettings {
        max_tool_calls,
        time_limit_in_minutes: time_limit,
        incident_investigation_time_limit_in_minutes: incident_time_limit,
        ..AiRunLimitSettings::default()
    }
}

#[test]
fn the_most_specific_time_limit_and_the_projects_caps_apply() -> TestResult {
    // Nothing set: no caps, the default time limit.
    let none = AIAgentRunLimits::from_settings(&AiRunLimitSettings::default(), None);
    assert_eq!(none, AIAgentRunLimits::default());

    // The lane's time limit comes first for an investigation of that lane only.
    let incident = AIAgentRunLimits::from_settings(
        &settings(Some(3.0), Some(30.0), Some(10.0)),
        Some(AIRunLane::Incident),
    );
    assert_eq!(incident.max_wall_clock_ms, 10 * 60_000);
    assert_eq!(
        incident.time_limit_source,
        AIRunTimeLimitSource::IncidentInvestigation
    );
    assert_eq!(incident.max_tool_calls, Some(3));
    let alert = AIAgentRunLimits::from_settings(
        &settings(None, Some(30.0), Some(10.0)),
        Some(AIRunLane::Alert),
    );
    assert_eq!(alert.max_wall_clock_ms, 30 * 60_000);
    assert_eq!(alert.time_limit_source, AIRunTimeLimitSource::Project);
    let chat = AIAgentRunLimits::from_settings(&settings(None, Some(30.0), Some(10.0)), None);
    assert_eq!(chat.time_limit_source, AIRunTimeLimitSource::Project);

    // A value the server would never have saved is no limit; a time limit is held in range.
    let odd = AIAgentRunLimits::from_settings(
        &AiRunLimitSettings {
            max_model_calls: Some(0.0),
            max_tool_calls: Some(2.7),
            max_tokens: Some(f64::NAN),
            time_limit_in_minutes: Some(100_000.0),
            ..AiRunLimitSettings::default()
        },
        None,
    );
    assert_eq!(odd.max_llm_calls, None);
    assert_eq!(odd.max_tool_calls, Some(2));
    assert_eq!(odd.max_tokens, None);
    assert_eq!(odd.max_wall_clock_ms, 24 * 60 * 60_000);
    assert_eq!(
        AIAgentRunLimits::normalize_time_limit_in_minutes(Some(2.5)),
        Some(3)
    );
    assert_eq!(
        AIAgentRunLimits::normalize_time_limit_in_minutes(Some(-5.0)),
        None
    );
    Ok(())
}

#[test]
fn a_stop_note_links_the_setting_that_stopped_the_run() -> TestResult {
    let project = "7d0f6a10-1a2b-4c3d-8e9f-001122334455";
    let caps = AIAgentRunLimits::from_settings(&settings(Some(1.0), None, None), None);
    assert_eq!(
        run_limits_settings_url(Some(DASHBOARD), project, AIRunStopReason::ToolCalls, &caps)
            .as_deref(),
        Some(
            "https://oneuptime.example.com/dashboard/7d0f6a10-1a2b-4c3d-8e9f-001122334455/settings/ai-features#LimitsPerRun"
        )
    );
    let lane = AIAgentRunLimits::from_settings(
        &settings(None, None, Some(5.0)),
        Some(AIRunLane::Incident),
    );
    assert_eq!(
        run_limits_settings_url(Some(DASHBOARD), project, AIRunStopReason::TimeLimit, &lane)
            .as_deref(),
        Some(
            "https://oneuptime.example.com/dashboard/7d0f6a10-1a2b-4c3d-8e9f-001122334455/incidents/ai/settings#InvestigationLimits"
        )
    );
    // A cap of the lane's run is still the project's setting.
    assert!(
        run_limits_settings_url(Some(DASHBOARD), project, AIRunStopReason::ModelCalls, &lane)
            .is_some_and(|url| url.ends_with("/settings/ai-features#LimitsPerRun"))
    );
    // Loop detection is no setting, and without the Dashboard's address there is no link.
    assert_eq!(
        run_limits_settings_url(Some(DASHBOARD), project, AIRunStopReason::Loop, &caps),
        None
    );
    assert_eq!(
        run_limits_settings_url(None, project, AIRunStopReason::ToolCalls, &caps),
        None
    );
    Ok(())
}

#[tokio::test]
async fn a_run_reads_its_projects_limits_and_stops_at_its_cap() -> TestResult {
    let limits = FixedLimits::new(AIAgentRunLimits::from_settings(
        &settings(Some(1.0), None, None),
        None,
    ));
    let llm = Arc::new(AlwaysAsksForATool::default());
    let runner = AgenticStepRunner::new(
        llm.clone(),
        Arc::new(InMemoryObservabilityExecutor::with_defaults()),
    )
    .with_run_limits_source(limits.clone());
    let project = "7d0f6a10-1a2b-4c3d-8e9f-001122334455";
    let mut request = AgenticStepRunRequest::new(
        project.to_string(),
        "Incident Investigation",
        vec![LLMMessage::user("Why is checkout slow?")],
        provider(),
    );
    request.enable_observability_toolbox = true;
    request.run_lane = Some(AIRunLane::Incident);

    let result = runner.run(&request).await?;

    // The project's limits were read for this project and lane.
    assert_eq!(
        limits.reads.lock().clone(),
        vec![(project.to_string(), Some(AIRunLane::Incident))]
    );
    // One tool call, then the run stopped asking for tools, and says why, linked.
    assert_eq!(result.stop_reason, Some(AIRunStopReason::ToolCalls));
    let note = result.stop_note.ok_or("a stopped run says why")?;
    assert!(
        note.contains(&format!(
            "{DASHBOARD}/{project}/settings/ai-features#LimitsPerRun"
        )),
        "{note}"
    );
    Ok(())
}

#[tokio::test]
async fn limits_given_by_the_caller_are_not_read_again() -> TestResult {
    let limits = FixedLimits::new(AIAgentRunLimits::default());
    let runner = AgenticStepRunner::new(
        Arc::new(AlwaysAsksForATool::default()),
        Arc::new(InMemoryObservabilityExecutor::with_defaults()),
    )
    .with_run_limits_source(limits.clone());
    let mut request = AgenticStepRunRequest::new(
        "7d0f6a10-1a2b-4c3d-8e9f-001122334455".to_string(),
        "Ask AI Chat",
        vec![LLMMessage::user("hi")],
        provider(),
    );
    request.enable_observability_toolbox = true;
    request.run_limits = Some(AIAgentRunLimits::from_settings(
        &settings(Some(2.0), None, None),
        None,
    ));
    let result = runner.run(&request).await?;
    assert!(limits.reads.lock().is_empty());
    assert_eq!(result.stop_reason, Some(AIRunStopReason::ToolCalls));
    Ok(())
}

#[tokio::test]
async fn a_projects_limits_are_read_from_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug, "aiRunMaxToolCalls", "aiRunMaxModelCalls",
                                  "aiRunMaxTokens", "aiRunTimeLimitInMinutes",
                                  "aiRunCommandTimeLimitInMinutes",
                                  "incidentAiInvestigationTimeLimitInMinutes")
           VALUES (1, 'Limits', $1, 4, 0, 50000, 45, 20, 15) RETURNING "_id""#,
    )
    .bind(format!("limits-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let reader = PgAiRunLimitsReader::new(pool.clone()).with_dashboard_url(Some(DASHBOARD.into()));
    let store = PgAiStore::new(
        pool.clone(),
        Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        )),
    );

    // Both `PgAiRunLimitsReader` and `PgAiStore::project_run_limit_settings` read from one
    // source so the investigation/agentic runner and the coding agent's model-call route can
    // never drift apart (#14616).
    let from_reader = reader.settings(project).await?;
    let from_store = store.project_run_limit_settings(project).await?;
    assert_eq!(from_store, from_reader);
    assert_eq!(
        from_reader,
        Some(AiRunLimitSettings {
            max_model_calls: Some(0.0),
            max_tool_calls: Some(4.0),
            max_tokens: Some(50_000.0),
            time_limit_in_minutes: Some(45.0),
            command_time_limit_in_minutes: Some(20.0),
            incident_investigation_time_limit_in_minutes: Some(15.0),
            alert_investigation_time_limit_in_minutes: None,
        })
    );

    let incident = reader
        .read(&project.to_string(), Some(AIRunLane::Incident))
        .await;
    assert_eq!(incident.max_tool_calls, Some(4));
    assert_eq!(incident.max_llm_calls, None, "a cap of 0 is no cap");
    assert_eq!(incident.max_tokens, Some(50_000));
    assert_eq!(incident.max_wall_clock_ms, 15 * 60_000);
    assert_eq!(
        incident.time_limit_source,
        AIRunTimeLimitSource::IncidentInvestigation
    );
    let alert = reader
        .read(&project.to_string(), Some(AIRunLane::Alert))
        .await;
    assert_eq!(alert.max_wall_clock_ms, 45 * 60_000);
    assert_eq!(alert.time_limit_source, AIRunTimeLimitSource::Project);
    assert_eq!(
        reader
            .settings_url(&project.to_string(), AIRunStopReason::TimeLimit, &incident)
            .as_deref(),
        Some(format!("{DASHBOARD}/{project}/incidents/ai/settings#InvestigationLimits").as_str())
    );

    // A project that is not there, or not an id, runs with the defaults rather than not at all.
    let missing = Uuid::new_v4();
    assert_eq!(reader.settings(missing).await?, None);
    assert_eq!(store.project_run_limit_settings(missing).await?, None);
    assert_eq!(
        reader.read(&missing.to_string(), None).await,
        AIAgentRunLimits::default()
    );
    assert_eq!(reader.read("nope", None).await, AIAgentRunLimits::default());
    Ok(())
}

/// The project's provider, as `AiService` would answer: a tool asked for whenever tools are
/// offered (a new question each time), an answer once none are.
#[derive(Debug, Default)]
struct ToolHungryProjectLlm {
    calls: AtomicUsize,
}

#[async_trait]
impl ProjectLlm for ToolHungryProjectLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), ou_db_pg::DbError> {
        Ok(())
    }

    async fn execute_with_logging(
        &self,
        request: AiLogRequest,
    ) -> Result<AiLogResponse, ou_db_pg::DbError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let offered_tools = request
            .tools
            .as_ref()
            .is_some_and(|tools| !tools.is_empty());
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.total_tokens = 110;
        let tool_calls = offered_tools.then(|| {
            let mut arguments = Map::new();
            arguments.insert("query".to_string(), json!(format!("question {call}")));
            vec![LLMToolCall {
                id: format!("call-{call}"),
                name: "query_monitors".to_string(),
                arguments,
                arguments_parse_error: None,
            }]
        });
        Ok(AiLogResponse {
            content: if offered_tools {
                String::new()
            } else {
                "What I found so far.".to_string()
            },
            stop_reason: Some(if offered_tools {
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

#[tokio::test]
async fn an_incident_investigation_keeps_to_the_incident_lanes_limits() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    crate::shared_reads::install();
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug, "enableAi") VALUES (1, 'Lanes', $1, TRUE)
           RETURNING "_id""#,
    )
    .bind(format!("lanes-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState", "isResolvedState")
           VALUES (1, $1, 'Created', 'created-lanes', '#ef4444', 1, TRUE, FALSE) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let severity: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Sev1', 'sev1-lanes', '#ef4444', 1) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let incident: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
           VALUES (1, $1, 'Checkout is slow', 'checkout-slow', $2, $3) RETURNING "_id""#,
    )
    .bind(project)
    .bind(state)
    .bind(severity)
    .fetch_one(&pool)
    .await?;
    let run: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId")
           VALUES (1, $1, 'Investigation', 'Running', $2) RETURNING "_id""#,
    )
    .bind(project)
    .bind(incident)
    .fetch_one(&pool)
    .await?;
    let limits = FixedLimits::new(AIAgentRunLimits::from_settings(
        &settings(Some(1.0), None, Some(20.0)),
        Some(AIRunLane::Incident),
    ));

    let services = QueuedRunServices {
        pool: pool.clone(),
        clickhouse: None,
        project_llm: Arc::new(ToolHungryProjectLlm::default()),
        run_limits: limits.clone(),
        external_mcp: None,
        model_service: None,
        remediation: None,
        recording_sample_percent: 0,
    };
    let _ = execute_queued_ai_run(&services, Some(run), None, None).await;

    // The run read its project's limits for the incident lane…
    assert_eq!(
        limits.reads.lock().clone(),
        vec![(project.to_string(), Some(AIRunLane::Incident))]
    );
    // …and ran one tool, though the model kept asking for more.
    let tool_runs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIRunEvent" WHERE "aiRunId" = $1 AND "eventType" = 'ToolCallCompleted'"#,
    )
    .bind(run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(tool_runs, 1);
    // Its activity says, as a warning, which limit stopped it…
    let warnings: Vec<Value> = sqlx::query_scalar(
        r#"SELECT "resultSummary" FROM "AIRunEvent" WHERE "aiRunId" = $1 AND "eventType" = 'ProgressLog'"#,
    )
    .bind(run)
    .fetch_all(&pool)
    .await?;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0]["severity"], json!("Warning"));
    assert!(
        warnings[0]["message"]
            .as_str()
            .is_some_and(|message| message.to_lowercase().contains("tool call")),
        "{warnings:?}"
    );
    // …and its report links the setting, under the analysis.
    let report: String = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(incident)
    .fetch_one(&pool)
    .await?;
    assert!(
        report.contains(&format!(
            "{DASHBOARD}/{project}/settings/ai-features#LimitsPerRun"
        )),
        "{report}"
    );
    let status: String = sqlx::query_scalar(r#"SELECT status FROM "AIRun" WHERE "_id" = $1"#)
        .bind(run)
        .fetch_one(&pool)
        .await?;
    assert_eq!(status, "Completed", "a run a limit stopped still reports");
    Ok(())
}
