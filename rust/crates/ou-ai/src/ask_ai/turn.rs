//! One Ask AI turn, answered in the background (Node's `ChatAgentRunner.runTurn`): the
//! conversation so far and the page it is about, run through [`AgenticStepRunner`] with the
//! tools offered to the person asking, every model call through the project's AI service
//! ([`ProjectLlm`]) with the provider the conversation uses, and the answer, its run and its
//! activity written as Node writes them, so the Dashboard (which polls every 2 seconds) shows
//! each step.
//!
//! A turn ends Completed (with a note under the answer when a limit per run stopped it), as
//! Error (with what went wrong), or - when someone pressed Stop - as the cancel route left it.
//! When the model proposes actions that wait for the person ([`super::actions`]), the turn
//! pauses instead (`pauseForApproval`): its answer waits for approval with the actions on its
//! card, and its run keeps where it stands, to resume once the person decided
//! ([`resume_turn`], Node's `resumeTurn`).

mod action_gate;
mod refusals;

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::server_products::{product_off_message, ProductKey, ServerProducts};
use ou_db_pg::{DbError, InteractionProps, PgService};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::agentic::{
    citations_left_out, toolbox_result_for_model, AgenticStepRunRequest, AgenticStepRunner,
    CancellationProbe, LlmCompletionBackend, ObservabilityToolExecutor, PausedStep, ReadDetails,
    ResumedUsage, RunEnd, ToolExecutionOutcome,
};
use crate::ai_context::{AiContextActivity, AiContextRule};
use crate::code_changes::seen::{version_fingerprints, VersionFingerprints};
use crate::code_reads::CodeReadOutput;
use crate::command_reach::{is_command_tool, CommandReach};
use crate::external_mcp::toolkit::{
    servers_for_answer, AnswerMcpServers, ExternalMcpAccess, McpChanges, McpPurpose, McpRunToolkit,
};
use crate::llm::{
    is_js_white_space, LLMCompletionRequest, LLMCompletionResponse, LLMMessage, LLMToolCall,
    LlmError, StopReason, THINKING_ROOM_TOKENS,
};
use crate::project_llm_backend::{
    completion_response_of, llm_error_of, ProjectLlmBackend, ProjectLlmCallContext,
};
use crate::read_widgets::of_source;
use crate::run_limits::AiRunLimitsSource;
use crate::run_queue::Heartbeat;
use crate::run_shared::{offer_reader, RunShared};
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::setup_actions::words::Sentence;
use crate::setup_actions::workflow::{
    check_workflow_draft_text, find_workflow_components, is_workflow_read, step_fingerprints,
    CHECK_WORKFLOW_DRAFT, WORKFLOW_COMPONENTS_CITATION, WORKFLOW_DRAFT_CITATION,
};
use crate::setup_actions::{
    order_for_run, ActionOutcome, ConversationSoFar, PlannedCall, SetupAction, SetupActionContext,
};
use crate::tokens::{count, AiTokenUsageSum};
use crate::tool_answers::redact_tool_answer;
use crate::tool_frame::{fit_to_frame, frame};
use crate::toolbox::{PgClickHouseToolExecutor, ToolCallerContext, TOOL_CREATES_NOT_WIRED_MESSAGE};
use crate::workflow_draft::seen::see_workflow;
use crate::workflow_reads::{query_workflows, StepsShown, WorkflowReader, QUERY_WORKFLOWS};

use super::actions::{
    ask_ai_action, not_served_told_model, offered_actions, ActionDecision, ActionStatus,
    PermissionMode, ToolActions, DENIED_SUMMARY, DENIED_TOLD_MODEL,
};
use super::history::{
    apply_token_budget, first_title, replay, replay_shared, sanitize_generated_title,
    strip_fabricated_citation_markers, ReplayedMessage, MAX_HISTORY_MESSAGES, MAX_HISTORY_TOKENS,
    MAX_SHARED_THREAD_HISTORY_MESSAGES,
};
use super::page_context::{utf16_prefix, PageContext, RequestedPageContext};
use super::page_infrastructure::{
    attach_page_infrastructure_tools, resolve_page_infrastructure, PageInfrastructureAccess,
};
use super::prompt::{build_system_prompt, PromptInputs};
use super::records_seen::{
    extract_records_seen_from_citations, latest_records_seen, mark_from_earlier_answers,
    records_seen_in_turn, RecordSeen,
};
use super::store::{AskAiStore, FinishedAnswer, ProjectAiSettings, RunCounts, RunEvent};
use super::test_page_notes::note_test_pages;
use super::tool_choice::{self, QuestionTools};
use super::tools::{citation_label, kept_tools};
use super::turn_tracker::{spawn_tracked_turn, TrackedTurnMeta};
use action_gate::{is_mcp_change, TurnActionGate};

/// The AI Log's label for a turn's model calls (`OBSERVABILITY_CHAT_FEATURE`).
pub const OBSERVABILITY_CHAT_FEATURE: &str = "Observability Chat";
/// The AI Log's label for the model calls of a turn asked under an investigation
/// (`INVESTIGATION_THREAD_FEATURE`).
pub const INVESTIGATION_THREAD_FEATURE: &str = "AI Investigation Conversation";
/// The AI Log's label for naming a conversation (`CHAT_TITLE_FEATURE`).
pub const CHAT_TITLE_FEATURE: &str = "Chat Title";
/// The sequence a run's last event sorts at, after all its progress (`CANCEL_EVENT_SEQUENCE`).
pub const TERMINAL_EVENT_SEQUENCE: i32 = 100_000;

/// The longest answer one model call writes (`MAX_OUTPUT_TOKENS`).
const MAX_OUTPUT_TOKENS: u32 = 4_096;
/// How the model samples (`TEMPERATURE`).
const TEMPERATURE: f64 = 0.2;
/// The longest a failed model call's words are on its activity line.
const MAX_LLM_CALL_ERROR_LENGTH: usize = 400;
/// The longest a failed turn's words are on its answer and its run.
const MAX_TURN_ERROR_LENGTH: usize = 480;
/// How often a turn says it is alive while it waits (`CHAT_RUN_HEARTBEAT_INTERVAL_IN_MS`).
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(60);
/// The longest title a model writes (`TITLE_MAX_OUTPUT_TOKENS`).
const TITLE_MAX_OUTPUT_TOKENS: u32 = 100;
/// How much of the first question a title is made from (`MAX_TITLE_SOURCE_CHARS`).
const MAX_TITLE_SOURCE_CHARS: usize = 500;
/// The note under an answer the output limit still cut off after its continuations.
const TRUNCATED_ANSWER_NOTE: &str = "\n\n_[Answer truncated by the output token limit.]_";
/// The note under a partial answer stopped by the provider's content filter.
const CONTENT_FILTER_ANSWER_NOTE: &str = "\n\n_[Answer stopped by the provider's content filter.]_";
/// Error shown when a model completes with no text, actions, or widgets.
const EMPTY_ANSWER_ERROR: &str = "The model gave no answer.";
/// What the title model is told.
const TITLE_SYSTEM_PROMPT: &str = "You title conversations. Reply with ONLY a concise 3-8 word title for the conversation — no quotes, no trailing punctuation, no explanation.";
/// A failure the server keeps to itself, as the person reads it.
const SERVER_ERROR: &str = "Server Error";

/// What a turn needs from the server.
#[derive(Debug, Clone)]
pub struct TurnDeps {
    /// Ask AI's rows.
    pub store: AskAiStore,
    /// The project's AI service, every model call's way to the provider.
    pub llm: Arc<dyn ProjectLlm>,
    /// The tools that read the project's records.
    pub tools: Arc<dyn ObservabilityToolExecutor>,
    /// The project's limits per run, read when the turn starts (`AIRunLimitsReader`), with the
    /// link under an answer a project's limit stopped.
    pub run_limits: Option<Arc<dyn AiRunLimitsSource>>,
    /// What the project's own MCP servers are reached with; without it a turn uses none.
    pub external_mcp: Option<ExternalMcpAccess>,
    /// What the actions a person approves are made with; without it a turn offers none.
    pub actions: Option<ActionDeps>,
}

/// What a turn's actions are made with: the app's service, so every hook of a create runs, as
/// the person the turn answers.
#[derive(Clone)]
pub struct ActionDeps {
    /// The app's service, its hooks registered.
    pub service: Arc<PgService>,
    /// The database, for what OneUptime reads itself.
    pub pool: PgPool,
    /// Whether the server bills its projects.
    pub billing_enabled: bool,
    /// The products the server switched off.
    pub products: Option<ServerProducts>,
    /// Where the server is reached (`<protocol>://<host>`).
    pub public_origin: Option<String>,
    /// What the project's plan holds a setup to before its card is shown.
    pub plan_limits: crate::setup_actions::plan_limits::PlanLimits,
    /// Active Enterprise Edition features (gates SCIM Push Groups locks).
    pub enterprise_features: Option<Arc<dyn ou_db_pg::enterprise_features::EnterpriseFeatures>>,
}

impl std::fmt::Debug for ActionDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActionDeps")
            .field("billing_enabled", &self.billing_enabled)
            .field("products", &self.products)
            .finish_non_exhaustive()
    }
}

