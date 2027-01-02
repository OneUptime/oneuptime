//! An [`LlmCompletionBackend`] that sends every completion through the project's
//! [`ProjectLlm`] (Node's `AIService.executeWithLogging`), so a multi-step AI run - an
//! investigation, a coding agent's model calls, a chat turn - is held to the same rules as a
//! single AI call: the provider the project (or the run's rule) picked, Enable AI, AI credits
//! only on OneUptime's own provider, the daily limits and lane budgets, and an AI Log row for
//! every model call.
//!
//! The provider configuration a caller puts on its [`LLMCompletionRequest`] is ignored: the
//! provider is the one `AiService` resolves, as in Node, where no runner chose a provider by
//! itself.

use crate::agentic::LlmCompletionBackend;
use crate::llm::{
    LLMCompletionRequest, LLMCompletionResponse, LLMProviderConfig, LLMUsage, LlmError, LlmType,
};
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use async_trait::async_trait;
use ou_db_pg::DbError;
use parking_lot::Mutex;
use std::sync::Arc;
use uuid::Uuid;

/// Who and what a run's model calls are for: copied onto every [`AiLogRequest`] the backend
/// sends.
#[derive(Debug, Clone)]
pub struct ProjectLlmCallContext {
    /// The project whose provider, switches, limits and credits apply.
    pub project_id: Uuid,
    /// The AI Log's label (`feature`), such as "Incident Investigation".
    pub feature: String,
    /// Who asked, when a person did.
    pub user_id: Option<Uuid>,
    /// The incident the run is about.
    pub incident_id: Option<Uuid>,
    /// The alert the run is about; never with an incident.
    pub alert_id: Option<Uuid>,
    /// The scheduled maintenance event the run is about.
    pub scheduled_maintenance_id: Option<Uuid>,
    /// The AI run the calls belong to.
    pub ai_run_id: Option<Uuid>,
    /// The provider a rule or a person chose, used when the project may use it.
    pub llm_provider_id: Option<Uuid>,
    /// It is pinned: the calls go to it or to nobody.
    pub is_llm_provider_pinned: bool,
    /// Whether the AI Log may keep the start of the prompt and the answer: off unless a feature
    /// asks for it, because people read the log who may not read what a run is about.
    pub store_content_previews: bool,
    /// Whether embedded files go to the model as given (only the coding agent's).
    pub keep_embedded_data: bool,
    /// The conversation the calls belong to (`gen_ai.conversation.id`).
    pub conversation_id: Option<String>,
}

impl ProjectLlmCallContext {
    /// Calls of `feature` for `project_id`, with nothing else known.
    pub fn new(project_id: Uuid, feature: impl Into<String>) -> Self {
        Self {
            project_id,
            feature: feature.into(),
            user_id: None,
            incident_id: None,
            alert_id: None,
            scheduled_maintenance_id: None,
            ai_run_id: None,
            llm_provider_id: None,
            is_llm_provider_pinned: false,
            store_content_previews: false,
            keep_embedded_data: false,
            conversation_id: None,
        }
    }

    /// The [`AiLogRequest`] one completion is sent as.
    pub fn log_request(&self, request: &LLMCompletionRequest) -> AiLogRequest {
        let mut log_request = AiLogRequest::new(
            self.project_id,
            self.feature.clone(),
            request.messages.clone(),
        );
        log_request.user_id = self.user_id;
        log_request.incident_id = self.incident_id;
        log_request.alert_id = if self.incident_id.is_some() {
            None
        } else {
            self.alert_id
        };
        log_request.scheduled_maintenance_id = self.scheduled_maintenance_id;
        log_request.ai_run_id = self.ai_run_id;
        log_request.llm_provider_id = self.llm_provider_id;
        log_request.is_llm_provider_pinned = self.is_llm_provider_pinned;
        log_request.tools = request.tools.clone().filter(|tools| !tools.is_empty());
        log_request.max_tokens = request.max_tokens;
        log_request.temperature = request.temperature;
        log_request.request_timeout_in_ms = request.request_timeout_in_ms;
        log_request.request_retries = request.request_retries;
        log_request.protect_request_parameters = request.protect_request_parameters;
        log_request.store_error_details = request.include_provider_error_details;
        log_request.store_content_previews = self.store_content_previews;
        log_request.keep_embedded_data = self.keep_embedded_data;
        log_request.conversation_id = self.conversation_id.clone();
        log_request
    }
}

