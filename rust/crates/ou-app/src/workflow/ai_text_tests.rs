//! A workflow's Generate Text with AI step, on the app's own wiring and a scripted model: who may
//! use it, whose permissions its tools read with, and what it is held to (`GenerateText`).

use super::*;
use crate::ai_billing::tests::RecordingBillingProvider;
use crate::features::SharedWiring;
use crate::test_server::TestServer;
use crate::workflow::test_support::{
    run_as_a_role, run_by_default, run_sql, seeded_server, seeded_server_with, TestResult, PROJECT,
    WORKFLOW,
};
use ou_ai::agentic::ToolExecutionOutcome;
use ou_ai::llm::{LLMToolCall, MessageRole, StopReason};
use ou_ai::service::{AiLogRequest, AiLogResponse, LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS};
use ou_ai::shared_tool_reads::install_shared_tool_reader;
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_billing::{BillingProvider, MarketplaceBalanceType};
use ou_db_pg::{InteractionProps, UserPermission, UserType};
use ou_mcp::SharedToolReads;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;

/// A model that answers with what it was given, in turn, and keeps what it was asked.
#[derive(Debug, Default)]
struct ScriptedLlm {
    answers: Mutex<VecDeque<AiLogResponse>>,
    asked: Mutex<Vec<AiLogRequest>>,
    is_ai_off: bool,
}

impl ScriptedLlm {
    fn answering(answers: Vec<AiLogResponse>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into()),
            ..Self::default()
        })
    }

    /// What the tools told the model, as it was asked for its last answer.
    fn told_by_tools(&self) -> Vec<String> {
        let asked = self.asked.lock();
        let messages = asked.last().map(|request| request.messages.clone());
        messages
            .unwrap_or_default()
            .into_iter()
            .filter(|message| message.role == MessageRole::Tool)
            .map(|message| message.content)
            .collect()
    }
}

#[async_trait]
impl ProjectLlm for ScriptedLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        if self.is_ai_off {
            return Err(DbError::BadData("AI is off here.".to_string()));
        }
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        self.asked.lock().push(request);
        self.answers
            .lock()
            .pop_front()
            .ok_or_else(|| DbError::BadData("The model has no answer left.".to_string()))
    }
}

fn answer(content: &str, tokens: i64) -> AiLogResponse {
    let mut log = LlmLogRecord::new(Uuid::nil(), LlmLogStatus::Success);
    log.total_tokens = tokens;
    log.completion_tokens = tokens / 4;
    log.model_name = Some("a-model".to_string());
    log.llm_provider_name = Some("A provider".to_string());
    AiLogResponse {
        content: content.to_string(),
        tool_calls: None,
        stop_reason: Some(StopReason::Stop),
        reasoning: None,
        llm_log_id: Uuid::new_v4(),
        llm_log: log,
    }
}

/// An answer that asks for `tools`.
fn asks_for(tools: &[&str], tokens: i64) -> AiLogResponse {
    AiLogResponse {
        tool_calls: Some(
            tools
                .iter()
                .enumerate()
                .map(|(at, tool)| LLMToolCall {
                    id: format!("call_{at}"),
                    name: (*tool).to_string(),
                    arguments: Map::new(),
                    arguments_parse_error: None,
                })
                .collect(),
        ),
        ..answer("", tokens)
    }
}

/// Tools that keep whom they were asked to read as, and what they were asked.
#[derive(Debug, Default, Clone)]
struct RecordingTools {
    viewers: Arc<Mutex<Vec<InteractionProps>>>,
    calls: Arc<Mutex<Vec<(String, String)>>>,
}

#[async_trait]
impl ObservabilityToolExecutor for RecordingTools {
    async fn execute_observability_tool(
        &self,
        project_id: &str,
        tool_name: &str,
        _arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        self.calls
            .lock()
            .push((project_id.to_string(), tool_name.to_string()));
        Ok(ToolExecutionOutcome {
            success: true,
            text: "One incident: API 500 spike".to_string(),
            row_count: Some(1),
            error_message: None,
            details: None,
        })
    }