/// What a turn asked in the shared thread of an incident's or alert's investigation reads
/// besides the conversation (`InvestigationThreadTurnContext`). Everyone who may read the
/// incident or alert asks in it, so the turn reads everyone's messages, each question with who
/// asked it, and its conversation is named after the record, never by a model.
#[derive(Debug, Clone, Default)]
pub struct SharedThread {
    /// What the thread is about - the record, its investigation and how to work in the
    /// thread - after the system prompt; `None` when it could not be read, and the turn
    /// answers without it.
    pub instructions: Option<String>,
    /// The notes of the AI rules that investigate the record and match it, read after the
    /// project's.
    pub ai_context_rules: Vec<AiContextRule>,
    /// What the record is linked to that the person asking may view, for their commands.
    pub infrastructure: PageInfrastructureAccess,
}

/// One turn: who asked, in which conversation, and the rows it fills in.
#[derive(Debug, Clone)]
pub struct TurnRequest {
    /// The project.
    pub project_id: Uuid,
    /// Who asked.
    pub user_id: Uuid,
    /// The conversation.
    pub conversation_id: Uuid,
    /// The answer being written.
    pub assistant_message_id: Uuid,
    /// The turn's run.
    pub ai_run_id: Uuid,
    /// The provider the conversation uses, or none for the project's.
    pub llm_provider_id: Option<Uuid>,
    /// The page the question was asked on.
    pub page_context: RequestedPageContext,
    /// The language the person reads OneUptime in.
    pub language: Option<&'static str>,
    /// The person's time zone.
    pub timezone: Option<String>,
    /// The reads offered to the person: also those they may not use, which are answered with why.
    pub offered_tools: Vec<String>,
    /// The shared thread it is asked in; `None` in a person's own conversation.
    pub shared_thread: Option<SharedThread>,
    /// Whether the person may use the project's own MCP servers.
    pub may_use_mcp_servers: bool,
    /// How much the conversation may change.
    pub permission_mode: PermissionMode,
    /// The person, as the request authenticated them: what the actions are made as, and who
    /// they are checked for.
    pub props: InteractionProps,
}

impl TurnRequest {
    /// The AI Log's label for the turn's model calls.
    fn feature(&self) -> &'static str {
        if self.shared_thread.is_some() {
            INVESTIGATION_THREAD_FEATURE
        } else {
            OBSERVABILITY_CHAT_FEATURE
        }
    }
}

/// What a turn has done so far.
#[derive(Debug, Default)]
struct Tally {
    event_sequence: i32,
    counts: RunCounts,
    manifest: Option<Map<String, Value>>,
    citations: Vec<Value>,
    /// How many of the citations the model had when it last answered: what it wrote the calls
    /// of that answer with.
    citations_answered_from: usize,
    /// Those of them whose results the conversation had left out by then.
    citations_left_out: HashSet<String>,
    egress: Vec<Value>,
    last_stop_reason: Option<StopReason>,
    /// Why the turn failed, in words for the person, when a model call or a write did.
    failure: Option<String>,
    /// The actions the turn proposed, ran or refused, as its answer keeps them.
    tool_actions: ToolActions,
    /// What the turn's reads and actions left under the answer (`state.widgets`), each tied to
    /// its citation.
    widgets: Vec<Value>,
    /// Records (workflows and code files) seen in kept earlier turns of this conversation
    /// (`state.recordsSeenBeforeTurn`).
    records_seen_before_turn: Vec<RecordSeen>,
}

/// A turn being answered.
#[derive(Debug)]
struct Turn {
    deps: TurnDeps,
    request: TurnRequest,
    tally: Mutex<Tally>,
    /// Set once the run is no longer being answered (Stop, or the stale-run sweeper).
    aborted: AtomicBool,
    /// The page it is about, known before its first action runs.
    page: OnceLock<PageContext>,
}

/// A failure, in words for the person: the server's own failures stay in its log.
fn failure_text(error: &DbError) -> String {
    match error {
        DbError::Database(detail) => {
            tracing::error!(error = %detail, "an Ask AI turn failed in the database");
            SERVER_ERROR.to_string()
        }
        other => other.to_string(),
    }
}

impl Turn {
    fn counts(&self) -> RunCounts {
        self.tally.lock().counts
    }

    /// Records one activity row, next in the run's order; a failure is only logged.
    async fn emit(&self, event: RunEvent) {
        let sequence = {
            let mut tally = self.tally.lock();
            let sequence = tally.event_sequence;
            tally.event_sequence = sequence.saturating_add(1);
            sequence
        };
        self.emit_at(sequence, event).await;
    }

    async fn emit_at(&self, sequence: i32, event: RunEvent) {
        let request = &self.request;
        if let Err(error) = self
            .deps
            .store
            .append_event(
                request.project_id,
                request.ai_run_id,
                request.user_id,
                sequence,
                event,
            )
            .await
        {
            tracing::error!(ai_run_id = %request.ai_run_id, "Failed to emit AI run event: {error}");
        }
    }

    /// Notes that the run is alive, with what it has done.
    async fn heartbeat(&self) -> Result<(), DbError> {
        self.deps
            .store
            .heartbeat(self.request.ai_run_id, self.counts(), false)
            .await
            .map(|_| ())
    }

    /// The heartbeat after a tool, whose failure is only logged.
    async fn keep_alive(&self) {
        if let Err(error) = self.heartbeat().await {
            tracing::error!(ai_run_id = %self.request.ai_run_id, "AI chat heartbeat failed: {error}");
        }
    }

    /// Shows the answer's citations and actions so far, and where it stands
    /// (`persistMessageProgress`).
    async fn save_progress_as(&self, status: &str) {
        let (citations, tool_actions, widgets) = {
            let tally = self.tally.lock();
            (
                Value::Array(tally.citations.clone()),
                tally.tool_actions.to_json(),
                Value::Array(tally.widgets.clone()),
            )
        };
        if let Err(error) = self
            .deps
            .store
            .save_progress(
                self.request.assistant_message_id,
                citations,
                tool_actions,
                widgets,
                status,
            )
            .await
        {
            tracing::error!(ai_run_id = %self.request.ai_run_id, "AI chat progress was not saved: {error}");
        }
    }

    /// Shows the answer's progress while it is being written.
    async fn save_progress(&self) {
        self.save_progress_as("InProgress").await;
    }

    /// The actions this turn offers: none without what makes them.
    fn offered_actions(&self) -> Vec<crate::llm::LLMToolDefinition> {
        if self.deps.actions.is_none() {
            return Vec::new();
        }
        offered_actions(self.request.permission_mode)
    }

    /// The action of this name, when the turn offers it.
    fn offered_action(&self, name: &str) -> Option<&'static dyn SetupAction> {
        self.offered_actions()
            .iter()
            .any(|offered| offered.name == name)
            .then(|| ask_ai_action(name))
            .flatten()
    }

    /// What the model had seen of workflows and code files when it wrote its last calls, across
    /// kept earlier turns and this turn's citations (`ChatAgentRunner.getRecordsSeen`): what a
    /// call beside them reads came too late for them.
    fn current_records_seen(&self) -> Vec<RecordSeen> {
        let tally = self.tally.lock();
        let mut combined = mark_from_earlier_answers(&tally.records_seen_before_turn);
        let answered_from = tally
            .citations
            .get(..tally.citations_answered_from)
            .unwrap_or(&tally.citations);
        combined.extend(records_seen_in_turn(
            answered_from,
            &tally.citations_left_out,
        ));
        latest_records_seen(combined)
    }

    /// The infrastructure the turn may run read-only commands on, for the person asking: what a
    /// personal conversation's page is about (`ChatAgentRunner.withPageInfrastructure`), or what
    /// the record of a shared thread is linked to.
    async fn page_infrastructure(
        &self,
        page_context: Option<&PageContext>,
    ) -> PageInfrastructureAccess {
        if let Some(thread) = &self.request.shared_thread {
            return thread.infrastructure.clone();
        }
        let (Some(pc), Some(actions)) = (page_context, self.deps.actions.as_ref()) else {
            return PageInfrastructureAccess::default();
        };
        resolve_page_infrastructure(
            &actions.pool,
            &actions.service,
            self.request.project_id,
            &self.request.props,
            pc,
        )
        .await
    }

    /// What runs the turn's commands: read-only ones, on what `reach` holds. A long output is read
    /// on in with the turn's other tools.
    fn commands(&self, reach: Arc<CommandReach>) -> Option<PgClickHouseToolExecutor> {
        let actions = self.deps.actions.as_ref()?;
        let caller = ToolCallerContext {
            project_id: self.request.project_id,
            user_id: Some(self.request.user_id),
            ai_run_id: Some(self.request.ai_run_id),
            allow_mutations: false,
            shared_report_of: None,
        };
        let commands = PgClickHouseToolExecutor::new(actions.pool.clone(), None, caller)
            .with_command_reach(reach);
        Some(match self.deps.tools.run_shared() {
            Some(shared) => commands.with_run_shared(Arc::clone(shared)),
            None => commands,
        })
    }

    /// The conversation, with what this answer has read and shown so far.
    fn conversation_so_far(&self) -> ConversationSoFar {
        let tally = self.tally.lock();
        ConversationSoFar {
            id: self.request.conversation_id,
            citations: tally.citations.clone(),
            widgets: tally.widgets.clone(),
        }
    }

    /// Where the turn's actions run: the project, as the person, with the plan of the answer
    /// they were asked in.
    fn action_context(&self, planned: Vec<PlannedCall>) -> Option<SetupActionContext> {
        let deps = self.deps.actions.as_ref()?;
        let mut props = self.request.props.clone();
        props.tenant_id = Some(self.request.project_id.to_string());
        Some(SetupActionContext {
            project_id: self.request.project_id,
            conversation: Some(self.conversation_so_far()),
            props,
            service: Arc::clone(&deps.service),
            pool: deps.pool.clone(),
            language: self.request.language,
            planned,
            billing_enabled: deps.billing_enabled,
            products: deps.products.clone(),
            public_origin: deps.public_origin.clone(),
            plan_limits: deps.plan_limits.clone(),
            is_outside_chat: false,
            enterprise_features: deps.enterprise_features.clone(),
            page: self.page.get().cloned(),
            project_llm: Some(Arc::clone(&self.deps.llm)),
            records_seen: Some(self.current_records_seen()),
        })
    }

    /// Settles the page the turn is about, which its actions act from too.
    async fn settle_page(&self) -> Option<&PageContext> {
        let page = resolve_page_context(self).await?;
        Some(self.page.get_or_init(|| page))
    }
}

