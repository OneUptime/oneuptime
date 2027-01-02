//! A project's AI calls (`AIService.executeWithLogging`), over the stores in memory and on
//! PostgreSQL, sent to a model that answers as each test says: the kill switch, the provider,
//! the AI credits and the project's daily limits, the AI Log of every call, the charge for a
//! billed one, and the words a failure is logged in. The vectors are those of Node's
//! `AIService*.test.ts`, `ProviderErrorInAiLogs.test.ts` and `LLMPromptCacheKey.test.ts`.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use ou_ai::billing::{AiBilling, AiCreditCharger, AutoRechargeState, ChargeError};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::governance::{
    AI_ALERT_INVESTIGATION_FEATURE, AI_DISABLED_MESSAGE, AI_INCIDENT_INVESTIGATION_FEATURE,
    WORKFLOW_AI_FEATURE,
};
use ou_ai::llm::REASONING_WITHOUT_ANSWER_ERROR;
use ou_ai::llm_provider_choice::{LlmProviderFallbackReason, LlmProviderSource};
use ou_ai::run_queue::INSUFFICIENT_AI_BALANCE;
use ou_ai::service::{
    cost_per_million_tokens_for_call, format_provider_error_for_log, model_name_for_call,
    prompt_cache_key, AiLogRequest, AiService, CallFailure, ProjectLlm,
    CONTEXT_WINDOW_OVERFLOW_ERROR, DEFAULT_TEMPERATURE, LLM_LOG_PREVIEW_NOT_KEPT,
    LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS, LLM_PROVIDER_TYPE_NOT_CONFIGURED_MESSAGE,
    NO_LLM_PROVIDER_MESSAGE, PINNED_LLM_PROVIDER_GONE_MESSAGE, PROJECT_AI_CREDITS_USED_UP_MESSAGE,
    PROJECT_NOT_FOUND_MESSAGE, PROMPT_CACHE_KEY_LENGTH,
};
use ou_ai::store::memory::InMemoryProject;
use ou_ai::store::{LlmLogRecord, LlmLogStatus, LlmProviderRecord, ProjectAiRow};
use ou_ai::usage::{AiUsage, BOTH_SUBJECTS_MESSAGE};
use ou_ai::{
    parse_provider_response, LLMCompletionRequest, LLMCompletionResponse, LLMMessage, LLMUsage,
    LlmCompletionBackend, LlmError, LlmType, StopReason,
};
use ou_db_pg::DbError;
use ou_runtime::{job_time, StartupGate};
use parking_lot::Mutex;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::billing::{local_guard, project as billed_project, Charger};
use crate::common::{provider, Stores, TestResult, OTHER_PROJECT, PROJECT, USER};

/// A prompt a provider may echo in its error, which an AI Log must never keep.
const PROMPT_SECRET: &str = "acme-restricted-pii-warehouse-ssn-987654321";

/// A 1x1 PNG, which a prompt names as "[image omitted: PNG, 70 bytes]".
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

/// The model: what it is sent, and what it answers, in order; "OK" once the answers run out.
#[derive(Debug, Default)]
struct Model {
    sent: Mutex<Vec<LLMCompletionRequest>>,
    answers: Mutex<VecDeque<Result<LLMCompletionResponse, LlmError>>>,
    /// How long it takes for each.
    takes: Duration,
}

impl Model {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn answer(&self, answer: Result<LLMCompletionResponse, LlmError>) {
        self.answers.lock().push_back(answer);
    }

    fn sent(&self) -> Vec<LLMCompletionRequest> {
        self.sent.lock().clone()
    }
}

#[async_trait]
impl LlmCompletionBackend for Model {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        self.sent.lock().push(request.clone());
        tokio::time::sleep(self.takes).await;
        let next = self.answers.lock().pop_front();
        next.unwrap_or_else(|| Ok(reply("OK", None)))
    }
}

fn reply(content: &str, usage: Option<LLMUsage>) -> LLMCompletionResponse {
    LLMCompletionResponse {
        content: content.to_string(),
        tool_calls: None,
        stop_reason: Some(StopReason::Stop),
        usage,
        model_name: None,
        reasoning: None,
    }
}

/// A provider's count: `total` tokens, `cached` of them read from its prompt cache and
/// `written` written to it.
fn tokens(total: u64, cached: u64, written: u64) -> LLMUsage {
    LLMUsage {
        prompt_tokens: total,
        completion_tokens: 0,
        total_tokens: total,
        cached_input_tokens: Some(cached),
        cache_creation_tokens: Some(written),
    }
}

/// The AI credits of `stores`; `billing` is the server's `BILLING_ENABLED`, and `charger` the
/// payment provider Auto Recharge charges.
fn credits_of(stores: &Stores, billing: bool, charger: Option<Arc<Charger>>) -> AiBilling {
    AiBilling::new(
        Arc::clone(&stores.projects),
        local_guard().0,
        billing,
        charger.map(|charger| charger as Arc<dyn AiCreditCharger>),
    )
}

/// The service over `stores` and `credits`, sending to `model`.
fn service_on(stores: &Stores, model: &Arc<Model>, billing: bool, credits: AiBilling) -> AiService {
    let usage = AiUsage::new(
        Arc::clone(&stores.projects),
        Arc::clone(&stores.providers),
        Arc::clone(&stores.logs),
        AiDailyUsageCounter::without_valkey(),
        billing,
    );
    AiService::new(
        Arc::clone(&stores.projects),
        Arc::clone(&stores.providers),
        Arc::clone(&stores.logs),
        usage,
        credits,
        Arc::clone(model) as Arc<dyn LlmCompletionBackend>,
    )
}

/// The service over `stores`, sending to `model`.
fn service_of(
    stores: &Stores,
    model: &Arc<Model>,
    billing: bool,
    charger: Option<Arc<Charger>>,
) -> AiService {
    service_on(stores, model, billing, credits_of(stores, billing, charger))
}

