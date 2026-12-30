//! What an AI step of a runbook sends, and to which LLM provider: to the one it pins or to nobody
//! (#16986), and only what its switches say (#16987). What its tools tell it, everyone who may
//! open the runbook's runs may read (#17974). What it says when its provider refuses it (#17045).
//! How far it goes with its tools, and where its calls are logged (#19216). What it is told of the
//! project's MCP servers (#19218).

use super::tests::ai_step;
use super::*;
use chrono::Utc;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::external_mcp::check::ExternalMcpSettings;
use ou_ai::external_mcp::store::PgExternalMcpServerStore;
use ou_ai::llm::{LLMCompletionRequest, LLMCompletionResponse, LLMToolCall, LlmError, StopReason};
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_ai::{
    AiService, ClickHouseQueryClient, HttpClickHouseQueryClient, LlmCompletionBackend, MessageRole,
};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
use ou_runbook::{RunbookStepExecutionState, RunbookStepExecutionStatus};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PINNED_PROVIDER_IS_GONE: &str = "The LLM provider pinned on this AI step is no longer available to this project. Edit the step to pick a different provider, or clear the selection to use the project default.";

/// Every LLM provider there is: the model each request was for, and what it was sent.
#[derive(Debug, Default)]
struct Providers(Mutex<Vec<(String, String)>>);

impl Providers {
    fn take(&self) -> TestResult<Vec<(String, String)>> {
        let mut asked = self.0.lock().map_err(|_| "a request panicked")?;
        Ok(std::mem::take(&mut *asked))
    }
}

#[async_trait::async_trait]
impl LlmCompletionBackend for Providers {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let model = request.llm_provider_config.model_name.clone();
        let sent: Vec<&str> = request
            .messages
            .iter()
            .map(|message| message.content.as_str())
            .collect();
        if let Ok(mut asked) = self.0.lock() {
            asked.push((model.unwrap_or_default(), sent.join("\n")));
        }
        Ok(LLMCompletionResponse {
            content: "Restart it.".to_string(),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            usage: None,
            model_name: None,
            reasoning: None,
        })
    }
}

/// A project's run of a runbook on an incident, started by a person, past its first step.
struct Run {
    pool: PgPool,
    project: Uuid,
    incident: Uuid,
    person: Uuid,
    before: Vec<RunbookStepExecutionState>,
    providers: Arc<Providers>,
    executor: AiBackedRunbookStepExecutor,
}

impl Run {
    async fn new(pool: PgPool) -> TestResult<Self> {
        let project = a_project(&pool).await?;
        let (incident, severity, state, person) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        for (table, id) in [("IncidentSeverity", severity), ("IncidentState", state)] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r##"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order")
                    VALUES ($1, 1, $2, 'First', $1::text, '#ff0000', 1)"##
            )))
            .bind(id)
            .bind(project)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "incidentSeverityId", "currentIncidentStateId")
               VALUES ($1, 1, $2, 'Checkout is down', $1::text, $3, $4)"#,
        )
        .bind(incident)
        .bind(project)
        .bind(severity)
        .bind(state)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1, 1, 'Robin Example', $1::text || '@example.com', $1::text)"#,
        )
        .bind(person)
        .execute(&pool)
        .await?;

        let before = vec![RunbookStepExecutionState {
            step: ai_step(json!({})),
            status: RunbookStepExecutionStatus::Completed,
            runner_job_id: None,
            output: Some("The disk is 97% full".to_string()),
            structured_output: None,
            error_message: None,
            exit_code: Some(0),
            started_at: None,
            completed_at: None,
            approved_by_user_id: None,
            approved_at: None,
            completed_by_user_id: None,
            note: None,
        }];
        let providers = Arc::new(Providers::default());
        let executor = executor(&pool, Arc::clone(&providers) as _, None);
        Ok(Self {
            pool,
            project,
            incident,
            person,
            before,
            providers,
            executor,
        })
    }

    async fn step(&self, config: Value) -> RunnerJobResult {
        self.step_in(&self.context(), config).await
    }

    async fn step_in(&self, run: &AiStepExecutionContext<'_>, config: Value) -> RunnerJobResult {
        self.executor
            .execute_ai_step_with_context(run, &ai_step(config), &Map::new())
            .await
    }

    fn context(&self) -> AiStepExecutionContext<'_> {
        AiStepExecutionContext {
            project_id: self.project,
            runbook_id: Uuid::new_v4(),
            execution_id: Uuid::new_v4(),
            runbook_name: "Restart checkout",
            incident_id: Some(self.incident),
            alert_id: None,
            scheduled_maintenance_id: None,
            triggered_by_user_id: Some(self.person),
            previous_steps: &self.before,
        }
    }
}