/// A run event of a type, with nothing else.
fn event(event_type: &'static str) -> RunEvent {
    RunEvent {
        event_type,
        ..RunEvent::default()
    }
}

/// What a model call's AI Log says it cost in tokens, as OneUptime counts them
/// (`AiTokenCount.count`).
fn tokens_of(answer: &AiLogResponse) -> u64 {
    let log = &answer.llm_log;
    let whole = |tokens: i64| u64::try_from(tokens).unwrap_or(0);
    count(&AiTokenUsageSum {
        total_tokens: whole(log.total_tokens),
        cached_input_tokens: whole(log.cached_input_tokens),
        cache_creation_tokens: whole(log.cache_creation_tokens),
        model_name: log.model_name.clone(),
    })
}

/// The start of the run's egress manifest: who answered (`AIRunEgressManifest`).
fn manifest_of(answer: &AiLogResponse) -> Map<String, Value> {
    let log = &answer.llm_log;
    let mut manifest = Map::new();
    if let Some(name) = &log.llm_provider_name {
        manifest.insert("llmProviderName".to_string(), json!(name));
    }
    if let Some(llm_type) = &log.llm_type {
        manifest.insert("llmType".to_string(), json!(llm_type));
    }
    if let Some(model) = &log.model_name {
        manifest.insert("modelName".to_string(), json!(model));
    }
    manifest.insert(
        "isGlobalProvider".to_string(),
        json!(log.is_global_provider),
    );
    manifest.insert("llmCallCount".to_string(), json!(0));
    manifest.insert("totalTokens".to_string(), json!(0));
    manifest.insert("toolDataSentToLlm".to_string(), json!([]));
    manifest
}

/// Every model call of a turn, through the project's AI service, with its activity.
#[derive(Debug)]
struct TurnLlm {
    turn: Arc<Turn>,
    context: ProjectLlmCallContext,
}

#[async_trait]
impl LlmCompletionBackend for TurnLlm {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let turn = &self.turn;
        if let Err(error) = turn.heartbeat().await {
            turn.tally.lock().failure = Some(failure_text(&error));
            return Err(llm_error_of(error));
        }
        turn.emit(event("LlmCallStarted")).await;
        let mut log_request = self.context.log_request(request);
        // Node's chat keeps what the provider said of a failure in the AI Log.
        log_request.store_error_details = true;
        let answer = match turn.deps.llm.execute_with_logging(log_request).await {
            Ok(answer) => answer,
            Err(error) => {
                let message = failure_text(&error);
                turn.emit(RunEvent {
                    event_type: "LlmCallFailed",
                    result_summary: Some(json!({
                        "errorMessage": utf16_prefix(&message, MAX_LLM_CALL_ERROR_LENGTH),
                    })),
                    ..RunEvent::default()
                })
                .await;
                turn.tally.lock().failure = Some(message);
                return Err(llm_error_of(error));
            }
        };
        {
            let mut tally = turn.tally.lock();
            tally.failure = None;
            tally.counts.llm_call_count = tally.counts.llm_call_count.saturating_add(1);
            tally.counts.total_tokens =
                tally.counts.total_tokens.saturating_add(tokens_of(&answer));
            tally.counts.total_cost_in_usd_cents = tally
                .counts
                .total_cost_in_usd_cents
                .saturating_add(answer.llm_log.cost_in_usd_cents);
            if tally.manifest.is_none() {
                tally.manifest = Some(manifest_of(&answer));
            }
            tally.last_stop_reason = answer.stop_reason;
            tally.citations_answered_from = tally.citations.len();
            tally.citations_left_out = citations_left_out(&request.messages);
        }
        turn.emit(event("LlmCallCompleted")).await;
        // A call whose arguments the model garbled is refused to it by the loop; its line in
        // the activity is written here, where the call is seen.
        let offered_tools = request
            .tools
            .as_ref()
            .is_some_and(|tools| !tools.is_empty());
        if offered_tools && answer.stop_reason != Some(StopReason::Length) {
            for call in answer.tool_calls.iter().flatten() {
                if let Some(parse_error) = &call.arguments_parse_error {
                    turn.emit(RunEvent {
                        event_type: "ToolCallFailed",
                        tool_name: Some(call.name.clone()),
                        result_summary: Some(json!({ "errorMessage": parse_error })),
                        ..RunEvent::default()
                    })
                    .await;
                }
            }
        }
        Ok(completion_response_of(answer))
    }
}

/// The tools of a turn, each call with its activity, citation and egress line.
#[derive(Debug)]
struct TurnTools {
    turn: Arc<Turn>,
    /// The project's MCP servers the person asking may use.
    mcp: Option<Arc<McpRunToolkit>>,
    /// What runs the turn's read-only commands.
    commands: Option<PgClickHouseToolExecutor>,
}

#[async_trait]
impl ObservabilityToolExecutor for TurnTools {
    async fn execute_observability_tool(
        &self,
        project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        let turn = &self.turn;
        let tool_arguments = Value::Object(arguments.clone());
        let started = self.begin(tool_name, &tool_arguments).await;
        // An action the mode runs at once: made as the person, through the app's service.
        if let Some(action) = turn.offered_action(tool_name) {
            let call_id = turn
                .tally
                .lock()
                .tool_actions
                .approved_call(tool_name, &tool_arguments);
            return Ok(self
                .run_action(action, arguments, tool_arguments, started, call_id)
                .await);
        }
        // One the person may not use reads nothing, and is answered with why.
        if let Some(refused) = self.refuse_read(tool_name, arguments, started).await {
            return Ok(refused);
        }
        // The reads a workflow is built and changed with are Ask AI's own, read as the person.
        let workflow_read = self.run_workflow_read(tool_name, arguments).await;
        let incidents_read = self.run_incidents_read(tool_name, &tool_arguments).await;
        let code_read = if incidents_read.is_none() && workflow_read.is_none() {
            self.run_code_read(tool_name, arguments).await
        } else {
            None
        };
        let mut steps_shown = None;
        let mut file_shown = None;
        let executed = if let Some((read, shown)) = workflow_read {
            steps_shown = shown;
            Ok(read)
        } else if let Some(read) = incidents_read {
            read
        } else if let Some(read) = code_read {
            read.map(|mut read| {
                file_shown = read.file.take();
                read.into_outcome()
            })
        } else {
            match self
                .mcp
                .as_ref()
                .filter(|_| McpRunToolkit::is_tool(tool_name))
            {
                Some(mcp) => Ok(mcp.execute(tool_name, arguments).await),
                None => match &self.commands {
                    Some(commands) if is_command_tool(tool_name) => {
                        commands
                            .execute_observability_tool(project_id, tool_name, arguments)
                            .await
                    }
                    _ => {
                        turn.deps
                            .tools
                            .execute_observability_tool(project_id, tool_name, arguments)
                            .await
                    }
                },
            }
        };
        let duration_in_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let outcome = match executed {
            Ok(outcome) if outcome.success => outcome,
            failed => {
                let error_message = match &failed {
                    Ok(outcome) => outcome
                        .error_message
                        .clone()
                        .filter(|message| !message.is_empty())
                        .unwrap_or_else(|| outcome.text.clone()),
                    Err(error) => error.clone(),
                };
                let summary = json!({
                    "durationInMs": duration_in_ms,
                    "errorMessage": error_message,
                });
                self.record_failure(tool_name, tool_arguments, summary)
                    .await;
                return failed;
            }
        };

        // Redacted before it is cut, so a cut never leaves half a secret; what the model is
        // shown is what the egress line counts.
        let redacted = redact_tool_answer(tool_name, &outcome.text);
        let row_count = outcome.row_count.unwrap_or(0);
        let mut record_seen = match steps_shown {
            Some(shown) => self.workflow_seen(&shown).await,
            None => None,
        };
        let file_shown = match file_shown {
            Some(file) => self.file_fingerprints().await.map(|by| (file, by)),
            None => None,
        };
        let (citation_id, framed, bytes_sent, is_truncated) = {
            let mut tally = turn.tally.lock();
            let citation_id = format!("C{}", tally.citations.len() + 1);
            let (text, is_cut) = fit_to_frame(tool_name, &redacted.text, &citation_id, row_count);
            let bytes_sent = text.len();
            let details = outcome
                .details
                .unwrap_or_else(|| ReadDetails::of(citation_label(tool_name), None));
            let is_truncated = is_cut || details.is_truncated;
            if let Some((file, fingerprints)) = file_shown {
                record_seen = file
                    .seen(&fingerprints, is_truncated)
                    .and_then(|seen| serde_json::to_value(seen).ok());
            }
            let mut citation = json!({
                "id": citation_id,
                "toolName": tool_name,
                "label": details.label,
                "queryArguments": tool_arguments,
                "rowCount": row_count,
            });
            if let Some(words) = details.words {
                citation["words"] = words;
            }
            if let Some(target) = details.target {
                citation["target"] = target;
            }
            if let Some(seen) = record_seen {
                citation["recordSeen"] = seen;
            }
            tally.citations.push(citation);
            if let Some(widget) = details.widget {
                let widget_id = format!("W{}", tally.widgets.len() + 1);
                let widget = of_source(widget, &widget_id, &citation_id);
                tally.widgets.push(widget);
            }
            tally.egress.push(json!({
                "toolName": tool_name,
                "rowCount": row_count,
                "bytesSentToLlm": bytes_sent,
                "redactionCount": redacted.redaction_count + details.redaction_count,
            }));
            let framed = frame(&citation_id, row_count, &text);
            (citation_id, framed, bytes_sent, is_truncated)
        };
        turn.emit(RunEvent {
            event_type: "ToolCallCompleted",
            tool_name: Some(tool_name.to_string()),
            tool_arguments: Some(tool_arguments),
            citation_id: Some(citation_id),
            result_summary: Some(json!({
                "rowCount": row_count,
                "durationInMs": duration_in_ms,
                "isTruncated": is_truncated,
                "bytesSentToLlm": bytes_sent,
            })),
        })
        .await;
        turn.save_progress().await;
        turn.keep_alive().await;
        Ok(ToolExecutionOutcome {
            success: true,
            text: framed,
            row_count: Some(row_count),
            error_message: None,
            details: None,
        })
    }