    fn for_viewer(
        &self,
        _service: Arc<PgService>,
        props: InteractionProps,
        _project_id: Uuid,
    ) -> Option<Arc<dyn ObservabilityToolExecutor>> {
        self.viewers.lock().push(props);
        Some(Arc::new(self.clone()))
    }
}

/// The step's AI as the app builds it, asking `llm`.
fn backend(server: &TestServer, llm: &Arc<ScriptedLlm>) -> PgWorkflowAiBackend {
    PgWorkflowAiBackend::new(server.parts(), Arc::clone(llm) as Arc<dyn ProjectLlm>)
}

fn a_step() -> AiGenerateTextRequest {
    AiGenerateTextRequest {
        project_id: PROJECT.to_string(),
        system_prompt: "You are a workflow helper.".to_string(),
        user_prompt: "What is going on?".to_string(),
        temperature: 0.2,
        max_output_tokens: 500,
        enable_observability_toolbox: false,
        max_steps: 5,
        output_schema: None,
        timeout_ms: 15_000,
    }
}

fn a_step_with_tools() -> AiGenerateTextRequest {
    AiGenerateTextRequest {
        enable_observability_toolbox: true,
        ..a_step()
    }
}

/// Why the step was refused.
fn refusal(result: Result<AiGenerateTextResult, WorkflowError>) -> TestResult<String> {
    match result {
        Ok(result) => Err(format!("the step was not refused: {result:?}").into()),
        Err(error) => Ok(error.to_string()),
    }
}

/// The step asks the model, runs the tools it asks for as the workflow, and hands back the answer
/// with what it took. Each call is made once, and leaves no preview of the prompt in the AI logs.
#[tokio::test]
async fn a_step_runs_the_models_tools_as_the_workflow_and_says_what_it_took() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    let last = answer("Found an API 500 spike.", 200);
    let log = last.llm_log_id.to_string();
    let llm = ScriptedLlm::answering(vec![asks_for(&["query_incidents"], 120), last]);
    let tools = RecordingTools::default();
    let backend = PgWorkflowAiBackend {
        tools: Arc::new(tools.clone()),
        ..backend(&server, &llm)
    };
    assert!(format!("{backend:?}").starts_with("PgWorkflowAiBackend"));
    let result = backend
        .generate(
            AiGenerateTextRequest {
                timeout_ms: 600_000,
                ..a_step_with_tools()
            },
            &run_by_default(),
        )
        .await?;
    assert_eq!(result.content, "Found an API 500 spike.");
    assert_eq!(
        (result.steps_used, result.tool_calls, result.total_tokens),
        (2, 1, 320)
    );
    assert_eq!(
        (result.provider_name.as_str(), result.model_name.as_str()),
        ("A provider", "a-model")
    );
    assert_eq!(result.llm_log_id, log, "the log of the last call");
    assert_eq!(
        *tools.calls.lock(),
        vec![(PROJECT.to_string(), "query_incidents".to_string())]
    );
    let viewers = tools.viewers.lock().clone();
    let as_whom: Vec<_> = viewers
        .iter()
        .map(|props| {
            (
                props.user_type,
                props.workflow_id.as_deref(),
                props.normalized_tenant_id(),
                props.is_root,
            )
        })
        .collect();
    assert_eq!(
        as_whom,
        vec![(
            UserType::Workflow,
            Some(WORKFLOW),
            Some(PROJECT.to_string()),
            false
        )]
    );
    let asked = llm.asked.lock();
    assert_eq!(asked.len(), 2);
    for request in asked.iter() {
        assert_eq!(request.feature, WORKFLOW_AI_FEATURE);
        assert!(!request.store_content_previews);
        assert!(request.protect_request_parameters);
        assert_eq!(request.request_retries, Some(0));
        assert!(
            request.request_timeout_in_ms <= Some(MAX_TIMEOUT_MS),
            "a step takes a minute at most: {:?}",
            request.request_timeout_in_ms
        );
    }
    assert!(asked[0]
        .tools
        .as_ref()
        .is_some_and(|tools| !tools.is_empty()));
    Ok(())
}