/// Waits, at most 5 seconds, for what a billed call left running to end: Auto Recharge holds
/// the stores while it runs, so they are back at the `at_rest` holders it had before.
async fn until_recharged(stores: &Stores, at_rest: usize) -> TestResult {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while Arc::strong_count(&stores.projects) != at_rest {
        if tokio::time::Instant::now() > deadline {
            return Err("Auto Recharge did not end after the call".into());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(())
}

fn with_ai(ai: ProjectAiRow) -> InMemoryProject {
    InMemoryProject {
        ai,
        ..InMemoryProject::default()
    }
}

/// The project's own provider, its default.
fn own_provider() -> LlmProviderRecord {
    LlmProviderRecord {
        api_key: Some(["test", "key"].join("-")),
        base_url: Some("https://llm.acme.test/v1".to_string()),
        request_timeout_in_seconds: Some(120),
        additional_params: Some(json!({"top_p": 0.9})),
        is_default: true,
        ..provider("Acme OpenAI", Some(PROJECT))
    }
}

/// OneUptime's provider, every project's, at `cost` cents a million tokens.
fn global_provider(cost: i64) -> LlmProviderRecord {
    LlmProviderRecord {
        is_global_llm: true,
        model_name: Some("acme-model".to_string()),
        cost_per_million_tokens_in_usd_cents: Some(cost),
        ..provider("OneUptime AI", None)
    }
}

fn ask(feature: &str) -> AiLogRequest {
    AiLogRequest::new(
        PROJECT,
        feature,
        vec![
            LLMMessage::system("You write postmortems."),
            LLMMessage::user("Write one."),
        ],
    )
}

fn refusal(result: Result<ou_ai::service::AiLogResponse, DbError>) -> String {
    match result {
        Err(DbError::BadData(message)) => message,
        other => format!("not refused as bad data: {other:?}"),
    }
}

async fn balance(stores: &Stores) -> Result<i64, DbError> {
    Ok(stores
        .projects
        .project_ai_row(PROJECT)
        .await?
        .map_or(0, |row| row.ai_current_balance_in_usd_cents))
}

/// The one AI Log the project has.
async fn only_log(stores: &Stores) -> Result<LlmLogRecord, Box<dyn std::error::Error>> {
    let logs = stores.logs_of(PROJECT).await?;
    match logs.as_slice() {
        [log] => Ok(log.clone()),
        _ => Err(format!("{} AI Logs, not one: {logs:?}", logs.len()).into()),
    }
}

async fn a_call_goes_to_the_projects_provider_and_is_logged(stores: &Stores) -> TestResult {
    let incident = Uuid::new_v4();
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    stores.add_incident(incident, PROJECT).await?;
    let own = own_provider();
    stores.add_provider(&own).await?;
    let model = Model::new();
    model.answer(Ok(LLMCompletionResponse {
        model_name: Some("gpt-test-2026-01".to_string()),
        ..reply("The draft.", Some(tokens(1500, 0, 0)))
    }));
    let service = service_of(stores, &model, true, None);
    let mut request = ask("Incident Postmortem");
    request.user_id = Some(USER);
    request.incident_id = Some(incident);
    request.max_tokens = Some(8192);
    request.temperature = Some(0.2);
    request.request_timeout_in_ms = Some(240_000);
    request.request_retries = Some(0);
    let answer = service.execute_with_logging(request.clone()).await?;
    assert_eq!(answer.content, "The draft.");
    assert_eq!(answer.stop_reason, Some(StopReason::Stop));

    // What the provider was sent: the provider's settings, the caller's inputs.
    let sent = model.sent();
    let [sent] = sent.as_slice() else {
        return Err(format!("{} requests, not one", sent.len()).into());
    };
    assert_eq!(sent.messages, request.messages);
    assert_eq!(sent.temperature, Some(0.2));
    assert_eq!(sent.max_tokens, Some(8192));
    assert_eq!(sent.request_timeout_in_ms, Some(240_000));
    assert_eq!(sent.request_retries, Some(0));
    assert!(sent.include_provider_error_details);
    assert!(!sent.protect_request_parameters);
    assert_eq!(
        sent.prompt_cache_key,
        Some(prompt_cache_key(PROJECT, "Incident Postmortem"))
    );
    assert_eq!(
        sent.additional_params,
        json!({"top_p": 0.9}).as_object().cloned()
    );
    let config = &sent.llm_provider_config;
    assert_eq!(config.llm_type, LlmType::OpenAI);
    assert_eq!(config.api_key, own.api_key);
    assert_eq!(config.base_url, own.base_url);
    assert_eq!(config.model_name.as_deref(), Some("gpt-test"));
    assert!(!config.is_global_provider);
    assert_eq!(config.request_timeout_in_seconds, Some(120));

    // Its AI Log: the model the provider says answered, the tokens it counted, the previews.
    let log = only_log(stores).await?;
    assert_eq!(answer.llm_log.status, LlmLogStatus::Success);
    for log in [&log, &answer.llm_log] {
        assert_eq!(log.status, LlmLogStatus::Success);
        assert_eq!(log.status_message, None);
        assert_eq!(log.feature.as_deref(), Some("Incident Postmortem"));
        assert_eq!(log.llm_provider_id, Some(own.id));
        assert_eq!(log.llm_provider_name.as_deref(), Some("Acme OpenAI"));
        assert_eq!(log.llm_type.as_deref(), Some("OpenAI"));
        assert_eq!(log.model_name.as_deref(), Some("gpt-test-2026-01"));
        assert!(!log.is_global_provider);
        assert_eq!(log.user_id, Some(USER));
        assert_eq!(log.incident_id, Some(incident));
        assert_eq!(log.total_tokens, 1500);
        assert_eq!(log.cost_in_usd_cents, 0);
        assert!(!log.was_billed);
        assert_eq!(
            log.request_prompt.as_deref(),
            Some("You write postmortems.\nWrite one.")
        );
        assert_eq!(log.response_preview.as_deref(), Some("The draft."));
        assert!(log.request_started_at.is_some() && log.request_completed_at.is_some());
        assert!(log.duration_ms.is_some_and(|ms| ms >= 0));
    }

    // A call naming no temperature runs at Node's; one keeping no previews keeps none.
    let mut private = ask("AI Chat");
    private.store_content_previews = false;
    private.store_error_details = false;
    service.execute_with_logging(private).await?;
    let sent = model.sent();
    let last = sent.last().ok_or("no request")?;
    assert_eq!(last.temperature, Some(DEFAULT_TEMPERATURE));
    assert!(!last.include_provider_error_details);
    let logs = stores.logs_of(PROJECT).await?;
    let chat = logs
        .iter()
        .find(|log| log.feature.as_deref() == Some("AI Chat"))
        .ok_or("no AI Chat log")?;
    assert_eq!(
        chat.request_prompt.as_deref(),
        Some(LLM_LOG_PREVIEW_NOT_KEPT)
    );
    assert_eq!(
        chat.response_preview.as_deref(),
        Some(LLM_LOG_PREVIEW_NOT_KEPT)
    );
    // The provider named no model: the one asked for is kept.
    assert_eq!(chat.model_name.as_deref(), Some("gpt-test"));
    Ok(())
}

#[tokio::test]
async fn a_call_goes_to_the_projects_provider_and_is_logged_in_memory() -> TestResult {
    a_call_goes_to_the_projects_provider_and_is_logged(&Stores::memory()).await
}

#[tokio::test]
async fn a_call_goes_to_the_projects_provider_and_is_logged_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    a_call_goes_to_the_projects_provider_and_is_logged(&stores).await
}

/// How long a provider has for an attempt: a call that nobody waits for has the Response Timeout
/// set on it, and its own default only where none is. One that somebody waits for keeps to its own.
#[tokio::test]
async fn a_call_nobody_waits_for_has_the_response_timeout_of_its_provider() -> TestResult {
    let minutes = |minutes: u64| Some(minutes * 60_000);
    for (response_timeout, own, default, expected) in [
        (Some(900), None, minutes(1), minutes(15)),
        (Some(30), None, minutes(1), Some(30_000)),
        (None, None, minutes(1), minutes(1)),
        (Some(0), None, minutes(1), minutes(1)),
        (Some(900), None, None, minutes(15)),
        (None, None, None, minutes(2)),
        (Some(900), minutes(4), None, minutes(4)),
        (Some(900), minutes(4), minutes(1), minutes(4)),
    ] {
        let (stores, model) = (Stores::memory(), Model::new());
        stores
            .add_project(PROJECT, &InMemoryProject::default())
            .await?;
        stores
            .add_provider(&LlmProviderRecord {
                request_timeout_in_seconds: response_timeout,
                ..own_provider()
            })
            .await?;
        let mut request = ask("Investigation Summary");
        request.request_timeout_in_ms = own;
        request.default_timeout_in_ms = default;
        service_of(&stores, &model, false, None)
            .execute_with_logging(request)
            .await?;
        let given: Vec<Option<u64>> = model
            .sent()
            .iter()
            .map(|sent| sent.request_timeout_in_ms)
            .collect();
        assert_eq!(
            given,
            [expected],
            "{response_timeout:?} {own:?} {default:?}"
        );
    }
    Ok(())
}

/// Once the server began to stop, an answer that what it has to finish can do without is waited
/// for ten seconds more; every other one as long as the call may take. The AI Log says why there
/// is none.
#[tokio::test(start_paused = true)]
async fn an_answer_that_can_be_done_without_is_given_up_when_the_server_stops() -> TestResult {
    let stopped = "OneUptime was stopping, and the model had not answered yet.";
    for (takes, is_given_up, refused, ends_after) in [
        (5, true, None, 5),
        (30, true, Some(stopped), 11),
        (30, false, None, 30),
    ] {
        let stores = Stores::memory();
        stores
            .add_project(PROJECT, &InMemoryProject::default())
            .await?;
        stores.add_provider(&own_provider()).await?;
        let model = Arc::new(Model {
            takes: Duration::from_secs(takes),
            ..Model::default()
        });
        let gate = StartupGate::new("OneUptime", "");
        let service = service_of(&stores, &model, false, None).with_gate(gate.clone());
        let mut request = ask("AI Investigation TLDR");
        request.is_given_up_at_shutdown = is_given_up;
        let started = tokio::time::Instant::now();
        let stops = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            gate.begin_shutdown();
        };
        let (answer, ()) = tokio::join!(service.execute_with_logging(request), stops);
        assert_eq!(started.elapsed().as_secs(), ends_after);
        let log = only_log(&stores).await?;
        if let Some(refused) = refused {
            assert_eq!(refusal(answer), refused);
            assert_eq!(log.status, LlmLogStatus::Error);
            assert_eq!(log.status_message.as_deref(), Some(refused));
        } else {
            assert_eq!(answer?.content, "OK");
            assert_eq!(log.status, LlmLogStatus::Success);
        }
    }
    Ok(())
}

/// A job of ten minutes whose model takes fifteen for an answer is not cut off by it, unless the
/// call has a time of its own.
#[tokio::test(start_paused = true)]
async fn an_answer_nobody_waits_for_takes_none_of_the_time_of_its_job() -> TestResult {
    const LIMIT: Duration = Duration::from_secs(10 * 60);
    let stores = Stores::memory();
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    stores.add_provider(&own_provider()).await?;
    let model = Arc::new(Model {
        takes: LIMIT * 3 / 2,
        ..Model::default()
    });
    let service = service_of(&stores, &model, false, None);
    let mut request = ask("Data Security Verdicts");
    let job = service.execute_with_logging(request.clone());
    let answer = job_time::within(LIMIT, job)
        .await
        .ok_or("the job was cut off")??;
    assert_eq!(answer.content, "OK");
    request.request_timeout_in_ms = Some(20 * 60_000);
    let job = service.execute_with_logging(request);
    assert!(job_time::within(LIMIT, job).await.is_none());
    Ok(())
}