    fn run_shared(&self) -> Option<&Arc<RunShared>> {
        let tools = self.turn.deps.tools.run_shared();
        tools.or_else(|| self.mcp.as_ref().map(|mcp| mcp.run_shared()))
    }
}

impl TurnTools {
    /// A tool call begins (`executeToolCall`): counted, and its activity line started.
    async fn begin(&self, tool_name: &str, tool_arguments: &Value) -> Instant {
        let turn = &self.turn;
        {
            let mut tally = turn.tally.lock();
            tally.counts.tool_call_count = tally.counts.tool_call_count.saturating_add(1);
        }
        turn.emit(RunEvent {
            event_type: "ToolCallStarted",
            tool_name: Some(tool_name.to_string()),
            tool_arguments: Some(tool_arguments.clone()),
            ..RunEvent::default()
        })
        .await;
        Instant::now()
    }

    /// Setup Health or who is told, read as the person asking may see it
    /// (`SetupHealthService.getForCaller`, `WhoIsToldService.getForMonitor`), or `None` for
    /// another tool ([`crate::incidents_tool_reads`]).
    async fn run_incidents_read(
        &self,
        tool_name: &str,
        arguments: &Value,
    ) -> Option<Result<ToolExecutionOutcome, String>> {
        let request = &self.turn.request;
        let mut props = request.props.clone();
        props.tenant_id = Some(request.project_id.to_string());
        crate::incidents_tool_reads::run(None, request.project_id, &props, tool_name, arguments)
            .await
    }

