//! Live OneUptime AI responder for Slack and Microsoft Teams ChatOps (`#15091`).
//!
//! Mirrors Node's `ObservabilityAssistant.answerQuestion`, `WorkspaceAiContext`,
//! `WorkspacePageAbout.findChannelRecord`, and `WorkspaceAiRefusal`:
//! - Enforces project AI kill switch, daily AI limits, and AI credits before acknowledging and
//!   mid-run;
//! - Tells the model whose channel a question is asked in, read under the asking member's real
//!   `InteractionProps` (private records they cannot read are never revealed);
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
    ChatAiSurface,
};
use ou_notifications::installation_brand;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::agentic::{
    AgenticStepRunRequest, AgenticStepRunner, LlmCompletionBackend, ObservabilityToolExecutor,
    RunEnd, ToolExecutionOutcome,
};
use crate::ai_context::AiContextActivity;
use crate::ask_ai::actions::PermissionMode;
use crate::ask_ai::history::strip_fabricated_citation_markers;
use crate::ask_ai::page_context::PageContext;
use crate::ask_ai::prompt::{build_system_prompt, ChatAppPrompt, PromptInputs};
use crate::ask_ai::tools::{
    citation_label, offered_tool_names, refused_read, ASK_AI_WORKFLOW_READS,
};
use crate::external_mcp::toolkit::{
    may_use_servers, servers_for_answer, AnswerMcpServers, ExternalMcpAccess, McpChatApp,
    McpPurpose, McpRunToolkit,
};
use crate::governance::{
    AIRunTimeLimitSource, AI_DISABLED_MESSAGE, CHAT_APP_ANSWER_TIME_LIMIT_IN_MINUTES,
};
use crate::llm::{LLMCompletionRequest, LLMCompletionResponse, LLMMessage, LlmError};
use crate::project_llm_backend::{
    completion_response_of, llm_error_of, ProjectLlmBackend, ProjectLlmCallContext,
};
use crate::run_limits::AiRunLimitsSource;
use crate::run_shared::{offer_reader, RunShared};
use crate::service::{ProjectLlm, PROJECT_AI_CREDITS_USED_UP_MESSAGE};
use crate::tool_answers::redact_tool_answer;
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
}

impl std::fmt::Debug for LiveChatAiAnswerer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveChatAiAnswerer")
            .field("has_clickhouse", &self.has_clickhouse)
            .field("has_external_mcp", &self.external_mcp.is_some())
            .field("dashboard_url", &self.dashboard_url)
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

    /// The record a chat channel was made for, as Ask AI opened on its page knows it
    /// (`WorkspaceAiContext.getChannelRecord`): read under the caller's `props`, so that one they
    /// may not read is not named. The question is then answered as if asked anywhere else.
    async fn resolve_channel_record(
        &self,
        project_id: Uuid,
        channel_id: Option<&str>,
        props: &InteractionProps,
    ) -> Option<PageContext> {
        let channel_id = channel_id.map(str::trim).filter(|id| !id.is_empty())?;
        let found = newest_record_of(&self.pool, project_id, channel_id).await;
        let (record, record_id) = found.unwrap_or_else(|error| {
            tracing::warn!(%project_id, %error, "Could not look up the record of a chat channel.");
            None
        })?;
        let mut caller_props = props.clone();
        caller_props.tenant_id = Some(project_id.to_string());
        let numbers = record
            .number
            .map(|number| (format!("{number}WithPrefix"), number));
        let mut select = Map::new();
        select.insert("_id".to_owned(), Value::Bool(true));
        select.insert(record.title.to_owned(), Value::Bool(true));
        if let Some((with_prefix, number)) = &numbers {
            select.insert(with_prefix.clone(), Value::Bool(true));
            select.insert((*number).to_owned(), Value::Bool(true));
        }
        let table = find_table(record.table)?;
        let row = self
            .service
            .find_one_by_id(table, record_id, Some(&select), &caller_props)
            .await
            .unwrap_or_else(|error| {
                tracing::debug!(%project_id, %error, "The record of a chat channel was not read.");
                None
            })?;
        let number = numbers
            .map(|(with_prefix, number)| {
                record_number_label(row.get(&with_prefix), row.get(number))
            })
            .unwrap_or_default();
        let title = row
            .get(record.title)
            .and_then(Value::as_str)
            .unwrap_or_default();
        let entity_title = join_record_title(&number, title);
        Some(PageContext {
            kind: record.page.to_owned(),
            entity_id: Some(record_id.to_string()),
            entity_title: (!entity_title.is_empty()).then_some(entity_title),
            resource_type: None,
            subresource: None,
            page: None,
        })
    }
}