async fn calls_refused_before_a_provider_is_asked(stores: &Stores) -> TestResult {
    let model = Model::new();
    let service = service_of(stores, &model, false, None);

    // No project, then one with AI switched off: refused before any read of a provider.
    assert_eq!(
        refusal(service.execute_with_logging(ask("AI Chat")).await),
        PROJECT_NOT_FOUND_MESSAGE
    );
    let no_project = service.assert_project_ai_enabled(PROJECT).await;
    assert_eq!(
        no_project,
        Err(DbError::BadData(PROJECT_NOT_FOUND_MESSAGE.to_string()))
    );
    assert!(!service.is_project_ai_enabled(PROJECT).await);
    stores
        .add_project(
            PROJECT,
            &with_ai(ProjectAiRow {
                enable_ai: false,
                ..ProjectAiRow::default()
            }),
        )
        .await?;
    stores.add_provider(&own_provider()).await?;
    assert_eq!(
        refusal(service.execute_with_logging(ask("AI Chat")).await),
        AI_DISABLED_MESSAGE
    );
    assert_eq!(
        service.assert_project_ai_enabled(PROJECT).await,
        Err(DbError::BadData(AI_DISABLED_MESSAGE.to_string()))
    );
    assert!(!service.is_project_ai_enabled(PROJECT).await);

    // About an incident and an alert at once.
    let mut both = ask("AI Chat");
    both.incident_id = Some(Uuid::new_v4());
    both.alert_id = Some(Uuid::new_v4());
    assert_eq!(
        refusal(service.execute_with_logging(both).await),
        BOTH_SUBJECTS_MESSAGE
    );

    // A project with AI on and no provider.
    stores
        .add_project(OTHER_PROJECT, &InMemoryProject::default())
        .await?;
    service.assert_project_ai_enabled(OTHER_PROJECT).await?;
    assert!(service.is_project_ai_enabled(OTHER_PROJECT).await);
    let mut elsewhere = ask("AI Chat");
    elsewhere.project_id = OTHER_PROJECT;
    assert_eq!(
        refusal(service.execute_with_logging(elsewhere).await),
        NO_LLM_PROVIDER_MESSAGE
    );
    assert!(model.sent().is_empty());
    assert!(stores.logs_of(PROJECT).await?.is_empty());
    assert!(stores.logs_of(OTHER_PROJECT).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn calls_refused_before_a_provider_is_asked_in_memory() -> TestResult {
    calls_refused_before_a_provider_is_asked(&Stores::memory()).await
}

#[tokio::test]
async fn calls_refused_before_a_provider_is_asked_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    calls_refused_before_a_provider_is_asked(&stores).await
}

#[tokio::test]
async fn the_service_is_printed_without_the_providers_keys() -> TestResult {
    let stores = Stores::memory();
    stores.add_provider(&own_provider()).await?;
    let service = service_of(&stores, &Model::new(), false, None);
    let printed = format!("{service:?}");
    assert!(printed.starts_with("AiService {"), "{printed}");
    let key = own_provider().api_key.ok_or("no key")?;
    assert!(!printed.contains(&key), "{printed}");
    Ok(())
}

#[tokio::test]
async fn a_provider_of_no_type_or_one_oneuptime_cannot_call_is_refused() -> TestResult {
    let stores = Stores::memory();
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let model = Model::new();
    let service = service_of(&stores, &model, false, None);
    for llm_type in [None, Some(String::new())] {
        stores
            .add_provider(&LlmProviderRecord {
                llm_type,
                ..own_provider()
            })
            .await?;
        assert_eq!(
            refusal(service.execute_with_logging(ask("AI Chat")).await),
            LLM_PROVIDER_TYPE_NOT_CONFIGURED_MESSAGE
        );
    }
    assert!(stores.logs_of(PROJECT).await?.is_empty());

    // A type OneUptime has no client for fails as the call, and is logged.
    stores
        .add_provider(&LlmProviderRecord {
            llm_type: Some("Gemini".to_string()),
            ..own_provider()
        })
        .await?;
    assert_eq!(
        refusal(service.execute_with_logging(ask("AI Chat")).await),
        "Unsupported LLM type: Gemini"
    );
    let log = only_log(&stores).await?;
    assert_eq!(log.status, LlmLogStatus::Error);
    assert_eq!(
        log.status_message.as_deref(),
        Some("Unsupported LLM type: Gemini")
    );
    assert!(model.sent().is_empty());
    Ok(())
}

async fn a_chosen_provider_is_used_where_the_project_may_use_it(stores: &Stores) -> TestResult {
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    stores
        .add_project(OTHER_PROJECT, &InMemoryProject::default())
        .await?;
    let own = own_provider();
    let theirs = provider("Theirs", Some(OTHER_PROJECT));
    let global = global_provider(0);
    // The project's own, marked global: still not one OneUptime set up.
    let marked = LlmProviderRecord {
        is_global_llm: true,
        request_timeout_in_seconds: Some(0),
        ..provider("Marked global", Some(PROJECT))
    };
    for provider in [&own, &theirs, &global, &marked] {
        stores.add_provider(provider).await?;
    }
    let model = Model::new();
    let service = service_of(stores, &model, false, None);
    for (chosen, used) in [
        (None, own.id),
        (Some(global.id), global.id),
        // Another project's is not the project's to choose.
        (Some(theirs.id), own.id),
        (Some(Uuid::new_v4()), own.id),
        (Some(marked.id), marked.id),
    ] {
        let mut request = ask("AI Chat");
        request.llm_provider_id = chosen;
        let answer = service.execute_with_logging(request).await?;
        assert_eq!(answer.llm_log.llm_provider_id, Some(used), "{chosen:?}");
    }
    // Only OneUptime's own provider reaches a private address.
    let sent = model.sent();
    let private: Vec<bool> = sent
        .iter()
        .map(|request| request.llm_provider_config.is_global_provider)
        .collect();
    assert_eq!(private, vec![false, true, false, false, false]);
    // A provider's own timeout is used; 0 is none.
    let timeouts: Vec<Option<u64>> = sent
        .iter()
        .map(|request| request.llm_provider_config.request_timeout_in_seconds)
        .collect();
    assert_eq!(timeouts, vec![Some(120), None, Some(120), Some(120), None]);

    // `#16986`: a pinned provider is the only one that is asked, one gone since the run began too.
    for (pinned, may_use) in [
        (own.id, true),
        (global.id, true),
        (theirs.id, false),
        (Uuid::new_v4(), false),
    ] {
        let asked_before = model.sent().len();
        assert_eq!(service.may_use_provider(PROJECT, pinned).await?, may_use);
        let mut request = ask("Runbook AI Step");
        request.llm_provider_id = Some(pinned);
        request.is_llm_provider_pinned = true;
        let answer = service.execute_with_logging(request).await;
        if may_use {
            assert_eq!(answer?.llm_log.llm_provider_id, Some(pinned));
        } else {
            assert_eq!(refusal(answer), PINNED_LLM_PROVIDER_GONE_MESSAGE);
            assert_eq!(model.sent().len(), asked_before);
        }
    }
    // A run that pins none is answered by the project's own.
    let mut unpinned = ask("Runbook AI Step");
    unpinned.is_llm_provider_pinned = true;
    let answer = service.execute_with_logging(unpinned).await?;
    assert_eq!(answer.llm_log.llm_provider_id, Some(own.id));
    Ok(())
}

#[tokio::test]
async fn a_chosen_provider_is_used_where_the_project_may_use_it_in_memory() -> TestResult {
    a_chosen_provider_is_used_where_the_project_may_use_it(&Stores::memory()).await
}

#[tokio::test]
async fn a_chosen_provider_is_used_where_the_project_may_use_it_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    a_chosen_provider_is_used_where_the_project_may_use_it(&stores).await
}

/// What a run says of the provider its rule picked (`ProgressLog` `resultSummary`), and the
/// provider every call of it is handed.
async fn said(
    service: &AiService,
    picked: Option<Uuid>,
) -> (Option<serde_json::Value>, Option<Uuid>, Option<Uuid>) {
    let choice = service.decide_llm_provider(PROJECT, picked).await;
    let used = choice.provider_row.as_ref().map(|row| row.id);
    (choice.event_summary(), choice.llm_provider_id, used)
}

