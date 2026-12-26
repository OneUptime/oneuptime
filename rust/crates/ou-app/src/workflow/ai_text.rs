//! What a workflow's Generate Text with AI step asks OneUptime AI through (Node's
//! `GenerateText`): the project's own AI service, so the step is held to the provider, the
//! switches, the AI credits and the limits every other AI call of the project is held to.
//!
//! With Use Observability Tools on, the model reads the project's telemetry and records as the
//! run ([`RunPrincipal`]), and never as more: a tool that what the workflow runs as does not open
//! is refused, what a tool lists is what the run may read, and nothing private is found. A step
//! that does not say whose run it is reads nothing at all.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_ai::agentic::{
    AgenticStepRunRequest, AgenticStepRunner, LlmCompletionBackend, ObservabilityToolExecutor,
    UnavailableObservabilityExecutor,
};
use ou_ai::llm::LLMMessage;
use ou_ai::project_llm_backend::{ProjectLlmBackend, ProjectLlmCallContext};
use ou_ai::run_limits::{AiRunLimitsSource, PgAiRunLimitsReader};
use ou_ai::service::ProjectLlm;
use ou_ai::WORKFLOW_AI_FEATURE;
use ou_base_api::AuthResolver;
use ou_cache::redis_semaphore::{PermitRequest, Semaphore};
use ou_db_pg::{DbError, PgService, PlanType};
use ou_workflow::{
    AiGenerateTextRequest, AiGenerateTextResult, AiTextBackend, RunPrincipal, WorkflowError,
};
use uuid::Uuid;

use crate::features::{read_only_ai_tools, WiringParts};

/// How many AI steps of one project run at the same time
/// (`MAX_CONCURRENT_WORKFLOW_AI_CALLS_PER_PROJECT`), on every server together.
const MAX_CALLS_AT_ONCE: u32 = 3;
/// What they are counted under in Valkey, as Node's servers count theirs.
const CALLS_NAMESPACE: &str = "workflow-ai";
/// How long one step may take at most (`MAX_WORKFLOW_AI_REQUEST_TIMEOUT_IN_MS`).
const MAX_TIMEOUT_MS: u64 = 60_000;
/// How often a step may call its tools (`MAX_WORKFLOW_AI_TOOL_CALLS`), the tokens it may use
/// (`MAX_WORKFLOW_AI_TOTAL_TOKENS`), and how often it may ask the model
/// (`MAX_WORKFLOW_AI_MAX_STEPS`).
const MAX_TOOL_CALLS: u64 = 25;
const MAX_TOTAL_TOKENS: u64 = 100_000;
const MAX_STEPS: u32 = 15;

const TOO_MANY_CALLS: &str =
    "Too many AI workflow requests are already running for this project. Please try again shortly.";
const SUBSCRIPTION_UNPAID: &str =
    "Your subscription is unpaid. Please update your payment method to use AI in workflows.";
const UPGRADE_TO_GROWTH: &str = "Please upgrade your plan to Growth to use AI in workflows.";
/// Why a step whose tools would read as nobody, or in another project, does not run.
const NOT_THE_PROJECTS_RUN: &str =
    "Observability toolbox requires a single-project tenant context matching the execution project.";

/// The AI of the Generate Text with AI steps.
pub(super) struct PgWorkflowAiBackend {
    service: Arc<PgService>,
    /// The project's AI service, which every model call of the server goes through.
    llm: Arc<dyn ProjectLlm>,
    /// Which plan a project is on.
    plans: Arc<dyn AuthResolver>,
    /// The read-only tools, which read as the run they are asked for.
    tools: Arc<dyn ObservabilityToolExecutor>,
    /// The project's limits for one run with tools.
    run_limits: Arc<dyn AiRunLimitsSource>,
    semaphore: Semaphore,
}