/// A kind of record that has channels of its own, where "this" means the record.
#[derive(Debug)]
struct ChannelRecord {
    table: &'static str,
    /// Its page, as Ask AI knows it.
    page: &'static str,
    title: &'static str,
    /// Its number, where it has one. Whoever knows it by a prefix reads it in the column of that
    /// name with "WithPrefix".
    number: Option<&'static str>,
}

static CHANNEL_RECORDS: [ChannelRecord; 5] = [
    ChannelRecord {
        table: "Incident",
        page: "Incident",
        title: "title",
        number: Some("incidentNumber"),
    },
    ChannelRecord {
        table: "Alert",
        page: "Alert",
        title: "title",
        number: Some("alertNumber"),
    },
    ChannelRecord {
        table: "ScheduledMaintenance",
        page: "ScheduledMaintenanceEvent",
        title: "title",
        number: Some("scheduledMaintenanceNumber"),
    },
    ChannelRecord {
        table: "Monitor",
        page: "Monitor",
        title: "name",
        number: None,
    },
    ChannelRecord {
        table: "OnCallDutyPolicy",
        page: "OnCallPolicy",
        title: "name",
        number: None,
    },
];

/// The newest record that a channel is one of the own channels of. Of two made at once it is the
/// one whose kind comes first.
async fn newest_record_of(
    pool: &PgPool,
    project_id: Uuid,
    channel_id: &str,
) -> Result<Option<(&'static ChannelRecord, Uuid)>, sqlx::Error> {
    let of_kinds: Vec<String> = CHANNEL_RECORDS
        .iter()
        .enumerate()
        .map(|(kind, record)| {
            format!(
                r#"SELECT {kind} AS "kind", "_id", "createdAt" FROM "{}"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                     AND "postUpdatesToWorkspaceChannels" @> $2"#,
                record.table
            )
        })
        .collect();
    let newest = format!(
        r#"{} ORDER BY "createdAt" DESC, "kind" LIMIT 1"#,
        of_kinds.join(" UNION ALL ")
    );
    let found: Option<(i32, Uuid, DateTime<Utc>)> = sqlx::query_as(sqlx::AssertSqlSafe(newest))
        .bind(project_id)
        .bind(json!([{ "id": channel_id }]))
        .fetch_optional(pool)
        .await?;
    Ok(found.and_then(|(kind, id, _)| {
        let record = CHANNEL_RECORDS.get(usize::try_from(kind).ok()?)?;
        Some((record, id))
    }))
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

        // The read-only tools (excluding workflow builder reads).
        let mut offered_tools: Vec<String> = offered_tool_names(self.has_clickhouse)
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
                let brand = installation_brand();
                let product = brand.name();
                let note = match bot_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                {
                    Some(bot) => format!(
                        "typed to the {product} bot; in a channel or a group chat, mention @{bot} first"
                    ),
                    None => format!(
                        "typed to the {product} bot; in a channel or a group chat, mention it first"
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
                    None,
                )
                .await
            }
            None => AnswerMcpServers::default(),
        };
        let server_tools = mcp
            .toolkit
            .as_ref()
            .map_or_else(Vec::new, |toolkit| toolkit.tools());
        offered_tools.extend(server_tools.iter().map(|tool| tool.name.clone()));
        offer_reader(&mut offered_tools);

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
        step.toolbox_definitions = server_tools;
        step.inject_observability_instructions = false;
        step.run_limits = Some(limits);
        step.run_end = RunEnd::WithAnswer;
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

        if !result.has_ended() {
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
        // One the person may not use reads nothing, and is answered with why.
        if let Some((refused, _)) = refused_read(&self.props, self.project_id, tool_name, arguments)
        {
            return Ok(refused);
        }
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

        let redacted = redact_tool_answer(tool_name, &outcome.text);
        let row_count = outcome.row_count.unwrap_or(0);
        let framed = {
            let mut list = self.citations.lock();
            let citation_id = format!("C{}", list.len() + 1);
            let (fitted, _) = fit_to_frame(tool_name, &redacted.text, &citation_id, row_count);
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

    fn run_shared(&self) -> Option<&Arc<RunShared>> {
        self.mcp.as_ref().map(|mcp| mcp.run_shared())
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