async fn a_rules_provider_is_used_or_another_and_the_run_says_which(stores: &Stores) -> TestResult {
    stores
        .add_project(PROJECT, &billed_project(0, false))
        .await?;
    stores
        .add_project(OTHER_PROJECT, &InMemoryProject::default())
        .await?;
    let picked = LlmProviderRecord {
        is_default: false,
        ..provider("Claude for incidents", Some(PROJECT))
    };
    let own = own_provider();
    let theirs = provider("Theirs", Some(OTHER_PROJECT));
    let global = global_provider(300);
    for provider in [&picked, &own, &theirs, &global] {
        stores.add_provider(provider).await?;
    }
    let model = Model::new();
    let service = service_of(stores, &model, true, None);

    // With no pick, nothing is read or said, and each call finds the project's provider.
    assert_eq!(said(&service, None).await, (None, None, None));

    // The pick, when the project may use it: every call is handed it.
    let (event, handed, used) = said(&service, Some(picked.id)).await;
    assert_eq!(
        event,
        Some(json!({
            "message": "Using Claude for incidents, the rule's LLM provider",
            "severity": "Info",
            "llmProvider": { "source": "RulePick", "providerName": "Claude for incidents" }
        }))
    );
    assert_eq!((handed, used), (Some(picked.id), Some(picked.id)));

    // Another project's provider, or one that is gone, is no pick the project may use.
    for gone in [theirs.id, Uuid::new_v4()] {
        let (event, handed, used) = said(&service, Some(gone)).await;
        assert_eq!(
            event,
            Some(json!({
                "message": "Using Acme OpenAI, the project's default LLM provider, because the rule's provider is no longer available",
                "severity": "Warning",
                "llmProvider": {
                    "source": "ProjectDefault",
                    "providerName": "Acme OpenAI",
                    "fallbackReason": "Unavailable"
                }
            }))
        );
        assert_eq!((handed, used), (None, Some(own.id)));
    }

    // OneUptime's provider, picked while the AI credits are used up: the project's own default.
    let choice = service.decide_llm_provider(PROJECT, Some(global.id)).await;
    assert_eq!(
        choice.decision.fallback_reason,
        Some(LlmProviderFallbackReason::CreditsUsedUp)
    );
    assert_eq!(
        choice.decision.source,
        Some(LlmProviderSource::ProjectDefault)
    );
    assert_eq!(choice.llm_provider_id, None);
    assert_eq!(
        choice.activity.map(|activity| activity.describe_in_english()),
        Some("Using Acme OpenAI, the project's default LLM provider, because the rule's provider runs on AI credits, which are used up".to_string())
    );
    // So the rule's work is not held back for the credits.
    assert_eq!(
        service
            .automatic_work_blocker(PROJECT, Some(global.id))
            .await?,
        None
    );
    assert!(model.sent().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_rules_provider_is_used_or_another_and_the_run_says_which_in_memory() -> TestResult {
    a_rules_provider_is_used_or_another_and_the_run_says_which(&Stores::memory()).await
}

#[tokio::test]
async fn a_rules_provider_is_used_or_another_and_the_run_says_which_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    a_rules_provider_is_used_or_another_and_the_run_says_which(&stores).await
}

#[tokio::test]
async fn a_pick_the_credits_stop_stays_without_an_own_default_and_is_refused() -> TestResult {
    let stores = Stores::memory();
    stores
        .add_project(PROJECT, &billed_project(0, false))
        .await?;
    let global = global_provider(300);
    stores.add_provider(&global).await?;
    let service = service_of(&stores, &Model::new(), true, None);
    let choice = service.decide_llm_provider(PROJECT, Some(global.id)).await;
    // Nothing better: the pick stays, and the work is refused for the credits.
    assert_eq!(choice.decision.source, Some(LlmProviderSource::RulePick));
    assert_eq!(choice.decision.fallback_reason, None);
    assert_eq!(choice.llm_provider_id, Some(global.id));
    assert_eq!(
        service
            .automatic_work_blocker(PROJECT, Some(global.id))
            .await?,
        Some(INSUFFICIENT_AI_BALANCE)
    );
    // Credits Auto Recharge adds first stop nothing.
    stores
        .add_project(PROJECT, &billed_project(0, true))
        .await?;
    let choice = service.decide_llm_provider(PROJECT, Some(global.id)).await;
    assert_eq!(choice.decision.fallback_reason, None);
    assert_eq!(
        service
            .automatic_work_blocker(PROJECT, Some(global.id))
            .await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn a_pick_the_daily_spend_limit_stops_falls_back_to_the_projects_own_default() -> TestResult {
    let stores = Stores::memory();
    let mut row = billed_project(10_000, false);
    row.ai.ai_daily_spend_limit_in_usd = Some(1);
    stores.add_project(PROJECT, &row).await?;
    let global = global_provider(300);
    let own = own_provider();
    stores.add_provider(&global).await?;
    stores.add_provider(&own).await?;
    let mut today = LlmLogRecord::new(PROJECT, LlmLogStatus::Success);
    today.model_name = Some("acme-model".to_string());
    today.total_tokens = 10;
    today.cost_in_usd_cents = 150;
    today.was_billed = true;
    stores.add_log_at(&today, Utc::now()).await?;
    let service = service_of(&stores, &Model::new(), true, None);
    let (event, handed, used) = said(&service, Some(global.id)).await;
    assert_eq!(
        event,
        Some(json!({
            "message": "Using Acme OpenAI, the project's default LLM provider, because the daily AI spend limit stops the rule's provider",
            "severity": "Warning",
            "llmProvider": {
                "source": "ProjectDefault",
                "providerName": "Acme OpenAI",
                "fallbackReason": "SpendLimitReached"
            }
        }))
    );
    assert_eq!((handed, used), (None, Some(own.id)));
    Ok(())
}

async fn used_up_credits_refuse_a_billed_call(stores: &Stores) -> TestResult {
    stores
        .add_project(PROJECT, &billed_project(0, false))
        .await?;
    stores.add_provider(&global_provider(300)).await?;
    let model = Model::new();
    let service = service_of(stores, &model, true, None);

    // Refused with who can add credits, and where; the model is never asked.
    assert_eq!(
        refusal(service.execute_with_logging(ask("AI Chat")).await),
        PROJECT_AI_CREDITS_USED_UP_MESSAGE
    );
    assert!(model.sent().is_empty());
    let log = only_log(stores).await?;
    assert_eq!(log.status, LlmLogStatus::InsufficientBalance);
    assert_eq!(
        log.status_message.as_deref(),
        Some(PROJECT_AI_CREDITS_USED_UP_MESSAGE)
    );
    assert!(log.is_global_provider);
    assert_eq!(log.model_name.as_deref(), Some("acme-model"));
    assert!(!log.was_billed);

    // Where OneUptime does not bill AI, nothing is refused.
    let unbilled = service_of(stores, &model, false, None);
    let answer = unbilled.execute_with_logging(ask("AI Chat")).await?;
    assert!(!answer.llm_log.was_billed);
    assert_eq!(model.sent().len(), 1);
    Ok(())
}

#[tokio::test]
async fn used_up_credits_refuse_a_billed_call_in_memory() -> TestResult {
    used_up_credits_refuse_a_billed_call(&Stores::memory()).await
}

#[tokio::test]
async fn used_up_credits_refuse_a_billed_call_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    used_up_credits_refuse_a_billed_call(&stores).await
}

#[tokio::test]
async fn credits_below_zero_are_used_up_and_a_projects_own_provider_needs_none() -> TestResult {
    let stores = Stores::memory();
    stores
        .add_project(PROJECT, &billed_project(-5, false))
        .await?;
    stores.add_provider(&global_provider(300)).await?;
    let model = Model::new();
    let service = service_of(&stores, &model, true, None);
    assert_eq!(
        refusal(service.execute_with_logging(ask("AI Chat")).await),
        PROJECT_AI_CREDITS_USED_UP_MESSAGE
    );
    // Auto Recharge that cannot charge leaves them used up.
    stores
        .add_project(PROJECT, &billed_project(0, true))
        .await?;
    assert_eq!(
        refusal(service.execute_with_logging(ask("AI Chat")).await),
        PROJECT_AI_CREDITS_USED_UP_MESSAGE
    );
    assert!(model.sent().is_empty());

    // On the project's own provider nothing is billed and nothing is refused.
    stores.add_provider(&own_provider()).await?;
    let answer = service.execute_with_logging(ask("AI Chat")).await?;
    assert!(!answer.llm_log.was_billed);
    assert_eq!(balance(&stores).await?, 0);
    Ok(())
}

async fn used_up_credits_are_recharged_first_when_auto_recharge_is_on(
    stores: &Stores,
) -> TestResult {
    stores
        .add_project(PROJECT, &billed_project(0, true))
        .await?;
    stores.add_provider(&global_provider(300)).await?;
    let model = Model::new();
    model.answer(Ok(reply("OK", Some(tokens(1_000_000, 0, 0)))));
    let charger = Charger::accepting();
    let service = service_of(stores, &model, true, Some(Arc::clone(&charger)));
    let answer = service.execute_with_logging(ask("AI Chat")).await?;
    assert_eq!(answer.llm_log.cost_in_usd_cents, 300);
    assert_eq!(charger.charges.lock().len(), 1);
    // $25 added, 300 cents spent.
    assert_eq!(balance(stores).await?, 2500 - 300);
    Ok(())
}

#[tokio::test]
async fn used_up_credits_are_recharged_first_when_auto_recharge_is_on_in_memory() -> TestResult {
    used_up_credits_are_recharged_first_when_auto_recharge_is_on(&Stores::memory()).await
}

#[tokio::test]
async fn used_up_credits_are_recharged_first_when_auto_recharge_is_on_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    used_up_credits_are_recharged_first_when_auto_recharge_is_on(&stores).await
}

async fn a_billed_call_is_charged_its_tokens_as_counted(stores: &Stores) -> TestResult {
    stores
        .add_project(PROJECT, &billed_project(10_000, false))
        .await?;
    stores
        .add_provider(&LlmProviderRecord {
            fast_model_name: Some("acme-mini".to_string()),
            fast_model_cost_per_million_tokens_in_usd_cents: Some(30),
            ..global_provider(300)
        })
        .await?;
    let model = Model::new();
    let service = service_of(stores, &model, true, None);
    let mut spent = 0;
    for (usage, fast, cents, per_million) in [
        // 900,000 read from the cache count a tenth: 190,000 tokens.
        (Some(tokens(1_000_000, 900_000, 0)), false, 57, 300),
        // Written to it, a quarter more.
        (Some(tokens(1_000_000, 0, 1_000_000)), false, 375, 300),
        // A part of a cent is a cent.
        (Some(tokens(1, 0, 0)), false, 1, 300),
        // On the fast model, at its price.
        (Some(tokens(1_000_000, 0, 0)), true, 30, 30),
        // No tokens counted cost nothing, and the call is still billed.
        (Some(tokens(0, 0, 0)), false, 0, 300),
    ] {
        model.answer(Ok(reply("OK", usage)));
        let mut request = ask("AI Chat");
        request.use_fast_model = fast;
        let answer = service.execute_with_logging(request).await?;
        let log = &answer.llm_log;
        assert_eq!(log.cost_in_usd_cents, cents);
        assert_eq!(log.cost_per_million_tokens_in_usd_cents, Some(per_million));
        assert!(log.was_billed);
        spent += cents;
        assert_eq!(balance(stores).await?, 10_000 - spent);
    }
    let sent = model.sent();
    let models: Vec<Option<&str>> = sent
        .iter()
        .map(|request| request.llm_provider_config.model_name.as_deref())
        .collect();
    assert_eq!(
        models,
        vec![
            Some("acme-model"),
            Some("acme-model"),
            Some("acme-model"),
            Some("acme-mini"),
            Some("acme-model")
        ]
    );
    // The AI Log keeps the tokens as the provider counted them.
    let logs = stores.logs_of(PROJECT).await?;
    let first = logs.first().ok_or("no AI Log")?;
    assert_eq!(first.total_tokens, 1_000_000);
    assert_eq!(first.cached_input_tokens, 900_000);

    // A provider that counted nothing is charged nothing.
    model.answer(Ok(reply("OK", None)));
    let answer = service.execute_with_logging(ask("AI Chat")).await?;
    assert_eq!(answer.llm_log.cost_in_usd_cents, 0);
    assert!(!answer.llm_log.was_billed);
    assert_eq!(balance(stores).await?, 10_000 - spent);
    Ok(())
}

#[tokio::test]
async fn a_billed_call_is_charged_its_tokens_as_counted_in_memory() -> TestResult {
    a_billed_call_is_charged_its_tokens_as_counted(&Stores::memory()).await
}

#[tokio::test]
async fn a_billed_call_is_charged_its_tokens_as_counted_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    a_billed_call_is_charged_its_tokens_as_counted(&stores).await
}

