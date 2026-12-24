//! Live OneUptime AI responder for Slack and Microsoft Teams ChatOps (`#15091`).
//!
//! Mirrors Node's `ObservabilityAssistant.answerQuestion`, `WorkspaceAiContext`,
//! `WorkspacePageAbout.findChannelRecord`, and `WorkspaceAiRefusal`:
//! - Enforces project AI kill switch, daily AI limits, and AI credits before acknowledging and
//!   mid-run;
//! - Resolves incident/alert channel context under the asking member's real `InteractionProps`
//!   (private records they cannot read are never revealed);
//! - Prepends the project's team-written AI context (`AiContextActivity`);
//! - Offers only read-only observability tools permitted for the member plus the project's
//!   external read-only MCP servers (`servers_for_answer`);
//! - Guides the model with chat-app-specific action instructions (never "switch modes");
//! - Caps wall-clock execution at `CHAT_APP_ANSWER_TIME_LIMIT_IN_MINUTES` (25m) alongside the
//!   project's limits per run, returning server-minted citations and any stop note.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_notifications::chat_ai::{
    ChatAiAnswer, ChatAiAnswerer, ChatAiCitation, ChatAiOutcome, ChatAiRequest, ChatAiRole,
    ChatAiSurface, DEFAULT_PRODUCT_NAME,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::agentic::{
    AgenticStepRunRequest, AgenticStepRunner, LlmCompletionBackend, ObservabilityToolExecutor,
    ToolExecutionOutcome,
};
use crate::ai_context::AiContextActivity;
use crate::ask_ai::actions::PermissionMode;
use crate::ask_ai::history::strip_fabricated_citation_markers;
use crate::ask_ai::page_context::PageContext;
use crate::ask_ai::prompt::{build_system_prompt, ChatAppPrompt, PromptInputs};
use crate::ask_ai::tools::{citation_label, offered_tool_names, ASK_AI_WORKFLOW_READS};
use crate::external_mcp::toolkit::{
    may_use_servers, servers_for_answer, AnswerMcpServers, ExternalMcpAccess, McpChatApp,
    McpPurpose, McpRunToolkit, CALL_MCP_TOOL, LIST_MCP_TOOLS,
};
use crate::governance::{
    AIRunTimeLimitSource, AI_DISABLED_MESSAGE, CHAT_APP_ANSWER_TIME_LIMIT_IN_MINUTES,
};
use crate::llm::{LLMCompletionRequest, LLMCompletionResponse, LLMMessage, LlmError};
use crate::project_llm_backend::{
    completion_response_of, llm_error_of, ProjectLlmBackend, ProjectLlmCallContext,
};
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::run_limits::AiRunLimitsSource;
use crate::service::{ProjectLlm, PROJECT_AI_CREDITS_USED_UP_MESSAGE};
use crate::tool_frame::{fit_to_frame, frame};

/// Max prior turns passed into the model (`ObservabilityAssistant.MAX_HISTORY_TURNS`).
const MAX_ASSISTANT_HISTORY_TURNS: usize = 8;

/// Max output tokens per model call (`ObservabilityAssistant.MAX_OUTPUT_TOKENS`).
const MAX_OUTPUT_TOKENS: u32 = 1_500;

/// Sampling temperature (`ObservabilityAssistant.TEMPERATURE`).
const TEMPERATURE: f64 = 0.2;

const MILLISECONDS_IN_A_MINUTE: u64 = 60_000;

/// Live [`ChatAiAnswerer`] backed by the project's [`ProjectLlm`], read-only observability
/// toolbox, PostgreSQL record lookup, run-limit reader, and external read-only MCP servers.
pub struct LiveChatAiAnswerer {
    llm: Arc<dyn ProjectLlm>,
    tools: Arc<dyn ObservabilityToolExecutor>,
    pool: PgPool,
    service: Arc<PgService>,
    has_clickhouse: bool,
    run_limits: Arc<dyn AiRunLimitsSource>,
    external_mcp: Option<ExternalMcpAccess>,
    dashboard_url: Option<String>,
    product_name: String,
}

impl std::fmt::Debug for LiveChatAiAnswerer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveChatAiAnswerer")
            .field("has_clickhouse", &self.has_clickhouse)
            .field("has_external_mcp", &self.external_mcp.is_some())
            .field("dashboard_url", &self.dashboard_url)
            .field("product_name", &self.product_name)
            .finish_non_exhaustive()
    }
}