    /// Connected code reads (`find_code_for_exception`, `search_code`, `read_code_file`), read as
    /// the person asking may see their repositories and exceptions ([`crate::code_reads`]), or
    /// `None` for another tool.
    async fn run_code_read(
        &self,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Option<Result<CodeReadOutput, String>> {
        let request = &self.turn.request;
        let mut props = request.props.clone();
        props.tenant_id = Some(request.project_id.to_string());
        crate::code_reads::read(None, request.project_id, &props, tool_name, arguments).await
    }

    /// Runs one of the reads a workflow is built and changed with, as the person
    /// (`AIToolbox.executeTool`), and gives the steps it showed of a saved one; `None` for
    /// another tool, and where the toolbox reads workflows because the turn makes no actions.
    /// Refused while the server has switched Workflows off.
    async fn run_workflow_read(
        &self,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Option<(ToolExecutionOutcome, Option<StepsShown>)> {
        let ctx = self.turn.action_context(Vec::new());
        let saved = ctx.as_ref().filter(|_| tool_name == QUERY_WORKFLOWS);
        if saved.is_none() && !is_workflow_read(tool_name) {
            return None;
        }
        if let Some(products) = ctx.as_ref().and_then(|ctx| ctx.products.as_ref()) {
            if let Some(off) = products.first_off(&[ProductKey::Workflows]).await {
                let message = product_off_message(off);
                let refused = ToolExecutionOutcome {
                    success: false,
                    text: format!("Not done: {message} Do not retry it, and do not offer to set it up another way. Tell the user plainly that it was not done, and who can switch it on."),
                    row_count: None,
                    error_message: Some(message),
                    details: None,
                };
                return Some((refused, None));
            }
        }
        let read = if let Some(ctx) = saved {
            let reader = WorkflowReader {
                project_id: ctx.project_id,
                service: &ctx.service,
                props: &ctx.props,
            };
            query_workflows(&reader, arguments)
                .await
                .map(|read| (read.text, read.row_count, read.details, read.steps_shown))
                .map_err(|error| failure_text(&error))
        } else if tool_name == CHECK_WORKFLOW_DRAFT {
            let read = check_workflow_draft_text(arguments);
            let details = ReadDetails::of(Sentence::plain(WORKFLOW_DRAFT_CITATION), None);
            Ok((read.text, read.row_count, details, None))
        } else {
            let details = ReadDetails::of(Sentence::plain(WORKFLOW_COMPONENTS_CITATION), None);
            find_workflow_components(arguments, ctx.as_ref())
                .await
                .map(|read| (read.text, read.row_count, details, None))
        };
        Some(match read {
            Ok((text, row_count, details, steps_shown)) => (
                ToolExecutionOutcome {
                    success: true,
                    text,
                    row_count: Some(row_count),
                    error_message: None,
                    details: Some(details),
                },
                steps_shown,
            ),
            Err(error) => (
                ToolExecutionOutcome {
                    success: false,
                    text: format!("Error executing {tool_name}: {error}. Adjust the arguments and try again, or answer with the data you already have."),
                    row_count: None,
                    error_message: Some(error),
                    details: None,
                },
                None,
            ),
        })
    }

    /// What a read showed of a workflow's steps, as the answer keeps it: what a change of them is
    /// held to before anyone approves it.
    async fn workflow_seen(&self, shown: &StepsShown) -> Option<Value> {
        let deps = self.turn.deps.actions.as_ref()?;
        let fingerprints = step_fingerprints(&deps.pool, &deps.service).await.ok()?;
        let seen = see_workflow(
            &shown.workflow_id.to_string(),
            shown.graph.as_ref(),
            shown.graph_revision,
            &fingerprints,
        );
        serde_json::to_value(seen).ok()
    }

    /// What the version of a file that a read showed is kept by; none in a turn that makes no
    /// actions, which holds no change to it. Without them the file counts as one never read.
    async fn file_fingerprints(&self) -> Option<VersionFingerprints> {
        let deps = self.turn.deps.actions.as_ref()?;
        version_fingerprints(&deps.pool, &deps.service)
            .await
            .map_err(|error| tracing::error!("Ask AI: a file's version was not kept: {error}"))
            .ok()
    }

    /// Runs a call a person approved on its card (`executeToolCall` from `runResumedTurn`), and
    /// gives what the model is shown of it; `None` when the conversation no longer offers it (its
    /// mode changed to Read-only, or this server no longer makes it), and it is not made.
    async fn run_approved(&self, call: &LLMToolCall) -> Option<String> {
        let turn = &self.turn;
        let action = turn.offered_action(&call.name);
        let may_change = turn.request.permission_mode != PermissionMode::ReadOnly;
        if action.is_none() && !(may_change && is_mcp_change(&call.name)) {
            return None;
        }
        turn.tally
            .lock()
            .tool_actions
            .set_status(&call.id, ActionStatus::Approved, None);
        let arguments = Value::Object(call.arguments.clone());
        let started = self.begin(&call.name, &arguments).await;
        let id = Some(call.id.clone());
        let outcome = match action {
            Some(action) => {
                self.run_action(action, &call.arguments, arguments, started, id)
                    .await
            }
            None => {
                let made = self.make_mcp_change(&call.arguments).await;
                self.record_action(&call.name, arguments, started, id, made)
                    .await
            }
        };
        Some(toolbox_result_for_model(&call.name, outcome))
    }

    /// Runs one of the turn's actions (`executeToolCall` of a mutation): made as the person,
    /// with the toolbox's gates asked again, and recorded.
    async fn run_action(
        &self,
        action: &'static dyn SetupAction,
        arguments: &Map<String, Value>,
        tool_arguments: Value,
        started: Instant,
        call_id: Option<String>,
    ) -> ToolExecutionOutcome {
        let tool_name = action.name();
        let outcome = match self.turn.action_context(Vec::new()) {
            Some(ctx) => crate::setup_actions::execute(action, arguments, &ctx).await,
            None => ActionOutcome::refused(
                format!("Error executing {tool_name}: {TOOL_CREATES_NOT_WIRED_MESSAGE}. Answer with the data you already have."),
                TOOL_CREATES_NOT_WIRED_MESSAGE.to_string(),
                None,
            ),
        };
        self.record_action(tool_name, tool_arguments, started, call_id, outcome)
            .await
    }

    /// Records what a call that changes something came to: what it made cited under the answer
    /// and its action `call_id` marked Executed, or its failure said and its action marked
    /// Failed. Gives what the model is shown.
    async fn record_action(
        &self,
        tool_name: &str,
        tool_arguments: Value,
        started: Instant,
        call_id: Option<String>,
        outcome: ActionOutcome,
    ) -> ToolExecutionOutcome {
        let turn = &self.turn;
        let duration_in_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let Some(result) = outcome.result.clone() else {
            let error_message = outcome
                .error_message
                .clone()
                .unwrap_or_else(|| outcome.text_for_llm.clone());
            if let Some(id) = &call_id {
                turn.tally.lock().tool_actions.set_status(
                    id,
                    ActionStatus::Failed,
                    Some(&error_message),
                );
            }
            let mut summary = json!({
                "durationInMs": duration_in_ms,
                "errorMessage": error_message,
                "isAction": true,
            });
            if let Some(refusal) = outcome.refusal {
                summary["refusal"] = json!(refusal.as_str());
            }
            self.record_failure(tool_name, tool_arguments, summary)
                .await;
            return ToolExecutionOutcome {
                success: false,
                text: outcome.text_for_llm,
                row_count: None,
                error_message: Some(error_message),
                details: None,
            };
        };
        let label = result.citation.english();
        let redacted = redact_tool_answer(tool_name, &result.text_for_llm);
        let row_count = result.row_count;
        // One record is kept as itself, several as a list.
        let record_seen = match result.record_seen.as_deref() {
            None | Some([]) => None,
            Some([seen]) => serde_json::to_value(seen).ok(),
            Some(seen) => serde_json::to_value(seen).ok(),
        };
        let (citation_id, framed, bytes_sent, is_truncated) = {
            let mut tally = turn.tally.lock();
            let citation_id = format!("C{}", tally.citations.len() + 1);
            let (text, is_truncated) =
                fit_to_frame(tool_name, &redacted.text, &citation_id, row_count);
            let bytes_sent = text.len();
            let mut citation = json!({
                "id": citation_id,
                "toolName": tool_name,
                "label": label,
                "words": result.citation.to_json(),
                "queryArguments": tool_arguments,
                "rowCount": row_count,
            });
            if let Some(target) = &result.citation_target {
                citation["target"] = target.clone();
            }
            if let Some(seen) = record_seen {
                citation["recordSeen"] = seen;
            }
            tally.citations.push(citation);
            tally.egress.push(json!({
                "toolName": tool_name,
                "rowCount": row_count,
                "bytesSentToLlm": bytes_sent,
                "redactionCount": redacted.redaction_count,
            }));
            // The card it left, tied to its citation (`widget.citationId`).
            let widget_id = result.card.as_ref().map(|card| {
                let widget_id = format!("W{}", tally.widgets.len() + 1);
                tally.widgets.push(card.to_widget(&widget_id, &citation_id));
                widget_id
            });
            if let Some(id) = &call_id {
                tally
                    .tool_actions
                    .set_status(id, ActionStatus::Executed, Some(&label));
                if let Some(widget_id) = &widget_id {
                    tally.tool_actions.set_widget(id, widget_id);
                }
            }
            let framed = frame(&citation_id, row_count, &text);
            (citation_id, framed, bytes_sent, is_truncated)
        };
        turn.emit(RunEvent {
            event_type: "ToolCallCompleted",
            tool_name: Some(tool_name.to_string()),
            tool_arguments: Some(tool_arguments),
            citation_id: Some(citation_id),
            result_summary: Some(json!({
                "rowCount": row_count,
                "durationInMs": duration_in_ms,
                "isTruncated": is_truncated,
                "bytesSentToLlm": bytes_sent,
            })),
        })
        .await;
        turn.save_progress().await;
        turn.keep_alive().await;
        ToolExecutionOutcome {
            success: true,
            text: framed,
            row_count: Some(row_count),
            error_message: None,
            details: None,
        }
    }
}

/// Whether the turn was stopped (`isRunCancelled`): its run Cancelled, or no longer being
/// answered as the heartbeat found it.
#[derive(Debug)]
struct TurnCancellation {
    turn: Arc<Turn>,
}

#[async_trait]
impl CancellationProbe for TurnCancellation {
    async fn is_cancelled(&self) -> Result<bool, String> {
        if self.turn.aborted.load(Ordering::SeqCst) {
            return Ok(true);
        }
        self.turn
            .deps
            .store
            .run_status(self.turn.request.ai_run_id)
            .await
            .map(|status| status.as_deref() == Some("Cancelled"))
            .map_err(|error| error.to_string())
    }
}

/// The page a turn is about (`resolvePageContext`): the one the question was asked on, kept on
/// the conversation for the questions after it; else the one the conversation keeps. A failure
/// here leaves the turn with what the question carried.
async fn resolve_page_context(turn: &Turn) -> Option<PageContext> {
    let store = &turn.deps.store;
    let id = turn.request.conversation_id;
    let persisted = || async {
        store
            .conversation_page_context(id)
            .await
            .map(|value| value.as_ref().and_then(PageContext::sanitize))
    };
    match &turn.request.page_context {
        RequestedPageContext::Detach => {
            if let Err(error) = store.set_conversation_page_context(id, None).await {
                tracing::error!("Failed to resolve AI chat page context: {error}");
            }
            None
        }
        RequestedPageContext::Keep => persisted().await.unwrap_or_else(|error| {
            tracing::error!("Failed to resolve AI chat page context: {error}");
            None
        }),
        RequestedPageContext::Set(context) => {
            match persisted().await {
                Ok(kept) => {
                    if kept.as_ref().map(PageContext::identity) != Some(context.identity()) {
                        if let Err(error) = store
                            .set_conversation_page_context(id, Some(context.to_json()))
                            .await
                        {
                            tracing::error!("Failed to resolve AI chat page context: {error}");
                        }
                    }
                }
                Err(error) => tracing::error!("Failed to resolve AI chat page context: {error}"),
            }
            Some(context.clone())
        }
    }
}

/// The messages a turn starts from (`buildInitialMessages`): the system prompt with the
/// project's AI context first, a note when earlier messages were left out, then the
/// conversation so far, the question last.
async fn initial_messages(
    turn: &Turn,
    page_context: Option<&PageContext>,
    ai_context: Option<&AiContextActivity>,
    offered_tools: &[String],
    page_infra_instructions: Option<&str>,
    mcp_instructions: Option<&str>,
) -> Result<Vec<LLMMessage>, DbError> {
    let request = &turn.request;
    let (reader, limit) = match &request.shared_thread {
        Some(_) => (None, MAX_SHARED_THREAD_HISTORY_MESSAGES),
        None => (Some(request.user_id), MAX_HISTORY_MESSAGES),
    };
    let (mut history, total) = turn
        .deps
        .store
        .history(request.project_id, request.conversation_id, reader, limit)
        .await?;
    note_test_pages(&request.props, request.project_id, &mut history).await;
    let fetched = history.len();
    let replayer = if request.shared_thread.is_some() {
        replay_shared
    } else {
        replay
    };
    let mut replayable: Vec<ReplayedMessage> = Vec::new();
    let mut records_seen_by_entry: Vec<Vec<RecordSeen>> = Vec::new();
    for message in history.iter().rev() {
        if let Some(entry) = replayer(message) {
            replayable.push(entry);
            records_seen_by_entry.push(extract_records_seen_from_citations(&message.citations));
        }
    }
    let (kept, budget_dropped) = apply_token_budget(replayable, MAX_HISTORY_TOKENS);
    turn.tally.lock().records_seen_before_turn = latest_records_seen(
        records_seen_by_entry
            .into_iter()
            .skip(budget_dropped)
            .flatten()
            .collect(),
    );
    let dropped = usize::try_from(total)
        .unwrap_or(0)
        .saturating_sub(fetched)
        .saturating_add(budget_dropped);
    let offered_actions: Vec<String> = turn
        .offered_actions()
        .into_iter()
        .map(|action| action.name)
        .collect();
    let mut prompt = build_system_prompt(&PromptInputs {
        now: Utc::now(),
        page_context,
        offered_tools,
        language: request.language,
        timezone: request.timezone.as_deref(),
        permission_mode: request.permission_mode,
        offered_actions: &offered_actions,
        chat_app: None,
    });
    let more_tools = tool_choice::instructions(
        offered_tools
            .iter()
            .chain(&offered_actions)
            .map(String::as_str),
    );
    let thread_instructions = request
        .shared_thread
        .as_ref()
        .and_then(|thread| thread.instructions.as_deref());
    for instructions in [
        more_tools.as_deref(),
        thread_instructions,
        page_infra_instructions,
        mcp_instructions,
    ]
    .into_iter()
    .flatten()
    {
        prompt.push_str("\n\n");
        prompt.push_str(instructions);
    }
    let system = match ai_context {
        Some(activity) => activity.with_prompt(&prompt),
        None => prompt,
    };
    let mut messages = vec![LLMMessage::system(system)];
    if dropped > 0 {
        messages.push(LLMMessage::user(format!(
            "[Note: {dropped} earlier messages in this conversation were omitted for length.]"
        )));
    }
    messages.extend(kept.into_iter().map(|entry| {
        if entry.is_user {
            LLMMessage::user(entry.content)
        } else {
            LLMMessage::assistant(entry.content, None)
        }
    }));
    Ok(messages)
}

/// How a turn's loop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnEnd {
    /// Its answer and run are Completed.
    Answered,
    /// It waits for the person to decide the actions it proposed.
    Paused,
    /// Someone else finished it first (Stop, or the stale-run sweeper).
    TakenByOthers,
}

/// Answers the turn: what it starts from, then its loop ([`run_loop`]); the failure in words
/// when it fails.
async fn answer(turn: &Arc<Turn>) -> Result<TurnEnd, String> {
    let request = &turn.request;
    let store = &turn.deps.store;
    turn.emit(event("RunStarted")).await;

    // A project whose AI context cannot be read is answered without it.
    let settings = store
        .project_ai_settings(request.project_id)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(project_id = %request.project_id, "AI: could not read the project's AI settings; running with the defaults: {error}");
            ProjectAiSettings::default()
        });
    let rules = request
        .shared_thread
        .as_ref()
        .map_or(&[][..], |thread| thread.ai_context_rules.as_slice());
    let ai_context = AiContextActivity::compose(settings.ai_context.as_deref(), rules);
    if let Some(activity) = &ai_context {
        turn.emit(RunEvent {
            event_type: "ProgressLog",
            result_summary: Some(activity.event_summary()),
            ..RunEvent::default()
        })
        .await;
    }
    let page_context = turn.settle_page().await;
    let page_infra = turn.page_infrastructure(page_context).await;
    let mcp = answer_mcp_servers(turn).await;
    let offered_tools = turn_tool_names(turn, &mcp, &page_infra);
    let messages = initial_messages(
        turn,
        page_context,
        ai_context.as_ref(),
        &offered_tools,
        page_infra.instructions.as_deref(),
        mcp.instructions.as_deref(),
    )
    .await
    .map_err(|error| failure_text(&error))?;
    let reach = page_infra.reach;
    run_loop(turn, messages, offered_tools, mcp.toolkit, reach, None).await
}