/// What each kind of provider sends when its answer cannot be used, with the 1,000,000 tokens it
/// counted, or without: the words a person is told, and how many of the tokens it read from its
/// prompt cache.
fn answers_of_no_use(is_counted: bool) -> Vec<(LlmType, String, &'static str, u64)> {
    let used = |mut answer: Value, usage: Value| {
        if let (Some(answer), Some(usage), true) =
            (answer.as_object_mut(), usage.as_object(), is_counted)
        {
            answer.extend(usage.clone());
        }
        answer
    };
    let of_openai = |answer: Value| {
        let usage = json!({
            "prompt_tokens": 900_000, "completion_tokens": 100_000, "total_tokens": 1_000_000,
            "prompt_tokens_details": { "cached_tokens": 400_000 },
        });
        used(answer, json!({ "usage": usage }))
    };
    let choice = |message: Value, finish_reason: &str| {
        let choice = json!({ "message": message, "finish_reason": finish_reason });
        of_openai(json!({ "choices": [choice] })).to_string()
    };
    let streamed = |pieces: &[Value]| -> String {
        let events = pieces.iter().map(|piece| format!("data: {piece}\n\n"));
        events.chain(["data: [DONE]\n\n".to_string()]).collect()
    };
    let of_anthropic = |answer: Value| {
        let usage = json!({
            "input_tokens": 500_000, "cache_read_input_tokens": 400_000, "output_tokens": 100_000,
        });
        used(answer, json!({ "usage": usage })).to_string()
    };
    let of_ollama = |answer: Value| {
        let usage = json!({ "prompt_eval_count": 900_000, "eval_count": 100_000 });
        used(answer, usage).to_string()
    };
    let thought = json!({ "content": "", "reasoning_content": "Hm." });
    let (openai, cached) = (LlmType::OpenAI, 400_000);
    vec![
        (
            openai,
            choice(json!({ "content": "<think>Hm.</think>" }), "stop"),
            REASONING_WITHOUT_ANSWER_ERROR,
            cached,
        ),
        (
            openai,
            choice(thought.clone(), "stop"),
            REASONING_WITHOUT_ANSWER_ERROR,
            cached,
        ),
        (
            openai,
            choice(json!({ "content": null, "refusal": "No." }), "stop"),
            "OpenAI declined this request: No.",
            cached,
        ),
        (
            openai,
            choice(json!({ "content": "" }), "content_filter"),
            "OpenAI's content filter stopped this response.",
            cached,
        ),
        (
            openai,
            of_openai(json!({ "choices": [] })).to_string(),
            "No response from OpenAI",
            cached,
        ),
        (
            openai,
            streamed(&[
                json!({ "choices": [{ "delta": thought, "finish_reason": "stop" }] }),
                of_openai(json!({ "choices": [] })),
            ]),
            REASONING_WITHOUT_ANSWER_ERROR,
            cached,
        ),
        (
            openai,
            streamed(&[
                json!({ "choices": [{ "delta": { "content": "The dis" } }] }),
                of_openai(json!({ "error": { "message": "overloaded" } })),
            ]),
            "OpenAI sent an error in its streamed answer. overloaded",
            cached,
        ),
        (
            LlmType::Anthropic,
            of_anthropic(json!({ "stop_reason": "refusal", "content": [] })),
            "Anthropic declined this request: the model's safety classifiers stopped it. Rephrase the request, or choose a different Claude model for this provider.",
            cached,
        ),
        (
            LlmType::Anthropic,
            of_anthropic(json!({ "stop_reason": "end_turn", "content": [] })),
            "No response from Anthropic",
            cached,
        ),
        (
            LlmType::Anthropic,
            of_anthropic(json!({
                "stop_reason": "end_turn", "content": [{ "type": "thinking", "thinking": "Hm." }]
            })),
            "No text content in Anthropic response",
            cached,
        ),
        (
            LlmType::Ollama,
            of_ollama(json!({ "message": { "content": "", "thinking": "Hm." } })),
            REASONING_WITHOUT_ANSWER_ERROR,
            0,
        ),
        (LlmType::Ollama, of_ollama(json!({})), "No response from Ollama", 0),
    ]
}