/// What works off a step as the server does, asking `model` and reading the project's telemetry
/// from `clickhouse`.
fn executor(
    pool: &PgPool,
    model: Arc<dyn LlmCompletionBackend>,
    clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
) -> AiBackedRunbookStepExecutor {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mcp_servers = PgExternalMcpServerStore::new(
        pool.clone(),
        Arc::clone(&service),
        ["runbook", "step", "tests"].join("-"),
        None,
    );
    let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let ai = AiService::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiUsage::new(
            store.clone(),
            store.clone(),
            store.clone(),
            AiDailyUsageCounter::without_valkey(),
            false,
        ),
        AiBilling::new(store, RechargeGuard::without_valkey(), false, None),
        model,
    );
    AiBackedRunbookStepExecutor::new(Arc::new(ai)).with_runtime(RunbookAiRuntime {
        pool: pool.clone(),
        service,
        clickhouse,
        external_mcp: Some(ExternalMcpAccess {
            store: Arc::new(mcp_servers),
            settings: ExternalMcpSettings::default(),
        }),
        run_limits: Arc::new(
            PgAiRunLimitsReader::new(pool.clone())
                .with_dashboard_url(Some("https://oneuptime.example/dashboard".to_string())),
        ),
    })
}

async fn a_project(pool: &PgPool) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', $1::text)"#,
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// An LLM provider, known by its model's name; one no project owns is shared with every project.
async fn a_provider(
    pool: &PgPool,
    model: &str,
    owner: Option<Uuid>,
    is_default: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "name", "slug", "llmType", "modelName", "projectId", "isGlobalLlm", "isDefault")
           VALUES ($1, 1, $2, $1::text, 'OpenAI', $2, $3, $3 IS NULL, $4)"#,
    )
    .bind(id)
    .bind(model)
    .bind(owner)
    .bind(is_default)
    .execute(pool)
    .await?;
    Ok(id)
}

/// An MCP server of the project, which is on for OneUptime AI or off.
async fn an_mcp_server(pool: &PgPool, project: Uuid, name: &str, is_on: bool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" ("version", "projectId", "name", "url", "isEnabled")
           VALUES (1, $1, $2, 'https://mcp.example.com/mcp', $3)"#,
    )
    .bind(project)
    .bind(name)
    .bind(is_on)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_step_asks_the_provider_it_pins_or_none() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let run = Run::new(pool).await?;
    let (pool, project) = (&run.pool, run.project);
    a_provider(pool, "the project's default", Some(project), true).await?;
    let own = a_provider(pool, "self-hosted", Some(project), false).await?;
    let shared = a_provider(pool, "shared", None, false).await?;
    let theirs = a_provider(pool, "theirs", Some(a_project(pool).await?), true).await?;
    let deleted = a_provider(pool, "deleted", Some(project), false).await?;
    sqlx::query(r#"UPDATE "LlmProvider" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(deleted)
        .execute(pool)
        .await?;

    // Nobody can read an incident meanwhile: a step without its provider ends all the same,
    // because it never asks for one.
    let mut held = pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "Incident" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut *held)
        .await?;
    for gone in [
        deleted.to_string(),
        theirs.to_string(),
        Uuid::new_v4().to_string(),
        "nope".to_string(),
    ] {
        let config = json!({
            "prompt": "What now?",
            "includeTriggerContext": true,
            "includePreviousStepContext": true,
            "llmProviderId": gone,
        });
        let result = tokio::time::timeout(Duration::from_secs(20), run.step(config)).await?;
        assert!(!result.success, "{gone}: {result:?}");
        assert_eq!(
            result.error_message.as_deref(),
            Some(PINNED_PROVIDER_IS_GONE),
            "{gone}"
        );
    }
    held.rollback().await?;
    assert_eq!(run.providers.take()?, []);

    for (pinned, answers) in [
        (json!(own.to_string()), "self-hosted"),
        (json!(format!(" {shared} ")), "shared"),
        (json!("  "), "the project's default"),
        (Value::Null, "the project's default"),
    ] {
        let config = json!({ "prompt": "What now?", "llmProviderId": pinned });
        let result = run.step(config).await;
        assert!(result.success, "{pinned}: {result:?}");
        let asked: Vec<String> = run
            .providers
            .take()?
            .into_iter()
            .map(|(model, _)| model)
            .collect();
        assert_eq!(asked, [answers], "{pinned}");
    }
    Ok(())
}

