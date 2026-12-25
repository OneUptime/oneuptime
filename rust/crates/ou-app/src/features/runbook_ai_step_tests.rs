//! What an AI step of a runbook sends, and to which LLM provider: to the one it pins or to nobody
//! (#16986), and only what its switches say (#16987).

use super::tests::ai_step;
use super::*;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::llm::{LLMCompletionRequest, LLMCompletionResponse, LlmError, StopReason};
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_ai::{AiService, LlmCompletionBackend};
use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
use ou_runbook::RunbookStepExecutionStatus;
use serde_json::json;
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
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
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
            Arc::clone(&providers) as Arc<dyn LlmCompletionBackend>,
        );
        let executor =
            AiBackedRunbookStepExecutor::new(Arc::new(ai)).with_runtime(RunbookAiRuntime {
                pool: pool.clone(),
                service,
                clickhouse: None,
                external_mcp: None,
            });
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
        let run = AiStepExecutionContext {
            project_id: self.project,
            runbook_id: Uuid::new_v4(),
            execution_id: Uuid::new_v4(),
            runbook_name: "Restart checkout",
            incident_id: Some(self.incident),
            alert_id: None,
            scheduled_maintenance_id: None,
            triggered_by_user_id: Some(self.person),
            previous_steps: &self.before,
        };
        self.executor
            .execute_ai_step_with_context(&run, &ai_step(config), &Map::new())
            .await
    }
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