/// The project's own MCP servers, for the person asking: their tools that only read, and what
/// the person may change through the others.
async fn answer_mcp_servers(turn: &Turn) -> AnswerMcpServers {
    let request = &turn.request;
    let Some(access) = &turn.deps.external_mcp else {
        return AnswerMcpServers::default();
    };
    let access = access.clone().for_ai_run(Some(request.ai_run_id));
    let changes = McpChanges::of(
        &request.props,
        request.project_id,
        request.permission_mode == PermissionMode::ReadOnly,
    );
    servers_for_answer(
        &access,
        request.project_id,
        request.may_use_mcp_servers,
        McpPurpose::Chat(changes),
        turn.deps.tools.run_shared(),
    )
    .await
}

/// The tools beside its actions which the turn offers: those that read, then page
/// infrastructure command tools for personal conversations, then the MCP servers', and what
/// reads on in their long answers.
fn turn_tool_names(
    turn: &Turn,
    mcp: &AnswerMcpServers,
    page_infra: &PageInfrastructureAccess,
) -> Vec<String> {
    let mut offered_tools = turn.request.offered_tools.clone();
    attach_page_infrastructure_tools(&mut offered_tools, page_infra);
    if let Some(toolkit) = &mcp.toolkit {
        offered_tools.extend(toolkit.chat_tools().into_iter().map(|tool| tool.name));
    }
    offer_reader(&mut offered_tools);
    offered_tools
}