/// A switch a step was written without is off, as its page shows it.
#[tokio::test]
async fn a_step_sends_only_what_its_switches_say() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let run = Run::new(pool).await?;
    a_provider(&run.pool, "the project's", Some(run.project), true).await?;
    let of_trigger = ["Checkout is down", "Robin Example", "@example.com"];
    let of_steps = ["The disk is 97% full"];
    let sent = async |trigger: Option<Value>, steps: Option<Value>| -> TestResult<String> {
        let mut config = json!({ "prompt": "What now?" });
        for (switch, value) in [
            ("includeTriggerContext", trigger),
            ("includePreviousStepContext", steps),
        ] {
            if let Some(value) = value {
                config[switch] = value;
            }
        }
        let result = run.step(config).await;
        assert!(result.success, "{result:?}");
        let (_, sent) = run.providers.take()?.pop().ok_or("nothing was sent")?;
        assert!(sent.contains("Restart checkout") && sent.contains("What now?"));
        Ok(sent)
    };
    for off in [
        None,
        Some(Value::Null),
        Some(json!(false)),
        Some(json!("true")),
        Some(json!(1)),
    ] {
        let sent = sent(off.clone(), off.clone()).await?;
        for private in of_trigger.iter().chain(&of_steps) {
            assert!(!sent.contains(private), "{off:?} sent {private}: {sent}");
        }
    }
    // Each is its own switch.
    let with_trigger = sent(Some(json!(true)), None).await?;
    assert!(of_trigger.iter().all(|part| with_trigger.contains(part)));
    assert!(!with_trigger.contains(of_steps[0]), "{with_trigger}");
    let with_steps = sent(None, Some(json!(true))).await?;
    assert!(with_steps.contains(of_steps[0]), "{with_steps}");
    assert!(!of_trigger.iter().any(|part| with_steps.contains(part)));
    Ok(())
}

#[tokio::test]
async fn a_step_that_comes_first_is_told_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut run = Run::new(pool).await?;
    a_provider(&run.pool, "the project's", Some(run.project), true).await?;
    run.before.clear();
    let config = json!({ "prompt": "What now?", "includePreviousStepContext": true });
    let result = run.step(config).await;
    assert!(result.success, "{result:?}");
    let (_, sent) = run.providers.take()?.pop().ok_or("nothing was sent")?;
    assert!(sent.contains("No steps ran before this one."), "{sent}");
    Ok(())
}

/// A model that calls a tool in each of its first `looks` answers, then says what to do.
#[derive(Debug)]
struct Thorough {
    looks: usize,
    times_asked: AtomicUsize,
}