/// An answer that cannot be used took its tokens all the same: its AI Log says how many, and the
/// project pays for them as for any other's.
async fn an_answer_of_no_use_is_charged_its_tokens(stores: &Stores) -> TestResult {
    stores
        .add_project(PROJECT, &billed_project(10_000, false))
        .await?;
    stores.add_provider(&global_provider(100)).await?;
    let model = Model::new();
    let service = service_of(stores, &model, true, None);
    let mut left = 10_000;
    for is_counted in [true, false] {
        for (llm_type, body, told, cached) in answers_of_no_use(is_counted) {
            model.answer(parse_provider_response(
                llm_type,
                "acme-model",
                body.as_bytes(),
                true,
            ));
            let answer = service.execute_with_logging(ask("AI Chat")).await;
            assert_eq!(refusal(answer), told, "{body}");

            let logs = stores.logs_of(PROJECT).await?;
            let log = logs.last().ok_or("no AI Log")?;
            assert_eq!(log.status, LlmLogStatus::Error, "{body}");
            assert_eq!(log.status_message.as_deref(), Some(told), "{body}");
            let counted = (
                log.total_tokens,
                log.completion_tokens,
                log.cached_input_tokens,
            );
            // What came from the cache counts a tenth.
            let (tokens, cents) = match (is_counted, cached) {
                (false, _) => ((0, 0, 0), 0),
                (true, 0) => ((1_000_000, 100_000, 0), 100),
                (true, _) => ((1_000_000, 100_000, 400_000), 64),
            };
            assert_eq!(counted, tokens, "{body}");
            assert_eq!(log.cost_in_usd_cents, cents, "{body}");
            // A provider that counted nothing is charged nothing.
            assert_eq!(log.was_billed, is_counted, "{body}");
            left -= cents;
            assert_eq!(balance(stores).await?, left, "{body}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_answer_of_no_use_is_charged_its_tokens_in_memory() -> TestResult {
    an_answer_of_no_use_is_charged_its_tokens(&Stores::memory()).await
}

#[tokio::test]
async fn an_answer_of_no_use_is_charged_its_tokens_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    an_answer_of_no_use_is_charged_its_tokens(&stores).await
}

/// On the project's own provider nothing is charged, and the tokens count toward its daily limit.
#[tokio::test]
async fn an_answer_of_no_use_counts_toward_the_daily_limit() -> TestResult {
    let stores = Stores::memory();
    let limited = with_ai(ProjectAiRow {
        ai_daily_token_limit: Some(1_500_000),
        ..ProjectAiRow::default()
    });
    stores.add_project(PROJECT, &limited).await?;
    stores.add_provider(&own_provider()).await?;
    let model = Model::new();
    let service = service_of(&stores, &model, false, None);
    let only_thought = json!({
        "choices": [{ "message": { "content": "<think>Hm.</think>" }, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 1_000_000, "completion_tokens": 0, "total_tokens": 1_000_000 },
    });
    let mut told = Vec::new();
    for _ in 0..3 {
        let body = only_thought.to_string();
        let answer = parse_provider_response(LlmType::OpenAI, "gpt-test", body.as_bytes(), true);
        model.answer(answer);
        told.push(refusal(service.execute_with_logging(ask("AI Chat")).await));
    }
    assert_eq!(told[..2], [REASONING_WITHOUT_ANSWER_ERROR; 2]);
    let limit = "This project has reached its daily AI token limit: 2,000,000 of 1,500,000 tokens used today.";
    assert!(told[2].starts_with(limit), "{}", told[2]);
    assert_eq!(model.sent().len(), 2);
    Ok(())
}

#[tokio::test]
async fn credits_a_billed_call_leaves_low_are_topped_up_after_it_answers() -> TestResult {
    let stores = Stores::memory();
    // Auto Recharge adds $25 below $10.
    stores
        .add_project(PROJECT, &billed_project(1050, true))
        .await?;
    stores.add_provider(&global_provider(300)).await?;
    let model = Model::new();
    model.answer(Ok(reply("OK", Some(tokens(1_000_000, 0, 0)))));
    let charger = Charger::accepting();
    let service = service_of(&stores, &model, true, Some(Arc::clone(&charger)));
    let at_rest = Arc::strong_count(&stores.projects);
    service.execute_with_logging(ask("AI Chat")).await?;
    until_recharged(&stores, at_rest).await?;
    assert_eq!(charger.charges.lock().len(), 1);
    assert_eq!(balance(&stores).await?, 750 + 2500);

    // A card refused after the call leaves the call answered, and is remembered.
    model.answer(Ok(reply("OK", Some(tokens(9_000_000, 0, 0)))));
    *charger.charge.lock() = Err(ChargeError::Refused("Your card was declined".to_string()));
    let credits = credits_of(&stores, true, Some(Arc::clone(&charger)));
    let declined = service_on(&stores, &model, true, credits.clone());
    let at_rest = Arc::strong_count(&stores.projects);
    let mut request = ask("AI Chat");
    request.user_id = Some(USER);
    let answer = declined.execute_with_logging(request).await?;
    assert_eq!(answer.llm_log.cost_in_usd_cents, 2700);
    until_recharged(&stores, at_rest).await?;
    assert_eq!(charger.charges.lock().len(), 2);
    assert_eq!(balance(&stores).await?, 3250 - 2700);
    let row = stores
        .projects
        .project_ai_row(PROJECT)
        .await?
        .ok_or("no project")?;
    assert_eq!(
        credits.auto_recharge_state(PROJECT, &row).await,
        AutoRechargeState::Failed
    );
    Ok(())
}

async fn a_daily_limit_reached_refuses_the_call(stores: &Stores) -> TestResult {
    let now = Utc::now();
    stores
        .add_project(
            PROJECT,
            &InMemoryProject {
                ai: ProjectAiRow {
                    ai_current_balance_in_usd_cents: 10_000,
                    ai_daily_token_limit: Some(1000),
                    ..ProjectAiRow::default()
                },
                ..billed_project(10_000, false)
            },
        )
        .await?;
    stores.add_provider(&own_provider()).await?;
    let mut today = LlmLogRecord::new(PROJECT, LlmLogStatus::Success);
    today.feature = Some("AI Chat".to_string());
    today.model_name = Some("acme-model".to_string());
    today.total_tokens = 1200;
    stores.add_log_at(&today, now).await?;
    let model = Model::new();
    let service = service_of(stores, &model, true, None);
    let message = "This project has reached its daily AI token limit: 1,200 of 1,000 tokens used today. OneUptime AI starts again at midnight UTC. A Project Owner or someone with Manage Billing can raise or remove the limit in Project Settings → AI → AI Features → More settings.";
    assert_eq!(
        refusal(
            service
                .execute_with_logging(ask("Incident Postmortem"))
                .await
        ),
        message
    );
    assert!(model.sent().is_empty());
    let logs = stores.logs_of(PROJECT).await?;
    let refused = logs
        .iter()
        .find(|log| log.status == LlmLogStatus::BudgetExceeded)
        .ok_or("no refusal logged")?;
    assert_eq!(refused.status_message.as_deref(), Some(message));
    assert_eq!(refused.feature.as_deref(), Some("Incident Postmortem"));
    Ok(())
}

#[tokio::test]
async fn a_daily_limit_reached_refuses_the_call_in_memory() -> TestResult {
    a_daily_limit_reached_refuses_the_call(&Stores::memory()).await
}

#[tokio::test]
async fn a_daily_limit_reached_refuses_the_call_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    a_daily_limit_reached_refuses_the_call(&stores).await
}

#[tokio::test]
async fn the_daily_spend_limit_stops_billed_calls_only() -> TestResult {
    let stores = Stores::memory();
    let mut row = billed_project(10_000, false);
    row.ai.ai_daily_spend_limit_in_usd = Some(1);
    stores.add_project(PROJECT, &row).await?;
    stores.add_provider(&global_provider(300)).await?;
    let mut today = LlmLogRecord::new(PROJECT, LlmLogStatus::Success);
    today.model_name = Some("acme-model".to_string());
    today.total_tokens = 10;
    today.cost_in_usd_cents = 150;
    today.was_billed = true;
    stores.add_log_at(&today, Utc::now()).await?;
    let model = Model::new();
    let service = service_of(&stores, &model, true, None);
    assert_eq!(
        refusal(service.execute_with_logging(ask("AI Chat")).await),
        "This project has reached its daily AI spend limit: $1.50 of $1 spent today. OneUptime AI starts again at midnight UTC. A Project Owner or someone with Manage Billing can raise or remove the limit in Project Settings → AI → AI Features → More settings."
    );
    // A call on the project's own provider spends no AI credits: the spend limit is not its.
    stores.add_provider(&own_provider()).await?;
    service.execute_with_logging(ask("AI Chat")).await?;
    assert_eq!(model.sent().len(), 1);
    Ok(())
}

async fn an_autonomous_lanes_budget_used_up_stops_its_work(stores: &Stores) -> TestResult {
    let incident = Uuid::new_v4();
    let alert = Uuid::new_v4();
    stores
        .add_project(
            PROJECT,
            &with_ai(ProjectAiRow {
                incident_ai_daily_autonomous_token_limit: Some(300),
                alert_ai_daily_autonomous_token_limit: Some(0),
                ..ProjectAiRow::default()
            }),
        )
        .await?;
    stores.add_provider(&own_provider()).await?;
    stores.add_alert(alert, PROJECT).await?;
    let mut investigation = LlmLogRecord::new(PROJECT, LlmLogStatus::Success);
    investigation.feature = Some(AI_INCIDENT_INVESTIGATION_FEATURE.to_string());
    investigation.model_name = Some("acme-model".to_string());
    investigation.incident_id = Some(incident);
    investigation.total_tokens = 400;
    stores.add_log_at(&investigation, Utc::now()).await?;
    let model = Model::new();
    let service = service_of(stores, &model, false, None);

    let mut on_the_incident = ask(AI_INCIDENT_INVESTIGATION_FEATURE);
    on_the_incident.incident_id = Some(incident);
    assert_eq!(
        refusal(service.execute_with_logging(on_the_incident).await),
        "Automatic AI work for incidents used 400 of its Daily Incident AI Token Limit of 300 tokens today. Raise or clear it under Incidents → AI → Settings → More settings, or wait until midnight UTC, when it resets. Then try again."
    );
    let mut on_the_alert = ask(AI_ALERT_INVESTIGATION_FEATURE);
    on_the_alert.alert_id = Some(alert);
    assert_eq!(
        refusal(service.execute_with_logging(on_the_alert).await),
        "The Daily Alert AI Token Limit is set to 0, which pauses automatic AI work for alerts. Raise it above 0 under Alerts → AI → Settings → More settings, or clear it, then try again."
    );
    assert!(model.sent().is_empty());
    let refused: Vec<LlmLogRecord> = stores
        .logs_of(PROJECT)
        .await?
        .into_iter()
        .filter(|log| log.status == LlmLogStatus::BudgetExceeded)
        .collect();
    assert_eq!(refused.len(), 2);

    // What a person asks about the incident or the alert is not the lane's.
    let mut postmortem = ask("Incident Postmortem");
    postmortem.incident_id = Some(incident);
    service.execute_with_logging(postmortem).await?;
    let mut note = ask("Alert Note");
    note.alert_id = Some(alert);
    let answer = service.execute_with_logging(note).await?;
    assert_eq!(answer.llm_log.alert_id, Some(alert));
    // Automatic work on neither record has no lane.
    service
        .execute_with_logging(ask(WORKFLOW_AI_FEATURE))
        .await?;
    assert_eq!(model.sent().len(), 3);
    Ok(())
}

#[tokio::test]
async fn an_autonomous_lanes_budget_used_up_stops_its_work_in_memory() -> TestResult {
    an_autonomous_lanes_budget_used_up_stops_its_work(&Stores::memory()).await
}

#[tokio::test]
async fn an_autonomous_lanes_budget_used_up_stops_its_work_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    an_autonomous_lanes_budget_used_up_stops_its_work(&stores).await
}

#[tokio::test]
async fn embedded_data_is_left_out_of_what_the_model_reads() -> TestResult {
    let stores = Stores::memory();
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    stores.add_provider(&own_provider()).await?;
    let model = Model::new();
    let service = service_of(&stores, &model, false, None);
    let screenshot =
        format!("The monitor failed. ![screenshot](data:image/png;base64,{PNG}) See above.");
    let mut request = AiLogRequest::new(
        PROJECT,
        "Incident Postmortem",
        vec![
            LLMMessage::system("You write postmortems."),
            LLMMessage::user(screenshot.clone()),
        ],
    );
    let answer = service.execute_with_logging(request.clone()).await?;
    let note = "The monitor failed. ![screenshot]([image omitted: PNG, 70 bytes]) See above.";
    let sent = model.sent();
    let first = sent.first().ok_or("not sent")?;
    assert_eq!(
        first
            .messages
            .get(1)
            .map(|message| message.content.as_str()),
        Some(note)
    );
    assert_eq!(
        answer.llm_log.request_prompt,
        Some(format!("You write postmortems.\n{note}"))
    );

    // The coding agent's files go exactly as they are.
    request.keep_embedded_data = true;
    service.execute_with_logging(request).await?;
    let sent = model.sent();
    let kept = sent.get(1).ok_or("not sent")?;
    assert_eq!(
        kept.messages.get(1).map(|message| message.content.as_str()),
        Some(screenshot.as_str())
    );
    Ok(())
}

/// What the LLM client says of an OpenAI refusal saying `provider_message`.
fn openai_error(provider_message: &str) -> String {
    format!(
        "OpenAI API error: {}",
        json!({"error": {"message": provider_message}})
    )
}

/// What is said of a refusal whose words may quote the request.
const ANSWERED_400: &str = "The LLM provider answered HTTP 400 Bad Request. Review the provider under Project Settings → AI → LLM Providers, then try again.";

fn refused_by_the_provider(provider_message: &str) -> LlmError {
    LlmError::ProviderHttp {
        status: 400,
        message: openai_error(provider_message),
        provider_message: provider_message.to_string(),
        hint: None,
    }
}

async fn a_failed_call_is_logged_in_words_that_quote_nothing(stores: &Stores) -> TestResult {
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    stores.add_provider(&own_provider()).await?;
    let model = Model::new();
    let service = service_of(stores, &model, false, None);
    let echoing = format!("could not parse messages[1].content: \"{PROMPT_SECRET}\"");
    assert_eq!(
        openai_error("model not found"),
        r#"OpenAI API error: {"error":{"message":"model not found"}}"#
    );
    for (failure, logged) in [
        (
            refused_by_the_provider("model not found"),
            "OpenAI API error: model not found".to_string(),
        ),
        (refused_by_the_provider(&echoing), ANSWERED_400.to_string()),
    ] {
        let said = match &failure {
            LlmError::ProviderHttp { message, .. } => message.clone(),
            other => other.to_string(),
        };
        model.answer(Err(failure));
        let mut request = ask("AI Chat");
        request.messages = vec![LLMMessage::user(format!("About {PROMPT_SECRET}"))];
        request.store_content_previews = false;
        // The caller is told what the provider said, as Node rethrows it.
        assert_eq!(refusal(service.execute_with_logging(request).await), said);
        let logs = stores.logs_of(PROJECT).await?;
        let log = logs.last().ok_or("no AI Log")?;
        assert_eq!(log.status, LlmLogStatus::Error);
        assert_eq!(log.status_message.as_deref(), Some(logged.as_str()));
        assert!(!format!("{log:?}").contains(PROMPT_SECRET));
        // Nothing answered: no tokens, and the model asked for.
        assert_eq!(log.total_tokens, 0);
        assert_eq!(log.model_name.as_deref(), Some("gpt-test"));
    }

    // A caller that keeps no provider details is told, and logs, OneUptime's words only.
    model.answer(Err(refused_by_the_provider("model not found")));
    let mut quiet = ask("AI Chat");
    quiet.store_error_details = false;
    assert_eq!(
        refusal(service.execute_with_logging(quiet).await),
        LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS
    );
    let logs = stores.logs_of(PROJECT).await?;
    let log = logs.last().ok_or("no AI Log")?;
    assert_eq!(
        log.status_message.as_deref(),
        Some(LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS)
    );

    // A provider that could not be reached is a server error, logged in its first line.
    let unreachable = "OpenAI API request failed: the LLM provider refused the connection.";
    model.answer(Err(LlmError::Transport(unreachable.to_string())));
    let failed = service.execute_with_logging(ask("AI Chat")).await;
    assert!(
        matches!(&failed, Err(DbError::Failed(message)) if message == unreachable),
        "{failed:?}"
    );
    let logs = stores.logs_of(PROJECT).await?;
    let log = logs.last().ok_or("no AI Log")?;
    assert_eq!(log.status_message.as_deref(), Some(unreachable));
    Ok(())
}

#[tokio::test]
async fn a_failed_call_is_logged_in_words_that_quote_nothing_in_memory() -> TestResult {
    a_failed_call_is_logged_in_words_that_quote_nothing(&Stores::memory()).await
}

#[tokio::test]
async fn a_failed_call_is_logged_in_words_that_quote_nothing_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    a_failed_call_is_logged_in_words_that_quote_nothing(&stores).await
}