/// Sends each completion through a project's [`ProjectLlm`].
#[derive(Debug, Clone)]
pub struct ProjectLlmBackend {
    llm: Arc<dyn ProjectLlm>,
    context: ProjectLlmCallContext,
    last_provider_name: Arc<Mutex<Option<String>>>,
    last_llm_log_id: Arc<Mutex<Option<Uuid>>>,
}

impl ProjectLlmBackend {
    /// A backend whose calls are `context`'s, made through `llm`.
    pub fn new(llm: Arc<dyn ProjectLlm>, context: ProjectLlmCallContext) -> Self {
        Self {
            llm,
            context,
            last_provider_name: Arc::new(Mutex::new(None)),
            last_llm_log_id: Arc::new(Mutex::new(None)),
        }
    }

    /// Who and what the calls are for.
    pub fn context(&self) -> &ProjectLlmCallContext {
        &self.context
    }

    /// The provider name reported by the last completed call (`llmLog.llmProviderName`), if any.
    pub fn last_provider_name(&self) -> Option<String> {
        self.last_provider_name.lock().clone()
    }

    /// The `LlmLog` UUID recorded by the last completed call, if any.
    pub fn last_llm_log_id(&self) -> Option<Uuid> {
        *self.last_llm_log_id.lock()
    }