#[async_trait::async_trait]
impl LlmCompletionBackend for Thorough {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let look = self.times_asked.fetch_add(1, Ordering::SeqCst);
        // Each look tells it something new: that there is no server of this name.
        let server = json!({ "server": format!("server {look}") });
        let calls = (look < self.looks && request.tools.is_some()).then(|| {
            vec![LLMToolCall {
                id: format!("look-{look}"),
                name: "list_mcp_tools".to_string(),
                arguments: server.as_object().cloned().unwrap_or_default(),
                arguments_parse_error: None,
            }]
        });
        Ok(LLMCompletionResponse {
            content: "Restart it.".to_string(),
            stop_reason: Some(match &calls {
                Some(_) => StopReason::ToolUse,
                None => StopReason::Stop,
            }),
            tool_calls: calls,
            usage: None,
            model_name: None,
            reasoning: None,
        })
    }
}

/// What holds a step that reads with the project's MCP servers is the project's own limits per
/// run, and its answer names the one it reached; without one it reads until it is done.
#[tokio::test]
async fn a_step_keeps_to_the_projects_limits_per_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut run = Run::new(pool).await?;
    let project = run.project;
    a_provider(&run.pool, "the project's", Some(project), true).await?;
    an_mcp_server(&run.pool, project, "kagent", true).await?;
    let stopped = format!("Restart it.\n\n_This run stopped at this project's limit of 3 tool calls per run. Change it in [Project Settings → AI → AI Features → More settings → Limits per run](https://oneuptime.example/dashboard/{project}/settings/ai-features#LimitsPerRun)._");
    for (limit, times_asked, output) in [(None, 13, "Restart it."), (Some(3), 4, stopped.as_str())]
    {
        sqlx::query(r#"UPDATE "Project" SET "aiRunMaxToolCalls" = $2 WHERE "_id" = $1"#)
            .bind(project)
            .bind(limit)
            .execute(&run.pool)
            .await?;
        let model = Arc::new(Thorough {
            looks: 12,
            times_asked: AtomicUsize::new(0),
        });
        run.executor = executor(&run.pool, Arc::clone(&model) as _, None);
        let result = run.step(json!({ "prompt": "What now?" })).await;
        assert!(result.success, "{limit:?}: {result:?}");
        assert_eq!(result.output, output, "{limit:?}");
        let asked = model.times_asked.load(Ordering::SeqCst);
        assert_eq!(asked, times_asked, "{limit:?}");
    }
    Ok(())
}

/// A step is told which of the project's MCP servers it may read with, and which are turned off,
/// so that what it writes can say so.
#[tokio::test]
async fn a_step_is_told_of_the_projects_mcp_servers() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let run = Run::new(pool).await?;
    let (pool, project) = (&run.pool, run.project);
    a_provider(pool, "the project's", Some(project), true).await?;
    let sent = async || -> TestResult<String> {
        let result = run.step(json!({ "prompt": "What tools are there?" })).await;
        assert!(result.success, "{result:?}");
        let (_, sent) = run.providers.take()?.pop().ok_or("nothing was sent")?;
        Ok(sent)
    };
    let without_servers = sent().await?;
    assert!(!without_servers.contains("MCP"), "{without_servers}");

    let off = "(Let OneUptime AI use this server is off on its page): grafana.";
    an_mcp_server(pool, project, "grafana", false).await?;
    let with_none_on = sent().await?;
    let asked = "\nYou cannot use them: when the step's instructions ask about one,";
    assert!(
        with_none_on.contains(&format!("{off}{asked}")),
        "{with_none_on}"
    );

    an_mcp_server(pool, project, "kagent", true).await?;
    let with_one_on = sent().await?;
    let reads = "you can read with their tools during this runbook step:\n- kagent\n";
    assert!(
        with_one_on.contains(reads) && with_one_on.contains(off),
        "{with_one_on}"
    );
    Ok(())
}