#[test]
fn a_providers_error_is_logged_only_where_it_quotes_nothing() {
    let format = |failure: CallFailure| {
        format_provider_error_for_log(
            &failure,
            Some("gpt-9"),
            LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS,
        )
    };
    let plain = |message: &str| CallFailure::Db(DbError::BadData(message.to_string()));
    let payload = format!("Invalid request payload\nmessages[1].content: {PROMPT_SECRET}");
    for (message, kept) in [
        ("model not found", "model not found"),
        (
            "Incorrect API key provided: sk-****.",
            "Incorrect API key provided: sk-****.",
        ),
        (
            "The model doesn't support tool calls.",
            "The model doesn't support tool calls.",
        ),
        (payload.as_str(), "Invalid request payload"),
    ] {
        assert_eq!(format(plain(message)), kept, "{message}");
    }
    for message in [
        format!("could not parse messages[1].content: \"{PROMPT_SECRET}\""),
        format!("Unexpected token '{PROMPT_SECRET}' in request"),
        format!("Unexpected token 'don't leak {PROMPT_SECRET}'"),
        format!("Invalid value `{PROMPT_SECRET}`"),
        format!("Rejected content “{PROMPT_SECRET}”"),
        format!("could not parse messages[1].content: {PROMPT_SECRET}"),
        format!("Validation failed for prompt: {PROMPT_SECRET}"),
        format!("OpenAI API error: {{\"error\":{{\"message\":\"bad input {PROMPT_SECRET}\"}}}}"),
        format!("<html><body>Error echoing {PROMPT_SECRET}</body></html>"),
        format!("Invalid request:\n  {PROMPT_SECRET}"),
        "   ".to_string(),
        // A request field named as a path, a label or an index.
        "input [0] is too long".to_string(),
        "system.0 is not allowed".to_string(),
        "Tools: too many".to_string(),
        // A quote that no contraction explains.
        "rock'n'roll is not a model".to_string(),
        "café's menu".to_string(),
        "x_y'z is odd".to_string(),
        "a1'b is odd".to_string(),
        // A request field after white space JavaScript counts, in capitals, or after a letter it
        // does not.
        "prompt\u{a0}: spaced".to_string(),
        "PROMPT[0] shouted".to_string(),
        "messages.12 bad".to_string(),
        "éprompt: accented".to_string(),
        // A first line that leads into what follows.
        "ends with a colon:\nmore".to_string(),
    ] {
        assert_eq!(
            format(plain(&message)),
            LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS,
            "{message}"
        );
    }
    // Words that only look like a request field.
    for message in [
        "messages are too many",
        "the inputs: none",
        "contents.0a is unknown",
        "subsystem: overloaded",
        "the model's input_tokens: 5 exceeds the limit",
        "It's the model's and the user's fault",
        "isn't it's",
        "éd'nt here",
        "messages.12_ bad",
        "systems: plural",
        "the_prompt: underscored",
        "ends with a colon:",
    ] {
        assert_eq!(format(plain(message)), message);
    }
    assert_eq!(format(plain("first line\r\nsecond line")), "first line");

    // A provider's refusal: its message, never the body it came in.
    let refused = |provider_message: &str| {
        CallFailure::Llm(LlmError::ProviderHttp {
            status: 401,
            message: format!(
                "OpenAI API error: {}",
                json!({"error": {"message": provider_message, "echoedInput": PROMPT_SECRET}})
            ),
            provider_message: provider_message.to_string(),
            hint: None,
        })
    };
    assert_eq!(
        format(refused("Incorrect API key provided: sk-****.")),
        "OpenAI API error: Incorrect API key provided: sk-****."
    );
    // One that may quote the request is said by its status.
    let answered_401 = ANSWERED_400.replace("400 Bad Request", "401 Unauthorized");
    assert_eq!(
        format(refused(&format!(
            "could not parse messages[1].content: \"{PROMPT_SECRET}\""
        ))),
        answered_401
    );
    // A prefix is "<provider> API error: " at the start, and nothing else.
    for message in ["Odd: OpenAI API error: x", " API error: x"] {
        assert_eq!(
            format(CallFailure::Llm(LlmError::ProviderHttp {
                status: 400,
                message: message.to_string(),
                provider_message: "model not found".to_string(),
                hint: None,
            })),
            "model not found"
        );
    }
    // A provider that said nothing readable.
    assert_eq!(
        format(CallFailure::Llm(LlmError::ProviderHttp {
            status: 500,
            message: "OpenAI API error: x".to_string(),
            provider_message: String::new(),
            hint: None,
        })),
        ANSWERED_400.replace("400 Bad Request", "500 Internal Server Error")
    );
    // The model it was asked for is a setting, and no part of the request.
    for (quoted, said) in [
        (
            "The model `gpt-9` does not exist or you do not have access to it.",
            "OpenAI API error: The model gpt-9 does not exist or you do not have access to it.",
        ),
        (
            "model \"gpt-9\" not found, try pulling it first",
            "OpenAI API error: model gpt-9 not found, try pulling it first (HTTP 401 Unauthorized)",
        ),
        ("The model `another` does not exist", answered_401.as_str()),
    ] {
        assert_eq!(format(refused(quoted)), said);
    }
    // Where the details were not kept, there is no prefix to keep.
    assert_eq!(
        format(CallFailure::Llm(LlmError::ProviderHttp {
            status: 401,
            message: "OpenAI API request failed. Review the provider configuration and try again."
                .to_string(),
            provider_message: "model not found".to_string(),
            hint: None,
        })),
        "model not found"
    );
    // When a provider HTTP refusal carries a OneUptime hint, the AI Log leads with it.
    assert_eq!(
        format(CallFailure::Llm(LlmError::ProviderHttp {
            status: 401,
            message: "Azure OpenAI API error: Azure did not accept the API key. Details: {}"
                .to_string(),
            provider_message: "Access denied due to invalid subscription key.".to_string(),
            hint: Some("Azure did not accept the API key.".to_string()),
        })),
        "Azure OpenAI API error: Azure did not accept the API key. Access denied due to invalid subscription key. (HTTP 401 Unauthorized)"
    );
    assert_eq!(
        format(CallFailure::Llm(LlmError::ProviderHttp {
            status: 401,
            message: "Azure OpenAI API error: Azure did not accept the API key. Details: {}"
                .to_string(),
            provider_message: "<html>".to_string(),
            hint: Some("Azure did not accept the API key.".to_string()),
        })),
        "Azure OpenAI API error: Azure did not accept the API key. (HTTP 401 Unauthorized)"
    );

    // OneUptime's own static errors, whole.
    let overflow = format!(
        "Ollama API error: {CONTEXT_WINDOW_OVERFLOW_ERROR}. Raise the context window: set \"num_ctx\" under \"options\"."
    );
    assert_eq!(
        format(CallFailure::Llm(LlmError::Unanswered(overflow.clone()))),
        overflow
    );
    assert_eq!(
        format(CallFailure::Llm(LlmError::SsrfBlocked(
            "Outbound requests to private addresses are blocked: \"10.0.0.1\"".to_string()
        ))),
        "Outbound requests to private addresses are blocked: \"10.0.0.1\""
    );
    assert_eq!(
        format(CallFailure::Llm(LlmError::AnswerTooLarge {
            provider: Some("OpenAI".to_string()),
            max_bytes: 16 * 1024 * 1024,
        })),
        "OpenAI API request failed: the answer was larger than 16\u{00A0}MB, so it was not read."
    );
    // Words of OneUptime's LLM client, where they are safe.
    assert_eq!(
        format(CallFailure::Llm(LlmError::InvalidConfig(
            "Azure OpenAI requires a Base URL".to_string()
        ))),
        "Azure OpenAI requires a Base URL"
    );
    assert_eq!(
        format(CallFailure::Llm(LlmError::RedirectRefused(302))),
        "LLM provider returned redirect status 302, which is refused"
    );
}