    /// The provider configuration to put on the requests a runner sends this backend: it is
    /// never read, because the provider is the one `AiService` picks for the project. It names
    /// no key, so nothing sent anywhere else by mistake could reach a provider with it.
    pub fn request_provider_config() -> LLMProviderConfig {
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
}

/// A refusal or failure of `AiService`, as the LLM layer says it: a refusal (AI off, no
/// provider, credits used up, a daily limit) or a provider's refusal is bad data, in its own
/// words; anything else (a store that failed) is a transport failure.
pub fn llm_error_of(error: DbError) -> LlmError {
    match error {
        DbError::BadData(message) | DbError::PaymentRequired(message) => {
            LlmError::Unanswered(message)
        }
        other => LlmError::Transport(other.to_string()),
    }
}

/// What `AiService` answered, as the LLM layer reads an answer: its words, the tools it
/// called, why it stopped, its reasoning, and the tokens and model its AI Log counted.
pub fn completion_response_of(answer: AiLogResponse) -> LLMCompletionResponse {
    let log = &answer.llm_log;
    let whole = |tokens: i64| u64::try_from(tokens).unwrap_or(0);
    let total_tokens = whole(log.total_tokens);
    let completion_tokens = whole(log.completion_tokens);
    let usage = LLMUsage {
        prompt_tokens: total_tokens.saturating_sub(completion_tokens),
        completion_tokens,
        total_tokens,
        cached_input_tokens: (log.cached_input_tokens > 0).then(|| whole(log.cached_input_tokens)),
        cache_creation_tokens: (log.cache_creation_tokens > 0)
            .then(|| whole(log.cache_creation_tokens)),
    };
    let model_name = log.model_name.clone();
    LLMCompletionResponse {
        content: answer.content,
        tool_calls: answer.tool_calls,
        stop_reason: answer.stop_reason,
        usage: Some(usage),
        model_name,
        reasoning: answer.reasoning,
    }
}

#[async_trait]
impl LlmCompletionBackend for ProjectLlmBackend {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let mut log_request = self.context.log_request(request);
        // A run keeps why it failed, and everyone who may open it reads that.
        log_request.is_error_kept = true;
        let answer = self
            .llm
            .execute_with_logging(log_request)
            .await
            .map_err(llm_error_of)?;
        if let Some(provider_name) = answer
            .llm_log
            .llm_provider_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            *self.last_provider_name.lock() = Some(provider_name.to_string());
        }
        *self.last_llm_log_id.lock() = Some(answer.llm_log_id);
        Ok(completion_response_of(answer))
    }

    fn last_provider_name(&self) -> Option<String> {
        ProjectLlmBackend::last_provider_name(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{LLMMessage, LLMToolDefinition, StopReason};
    use crate::service::AiLogResponse;
    use crate::store::{LlmLogRecord, LlmLogStatus};
    use parking_lot::Mutex;
    use serde_json::json;

    #[derive(Debug, Default)]
    struct RecordingProjectLlm {
        seen: Mutex<Vec<AiLogRequest>>,
        refuse_with: Option<String>,
    }

    #[async_trait]
    impl ProjectLlm for RecordingProjectLlm {
        async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
            Ok(())
        }

        async fn execute_with_logging(
            &self,
            request: AiLogRequest,
        ) -> Result<AiLogResponse, DbError> {
            let project_id = request.project_id;
            self.seen.lock().push(request);
            if let Some(message) = &self.refuse_with {
                return Err(DbError::BadData(message.clone()));
            }
            let mut log = LlmLogRecord::new(project_id, LlmLogStatus::Success);
            log.total_tokens = 120;
            log.completion_tokens = 20;
            log.model_name = Some("gpt-test".to_string());
            log.llm_provider_name = Some("OpenAI".to_string());
            Ok(AiLogResponse {
                content: "the answer".to_string(),
                tool_calls: None,
                stop_reason: Some(StopReason::Stop),
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: log,
            })
        }
    }

    fn completion_request() -> LLMCompletionRequest {
        LLMCompletionRequest {
            project_id: None,
            messages: vec![LLMMessage::system("sys"), LLMMessage::user("question")],
            temperature: Some(0.3),
            max_tokens: Some(512),
            additional_params: None,
            tools: Some(vec![LLMToolDefinition {
                name: "query_logs".to_string(),
                description: "Logs".to_string(),
                input_schema: json!({"type": "object"}),
            }]),
            request_timeout_in_ms: Some(1_000),
            request_retries: Some(0),
            protect_request_parameters: true,
            include_provider_error_details: false,
            prompt_cache_key: None,
            // Ignored: the provider is the one AiService resolves.
            llm_provider_config: ProjectLlmBackend::request_provider_config(),
        }
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn every_completion_goes_through_the_projects_ai_service_with_the_runs_context(
    ) -> TestResult {
        let llm = Arc::new(RecordingProjectLlm::default());
        let project_id = Uuid::new_v4();
        let incident_id = Uuid::new_v4();
        let run_id = Uuid::new_v4();
        let provider_id = Uuid::new_v4();
        let mut context = ProjectLlmCallContext::new(project_id, "Incident Investigation");
        context.incident_id = Some(incident_id);
        context.alert_id = Some(Uuid::new_v4());
        context.ai_run_id = Some(run_id);
        context.llm_provider_id = Some(provider_id);
        let backend = ProjectLlmBackend::new(llm.clone(), context);

        let answer = backend.complete(&completion_request()).await?;

        assert_eq!(answer.content, "the answer");
        assert_eq!(answer.model_name.as_deref(), Some("gpt-test"));
        assert_eq!(backend.last_provider_name().as_deref(), Some("OpenAI"));
        assert!(backend.last_llm_log_id().is_some());
        let usage = answer.usage.unwrap_or_default();
        assert_eq!(usage.total_tokens, 120);
        assert_eq!(usage.completion_tokens, 20);
        assert_eq!(usage.prompt_tokens, 100);

        let seen = llm.seen.lock();
        assert_eq!(seen.len(), 1);
        let sent = &seen[0];
        assert_eq!(sent.project_id, project_id);
        assert_eq!(sent.feature, "Incident Investigation");
        assert_eq!(sent.incident_id, Some(incident_id));
        // Never both subjects: AiService refuses a call that names an incident and an alert.
        assert_eq!(sent.alert_id, None);
        assert_eq!(sent.ai_run_id, Some(run_id));
        assert_eq!(sent.llm_provider_id, Some(provider_id));
        assert_eq!(sent.messages.len(), 2);
        assert_eq!(sent.max_tokens, Some(512));
        assert_eq!(sent.temperature, Some(0.3));
        assert_eq!(sent.tools.as_ref().map(Vec::len), Some(1));
        assert!(!sent.store_error_details && sent.is_error_kept);
        assert!(!sent.store_content_previews);
        Ok(())
    }

    #[tokio::test]
    async fn a_refusal_of_ai_service_is_the_runs_error_in_its_own_words() {
        let llm = Arc::new(RecordingProjectLlm {
            refuse_with: Some("OneUptime AI is disabled for this project.".to_string()),
            ..RecordingProjectLlm::default()
        });
        let backend =
            ProjectLlmBackend::new(llm, ProjectLlmCallContext::new(Uuid::new_v4(), "Ask AI"));
        let outcome = backend.complete(&completion_request()).await;
        assert!(outcome.is_err(), "a refused call must fail");
        let Err(error) = outcome else {
            return;
        };
        assert_eq!(
            error.to_string(),
            "OneUptime AI is disabled for this project."
        );
        assert!(matches!(error, LlmError::Unanswered(_)));
    }
}