/// The turn's loop (`runAgentLoop`), from `messages`: model calls and tool calls until it
/// answers, a limit stops it, someone stops it, or it pauses for the person's approval; a turn
/// resumed after an approval goes on from what it had counted (`resumed`).
async fn run_loop(
    turn: &Arc<Turn>,
    messages: Vec<LLMMessage>,
    mut offered_tools: Vec<String>,
    mcp: Option<Arc<McpRunToolkit>>,
    reach: Arc<CommandReach>,
    resumed: Option<ResumedUsage>,
) -> Result<TurnEnd, String> {
    let request = &turn.request;
    let store = &turn.deps.store;
    // The MCP servers' tools are offered as the toolkit describes them, naming the servers.
    let mcp_tools = mcp.as_ref().map_or_else(Vec::new, |mcp| mcp.chat_tools());
    offered_tools.retain(|name| !mcp_tools.iter().any(|tool| tool.name == *name));
    let mut step = AgenticStepRunRequest::new(
        request.project_id.to_string(),
        request.feature(),
        messages,
        ProjectLlmBackend::request_provider_config(),
    );
    step.max_tokens = MAX_OUTPUT_TOKENS;
    step.temperature = Some(TEMPERATURE);
    step.enable_observability_toolbox = !offered_tools.is_empty();
    step.allowed_toolbox_tool_names = Some(offered_tools);
    step.toolbox_definitions = reach.definitions();
    step.inject_observability_instructions = false;
    step.is_cancelled = Some(Arc::new(TurnCancellation {
        turn: Arc::clone(turn),
    }));
    step.step_kind_label = Some("conversation".to_string());
    // The actions the conversation's mode offers, each call decided before it runs.
    step.action_tools = turn.offered_actions();
    step.action_tools.extend(mcp_tools);
    step.action_gate = Some(Arc::new(TurnActionGate {
        turn: Arc::clone(turn),
        mcp: mcp.clone(),
    }));
    step.tool_chooser = Some(Arc::new(QuestionTools::new(
        turn.page.get().cloned(),
        kept_tools(&request.props, request.project_id),
    )));
    step.resumed_usage = resumed;
    step.run_end = RunEnd::WithAnswer;

    let mut context = ProjectLlmCallContext::new(request.project_id, request.feature());
    context.user_id = Some(request.user_id);
    context.ai_run_id = Some(request.ai_run_id);
    context.llm_provider_id = request.llm_provider_id;
    // Conversations are personal; the AI Log is readable by the whole project.
    context.store_content_previews = false;
    context.conversation_id = Some(request.conversation_id.to_string());
    let mut runner = AgenticStepRunner::new(
        Arc::new(TurnLlm {
            turn: Arc::clone(turn),
            context,
        }),
        Arc::new(TurnTools {
            turn: Arc::clone(turn),
            mcp,
            commands: turn.commands(reach),
        }),
    );
    // The project's limits per run, read as every run's are when it starts.
    if let Some(source) = &turn.deps.run_limits {
        runner = runner.with_run_limits_source(Arc::clone(source));
    }
    let result = match runner.run(&step).await {
        Ok(result) => result,
        Err(error) => {
            return Err(turn
                .tally
                .lock()
                .failure
                .take()
                .unwrap_or_else(|| error.to_string()))
        }
    };
    // Stop wrote the answer and the run already: nothing more is written.
    if result.cancelled {
        return Ok(TurnEnd::TakenByOthers);
    }
    if let Some(paused) = result.paused {
        return pause(turn, paused, result.tool_call_count).await;
    }
    if !result.has_ended() {
        return Err(result
            .error_message
            .unwrap_or_else(|| "The answer could not be finished.".to_string()));
    }

    let (mut counts, manifest, citations, egress, last_stop_reason, tool_actions, widgets) = {
        let tally = turn.tally.lock();
        (
            tally.counts,
            tally.manifest.clone(),
            tally.citations.clone(),
            tally.egress.clone(),
            tally.last_stop_reason,
            tally.tool_actions.to_json(),
            Value::Array(tally.widgets.clone()),
        )
    };
    // The loop also counts the calls it refused before they reached a tool.
    counts.tool_call_count = counts.tool_call_count.max(result.tool_call_count);
    let minted: HashSet<String> = citations
        .iter()
        .filter_map(|citation| citation.get("id").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    let mut content = strip_fabricated_citation_markers(&result.content, &minted);
    if last_stop_reason == Some(StopReason::Length) {
        content.push_str(TRUNCATED_ANSWER_NOTE);
    } else if last_stop_reason == Some(StopReason::ContentFilter) {
        if content.trim_matches(is_js_white_space).is_empty() {
            content = CONTENT_FILTER_ANSWER_NOTE.trim().to_string();
        } else {
            content.push_str(CONTENT_FILTER_ANSWER_NOTE);
        }
    }
    if result.stop_reason.is_some() {
        let note = result.stop_note.clone().unwrap_or_default();
        content = if content.trim_matches(is_js_white_space).is_empty() {
            note
        } else {
            format!("{content}\n\n{note}")
        };
        turn.emit(RunEvent {
            event_type: "ProgressLog",
            result_summary: Some(json!({
                "message": result.stop_note_text.clone().unwrap_or_default(),
                "severity": "Warning",
            })),
            ..RunEvent::default()
        })
        .await;
    }
    let has_actions = tool_actions
        .as_array()
        .is_some_and(|items| !items.is_empty());
    let has_widgets = widgets.as_array().is_some_and(|items| !items.is_empty());
    if content.trim_matches(is_js_white_space).is_empty() && !has_actions && !has_widgets {
        return Err(EMPTY_ANSWER_ERROR.to_string());
    }
    let manifest = manifest.map(|mut manifest| {
        manifest.insert("llmCallCount".to_string(), json!(counts.llm_call_count));
        manifest.insert("totalTokens".to_string(), json!(counts.total_tokens));
        manifest.insert("toolDataSentToLlm".to_string(), Value::Array(egress));
        Value::Object(manifest)
    });

    let answer = FinishedAnswer {
        content,
        citations: Value::Array(citations),
        tool_actions,
        widgets,
    };
    let completed = store
        .complete_answer(
            request.assistant_message_id,
            &answer,
            request.ai_run_id,
            counts,
            manifest,
        )
        .await
        .map_err(|error| failure_text(&error))?;
    // Zero: the run is no longer this turn's (Stop, or the stale-run sweeper, finished it).
    if completed == 0 {
        return Ok(TurnEnd::TakenByOthers);
    }
    turn.emit(event("RunCompleted")).await;
    store
        .touch_conversation(request.conversation_id)
        .await
        .map_err(|error| failure_text(&error))?;
    Ok(TurnEnd::Answered)
}

/// The keys of a run's paused state (`AIRunPausedState`).
const PAUSED_MESSAGES: &str = "messages";
const PAUSED_PENDING_CALLS: &str = "pendingToolCalls";

/// Pauses the turn until its person decides the actions it proposed (`pauseForApproval`): the
/// answer waits for approval with its actions, and the run keeps where it stands - the
/// conversation, the calls that wait, what it counted, its citations and actions - to resume.
async fn pause(
    turn: &Arc<Turn>,
    paused: PausedStep,
    loop_tool_calls: u64,
) -> Result<TurnEnd, String> {
    let request = &turn.request;
    turn.save_progress_as("WaitingForApproval").await;
    let pending = paused.pending_calls.len();
    let (counts, paused_state, sequence) = {
        let mut tally = turn.tally.lock();
        tally.counts.tool_call_count = tally.counts.tool_call_count.max(loop_tool_calls);
        // The sequence the approval request is written at, so the resumed turn's activity
        // goes on after it.
        let sequence = tally.event_sequence;
        tally.event_sequence = sequence.saturating_add(1);
        let counts = tally.counts;
        let state = json!({
            PAUSED_MESSAGES: paused.messages,
            PAUSED_PENDING_CALLS: paused.pending_calls,
            "llmCallCount": counts.llm_call_count,
            "toolCallCount": counts.tool_call_count,
            "totalTokens": counts.total_tokens,
            "totalCostInUSDCents": counts.total_cost_in_usd_cents,
            "eventSequence": tally.event_sequence,
            "citations": tally.citations,
            "widgets": tally.widgets,
            "toolActions": tally.tool_actions.to_json(),
            "egressToolEntries": tally.egress,
            "startedAtMs": Utc::now().timestamp_millis(),
            "recordsSeenBeforeTurn": tally.records_seen_before_turn,
        });
        (counts, state, sequence)
    };
    let paused_runs = turn
        .deps
        .store
        .pause_run(request.ai_run_id, paused_state, counts)
        .await
        .map_err(|error| failure_text(&error))?;
    // Zero: Stop, or the stale-run sweeper, finished the run first.
    if paused_runs == 0 {
        return Ok(TurnEnd::TakenByOthers);
    }
    turn.emit_at(
        sequence,
        RunEvent {
            event_type: "ApprovalRequested",
            result_summary: Some(json!({
                "errorMessage": format!("{pending} action(s) awaiting your approval"),
            })),
            ..RunEvent::default()
        },
    )
    .await;
    Ok(TurnEnd::Paused)
}

/// What a paused run kept, read back to resume it.
#[derive(Debug)]
struct PausedTurn {
    messages: Vec<LLMMessage>,
    pending_calls: Vec<LLMToolCall>,
    resumed: ResumedUsage,
}

/// The paused state a run kept, restored into the turn's tally (`executeResume`); `None` when
/// it cannot be read.
fn restore_paused(turn: &Turn, state: &Value) -> Option<PausedTurn> {
    let messages: Vec<LLMMessage> =
        serde_json::from_value(state.get(PAUSED_MESSAGES)?.clone()).ok()?;
    let pending_calls: Vec<LLMToolCall> =
        serde_json::from_value(state.get(PAUSED_PENDING_CALLS)?.clone()).ok()?;
    let count = |key: &str| state.get(key).and_then(Value::as_u64).unwrap_or(0);
    let list = |key: &str| {
        state
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let mut tally = turn.tally.lock();
    tally.counts = RunCounts {
        llm_call_count: count("llmCallCount"),
        tool_call_count: count("toolCallCount"),
        total_tokens: count("totalTokens"),
        total_cost_in_usd_cents: state
            .get("totalCostInUSDCents")
            .and_then(Value::as_i64)
            .unwrap_or(0),
    };
    tally.event_sequence = state
        .get("eventSequence")
        .and_then(Value::as_i64)
        .and_then(|sequence| i32::try_from(sequence).ok())
        .unwrap_or(0);
    tally.citations = list("citations");
    tally.citations_answered_from = tally.citations.len();
    tally.citations_left_out = citations_left_out(&messages);
    tally.widgets = list("widgets");
    tally.egress = list("egressToolEntries");
    tally.tool_actions = ToolActions::from_json(state.get("toolActions"));
    tally.records_seen_before_turn = state
        .get("recordsSeenBeforeTurn")
        .and_then(|v| serde_json::from_value::<Vec<RecordSeen>>(v.clone()).ok())
        .unwrap_or_default();
    Some(PausedTurn {
        messages,
        pending_calls,
        resumed: ResumedUsage {
            llm_call_count: tally.counts.llm_call_count,
            tool_call_count: tally.counts.tool_call_count,
            token_count: tally.counts.total_tokens,
        },
    })
}

/// Resumes a turn that paused for approval (`executeResume` and `runResumedTurn`): only a run
/// that still waits, taken so that two decisions made at once never both run its actions; the
/// person's decisions applied - the approved actions run as the person who approved them, in
/// their plan's order, the others denied - then its loop goes on where it left off.
async fn resume(turn: &Arc<Turn>, decisions: &[ActionDecision]) -> Result<TurnEnd, String> {
    let request = &turn.request;
    let store = &turn.deps.store;
    let Some((status, state)) = store
        .paused_run(request.ai_run_id)
        .await
        .map_err(|error| failure_text(&error))?
    else {
        return Ok(TurnEnd::TakenByOthers);
    };
    // Only a run that still waits can be resumed: anything else is a stale or second decision.
    if status != "WaitingForApproval" {
        return Ok(TurnEnd::TakenByOthers);
    }
    let paused = state
        .as_ref()
        .and_then(|state| restore_paused(turn, state))
        .ok_or_else(|| "Could not resume the turn: its saved state was missing.".to_string())?;
    if store
        .claim_paused_run(request.ai_run_id)
        .await
        .map_err(|error| failure_text(&error))?
        == 0
    {
        return Ok(TurnEnd::TakenByOthers);
    }
    store
        .resume_message(request.assistant_message_id)
        .await
        .map_err(|error| failure_text(&error))?;

    // Tools are never kept: they are built again, for whoever decided.
    let page_context = turn.settle_page().await;
    let mcp = answer_mcp_servers(turn).await;
    let tools = TurnTools {
        turn: Arc::clone(turn),
        mcp: mcp.toolkit.clone(),
        commands: None,
    };
    let cancellation = TurnCancellation {
        turn: Arc::clone(turn),
    };
    let mut results: Vec<(String, String)> = Vec::with_capacity(paused.pending_calls.len());
    for call in order_for_run(paused.pending_calls.clone(), |call| call.name.as_str()) {
        // Stop took the run while its actions ran: it wrote the answer and the run.
        if cancellation.is_cancelled().await.unwrap_or(false) {
            return Ok(TurnEnd::TakenByOthers);
        }
        let approved = decisions
            .iter()
            .any(|decision| decision.tool_call_id == call.id && decision.approved);
        let decided = |event_type: &'static str| RunEvent {
            event_type,
            tool_name: Some(call.name.clone()),
            tool_arguments: Some(Value::Object(call.arguments.clone())),
            ..RunEvent::default()
        };
        let text = if !approved {
            turn.tally.lock().tool_actions.set_status(
                &call.id,
                ActionStatus::Denied,
                Some(DENIED_SUMMARY),
            );
            turn.emit(decided("ActionDenied")).await;
            DENIED_TOLD_MODEL.to_string()
        } else if let Some(text) = tools.run_approved(&call).await {
            // Only an action that ran is an executed one.
            if turn.tally.lock().tool_actions.status_of(&call.id)
                == Some(ActionStatus::Executed.as_str())
            {
                turn.emit(decided("ActionExecuted")).await;
            }
            text
        } else {
            let text = not_served_told_model(&call.name);
            turn.tally
                .lock()
                .tool_actions
                .set_status(&call.id, ActionStatus::Failed, Some(&text));
            text
        };
        results.push((call.id.clone(), text));
    }
    // The results go back to the model in the order it asked for the calls.
    let mut messages = paused.messages;
    for call in &paused.pending_calls {
        if let Some((_, text)) = results.iter().find(|(id, _)| *id == call.id) {
            messages.push(LLMMessage::tool(call.id.clone(), text.clone()));
        }
    }
    turn.save_progress().await;
    let page_infra = turn.page_infrastructure(page_context).await;
    let offered_tools = turn_tool_names(turn, &mcp, &page_infra);
    run_loop(
        turn,
        messages,
        offered_tools,
        mcp.toolkit,
        page_infra.reach,
        Some(paused.resumed),
    )
    .await
}

/// Fails a turn still in flight (`finalizeWithError`): its answer and run say why, and its
/// activity ends, unless someone else finished the run first.
async fn finalize_with_error(turn: &Turn, message: &str) {
    let request = &turn.request;
    let store = &turn.deps.store;
    let cut = utf16_prefix(message, MAX_TURN_ERROR_LENGTH);
    if let Err(error) = store.fail_message(request.assistant_message_id, &cut).await {
        tracing::error!(ai_run_id = %request.ai_run_id, "AI chat turn error finalization failed: {error}");
    }
    let failed = store
        .fail_run(request.ai_run_id, &cut)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(ai_run_id = %request.ai_run_id, "AI chat turn error finalization failed: {error}");
            0
        });
    if failed > 0 {
        turn.emit_at(
            TERMINAL_EVENT_SEQUENCE,
            RunEvent {
                event_type: "RunFailed",
                result_summary: Some(json!({ "errorMessage": cut })),
                ..RunEvent::default()
            },
        )
        .await;
    }
}