#[test]
fn a_calls_model_and_price_follow_its_ask_for_the_fast_model() {
    let models = |model_name: Option<&str>, fast_model_name: Option<&str>| LlmProviderRecord {
        model_name: model_name.map(str::to_string),
        fast_model_name: fast_model_name.map(str::to_string),
        ..LlmProviderRecord::default()
    };
    for (provider, fast, expected) in [
        (models(Some("m"), Some("f")), true, Some("f")),
        (models(Some("m"), Some("f")), false, Some("m")),
        (models(Some("m"), Some("")), true, Some("m")),
        (models(Some("m"), Some(" f ")), true, Some("f")),
        (models(Some("m"), None), true, Some("m")),
        (models(None, Some("f")), true, Some("f")),
        (models(None, Some("f")), false, None),
        (models(Some(""), None), true, None),
    ] {
        assert_eq!(
            model_name_for_call(&provider, fast).as_deref(),
            expected,
            "{provider:?} {fast}"
        );
    }
    let priced = |fast_model_name: Option<&str>, fast: Option<i64>| LlmProviderRecord {
        fast_model_name: fast_model_name.map(str::to_string),
        cost_per_million_tokens_in_usd_cents: Some(500),
        fast_model_cost_per_million_tokens_in_usd_cents: fast,
        ..LlmProviderRecord::default()
    };
    for (provider, fast, expected) in [
        (priced(Some("f"), Some(50)), true, 50),
        (priced(Some("f"), Some(50)), false, 500),
        (priced(Some("f"), Some(0)), true, 0),
        (priced(Some("f"), None), true, 500),
        (priced(Some("f"), Some(-1)), true, 500),
        (priced(Some("  "), Some(50)), true, 500),
        (priced(None, Some(50)), true, 500),
    ] {
        assert_eq!(
            cost_per_million_tokens_for_call(&provider, fast),
            expected,
            "{provider:?} {fast}"
        );
    }
    let free = LlmProviderRecord {
        fast_model_name: Some("f".to_string()),
        ..LlmProviderRecord::default()
    };
    assert_eq!(cost_per_million_tokens_for_call(&free, true), 0);
}

#[test]
fn the_prompt_cache_key_is_one_per_project_and_kind_of_work() -> TestResult {
    let project_a = Uuid::parse_str("6f1d2c3b-4a59-4e8f-9a7b-1c2d3e4f5a6b")?;
    let project_b = Uuid::parse_str("0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d")?;
    let key = prompt_cache_key(project_a, "AI Chat");
    // Node's: the first 32 hex characters of the SHA-256 of the project and the work.
    assert_eq!(key, "44f2d69bb71d40e9b1ace8fa737d64d4");
    assert_eq!(
        prompt_cache_key(project_a, ""),
        "fc8901cdebea2080fffd8d172d3ee121"
    );
    assert_eq!(PROMPT_CACHE_KEY_LENGTH, 32);
    assert_eq!(key, prompt_cache_key(project_a, " AI Chat "));
    assert_ne!(key, prompt_cache_key(project_b, "AI Chat"));
    let keys: BTreeSet<String> = [
        "AI Chat",
        "AI Incident Investigation",
        "AI Alert Investigation",
        "AI Incident Postmortem",
        "",
    ]
    .into_iter()
    .map(|feature| prompt_cache_key(project_a, feature))
    .collect();
    assert_eq!(keys.len(), 5);
    assert!(!key.contains("6f1d2c3b") && !key.contains("chat"));
    Ok(())
}