/// The model reads what the workflow may read and never more, through the tools the app wires: a
/// tool that a custom role does not open is refused, and nobody's private incident is found,
/// whatever the workflow runs as.
#[tokio::test]
async fn a_steps_tools_read_what_the_workflow_may_read_and_nothing_private() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    run_sql(
        &server.pool,
        &format!(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
               VALUES ('99999999-9999-4999-8999-999999999901', 1, '{PROJECT}', 'Open', 'open-1', '#dc2626', 1, true);
               INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('99999999-9999-4999-8999-999999999902', 1, '{PROJECT}', 'Sev1', 'sev1-1', '#dc2626', 1);
               INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "incidentNumber", "currentIncidentStateId", "incidentSeverityId", "isPrivate")
               VALUES (gen_random_uuid(), 1, '{PROJECT}', 'API down', 'api-down', 4, '99999999-9999-4999-8999-999999999901', '99999999-9999-4999-8999-999999999902', false),
                      (gen_random_uuid(), 1, '{PROJECT}', 'A secret breach', 'secret', 5, '99999999-9999-4999-8999-999999999901', '99999999-9999-4999-8999-999999999902', true);"#
        ),
    )
    .await?;
    // As the server installs them when it starts.
    install_shared_tool_reader(Arc::new(SharedToolReads::default()));
    let told = async |run: &RunPrincipal, tools: &[&str]| -> TestResult<Vec<String>> {
        let llm = ScriptedLlm::answering(vec![asks_for(tools, 10), answer("Done.", 10)]);
        let result = backend(&server, &llm)
            .generate(a_step_with_tools(), run)
            .await?;
        assert_eq!(result.content, "Done.");
        Ok(llm.told_by_tools())
    };

    let by_default = told(&run_by_default(), &["query_incidents"]).await?;
    assert!(by_default[0].contains("API down"), "{by_default:?}");
    assert!(!by_default[0].contains("secret breach"), "{by_default:?}");

    let reads_alerts_alone = run_as_a_role(vec![UserPermission::allow("ReadAlert")]);
    let as_a_role = told(
        &reads_alerts_alone,
        &["query_incidents", "search_logs", "query_alerts"],
    )
    .await?;
    assert_eq!(as_a_role.len(), 3);
    for (told, tool) in as_a_role.iter().zip(["query_incidents", "search_logs"]) {
        assert!(
            told.contains(&format!(
                "the current user does not have permission to use {tool}. "
            )) && told.contains(" It needs one of these permissions: Project Owner, "),
            "{told}"
        );
    }
    assert!(as_a_role[2].contains("Disk full"), "{as_a_role:?}");
    Ok(())
}

/// A step whose tools would read in another project than its run's, or as a role whose giver was
/// not checked, does not run: the model is not even asked.
#[tokio::test]
async fn a_step_whose_tools_have_nobody_to_read_as_does_not_run() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    let llm = ScriptedLlm::answering(vec![answer("never", 1)]);
    let backend = backend(&server, &llm);
    let elsewhere = RunPrincipal {
        project_id: Uuid::new_v4().to_string(),
        ..run_by_default()
    };
    let result = backend.generate(a_step_with_tools(), &elsewhere).await;
    assert_eq!(refusal(result)?, NOT_THE_PROJECTS_RUN);
    let unchecked = RunPrincipal {
        grant: None,
        ..run_as_a_role(Vec::new())
    };
    let result = backend.generate(a_step_with_tools(), &unchecked).await;
    assert!(
        matches!(result, Err(WorkflowError::NotAuthorized(_))),
        "{result:?}"
    );
    // Tools that cannot read as anybody are not used at all.
    let unscoped = PgWorkflowAiBackend {
        tools: Arc::new(UnavailableObservabilityExecutor),
        ..backend
    };
    let result = unscoped
        .generate(a_step_with_tools(), &run_by_default())
        .await;
    assert_eq!(refusal(result)?, NOT_THE_PROJECTS_RUN);
    assert_eq!(llm.asked.lock().len(), 0);
    Ok(())
}