/// Names the conversation after its first exchange (`generateConversationTitleIfFirstExchange`):
/// a few words from the provider's fast model; a title that comes back unusable keeps the old,
/// and so does a conversation a person renamed by then.
async fn generate_title(turn: &Turn) -> Result<(), DbError> {
    let request = &turn.request;
    let store = &turn.deps.store;
    if store.completed_messages(request.conversation_id).await? > 2 {
        return Ok(());
    }
    let first = store
        .first_question(request.conversation_id)
        .await?
        .unwrap_or_default();
    let source = utf16_prefix(&first, MAX_TITLE_SOURCE_CHARS);
    let source = source.trim_matches(is_js_white_space);
    if source.is_empty() {
        return Ok(());
    }
    let title_request = |max_tokens: u32| {
        let mut ask = AiLogRequest::new(
            request.project_id,
            CHAT_TITLE_FEATURE,
            vec![
                LLMMessage::system(TITLE_SYSTEM_PROMPT),
                LLMMessage::user(format!(
                    "Title a conversation that starts with this user message:\n\n{source}"
                )),
            ],
        );
        ask.user_id = Some(request.user_id);
        ask.ai_run_id = Some(request.ai_run_id);
        ask.conversation_id = Some(request.conversation_id.to_string());
        ask.llm_provider_id = request.llm_provider_id;
        ask.use_fast_model = true;
        ask.max_tokens = Some(max_tokens);
        ask.temperature = Some(TEMPERATURE);
        ask.store_content_previews = false;
        ask
    };
    let llm = &turn.deps.llm;
    let mut reply = llm
        .execute_with_logging(title_request(TITLE_MAX_OUTPUT_TOKENS))
        .await?;
    // A reasoning model may spend the tight cap thinking: once more, with room to think.
    if reply.stop_reason == Some(StopReason::Length) && reply.reasoning.is_some() {
        reply = llm
            .execute_with_logging(title_request(
                TITLE_MAX_OUTPUT_TOKENS + THINKING_ROOM_TOKENS,
            ))
            .await?;
    }
    if matches!(
        reply.stop_reason,
        Some(StopReason::Length | StopReason::ContentFilter)
    ) {
        return Ok(());
    }
    let title = sanitize_generated_title(&reply.content);
    if title.is_empty() {
        return Ok(());
    }
    store
        .name_conversation(request.conversation_id, &first_title(&first), &title)
        .await
}

/// Says the run is alive every minute while the turn runs (`startPeriodicHeartbeat`); once the
/// run is no longer being answered, the turn is told to stop.
fn start_periodic_heartbeat(turn: Arc<Turn>) -> Heartbeat {
    Heartbeat::start(async move {
        let mut interval = tokio::time::interval(HEARTBEAT_INTERVAL);
        // The first tick is at once: the run was just created.
        interval.tick().await;
        loop {
            interval.tick().await;
            if turn.aborted.load(Ordering::SeqCst) {
                return;
            }
            match turn
                .deps
                .store
                .heartbeat(turn.request.ai_run_id, turn.counts(), true)
                .await
            {
                Ok(0) => {
                    turn.aborted.store(true, Ordering::SeqCst);
                    return;
                }
                Ok(_) => {}
                Err(error) => tracing::error!("AI chat periodic heartbeat failed: {error}"),
            }
        }
    })
}

/// Runs one turn to its end (`runTurn`); it never fails: what goes wrong is written on the
/// answer and its run.
pub async fn run_turn(deps: TurnDeps, request: TurnRequest) {
    let turn = Arc::new(Turn {
        deps,
        request,
        tally: Mutex::new(Tally::default()),
        aborted: AtomicBool::new(false),
        page: OnceLock::new(),
    });
    let heartbeat = start_periodic_heartbeat(Arc::clone(&turn));
    let outcome = answer(&turn).await;
    drop(heartbeat);
    end_turn(&turn, outcome).await;
}

/// What a turn does once its loop ended: a person's first exchange titled, a failure written
/// on the answer and its run.
async fn end_turn(turn: &Turn, outcome: Result<TurnEnd, String>) {
    match outcome {
        // A shared thread is named after its incident or alert, never by a model.
        Ok(TurnEnd::Answered) if turn.request.shared_thread.is_some() => {}
        Ok(TurnEnd::Answered) => {
            if let Err(error) = generate_title(turn).await {
                tracing::error!(ai_run_id = %turn.request.ai_run_id, "AI chat title generation failed: {error}");
            }
        }
        Ok(TurnEnd::Paused | TurnEnd::TakenByOthers) => {}
        Err(message) => {
            tracing::error!(ai_run_id = %turn.request.ai_run_id, "AI chat turn failed: {message}");
            finalize_with_error(turn, &message).await;
        }
    }
}

/// Starts a turn in the background; the route answers at once. Tracked for graceful shutdown.
pub fn spawn_turn(deps: TurnDeps, request: TurnRequest) {
    let meta = TrackedTurnMeta {
        store: deps.store.clone(),
        ai_run_id: request.ai_run_id,
        assistant_message_id: request.assistant_message_id,
    };
    spawn_tracked_turn(meta, run_turn(deps, request));
}

/// Resumes a turn that paused for approval with the person's `decisions` (Node's
/// `resumeTurn`); it never fails: what goes wrong is written on the answer and its run.
pub async fn resume_turn(deps: TurnDeps, request: TurnRequest, decisions: Vec<ActionDecision>) {
    let turn = Arc::new(Turn {
        deps,
        request,
        tally: Mutex::new(Tally::default()),
        aborted: AtomicBool::new(false),
        page: OnceLock::new(),
    });
    let heartbeat = start_periodic_heartbeat(Arc::clone(&turn));
    let outcome = resume(&turn, &decisions).await;
    drop(heartbeat);
    end_turn(&turn, outcome).await;
}

/// Resumes a paused turn in the background; the route answers at once. Tracked for graceful
/// shutdown.
pub fn spawn_resume(deps: TurnDeps, request: TurnRequest, decisions: Vec<ActionDecision>) {
    let meta = TrackedTurnMeta {
        store: deps.store.clone(),
        ai_run_id: request.ai_run_id,
        assistant_message_id: request.assistant_message_id,
    };
    spawn_tracked_turn(meta, resume_turn(deps, request, decisions));
}

#[cfg(test)]
#[path = "turn_tests.rs"]
mod coverage_tests;