/// The AI Logs of a maintenance event hold what a step of its runbook asked.
#[tokio::test]
async fn what_a_step_asked_is_in_the_ai_logs_of_its_maintenance_event() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let run = Run::new(pool).await?;
    let project = run.project;
    a_provider(&run.pool, "the project's", Some(project), true).await?;
    let [state, maintenance] = std::array::from_fn(|_| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r##"INSERT INTO "ScheduledMaintenanceState" ("_id", version, "projectId", name, slug, color, "order")
           VALUES ('{state}', 1, '{project}', 'Scheduled', 'scheduled', '#ff0000', 1);
           INSERT INTO "ScheduledMaintenance" ("_id", version, "projectId", title, slug, "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
           VALUES ('{maintenance}', 1, '{project}', 'Database upgrade', 'upgrade', '{state}', now(), now() + INTERVAL '2 hours');"##
    )))
    .execute(&run.pool)
    .await?;
    let of_maintenance = AiStepExecutionContext {
        incident_id: None,
        scheduled_maintenance_id: Some(maintenance),
        ..run.context()
    };
    let result = run
        .step_in(&of_maintenance, json!({ "prompt": "What now?" }))
        .await;
    assert!(result.success, "{result:?}");
    let logged: Vec<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "scheduledMaintenanceId" FROM "LlmLog" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_all(&run.pool)
    .await?;
    assert_eq!(logged, [Some(maintenance)]);
    Ok(())
}

/// An LLM provider that refuses every request, in these words.
#[derive(Debug)]
struct Refusing(&'static str);

#[async_trait::async_trait]
impl LlmCompletionBackend for Refusing {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let answer = json!({ "error": { "message": self.0, "type": "requests" } });
        Err(LlmError::ProviderHttp {
            status: 429,
            message: format!("OpenAI API error: {answer}"),
            provider_message: self.0.to_string(),
            hint: None,
        })
    }
}

/// A step that failed says why its provider refused it, and so does the AI Log of the call: a
/// quota that is used up is no wrong key.
#[tokio::test]
async fn a_step_that_failed_says_what_its_provider_answered() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut run = Run::new(pool).await?;
    a_provider(&run.pool, "the project's", Some(run.project), true).await?;
    run.executor = executor(&run.pool, Arc::new(Refusing("slow down")), None);
    let result = run.step(json!({ "prompt": "What now?" })).await;
    let said = Some("OpenAI API error: slow down (HTTP 429 Too Many Requests)");
    assert!(!result.success);
    assert_eq!(result.error_message.as_deref(), said);
    let logged: Vec<Option<String>> =
        sqlx::query_scalar(r#"SELECT "statusMessage" FROM "LlmLog" WHERE "projectId" = $1"#)
            .bind(run.project)
            .fetch_all(&run.pool)
            .await?;
    assert_eq!(logged, [said.map(str::to_string)]);
    Ok(())
}

/// A model that calls every tool it is offered in its first answer, then says what to do.
#[derive(Debug, Default)]
struct Curious {
    /// The tools' answers, by their name.
    told: Mutex<Vec<(String, String)>>,
    times_asked: AtomicUsize,
}

impl Curious {
    /// The tools whose answers have `word` in them, whatever its case, since this was last asked.
    fn tools_that_said(&self, words: &[&str]) -> TestResult<Vec<Vec<String>>> {
        let told = std::mem::take(&mut *self.told.lock().map_err(|_| "a request panicked")?);
        Ok(words
            .iter()
            .map(|word| {
                told.iter()
                    .filter(|(_, answer)| answer.to_lowercase().contains(word))
                    .map(|(tool, _)| tool.clone())
                    .collect()
            })
            .collect())
    }
}

#[async_trait::async_trait]
impl LlmCompletionBackend for Curious {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        self.times_asked.fetch_add(1, Ordering::SeqCst);
        let answers: Vec<(String, String)> = request
            .messages
            .iter()
            .filter(|message| message.role == MessageRole::Tool)
            .map(|message| {
                let tool = message.tool_call_id.clone().unwrap_or_default();
                (tool, message.content.clone())
            })
            .collect();
        let calls: Vec<LLMToolCall> = request
            .tools
            .iter()
            .flatten()
            .filter(|_| answers.is_empty())
            .map(|tool| {
                let arguments = match tool.name.as_str() {
                    "lookup_context" => json!({ "type": "services" }),
                    "query_metrics" => json!({ "metricName": "queue.depth" }),
                    "search_incidents" | "search_alerts" => json!({ "searchText": "export" }),
                    _ => json!({}),
                };
                LLMToolCall {
                    id: tool.name.clone(),
                    name: tool.name.clone(),
                    arguments: arguments.as_object().cloned().unwrap_or_default(),
                    arguments_parse_error: None,
                }
            })
            .collect();
        if let Ok(mut told) = self.told.lock() {
            told.extend(answers);
        }
        Ok(LLMCompletionResponse {
            content: "Restart it.".to_string(),
            stop_reason: Some(if calls.is_empty() {
                StopReason::Stop
            } else {
                StopReason::ToolUse
            }),
            tool_calls: (!calls.is_empty()).then_some(calls),
            usage: None,
            model_name: None,
            reasoning: None,
        })
    }
}