/// An answer that is not the JSON the step asks for is asked for again; one that stays wrong is
/// the step's error, never an output later steps would read as if it matched.
#[tokio::test]
async fn an_answer_is_held_to_the_steps_output_schema() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    let classify = || AiGenerateTextRequest {
        output_schema: Some(json!({
            "type": "object",
            "required": ["severity"],
            "properties": { "severity": { "type": "string", "enum": ["high", "low"] } }
        })),
        ..a_step()
    };
    let llm = ScriptedLlm::answering(vec![
        answer("not json at all", 80),
        answer(r#"{"severity":"high"}"#, 80),
    ]);
    let result = backend(&server, &llm)
        .generate(classify(), &run_by_default())
        .await?;
    assert_eq!(
        result.structured_output,
        Some(json!({ "severity": "high" }))
    );
    assert_eq!((result.steps_used, result.total_tokens), (2, 160));

    let wrong = r#"{"severity":"purple"}"#;
    let llm = ScriptedLlm::answering((0..9).map(|_| answer(wrong, 80)).collect());
    let error = refusal(
        backend(&server, &llm)
            .generate(classify(), &run_by_default())
            .await,
    )?;
    assert!(error.contains("severity"), "{error}");
    let asked = llm.asked.lock().len();
    assert!((2..=4).contains(&asked), "asked {asked} times");
    Ok(())
}

/// Three steps of a project run at once and a fourth is told to try again, on every server
/// together; a step that ends, well or not, makes room.
#[tokio::test]
async fn a_project_runs_three_steps_at_once() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    let llm = ScriptedLlm::answering(vec![answer("ok", 40)]);
    let backend = backend(&server, &llm);
    let running = || PermitRequest::new(CALLS_NAMESPACE, PROJECT, MAX_CALLS_AT_ONCE);
    let mut held = Vec::new();
    for _ in 0..3 {
        held.push(backend.semaphore.acquire_permit(running()).await?);
    }
    let result = backend.generate(a_step(), &run_by_default()).await;
    assert_eq!(refusal(result)?, TOO_MANY_CALLS);
    assert_eq!(llm.asked.lock().len(), 0);
    if let Some(ended) = held.pop() {
        backend.semaphore.release_permit(&ended).await?;
    }
    assert_eq!(
        backend.generate(a_step(), &run_by_default()).await?.content,
        "ok"
    );
    for _ in 0..4 {
        let error = refusal(backend.generate(a_step(), &run_by_default()).await)?;
        assert!(error.contains("The model has no answer left."), "{error}");
    }
    Ok(())
}

/// Who may use AI in workflows is asked in Node's order and answered in its words: AI is on, the
/// subscription is paid, and the plan is Growth or above. Without billing no plan is asked for.
#[tokio::test]
async fn a_project_uses_ai_in_workflows_with_ai_on_and_a_paid_plan_that_has_it() -> TestResult {
    let Some(server) = seeded_server_with(&[
        ("BILLING_ENABLED", "true"),
        ("ALLOW_BILLING_WITHOUT_ENTERPRISE", "true"),
        ("SUBSCRIPTION_PLAN_FREE", "Free,free_m,free_y,0,0,1,0"),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,growth_m,growth_y,22,20,2,14",
        ),
    ])
    .await?
    else {
        return Ok(());
    };
    let off = Arc::new(ScriptedLlm {
        is_ai_off: true,
        ..ScriptedLlm::default()
    });
    let on = ScriptedLlm::answering(vec![answer("ok", 40)]);
    let subscribe = async |plan: &str, status: &str| {
        run_sql(
            &server.pool,
            &format!(
                r#"UPDATE "Project" SET "paymentProviderPlanId" = '{plan}',
                       "paymentProviderSubscriptionId" = 'sub_1',
                       "paymentProviderSubscriptionStatus" = '{status}',
                       "paymentProviderMeteredSubscriptionStatus" = 'active'"#
            ),
        )
        .await
    };
    let ask = async |llm: &Arc<ScriptedLlm>| {
        // What is known of the project's plan is kept a minute.
        server.parts().resolver().forget_current_plan(PROJECT).await;
        backend(&server, llm)
            .generate(a_step(), &run_by_default())
            .await
    };
    subscribe("free_m", "unpaid").await?;
    assert_eq!(refusal(ask(&off).await)?, "AI is off here.");
    assert_eq!(refusal(ask(&on).await)?, SUBSCRIPTION_UNPAID);
    // A charge that failed once and is tried again leaves the subscription paid.
    for status in ["active", "past_due"] {
        subscribe("free_m", status).await?;
        assert_eq!(refusal(ask(&on).await)?, UPGRADE_TO_GROWTH, "{status}");
    }
    assert_eq!(on.asked.lock().len(), 0);
    subscribe("growth_y", "active").await?;
    assert_eq!(ask(&on).await?.content, "ok");
    Ok(())
}

