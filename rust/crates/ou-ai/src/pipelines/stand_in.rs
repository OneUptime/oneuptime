//! The projects' AI service of tests that need none of what the running one keeps: one backend
//! answers for each model.

use crate::agentic::LlmCompletionBackend;
use crate::governance::AI_DISABLED_MESSAGE;
use crate::llm::{LLMCompletionRequest, LLMProviderConfig, LlmError};
use crate::llm_context_window::llm_type_name;
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::store::{LlmLogRecord, LlmLogStatus};
use async_trait::async_trait;
use ou_db_pg::DbError;
use std::sync::Arc;
use uuid::Uuid;

/// See the module.
#[derive(Debug)]
pub struct StandInProjectLlm {
    provider: LLMProviderConfig,
    models: Arc<dyn LlmCompletionBackend>,
    without_ai: Vec<Uuid>,
}

impl StandInProjectLlm {
    /// The service that asks `models` for `provider`'s answers.
    pub fn new(provider: LLMProviderConfig, models: Arc<dyn LlmCompletionBackend>) -> Self {
        Self {
            provider,
            models,
            without_ai: Vec::new(),
        }
    }

    /// The same, with the AI of `project_id` off.
    #[must_use]
    pub fn without_ai_in(mut self, project_id: Uuid) -> Self {
        self.without_ai.push(project_id);
        self
    }
}

#[async_trait]
impl ProjectLlm for StandInProjectLlm {
    async fn assert_project_ai_enabled(&self, project_id: Uuid) -> Result<(), DbError> {
        if self.without_ai.contains(&project_id) {
            Err(DbError::BadData(AI_DISABLED_MESSAGE.to_string()))
        } else {
            Ok(())
        }
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        self.assert_project_ai_enabled(request.project_id).await?;
        let asked = LLMCompletionRequest {
            project_id: Some(request.project_id),
            messages: request.messages,
            temperature: request.temperature,
            max_tokens: request.max_tokens,
            additional_params: None,
            tools: request.tools,
            request_timeout_in_ms: request.request_timeout_in_ms,
            request_retries: request.request_retries,
            protect_request_parameters: request.protect_request_parameters,
            include_provider_error_details: false,
            prompt_cache_key: None,
            llm_provider_config: self.provider.clone(),
        };
        let answer = self
            .models
            .complete(&asked)
            .await
            .map_err(|error| match error {
                LlmError::InvalidConfig(_)
                | LlmError::SsrfBlocked(_)
                | LlmError::Unanswered(_)
                | LlmError::UnusableAnswer { .. }
                | LlmError::ProviderHttp { .. } => DbError::BadData(error.to_string()),
                _ => DbError::Failed(error.to_string()),
            })?;
        let usage = answer.usage.unwrap_or_default();
        let count = |tokens: u64| i64::try_from(tokens).unwrap_or(i64::MAX);
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.feature = Some(request.feature);
        log.ai_run_id = request.ai_run_id;
        log.llm_type = Some(llm_type_name(self.provider.llm_type).to_string());
        log.model_name = answer
            .model_name
            .filter(|name| !name.is_empty())
            .or_else(|| self.provider.model_name.clone());
        log.total_tokens = count(usage.total_tokens);
        log.completion_tokens = count(usage.completion_tokens);
        log.cached_input_tokens = count(usage.cached_input_tokens.unwrap_or(0));
        log.cache_creation_tokens = count(usage.cache_creation_tokens.unwrap_or(0));
        Ok(AiLogResponse {
            content: answer.content,
            tool_calls: answer.tool_calls,
            stop_reason: answer.stop_reason,
            reasoning: answer.reasoning,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}