impl fmt::Debug for PgWorkflowAiBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgWorkflowAiBackend")
            .field("tools", &self.tools)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl AiTextBackend for PgWorkflowAiBackend {
    async fn generate(
        &self,
        request: AiGenerateTextRequest,
    ) -> Result<AiGenerateTextResult, WorkflowError> {
        self.generate_with_principal(request, None).await
    }

    async fn generate_with_principal(
        &self,
        request: AiGenerateTextRequest,
        principal: Option<&RunPrincipal>,
    ) -> Result<AiGenerateTextResult, WorkflowError> {
        let project = Uuid::parse_str(request.project_id.trim()).map_err(|_| {
            WorkflowError::BadData(format!("Invalid projectId: {}", request.project_id))
        })?;
        let request = AiGenerateTextRequest {
            timeout_ms: request.timeout_ms.min(MAX_TIMEOUT_MS),
            ..request
        };
        self.assert_project_can_use_ai(project).await?;

        let permit = self
            .semaphore
            .acquire_permit(PermitRequest {
                // It frees itself if this server stops before the step ends.
                lock_timeout: Some(Duration::from_millis(request.timeout_ms + 5_000)),
                acquire_timeout: Some(Duration::from_millis(250)),
                acquire_attempts_limit: Some(1),
                retry_interval: Some(Duration::from_millis(50)),
                ..PermitRequest::new(CALLS_NAMESPACE, project.to_string(), MAX_CALLS_AT_ONCE)
            })
            .await
            .map_err(|error| {
                tracing::debug!(%project, %error, "A workflow's AI step did not get its turn");
                WorkflowError::BadData(TOO_MANY_CALLS.to_string())
            })?;
        let result = self.run(project, request, principal).await;
        if let Err(error) = self.semaphore.release_permit(&permit).await {
            tracing::warn!(%project, %error, "AI concurrency permit could not be released cleanly.");
        }
        result
    }
}

impl PgWorkflowAiBackend {
    /// On the parts every role shares, its model calls going through `llm`.
    pub(super) fn new(parts: WiringParts<'_>, llm: Arc<dyn ProjectLlm>) -> Self {
        Self {
            service: parts.database.service(),
            llm,
            plans: parts.resolver(),
            tools: read_only_ai_tools(parts),
            run_limits: Arc::new(
                PgAiRunLimitsReader::new(parts.datastores.postgres.clone())
                    .with_dashboard_url(Some(parts.dashboard_url())),
            ),
            semaphore: Semaphore::from_backend(parts.datastores.cache.as_deref()),
        }
    }

    /// Refuses a project with AI switched off, then one whose subscription is unpaid, then one on
    /// a plan without AI in workflows (`AIService.assertProjectCanUseAI`). Without billing no
    /// project is held to a plan.
    async fn assert_project_can_use_ai(&self, project: Uuid) -> Result<(), WorkflowError> {
        self.llm
            .assert_project_ai_enabled(project)
            .await
            .map_err(refused)?;
        let Some(current) = self
            .plans
            .get_current_plan(&project.to_string())
            .await
            .map_err(refused)?
        else {
            return Ok(());
        };
        if current.is_subscription_unpaid {
            return Err(WorkflowError::BadData(SUBSCRIPTION_UNPAID.to_string()));
        }
        if !current.plan.satisfies(PlanType::Growth) {
            return Err(WorkflowError::BadData(UPGRADE_TO_GROWTH.to_string()));
        }
        Ok(())
    }

    /// The tools the model reads with, as the run of `principal`.
    fn tools_of(
        &self,
        project: Uuid,
        principal: Option<&RunPrincipal>,
    ) -> Result<Arc<dyn ObservabilityToolExecutor>, WorkflowError> {
        let not_the_projects = || WorkflowError::BadData(NOT_THE_PROJECTS_RUN.to_string());
        let principal = principal.ok_or_else(not_the_projects)?;
        let grant = principal.grant().map_err(WorkflowError::NotAuthorized)?;
        let props = principal.props(&grant);
        if props.normalized_tenant_id() != Some(project.to_string()) {
            return Err(not_the_projects());
        }
        // Tools that cannot read as someone are not used: they would read everything.
        self.tools
            .for_viewer(Arc::clone(&self.service), props, project)
            .ok_or_else(not_the_projects)
    }