/// A step that finds the project's AI credits used up lets Auto Recharge buy more and goes on, as
/// the chat does. It used to refuse every run until somebody used OneUptime AI elsewhere.
#[tokio::test]
async fn a_step_recharges_the_projects_credits_and_asks_its_model() -> TestResult {
    let Some(server) = seeded_server_with(&[
        ("BILLING_ENABLED", "true"),
        ("ALLOW_BILLING_WITHOUT_ENTERPRISE", "true"),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,growth_m,growth_y,22,20,1,14",
        ),
    ])
    .await?
    else {
        return Ok(());
    };
    // Nobody is asked at a loopback address, so the step gets as far as its model's address.
    run_sql(
        &server.pool,
        &format!(
            r#"UPDATE "Project" SET "enableAi" = true, "paymentProviderPlanId" = 'growth_y',
                   "paymentProviderSubscriptionId" = 'sub_1',
                   "paymentProviderSubscriptionStatus" = 'active',
                   "paymentProviderMeteredSubscriptionStatus" = 'active',
                   "aiCurrentBalanceInUSDCents" = 0, "enableAutoRechargeAiBalance" = true,
                   "autoAiRechargeByBalanceInUSD" = 25,
                   "autoRechargeAiWhenCurrentBalanceFallsInUSD" = 10,
                   "billingMarketplace" = 'AWS'
                WHERE "_id" = '{PROJECT}';
               INSERT INTO "LlmProvider" ("_id", "version", "name", "slug", "llmType", "apiKey",
                   "baseUrl", "modelName", "isGlobalLlm", "costPerMillionTokensInUSDCents")
               VALUES (gen_random_uuid(), 1, 'OneUptime AI', 'oneuptime-ai', 'OpenAI', 'key',
                   'http://127.0.0.1:9', 'a-model', true, 100)"#
        ),
    )
    .await?;
    let bank = Arc::new(RecordingBillingProvider::default());
    server
        .database
        .set_billing_provider(Arc::clone(&bank) as Arc<dyn BillingProvider>);
    let wiring = SharedWiring::build(server.parts());
    let step = PgWorkflowAiBackend::new(server.parts(), Arc::clone(&wiring.ai.ai_service) as _);

    let why = refusal(step.generate(a_step(), &run_by_default()).await)?;
    assert_eq!(
        why, LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS,
        "its model is asked, and a workflow is told no provider's words"
    );
    let charged = bank
        .marketplace_calls
        .lock()
        .map_err(|error| error.to_string())?
        .clone();
    assert_eq!(
        charged,
        [(PROJECT.to_string(), MarketplaceBalanceType::Ai, 25.0, true)]
    );
    let left: i32 = sqlx::query_scalar(
        r#"SELECT "aiCurrentBalanceInUSDCents" FROM "Project" WHERE "_id" = $1::uuid"#,
    )
    .bind(PROJECT)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(left, 2_500);
    Ok(())
}