impl LiveChatAiAnswerer {
    /// Creates a live ChatOps AI responder.
    pub fn new(
        llm: Arc<dyn ProjectLlm>,
        tools: Arc<dyn ObservabilityToolExecutor>,
        pool: PgPool,
        service: Arc<PgService>,
        has_clickhouse: bool,
        run_limits: Arc<dyn AiRunLimitsSource>,
    ) -> Self {
        Self {
            llm,
            tools,
            pool,
            service,
            has_clickhouse,
            run_limits,
            external_mcp: None,
            dashboard_url: None,
            product_name: DEFAULT_PRODUCT_NAME.to_owned(),
        }
    }

    /// Enables external read-only MCP servers for chat answers.
    #[must_use]
    pub fn with_external_mcp(mut self, access: Option<ExternalMcpAccess>) -> Self {
        self.external_mcp = access;
        self
    }

    /// Sets the Dashboard base URL (e.g. `https://oneuptime.com/dashboard`) used for Ask AI
    /// guidance links.
    #[must_use]
    pub fn with_dashboard_url(mut self, dashboard_url: Option<String>) -> Self {
        self.dashboard_url = dashboard_url;
        self
    }

    /// Sets the installation product name used in chat prompt instructions.
    #[must_use]
    pub fn with_product_name(mut self, product_name: impl Into<String>) -> Self {
        let name = product_name.into();
        if !name.trim().is_empty() {
            self.product_name = name;
        }
        self
    }

    /// Builds the Ask AI URL for `project_id` (`WorkspaceAiContext.getAskAiUrl`).
    fn ask_ai_url(&self, project_id: Uuid) -> String {
        match self
            .dashboard_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
        {
            Some(base) => format!("{}/{project_id}/ai/chat", base.trim_end_matches('/')),
            None => format!("/dashboard/{project_id}/ai/chat"),
        }
    }

    /// Resolves the incident or alert a chat channel was created for (`WorkspaceAiContext.getChannelRecord`),
    /// re-reading the record under the caller's `props` so private/unreadable records are never exposed.
    async fn resolve_channel_record(
        &self,
        project_id: Uuid,
        channel_id: Option<&str>,
        props: &InteractionProps,
    ) -> Option<PageContext> {
        let channel_id = channel_id?.trim();
        if channel_id.is_empty() {
            return None;
        }
        let needle = json!([{ "id": channel_id }]);

        let incident_row: Option<(Uuid, DateTime<Utc>)> = sqlx::query(
            r#"
            SELECT "_id", "createdAt"
            FROM "Incident"
            WHERE "projectId" = $1
              AND "deletedAt" IS NULL
              AND "postUpdatesToWorkspaceChannels" @> $2::jsonb
            ORDER BY "createdAt" DESC
            LIMIT 1
            "#,
        )
        .bind(project_id)
        .bind(&needle)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .and_then(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let created_at: DateTime<Utc> = row.try_get("createdAt").ok()?;
            Some((id, created_at))
        });