/// The service `name` with its monitor and exception, and a log line, a span and a metric of its
/// own; the team `owner` owns it and its monitor, where there is one.
async fn a_service(
    (pool, clickhouse): (&PgPool, &ClickHouseClient),
    project: Uuid,
    name: &str,
    owner: Option<Uuid>,
) -> TestResult {
    let [service, monitor] = std::array::from_fn(|_| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Service" ("_id", version, "projectId", name, slug)
           VALUES ('{service}', 1, '{project}', '{name}', '{service}');
           INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           SELECT '{monitor}', 1, '{project}', '{name}-api', '{monitor}', 'Manual', "_id"
           FROM "MonitorStatus" WHERE "projectId" = '{project}';
           INSERT INTO "TelemetryException" (version, "projectId", "primaryEntityId", "primaryEntityType", fingerprint, message, "exceptionType", "lastSeenAt", "firstSeenAt")
           VALUES (1, '{project}', '{service}', 'OpenTelemetry', '{service}', '{name} export failed', 'Error', now(), now());"#
    )))
    .execute(pool)
    .await?;
    if let Some(team) = owner {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "ServiceOwnerTeam" (version, "projectId", "serviceId", "teamId")
               VALUES (1, '{project}', '{service}', '{team}');
               INSERT INTO "MonitorOwnerTeam" (version, "projectId", "monitorId", "teamId")
               VALUES (1, '{project}', '{monitor}', '{team}');"#
        )))
        .execute(pool)
        .await?;
    }
    let at = Utc::now() - chrono::Duration::minutes(10);
    let time = at.format("%Y-%m-%d %H:%M:%S%.6f").to_string();
    let nanos = at.timestamp_nanos_opt().unwrap_or_default();
    let trace = service.simple().to_string();
    for (table, own) in [
        (
            "LogItemV3",
            json!({ "time": time, "timeUnixNano": nanos, "severityText": "Error",
                "severityNumber": 17, "body": format!("{name} export failed"), "traceId": trace,
                "attributes": {}, "entityKeys": [] }),
        ),
        (
            "SpanItemV3",
            json!({ "startTime": time, "endTime": time, "startTimeUnixNano": nanos,
                "endTimeUnixNano": nanos, "durationUnixNano": 40_000_000, "traceId": trace,
                "spanId": &trace[..16], "statusCode": 2, "statusMessage": "",
                "name": format!("GET /{name}"), "kind": "SPAN_KIND_SERVER", "hasException": true,
                "isRootSpan": true, "events": "[]", "links": "[]", "attributes": {},
                "entityKeys": [] }),
        ),
        (
            "MetricItemV3",
            // What is read of both services together is neither's own reading.
            json!({ "name": "queue.depth", "time": time, "timeUnixNano": nanos,
                "value": if owner.is_some() { 1_000_000.0 } else { 12.5 } }),
        ),
    ] {
        let mut row = json!({ "_id": Uuid::new_v4(), "projectId": project,
            "primaryEntityId": service, "retentionDate": "2099-01-01 00:00:00",
            "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string() });
        if let (Some(row), Value::Object(own)) = (row.as_object_mut(), own) {
            row.extend(own);
        }
        clickhouse
            .insert_json_each_row_bytes(table, format!("{row}\n").as_bytes())
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_step_tells_nothing_an_owner_keeps_from_a_reader_of_the_runbooks_runs() -> TestResult {
    // As the server installs them when it starts.
    ou_ai::shared_tool_reads::install_shared_tool_reader(Arc::new(
        ou_mcp::SharedToolReads::default(),
    ));
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = [
        "LogItemV3",
        "SpanItemV3",
        "MetricItemV3",
        // What a metric is read from by the minute, and the view that fills it.
        "MetricItemAggMV1m",
        "MetricItemAggMV1m_mv",
        "ChangeEventV1",
    ];
    let (database, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&tables).await?);
    let server = database.server();
    let reads: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        database.database(),
    )?);
    let model = Arc::new(Curious::default());
    let mut run = Run::new(pool).await?;
    run.executor = executor(&run.pool, Arc::clone(&model) as _, Some(reads));
    let (pool, project) = (&run.pool, run.project);
    a_provider(pool, "the project's", Some(project), true).await?;
    let [payments, developers] = std::array::from_fn(|_| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority)
           VALUES (1, '{project}', 'Operational', 'operational', '#22c55e', 1);
           INSERT INTO "Team" ("_id", version, "projectId", name, slug)
           VALUES ('{payments}', 1, '{project}', 'Payments', 'payments'),
                  ('{developers}', 1, '{project}', 'Developers', 'developers');
           INSERT INTO "Incident" (version, "projectId", title, slug, "incidentSeverityId", "currentIncidentStateId", "isPrivate")
           SELECT 1, "projectId", 'Merger export exposed', 'merger', "incidentSeverityId", "currentIncidentStateId", TRUE
           FROM "Incident" WHERE "_id" = '{}';"#,
        run.incident
    )))
    .execute(pool)
    .await?;
    a_service((pool, &clickhouse), project, "checkout", None).await?;
    a_service((pool, &clickhouse), project, "payroll", Some(payments)).await?;
    let step = json!({ "prompt": "What now?", "enableObservabilityToolbox": true });
    let telling = [
        "lookup_context",
        "query_monitors",
        "top_exceptions",
        "search_logs",
        "query_traces",
    ];

    // Nobody is kept from anything but private incidents.
    let result = run.step(step.clone()).await;
    assert!(result.success, "{result:?}");
    let said = model.tools_that_said(&["checkout", "payroll", "merger"])?;
    for tool in telling {
        assert!(
            said[..2]
                .iter()
                .all(|tools| tools.iter().any(|said| said == tool)),
            "{tool}: {said:?}"
        );
    }
    assert!(
        said[0].iter().any(|tool| tool == "query_incidents"),
        "{said:?}"
    );
    assert_eq!(said[2], [""; 0]);

    // The developers read only what they own: what the payments team owns, some reader of the
    // runbook's runs may not see.
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, scope, "isBlockPermission")
           VALUES (1, $1, $2, 'ProjectMember', 'Owned', FALSE)"#,
    )
    .bind(project)
    .bind(developers)
    .execute(pool)
    .await?;
    let result = run.step(step.clone()).await;
    assert!(result.success, "{result:?}");
    let said = model.tools_that_said(&["checkout", "payroll", "merger", "12.5"])?;
    for tool in telling {
        assert!(said[0].iter().any(|said| said == tool), "{tool}: {said:?}");
    }
    assert_eq!(said[1..3], [[""; 0], [""; 0]]);
    assert!(
        said[3].iter().any(|tool| tool == "query_metrics"),
        "{said:?}"
    );

    // While nobody can tell who reads the runs, nothing is read and no model is asked.
    let asked = model.times_asked.load(Ordering::SeqCst);
    sqlx::query(r#"ALTER TABLE "TeamPermissionLabel" RENAME TO "Away""#)
        .execute(pool)
        .await?;
    let result = run.step(step).await;
    assert!(!result.success);
    assert_eq!(
        result.error_message.as_deref(),
        Some(READERS_NOT_KNOWN_MESSAGE)
    );
    assert_eq!(model.times_asked.load(Ordering::SeqCst), asked);
    Ok(())
}