    async fn run(
        &self,
        project: Uuid,
        request: AiGenerateTextRequest,
        principal: Option<&RunPrincipal>,
    ) -> Result<AiGenerateTextResult, WorkflowError> {
        let uses_tools = request.enable_observability_toolbox;
        let tools: Arc<dyn ObservabilityToolExecutor> = if uses_tools {
            self.tools_of(project, principal)?
        } else {
            Arc::new(UnavailableObservabilityExecutor)
        };
        let mut calls = ProjectLlmCallContext::new(project, WORKFLOW_AI_FEATURE);
        // A workflow's prompt may hold what only some of the project may read, and everyone who
        // reads the AI logs would.
        calls.store_content_previews = false;
        let llm = Arc::new(ProjectLlmBackend::new(Arc::clone(&self.llm), calls));

        let mut step = AgenticStepRunRequest::new(
            project.to_string(),
            WORKFLOW_AI_FEATURE,
            vec![
                LLMMessage::system(request.system_prompt),
                LLMMessage::user(request.user_prompt),
            ],
            ProjectLlmBackend::request_provider_config(),
        );
        step.temperature = Some(request.temperature);
        step.max_tokens = request.max_output_tokens;
        step.request_timeout_in_ms = Some(request.timeout_ms);
        // One attempt: a retry after an answer that got lost could be billed twice.
        step.request_retries = Some(0);
        step.protect_request_parameters = true;
        // Nor may a provider's error, which can quote the prompt.
        step.store_error_details = false;
        step.enable_observability_toolbox = uses_tools;
        if uses_tools {
            step.max_steps = Some(request.max_steps.clamp(1, MAX_STEPS));
            step.max_tool_calls = Some(MAX_TOOL_CALLS);
            step.max_total_tokens = Some(MAX_TOTAL_TOKENS);
        }
        // More than one model call is held to the step's time as a whole.
        if uses_tools || request.output_schema.is_some() {
            step.max_wall_clock_ms = Some(request.timeout_ms);
        }
        step.output_schema = request.output_schema;

        let done = AgenticStepRunner::new(Arc::clone(&llm) as Arc<dyn LlmCompletionBackend>, tools)
            .with_run_limits_source(Arc::clone(&self.run_limits))
            .run(&step)
            .await
            .map_err(|error| WorkflowError::BadData(error.to_string()))?;
        if !done.success {
            return Err(WorkflowError::BadData(
                done.error_message
                    .filter(|message| !message.is_empty())
                    .unwrap_or_else(|| "AI generation failed.".to_string()),
            ));
        }
        Ok(AiGenerateTextResult {
            content: done.content,
            structured_output: done.structured_output,
            provider_name: llm.last_provider_name().unwrap_or_default(),
            model_name: done.model_name,
            total_tokens: done.total_tokens,
            completion_tokens: done.completion_tokens,
            tool_calls: done.tool_call_count,
            steps_used: done.llm_call_count,
            llm_log_id: llm
                .last_llm_log_id()
                .map(|id| id.to_string())
                .unwrap_or_default(),
        })
    }
}

/// What the step says when the project may not use AI, or the server could not tell whether it
/// may: a refusal in its own words, a fault of the server's in the log.
fn refused(error: DbError) -> WorkflowError {
    match error {
        DbError::Database(_) | DbError::QueryTimeout(_) | DbError::ServiceUnavailable(_) => {
            tracing::error!(%error, "Whether a project may use AI in workflows could not be read");
            WorkflowError::Internal(
                "OneUptime could not check whether this project may use AI. Please try again."
                    .to_string(),
            )
        }
        refusal => WorkflowError::BadData(refusal.to_string()),
    }
}

#[cfg(test)]
#[path = "ai_text_tests.rs"]
mod tests;