        let alert_row: Option<(Uuid, DateTime<Utc>)> = sqlx::query(
            r#"
            SELECT "_id", "createdAt"
            FROM "Alert"
            WHERE "projectId" = $1
              AND "deletedAt" IS NULL
              AND "postUpdatesToWorkspaceChannels" @> $2::jsonb
            ORDER BY "createdAt" DESC
            LIMIT 1
            "#,
        )
        .bind(project_id)
        .bind(&needle)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .and_then(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let created_at: DateTime<Utc> = row.try_get("createdAt").ok()?;
            Some((id, created_at))
        });

        // Tie or newer incident wins, matching `WorkspacePageAbout.findChannelRecord`.
        let winner: Option<(ChannelRecordKind, Uuid)> = match (incident_row, alert_row) {
            (Some((inc_id, inc_at)), Some((alt_id, alt_at))) => {
                if inc_at >= alt_at {
                    Some((ChannelRecordKind::Incident, inc_id))
                } else {
                    Some((ChannelRecordKind::Alert, alt_id))
                }
            }
            (Some((inc_id, _)), None) => Some((ChannelRecordKind::Incident, inc_id)),
            (None, Some((alt_id, _))) => Some((ChannelRecordKind::Alert, alt_id)),
            (None, None) => None,
        };

        let (kind, record_id) = winner?;
        let mut caller_props = props.clone();
        caller_props.tenant_id = Some(project_id.to_string());

        match kind {
            ChannelRecordKind::Incident => {
                let table = find_table("Incident")?;
                let mut select = Map::new();
                select.insert("_id".to_owned(), Value::Bool(true));
                select.insert("title".to_owned(), Value::Bool(true));
                select.insert("incidentNumber".to_owned(), Value::Bool(true));
                select.insert("incidentNumberWithPrefix".to_owned(), Value::Bool(true));
                let row = self
                    .service
                    .find_one_by_id(table, record_id, Some(&select), &caller_props)
                    .await
                    .ok()??;
                let number = record_number_label(
                    row.get("incidentNumberWithPrefix"),
                    row.get("incidentNumber"),
                );
                let title = row.get("title").and_then(Value::as_str).unwrap_or("");
                let entity_title = join_record_title(&number, title);
                Some(PageContext {
                    kind: "Incident".to_owned(),
                    entity_id: Some(record_id.to_string()),
                    entity_title: (!entity_title.is_empty()).then_some(entity_title),
                    resource_type: None,
                    subresource: None,
                    page: None,
                })
            }
            ChannelRecordKind::Alert => {
                let table = find_table("Alert")?;
                let mut select = Map::new();
                select.insert("_id".to_owned(), Value::Bool(true));
                select.insert("title".to_owned(), Value::Bool(true));
                select.insert("alertNumber".to_owned(), Value::Bool(true));
                select.insert("alertNumberWithPrefix".to_owned(), Value::Bool(true));
                let row = self
                    .service
                    .find_one_by_id(table, record_id, Some(&select), &caller_props)
                    .await
                    .ok()??;
                let number =
                    record_number_label(row.get("alertNumberWithPrefix"), row.get("alertNumber"));
                let title = row.get("title").and_then(Value::as_str).unwrap_or("");
                let entity_title = join_record_title(&number, title);
                Some(PageContext {
                    kind: "Alert".to_owned(),
                    entity_id: Some(record_id.to_string()),
                    entity_title: (!entity_title.is_empty()).then_some(entity_title),
                    resource_type: None,
                    subresource: None,
                    page: None,
                })
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChannelRecordKind {
    Incident,
    Alert,
}

fn record_number_label(with_prefix: Option<&Value>, number: Option<&Value>) -> String {
    if let Some(prefixed) = with_prefix
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return prefixed.to_owned();
    }
    if let Some(n) = number.and_then(Value::as_i64) {
        return format!("#{n}");
    }
    if let Some(n) = number.and_then(Value::as_u64) {
        return format!("#{n}");
    }
    String::new()
}

fn join_record_title(number: &str, title: &str) -> String {
    let n = number.trim();
    let t = title.trim();
    match (n.is_empty(), t.is_empty()) {
        (true, true) => String::new(),
        (false, true) => n.to_owned(),
        (true, false) => t.to_owned(),
        (false, false) => format!("{n} {t}"),
    }
}

/// Checks whether an error message is one of the explicit policy refusals that chats surface
/// directly (`WorkspaceAiRefusal.getRefusalMessage`).
pub fn extract_chat_refusal_message(message: &str) -> Option<String> {
    let trimmed = message.trim();
    if trimmed == PROJECT_AI_CREDITS_USED_UP_MESSAGE || trimmed == AI_DISABLED_MESSAGE {
        return Some(trimmed.to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("reached its daily ai token limit")
        || lower.contains("reached its daily ai spend limit")
    {
        return Some(trimmed.to_owned());
    }
    None
}

fn db_error_refusal(error: &DbError) -> Option<String> {
    match error {
        DbError::BadData(msg) => extract_chat_refusal_message(msg),
        _ => None,
    }
}

#[async_trait]
impl ChatAiAnswerer for LiveChatAiAnswerer {
    async fn check_before_answering(&self, project_id: Uuid) -> Option<String> {
        if !self.llm.is_project_ai_enabled(project_id).await {
            return Some(AI_DISABLED_MESSAGE.to_owned());
        }
        if let Some(msg) = self
            .llm
            .reached_project_daily_limit_message(project_id)
            .await
        {
            return Some(msg);
        }
        if let Some(msg) = self.llm.credits_refusal_message(project_id).await {
            return Some(msg);
        }
        None
    }

    async fn answer_question(&self, request: ChatAiRequest) -> ChatAiOutcome {
        let project_id = request.project_id;
        let feature = match &request.surface {
            ChatAiSurface::Slack { .. } => "Slack ChatOps",
            ChatAiSurface::MicrosoftTeams { .. } => "Microsoft Teams ChatOps",
        };

        let ai_context = AiContextActivity::read(&self.pool, project_id, &[]).await;
        let page_context = self
            .resolve_channel_record(project_id, request.channel_id.as_deref(), &request.props)
            .await;

        let mut caller_props = request.props.clone();
        caller_props.tenant_id = Some(project_id.to_string());

        // Read-only tools permitted for the asking member (excluding workflow builder reads).
        let mut offered_tools: Vec<String> = offered_tool_names(&caller_props, self.has_clickhouse)
            .into_iter()
            .filter(|name| !ASK_AI_WORKFLOW_READS.contains(&name.as_str()))
            .collect();

        let ask_ai_url = self.ask_ai_url(project_id);
        let (app_name, incident_command, page_command, command_note) = match &request.surface {
            ChatAiSurface::Slack { command } => {
                let slash = command
                    .as_deref()
                    .map(str::trim)
                    .filter(|cmd| cmd.starts_with('/'))
                    .unwrap_or("/oneuptime");
                (
                    "Slack",
                    format!("{slash} incident"),
                    format!("{slash} page"),
                    None,
                )
            }
            ChatAiSurface::MicrosoftTeams { bot_name } => {
                let note = match bot_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                {
                    Some(bot) => format!(
                        "typed to the {} bot; in a channel or a group chat, mention @{bot} first",
                        self.product_name
                    ),
                    None => format!(
                        "typed to the {} bot; in a channel or a group chat, mention it first",
                        self.product_name
                    ),
                };
                (
                    "Microsoft Teams",
                    "incident".to_owned(),
                    "page".to_owned(),
                    Some(note),
                )
            }
        };

        let mcp: AnswerMcpServers = match &self.external_mcp {
            Some(access) => {
                let app = McpChatApp {
                    name: app_name.to_owned(),
                    ask_ai_url: ask_ai_url.clone(),
                };
                servers_for_answer(
                    access,
                    project_id,
                    may_use_servers(&request.props),
                    McpPurpose::ChatApp(app),
                )
                .await
            }
            None => AnswerMcpServers::default(),
        };
        if mcp.toolkit.is_some() {
            offered_tools.extend([LIST_MCP_TOOLS.to_owned(), CALL_MCP_TOOL.to_owned()]);
        }

        let mut system_prompt = build_system_prompt(&PromptInputs {
            now: Utc::now(),
            page_context: page_context.as_ref(),
            offered_tools: &offered_tools,
            language: None,
            timezone: None,
            permission_mode: PermissionMode::ReadOnly,
            offered_actions: &[],
            chat_app: Some(ChatAppPrompt {
                name: app_name,
                incident_command: &incident_command,
                page_command: &page_command,
                command_note: command_note.as_deref(),
                ask_ai_url: &ask_ai_url,
            }),
        });
        if let Some(mcp_instructions) = mcp
            .instructions
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            system_prompt.push_str("\n\n");
            system_prompt.push_str(mcp_instructions);
        }
        let system_prompt = match &ai_context {
            Some(activity) => activity.with_prompt(&system_prompt),
            None => system_prompt,
        };

        let mut messages = Vec::with_capacity(request.history.len() + 2);
        messages.push(LLMMessage::system(system_prompt));
        let history_start = request
            .history
            .len()
            .saturating_sub(MAX_ASSISTANT_HISTORY_TURNS);
        for turn in &request.history[history_start..] {
            let trimmed = turn.content.trim();
            if trimmed.is_empty() {
                continue;
            }
            match turn.role {
                ChatAiRole::User => messages.push(LLMMessage::user(trimmed.to_owned())),
                ChatAiRole::Assistant => {
                    messages.push(LLMMessage::assistant(trimmed.to_owned(), None));
                }
            }
        }
        messages.push(LLMMessage::user(request.question));

        // Read project run limits and cap wall-clock time at the chat app window (25 min).
        let mut limits = self.run_limits.read(&project_id.to_string(), None).await;
        let chat_window_ms = CHAT_APP_ANSWER_TIME_LIMIT_IN_MINUTES * MILLISECONDS_IN_A_MINUTE;
        if limits.max_wall_clock_ms > chat_window_ms {
            limits.max_wall_clock_ms = chat_window_ms;
            limits.time_limit_source = AIRunTimeLimitSource::ChatApp;
        }

        let mut call_context = ProjectLlmCallContext::new(project_id, feature);
        call_context.user_id = Some(request.user_id);
        // Chat questions are personal/channel-scoped; AI Log is project-wide.
        call_context.store_content_previews = false;

        let captured_refusal = Arc::new(Mutex::new(None));
        let llm_backend = Arc::new(ChatOpsLlm {
            llm: Arc::clone(&self.llm),
            context: call_context,
            refusal: Arc::clone(&captured_refusal),
        });

        let citations_log = Arc::new(Mutex::new(Vec::<(String, ChatAiCitation)>::new()));
        let viewer_tools = self
            .tools
            .for_viewer(Arc::clone(&self.service), caller_props.clone(), project_id)
            .unwrap_or_else(|| Arc::clone(&self.tools));
        let tools_backend = Arc::new(ChatOpsTools {
            project_id,
            props: caller_props,
            tools: viewer_tools,
            mcp: mcp.toolkit,
            citations: Arc::clone(&citations_log),
        });

        let mut step = AgenticStepRunRequest::new(
            project_id.to_string(),
            feature,
            messages,
            ProjectLlmBackend::request_provider_config(),
        );
        step.max_tokens = MAX_OUTPUT_TOKENS;
        step.temperature = Some(TEMPERATURE);
        step.enable_observability_toolbox = !offered_tools.is_empty();
        step.allowed_toolbox_tool_names = Some(offered_tools);
        step.inject_observability_instructions = false;
        step.run_limits = Some(limits);
        // `ChatOpsTools` already redacts and frames every tool output with `[C#]` citations.
        step.redact_tool_outputs = false;
        step.redact_output_secrets = true;
        step.step_kind_label = Some("conversation".to_owned());

        let runner = AgenticStepRunner::new(llm_backend, tools_backend)
            .with_run_limits_source(Arc::clone(&self.run_limits));

        let result = match runner.run(&step).await {
            Ok(result) => result,
            Err(error) => {
                if let Some(refusal) = captured_refusal.lock().take() {
                    return ChatAiOutcome::Refused(refusal);
                }
                if let Some(refusal) = extract_chat_refusal_message(&error.to_string()) {
                    return ChatAiOutcome::Refused(refusal);
                }
                tracing::error!(
                    %project_id,
                    feature,
                    %error,
                    "Chat AI observability assistant failed"
                );
                return ChatAiOutcome::Failed;
            }
        };

        if let Some(refusal) = captured_refusal.lock().take() {
            return ChatAiOutcome::Refused(refusal);
        }

        if !result.success && result.stop_reason.is_none() {
            if let Some(refusal) = result
                .error_message
                .as_deref()
                .and_then(extract_chat_refusal_message)
            {
                return ChatAiOutcome::Refused(refusal);
            }
            tracing::error!(
                %project_id,
                feature,
                error = result.error_message.as_deref().unwrap_or("unknown"),
                "Chat AI observability assistant did not finish"
            );
            return ChatAiOutcome::Failed;
        }

        let recorded = citations_log.lock().clone();
        let minted: HashSet<String> = recorded.iter().map(|(id, _)| id.clone()).collect();
        let citations: Vec<ChatAiCitation> =
            recorded.into_iter().map(|(_, citation)| citation).collect();
        let content_in_markdown = strip_fabricated_citation_markers(&result.content, &minted);

        ChatAiOutcome::Answered(ChatAiAnswer {
            content_in_markdown,
            citations,
            stop_note_in_markdown: result.stop_note,
        })
    }
}

/// LLM backend adapter that records explicit policy refusals (credits/daily limit/AI disabled)
/// thrown mid-run by [`ProjectLlm::execute_with_logging`].
#[derive(Debug)]
struct ChatOpsLlm {
    llm: Arc<dyn ProjectLlm>,
    context: ProjectLlmCallContext,
    refusal: Arc<Mutex<Option<String>>>,
}

#[async_trait]
impl LlmCompletionBackend for ChatOpsLlm {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let mut log_request = self.context.log_request(request);
        log_request.store_error_details = true;
        match self.llm.execute_with_logging(log_request).await {
            Ok(answer) => Ok(completion_response_of(answer)),
            Err(error) => {
                if let Some(refusal_msg) = db_error_refusal(&error) {
                    *self.refusal.lock() = Some(refusal_msg.clone());
                    return Err(LlmError::Unanswered(refusal_msg));
                }
                let message = error.to_string();
                if let Some(refusal_msg) = extract_chat_refusal_message(&message) {
                    *self.refusal.lock() = Some(refusal_msg);
                }
                Err(llm_error_of(error))
            }
        }
    }
}

/// Read-only tool executor for ChatOps that routes viewer-scoped reads, external read-only MCP
/// servers, and project-scoped observability tools while redacting outputs and minting `[C#]`
/// citations.
#[derive(Debug)]
struct ChatOpsTools {
    project_id: Uuid,
    props: InteractionProps,
    tools: Arc<dyn ObservabilityToolExecutor>,
    mcp: Option<Arc<McpRunToolkit>>,
    citations: Arc<Mutex<Vec<(String, ChatAiCitation)>>>,
}

#[async_trait]
impl ObservabilityToolExecutor for ChatOpsTools {
    async fn execute_observability_tool(
        &self,
        project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        let tool_args_value = Value::Object(arguments.clone());
        let executed = if let Some(read) = crate::incidents_tool_reads::run(
            None,
            self.project_id,
            &self.props,
            tool_name,
            &tool_args_value,
        )
        .await
        {
            read
        } else if let Some(read) =
            crate::code_reads::run(None, self.project_id, &self.props, tool_name, arguments).await
        {
            read
        } else if let Some(mcp) = self
            .mcp
            .as_ref()
            .filter(|_| McpRunToolkit::is_tool(tool_name))
        {
            Ok(mcp.execute(tool_name, arguments).await)
        } else {
            self.tools
                .execute_observability_tool(project_id, tool_name, arguments)
                .await
        };

        let outcome = match executed {
            Ok(outcome) if outcome.success => outcome,
            other => return other,
        };

        let redacted = ToolResultSerializer::redact_and_omit_embedded_data(
            &outcome.text,
            RedactionOptions::default(),
        );
        let row_count = outcome.row_count.unwrap_or(0);
        let framed = {
            let mut list = self.citations.lock();
            let citation_id = format!("C{}", list.len() + 1);
            let (fitted, _) = fit_to_frame(&redacted.text, &citation_id, row_count);
            list.push((
                citation_id.clone(),
                ChatAiCitation {
                    label: outcome
                        .details
                        .map_or_else(|| citation_label(tool_name), |details| details.label),
                    row_count: u64::try_from(row_count).unwrap_or(0),
                },
            ));
            frame(&citation_id, row_count, &fitted)
        };

        Ok(ToolExecutionOutcome {
            success: true,
            text: framed,
            row_count: Some(row_count),
            error_message: None,
            details: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_explicit_policy_refusals() {
        assert_eq!(
            extract_chat_refusal_message(AI_DISABLED_MESSAGE),
            Some(AI_DISABLED_MESSAGE.to_owned())
        );
        assert_eq!(
            extract_chat_refusal_message(PROJECT_AI_CREDITS_USED_UP_MESSAGE),
            Some(PROJECT_AI_CREDITS_USED_UP_MESSAGE.to_owned())
        );
        let token_limit = "This project has reached its daily AI token limit of 100,000 tokens. OneUptime AI starts again at midnight UTC.";
        assert_eq!(
            extract_chat_refusal_message(token_limit),
            Some(token_limit.to_owned())
        );
        let spend_limit = "This project has reached its daily AI spend limit of $5.00.";
        assert_eq!(
            extract_chat_refusal_message(spend_limit),
            Some(spend_limit.to_owned())
        );
        assert_eq!(extract_chat_refusal_message("OpenAI 502 Bad Gateway"), None);
    }

    #[test]
    fn joins_record_number_and_title_cleanly() {
        assert_eq!(
            join_record_title("INC-42", "Checkout is down"),
            "INC-42 Checkout is down"
        );
        assert_eq!(join_record_title("#7", ""), "#7");
        assert_eq!(join_record_title("", "DB slow"), "DB slow");
        assert_eq!(join_record_title("", ""), "");
    }
}

#[cfg(test)]
#[path = "chat_ops_tests.rs"]
mod coverage_tests;
