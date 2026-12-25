//! Asking OneUptime AI under an incident's or alert's investigation (Node's
//! `AIInvestigationConversationAPI`, `InvestigationThreadService` and `InvestigationThread`,
//! #14462):
//!
//! - `POST /ai-investigation/conversation/send-message`: a responder's question, answered in
//!   the background by Ask AI's engine ([`crate::ask_ai`]) in the record's one shared thread;
//! - `POST /ai-investigation/conversation/cancel-run`: the answer in flight stopped;
//! - `POST /ai-investigation/conversation/respond-to-approval`: a responder's decisions on the
//!   actions an answer proposed, which resume it, the approved actions made as that responder.
//!
//! The thread is a conversation of the incident or alert and of no one person: everyone who
//! may read the record reads it and asks in it. Each route checks that the person asking may
//! read the record, in the project of their request, and only then touches the thread as the
//! server. What the model is offered to read is what that person may read.
//!
//! Every turn is told, from current data, what the record is, what its investigation found,
//! and the notes of the AI rules that investigate it ([`thread_context`]). A question runs in
//! the mode its asker chose, Auto-run by default, so operational actions (acknowledge, resolve,
//! notes, paging, runbooks, investigations) and setup actions are offered under the responder's
//! permissions and mode, alongside viewer-authorized read-only cluster and infrastructure
//! command tools (`list_command_targets`, `run_kubectl`, `run_infrastructure_command`) when
//! connected AI agents are accessible to the asking responder.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::{DbError, InteractionProps, PgService, PlanType};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::ai_rules::{ai_context_rules, RuleEntity};
use crate::ask_ai::actions::{decisions_of, pending_action_ids, ActionDecision, PermissionMode};
use crate::ask_ai::history::without_citation_markers;
use crate::ask_ai::page_context::{utf16_prefix, PageContext, RequestedPageContext};
use crate::ask_ai::prompt::{requested_reader_language, requested_timezone};
use crate::ask_ai::routes::{cancel_active_run, turn_deps_for_run, NEEDS_AI_SERVICE};
use crate::ask_ai::store::AskAiStore;
use crate::ask_ai::tools::offered_tool_names;
use crate::ask_ai::turn::{resume_turn, run_turn, SharedThread, TurnDeps, TurnRequest};
use crate::external_mcp::toolkit::may_use_servers;
use crate::governance::AI_DISABLED_MESSAGE;
use crate::investigation_card::{
    assert_subject_readable, bad_data, database, latest_run, posted_report,
    refuse_while_product_off, subject_of_body, viewer, CardError, SubjectKind, TenantCheck, Viewer,
};
use crate::llm::is_js_white_space;
use crate::pipelines::AiState;
use crate::prompt_text::{field, MAX_PROMPT_FIELD_LENGTH};
use crate::provider_test::READ_ONLY_CREDENTIAL_MESSAGE;
use crate::run_shared::READ_ON_IN_OUTPUTS;
use crate::store::provider_for_chat;
use crate::toolbox::ai_resource_type_table;
use crate::AiError;

/// The mode a question runs in when its asker chose none (`DEFAULT_THREAD_PERMISSION_MODE`):
/// the box exists to let responders get things done, always within the asker's own permissions.
const DEFAULT_THREAD_PERMISSION_MODE: PermissionMode = PermissionMode::AutoRun;

/// The longest question a responder may ask (`MAX_THREAD_MESSAGE_LENGTH`), in UTF-16 units.
const MAX_THREAD_MESSAGE_LENGTH: usize = 8_000;
/// How much of the investigation's report a turn is shown (`MAX_THREAD_REPORT_CHARS`).
const MAX_THREAD_REPORT_CHARS: usize = 24_000;
/// The longest name a thread is given.
const MAX_THREAD_TITLE_LENGTH: usize = 90;
/// The longest title the page context keeps of the record.
const MAX_ENTITY_TITLE_LENGTH: usize = 200;

/// Who asks, about which incident or alert, with the read check on it passed
/// (`resolveInvestigationConversationRequest`), refused before that while the record's product
/// or Ask AI is switched off on the server.
async fn thread_request(
    state: &AiState,
    headers: &HeaderMap,
    body: &Map<String, Value>,
) -> Result<(Viewer, SubjectKind, Uuid, PgPool, Arc<PgService>), CardError> {
    refuse_while_product_off(state, body, true).await?;
    let viewer = viewer(state, headers, body, TenantCheck::ScopedMember).await?;
    if viewer.props.is_read_only_credential {
        return Err(CardError::Ai(AiError::Forbidden(
            READ_ONLY_CREDENTIAL_MESSAGE.to_string(),
        )));
    }
    let (kind, subject_id) = subject_of_body(body)?;
    let (pool, service) = database(state)?;
    assert_subject_readable(&service, kind, subject_id, &viewer).await?;
    Ok((viewer, kind, subject_id, pool, service))
}

/// Refused, up front, when OneUptime AI cannot answer (`assertAiAvailable`): the plan, an
/// unpaid subscription, the project's AI switch, and no provider to ask.
async fn assert_ai_available(
    state: &AiState,
    store: &AskAiStore,
    viewer: &Viewer,
) -> Result<(), CardError> {
    if state.is_billing_enabled() {
        if viewer
            .props
            .current_plan
            .is_some_and(|plan| !plan.satisfies(PlanType::Growth))
        {
            return Err(DbError::PaymentRequired(
                "Please upgrade your plan to Growth to talk to OneUptime AI.".to_string(),
            )
            .into());
        }
        if viewer.props.is_subscription_unpaid {
            return Err(DbError::PaymentRequired(
                "Your subscription is unpaid. Please update your payment method to talk to OneUptime AI."
                    .to_string(),
            )
            .into());
        }
    }
    if store.project_enable_ai(viewer.tenant).await? == Some(Some(false)) {
        return Err(bad_data(AI_DISABLED_MESSAGE));
    }
    if let Some(providers) = &state.llm_provider_store {
        if provider_for_chat(providers.as_ref(), viewer.tenant, None)
            .await?
            .is_none()
        {
            return Err(bad_data("No AI model is set up for this project yet. Add one in Project Settings → AI → LLM Providers, then ask again."));
        }
    }
    Ok(())
}

/// `POST /ai-investigation/conversation/send-message`: a responder's question or request
/// (`InvestigationThreadService.sendMessage`): the thread, made on the first one, the run and
/// both messages, then the answer in the background, which the box follows by polling the
/// thread.
pub async fn investigation_conversation_send_message(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    let (viewer, kind, subject_id, pool, service) = thread_request(&state, &headers, &body).await?;
    let content = body
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| bad_data("content is required."))?
        .trim_matches(is_js_white_space);
    if content.is_empty() {
        return Err(bad_data("Please type a question or a request."));
    }
    if content.encode_utf16().count() > MAX_THREAD_MESSAGE_LENGTH {
        return Err(bad_data(format!(
            "That message is too long. Keep it under {MAX_THREAD_MESSAGE_LENGTH} characters."
        )));
    }
    let store = AskAiStore::new(pool.clone());
    let llm = state
        .project_llm_service()
        .ok_or_else(|| DbError::ServiceUnavailable(NEEDS_AI_SERVICE.to_string()))?;
    assert_ai_available(&state, &store, &viewer).await?;

    let record = RecordDetails::load(&pool, viewer.tenant, kind, subject_id).await?;
    let title = format!("{}: {}", record.label, record.title);
    let conversation = store
        .find_or_create_thread(
            viewer.tenant,
            kind.thread_subject(subject_id),
            &utf16_prefix(&title, MAX_THREAD_TITLE_LENGTH),
        )
        .await?;

    // One answer at a time: a second question waits for the first.
    match store.busy_run_status(conversation.id).await?.as_deref() {
        None => {}
        Some("WaitingForApproval") => {
            return Err(bad_data("OneUptime AI is waiting for someone to approve or deny an action in this thread. Decide on it (or stop it) before asking something new."));
        }
        Some(_) => {
            return Err(bad_data("OneUptime AI is still answering a question in this thread. Ask again as soon as it finishes, or stop it."));
        }
    }
    let ai_run_id = store
        .create_chat_run(viewer.tenant, viewer.user_id, conversation.id)
        .await?;
    // Two responders pressing Send together both pass the check above: whoever's run is not
    // the oldest one being answered ends it, and is told to wait.
    let running = store.oldest_running_runs(conversation.id).await?;
    if running.len() > 1 && running.first() != Some(&ai_run_id) {
        store
            .cancel_raced_run(
                ai_run_id,
                "Cancelled: another question was already being answered in this thread.",
            )
            .await?;
        return Err(bad_data("OneUptime AI just started answering someone else's question in this thread. Ask again as soon as it finishes."));
    }
    let user_message_id = store
        .create_message(
            viewer.tenant,
            conversation.id,
            viewer.user_id,
            "User",
            "Completed",
            Some(content),
            None,
        )
        .await?;
    // The asker's too, so the answer is attributed to the question it answers.
    let assistant_message_id = store
        .create_message(
            viewer.tenant,
            conversation.id,
            viewer.user_id,
            "Assistant",
            "InProgress",
            None,
            Some(ai_run_id),
        )
        .await?;
    store.touch_conversation(conversation.id).await?;

    let deps = turn_deps_for_run(
        &state,
        store,
        llm,
        (&viewer.props, viewer.tenant),
        Some(ai_run_id),
    );
    let permission_mode = match body.get("permissionMode").and_then(Value::as_str) {
        Some(mode @ ("AskForApproval" | "AutoRun" | "ReadOnly")) => {
            PermissionMode::parse(Some(mode))
        }
        _ => DEFAULT_THREAD_PERMISSION_MODE,
    };
    let turn = TurnRequest {
        project_id: viewer.tenant,
        user_id: viewer.user_id,
        conversation_id: conversation.id,
        assistant_message_id,
        ai_run_id,
        llm_provider_id: conversation.llm_provider_id,
        page_context: RequestedPageContext::Keep,
        language: requested_reader_language(body.get("language")),
        timezone: requested_timezone(body.get("timezone")),
        offered_tools: offered_tool_names(&viewer.props, state.reads_telemetry()),
        shared_thread: Some(SharedThread::default()),
        may_use_mcp_servers: may_use_servers(&viewer.props),
        permission_mode,
        props: viewer.props.clone(),
    };
    ou_runtime::requests::spawn(answer_in_thread(
        deps, turn, pool, service, kind, subject_id, None,
    ));

    Ok(Json(json!({
        "conversationId": conversation.id.to_string(),
        "userMessageId": user_message_id.to_string(),
        "assistantMessageId": assistant_message_id.to_string(),
        "aiRunId": ai_run_id.to_string(),
    })))
}

/// `POST /ai-investigation/conversation/cancel-run`: the answer in flight stopped, by anyone
/// who may read the record (`InvestigationThreadService.cancelRun`).
pub async fn investigation_conversation_cancel_run(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    let (viewer, kind, subject_id, pool, _service) =
        thread_request(&state, &headers, &body).await?;
    let store = AskAiStore::new(pool);
    let thread = store
        .find_thread(viewer.tenant, kind.thread_subject(subject_id))
        .await?;
    let cancelled = match thread {
        Some(thread) => cancel_active_run(&store, viewer.tenant, thread.id, viewer.user_id).await?,
        None => None,
    };
    let (ai_run_id, cancelled) =
        cancelled.ok_or_else(|| bad_data("OneUptime AI is not answering anything."))?;
    Ok(Json(json!({
        "aiRunId": ai_run_id.to_string(),
        "cancelled": cancelled,
    })))
}

/// `POST /ai-investigation/conversation/respond-to-approval`, with Node's checks
/// (`InvestigationThreadService.respondToApproval`): anyone who may read the record decides,
/// and the approved actions run with the DECIDER's own permissions - the person who pressed
/// Approve is the one acting - in the language they read.
pub async fn investigation_conversation_respond_to_approval(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, CardError> {
    let (viewer, kind, subject_id, pool, service) = thread_request(&state, &headers, &body).await?;
    let message_id = body
        .get("assistantMessageId")
        .and_then(Value::as_str)
        .map(|id| id.trim_matches(is_js_white_space))
        .filter(|id| !id.is_empty())
        .ok_or_else(|| bad_data("assistantMessageId is required."))?;
    let message_id = Uuid::parse_str(message_id)
        .ok()
        .filter(|_| crate::investigation_report::is_uuid(message_id))
        .ok_or_else(|| bad_data(crate::investigation_report::invalid_id_message(message_id)))?;
    let store = AskAiStore::new(pool.clone());
    let thread = store
        .find_thread(viewer.tenant, kind.thread_subject(subject_id))
        .await?
        .ok_or_else(|| bad_data("This conversation has no messages yet."))?;
    let message = store
        .find_message(viewer.tenant, message_id, None)
        .await?
        .filter(|message| message.conversation_id == thread.id)
        .ok_or_else(|| bad_data("Message not found in this conversation."))?;
    const NO_LONGER_WAITING: &str = "This answer is no longer waiting for approval.";
    let ai_run_id = message
        .ai_run_id
        .filter(|_| message.status == "WaitingForApproval")
        .ok_or_else(|| bad_data(NO_LONGER_WAITING))?;
    let pending = pending_action_ids(&message.tool_actions);
    if pending.is_empty() {
        return Err(bad_data(
            "There are no actions waiting for approval on this answer.",
        ));
    }
    let decisions = decisions_of(&body, &pending)
        .ok_or_else(|| bad_data("Provide either a `decisions` array or an `approved` boolean."))?;
    if store.run_status(ai_run_id).await?.as_deref() != Some("WaitingForApproval") {
        return Err(bad_data(NO_LONGER_WAITING));
    }
    let llm = state
        .project_llm_service()
        .ok_or_else(|| DbError::ServiceUnavailable(NEEDS_AI_SERVICE.to_string()))?;
    let deps = turn_deps_for_run(
        &state,
        store,
        llm,
        (&viewer.props, viewer.tenant),
        Some(ai_run_id),
    );
    let turn = TurnRequest {
        project_id: viewer.tenant,
        user_id: viewer.user_id,
        conversation_id: thread.id,
        assistant_message_id: message.id,
        ai_run_id,
        llm_provider_id: thread.llm_provider_id,
        page_context: RequestedPageContext::Keep,
        language: requested_reader_language(body.get("language")),
        timezone: requested_timezone(body.get("timezone")),
        offered_tools: offered_tool_names(&viewer.props, state.reads_telemetry()),
        shared_thread: Some(SharedThread::default()),
        may_use_mcp_servers: may_use_servers(&viewer.props),
        // Only a turn that asks for approval ever pauses.
        permission_mode: PermissionMode::AskForApproval,
        props: viewer.props.clone(),
    };
    ou_runtime::requests::spawn(answer_in_thread(
        deps,
        turn,
        pool,
        service,
        kind,
        subject_id,
        Some(decisions),
    ));
    Ok(Json(json!({
        "assistantMessageId": message.id.to_string(),
        "aiRunId": ai_run_id.to_string(),
    })))
}

/// Connected read-only cluster/infrastructure command targets the asking viewer may reach
/// (`ChatInfrastructureAccess` / `InvestigationThread.buildTurnContext`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ThreadCommandAccess {
    has_cluster_access: bool,
    has_infrastructure_access: bool,
    some_out_of_view: bool,
}

const INFRASTRUCTURE_OUT_OF_VIEW_SECTION: &str = "# Infrastructure out of view\nSome of the infrastructure linked to this conversation is left out of it because the person asking may not view it in OneUptime, so you cannot run commands on it for them. If they ask about it, tell them so, and that someone who may view it can ask instead.";

async fn filter_viewer_readable_ids(
    service: &PgService,
    props: &InteractionProps,
    project_id: Uuid,
    table_name: &str,
    ids: &[Uuid],
) -> HashSet<Uuid> {
    if ids.is_empty() {
        return HashSet::new();
    }
    if props.is_root || props.is_master_admin {
        return ids.iter().copied().collect();
    }
    let Some(table) = ou_db_pg::find_table(table_name) else {
        return HashSet::new();
    };
    let mut scoped = props.clone();
    scoped.tenant_id = Some(project_id.to_string());
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert(
        "_id".to_string(),
        json!({
            "_type": "Includes",
            "value": ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        }),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    match service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            u32::try_from(ids.len()).unwrap_or(u32::MAX).max(1),
            &scoped,
            false,
        )
        .await
    {
        Ok(found) => found
            .rows
            .iter()
            .filter_map(|row| {
                row.get("_id")
                    .and_then(|v| {
                        v.as_str()
                            .or_else(|| v.get("value").and_then(Value::as_str))
                    })
                    .and_then(|s| Uuid::parse_str(s).ok())
            })
            .collect(),
        Err(_) => HashSet::new(),
    }
}

async fn resolve_thread_command_access(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    viewer_props: &InteractionProps,
) -> ThreadCommandAccess {
    let alive_cutoff = Utc::now() - ChronoDuration::minutes(5);
    let cluster_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT c."_id"
             FROM "KubernetesAiAgent" a
             INNER JOIN "KubernetesCluster" c
               ON c."_id" = a."kubernetesClusterId" AND c."deletedAt" IS NULL
            WHERE a."projectId" = $1 AND a."deletedAt" IS NULL
              AND a."connectionStatus" = 'connected'
              AND (a."lastAliveAt" IS NULL OR a."lastAliveAt" >= $2)"#,
    )
    .bind(project_id)
    .bind(alive_cutoff)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let resource_rows: Vec<(Option<String>, Uuid)> = sqlx::query_as(
        r#"SELECT "resourceType", "resourceId"
             FROM "ResourceAiAgent"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
              AND "connectionStatus" = 'connected'
              AND ("lastAliveAt" IS NULL OR "lastAliveAt" >= $2)"#,
    )
    .bind(project_id)
    .bind(alive_cutoff)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let readable_clusters = filter_viewer_readable_ids(
        service,
        viewer_props,
        project_id,
        "KubernetesCluster",
        &cluster_ids,
    )
    .await;

    let mut by_table: HashMap<&'static str, Vec<Uuid>> = HashMap::new();
    let mut total_resources = 0usize;
    for (rt, rid) in &resource_rows {
        total_resources += 1;
        if let Some(table) = rt.as_deref().and_then(ai_resource_type_table) {
            by_table.entry(table).or_default().push(*rid);
        }
    }
    let mut readable_resources_count = 0usize;
    for (table, ids) in by_table {
        readable_resources_count +=
            filter_viewer_readable_ids(service, viewer_props, project_id, table, &ids)
                .await
                .len();
    }

    let some_out_of_view =
        readable_clusters.len() < cluster_ids.len() || readable_resources_count < total_resources;
    ThreadCommandAccess {
        has_cluster_access: !readable_clusters.is_empty(),
        has_infrastructure_access: readable_resources_count > 0,
        some_out_of_view,
    }
}

fn attach_command_tools(offered: &mut Vec<String>, access: ThreadCommandAccess) {
    let mut push_unique = |name: &str| {
        if !offered.iter().any(|existing| existing == name) {
            offered.push(name.to_string());
        }
    };
    if access.has_cluster_access || access.has_infrastructure_access {
        push_unique("list_command_targets");
    }
    if access.has_cluster_access {
        push_unique("run_kubectl");
    }
    if access.has_infrastructure_access {
        push_unique("run_infrastructure_command");
    }
}

/// Runs a turn of the thread with what it is about, read now, so a responder who asks after
/// the report landed gets an AI that knows it; with `decisions`, resumes the turn that paused
/// for them.
async fn answer_in_thread(
    deps: TurnDeps,
    mut turn: TurnRequest,
    pool: PgPool,
    service: Arc<PgService>,
    kind: SubjectKind,
    subject_id: Uuid,
    decisions: Option<Vec<ActionDecision>>,
) {
    let command_access =
        resolve_thread_command_access(&pool, &service, turn.project_id, &turn.props).await;
    attach_command_tools(&mut turn.offered_tools, command_access);

    match thread_context(&pool, turn.project_id, kind, subject_id, command_access).await {
        Ok((shared_thread, page_context)) => {
            turn.shared_thread = Some(shared_thread);
            turn.page_context = RequestedPageContext::Set(page_context);
        }
        Err(error) => {
            // Answered without it: the AI can still read everything itself.
            tracing::error!(%subject_id, "AI: could not build the investigation thread's context; answering without it: {error:?}");
        }
    }
    match decisions {
        Some(decisions) => resume_turn(deps, turn, decisions).await,
        None => run_turn(deps, turn).await,
    }
}

/// What a turn of the thread is told besides the conversation
/// (`InvestigationThread.buildTurnContext`), and the page it is about.
async fn thread_context(
    pool: &PgPool,
    project_id: Uuid,
    kind: SubjectKind,
    subject_id: Uuid,
    command_access: ThreadCommandAccess,
) -> Result<(SharedThread, PageContext), CardError> {
    let record = RecordDetails::load(pool, project_id, kind, subject_id).await?;
    let latest = match LatestInvestigation::load(pool, project_id, kind, subject_id).await {
        Ok(latest) => latest,
        Err(error) => {
            tracing::error!(%subject_id, "AI: could not read the latest investigation; the thread continues without it: {error:?}");
            LatestInvestigation::default()
        }
    };
    let entity = match kind {
        SubjectKind::Incident => RuleEntity::Incident,
        SubjectKind::Alert => RuleEntity::Alert,
    };
    let mut sections = vec![
        thread_instructions(
            &record,
            kind,
            command_access.has_cluster_access,
            command_access.has_infrastructure_access,
        ),
        record.summary.clone(),
        investigation_section(&latest, kind.name()),
    ];
    if command_access.some_out_of_view {
        sections.push(INFRASTRUCTURE_OUT_OF_VIEW_SECTION.to_string());
    }
    let instructions = sections.join("\n\n");
    Ok((
        SharedThread {
            instructions: Some(instructions),
            ai_context_rules: ai_context_rules(pool, project_id, entity, subject_id).await,
        },
        record.page_context,
    ))
}

/// A time as the server writes it (`OneUptimeDate.getDateAsFormattedString`): in English, on
/// the server's clock - UTC, 24 hours - with its zone, "Nov 5, 2025, 05:14 UTC".
fn formatted_date(at: DateTime<Utc>) -> String {
    at.format("%b %-d, %Y, %H:%M UTC").to_string()
}

/// What the thread is about (`InvestigationThreadSubjectDetails`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordDetails {
    /// "Incident INC-42", "Alert #7", or just "Incident" when it has no number.
    label: String,
    title: String,
    /// The record, as the prompt describes it.
    summary: String,
    page_context: PageContext,
}

/// One incident or alert, as its row and its relations hold it.
#[derive(Debug, Clone, Default)]
struct RecordRow {
    title: Option<String>,
    description: Option<String>,
    number: Option<i64>,
    number_with_prefix: Option<String>,
    started_at: Option<DateTime<Utc>>,
    root_cause: Option<String>,
    severity: Option<String>,
    state: Option<String>,
    monitors: Vec<String>,
    labels: Vec<String>,
}

impl RecordDetails {
    /// The incident or alert, read as the server: the caller checked who asks.
    async fn load(
        pool: &PgPool,
        project_id: Uuid,
        kind: SubjectKind,
        id: Uuid,
    ) -> Result<Self, CardError> {
        let sql = match kind {
            SubjectKind::Incident => {
                r#"SELECT r."title", r."description", r."incidentNumber"::bigint AS "number",
                          r."incidentNumberWithPrefix" AS "numberWithPrefix",
                          COALESCE(r."declaredAt", r."createdAt") AS "startedAt", r."rootCause",
                          severity."name" AS "severity", state."name" AS "state",
                          ARRAY(SELECT m."name"::text FROM "IncidentMonitor" j
                                  JOIN "Monitor" m ON m."_id" = j."monitorId" AND m."deletedAt" IS NULL
                                 WHERE j."incidentId" = r."_id" ORDER BY m."name") AS "monitors",
                          ARRAY(SELECT l."name"::text FROM "IncidentLabel" j
                                  JOIN "Label" l ON l."_id" = j."labelId" AND l."deletedAt" IS NULL
                                 WHERE j."incidentId" = r."_id" ORDER BY l."name") AS "labels"
                     FROM "Incident" r
                     LEFT JOIN "IncidentSeverity" severity ON severity."_id" = r."incidentSeverityId"
                     LEFT JOIN "IncidentState" state ON state."_id" = r."currentIncidentStateId"
                    WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#
            }
            SubjectKind::Alert => {
                r#"SELECT r."title", r."description", r."alertNumber"::bigint AS "number",
                          r."alertNumberWithPrefix" AS "numberWithPrefix",
                          r."createdAt" AS "startedAt", r."rootCause",
                          severity."name" AS "severity", state."name" AS "state",
                          ARRAY(SELECT m."name"::text FROM "Monitor" m
                                 WHERE m."_id" = r."monitorId" AND m."deletedAt" IS NULL) AS "monitors",
                          ARRAY(SELECT l."name"::text FROM "AlertLabel" j
                                  JOIN "Label" l ON l."_id" = j."labelId" AND l."deletedAt" IS NULL
                                 WHERE j."alertId" = r."_id" ORDER BY l."name") AS "labels"
                     FROM "Alert" r
                     LEFT JOIN "AlertSeverity" severity ON severity."_id" = r."alertSeverityId"
                     LEFT JOIN "AlertState" state ON state."_id" = r."currentAlertStateId"
                    WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#
            }
        };
        let read = |row: sqlx::postgres::PgRow| -> Result<RecordRow, sqlx::Error> {
            Ok(RecordRow {
                title: row.try_get("title")?,
                description: row.try_get("description")?,
                number: row.try_get("number")?,
                number_with_prefix: row.try_get("numberWithPrefix")?,
                started_at: row.try_get("startedAt")?,
                root_cause: row.try_get("rootCause")?,
                severity: row.try_get("severity")?,
                state: row.try_get("state")?,
                monitors: row.try_get("monitors")?,
                labels: row.try_get("labels")?,
            })
        };
        let row = sqlx::query(sql)
            .bind(id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .and_then(|row| row.map(read).transpose())
            .map_err(|error| {
                CardError::from(DbError::Database(format!(
                    "Failed reading the {}: {error}",
                    kind.name()
                )))
            })?
            .unwrap_or_default();
        Ok(Self::describe(kind, id, &row))
    }

    /// The record in words (`describeIncident` and `describeAlert`).
    fn describe(kind: SubjectKind, id: Uuid, row: &RecordRow) -> Self {
        let noun = kind.table();
        let number = row
            .number_with_prefix
            .as_deref()
            .map(str::trim)
            .filter(|number| !number.is_empty())
            .map(str::to_string)
            .or_else(|| row.number.map(|number| format!("#{number}")));
        let label = match &number {
            Some(number) => format!("{noun} {number}"),
            None => noun.to_string(),
        };
        let title = row
            .title
            .clone()
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| format!("Untitled {}", kind.name()));
        let mut lines = vec![
            format!("# {label}: {title}"),
            format!("{}Id: {id}", kind.name()),
        ];
        // Sent with every turn, so each free text is held to a length.
        let text = |value: &Option<String>| {
            value
                .as_deref()
                .filter(|text| !text.is_empty())
                .map(|text| field(Some(text), MAX_PROMPT_FIELD_LENGTH, None))
        };
        if let Some(description) = text(&row.description) {
            lines.push(format!("Description: {description}"));
        }
        let or_na = |value: &Option<String>| value.clone().unwrap_or_else(|| "N/A".to_string());
        lines.push(format!("Severity: {}", or_na(&row.severity)));
        lines.push(format!("Current state: {}", or_na(&row.state)));
        if let Some(at) = row.started_at {
            let what = match kind {
                SubjectKind::Incident => "Declared at",
                SubjectKind::Alert => "Created at",
            };
            lines.push(format!("{what}: {}", formatted_date(at)));
        }
        if !row.monitors.is_empty() {
            let what = match kind {
                SubjectKind::Incident => "Affected monitors",
                SubjectKind::Alert => "Monitor",
            };
            lines.push(format!("{what}: {}", row.monitors.join(", ")));
        }
        if !row.labels.is_empty() {
            lines.push(format!("Labels: {}", row.labels.join(", ")));
        }
        if let Some(root_cause) = text(&row.root_cause) {
            lines.push(format!(
                "Root cause (as recorded by responders): {root_cause}"
            ));
        }
        let entity_title = match &number {
            Some(number) => format!("{number} {title}"),
            None => title.clone(),
        };
        Self {
            label,
            page_context: PageContext {
                kind: noun.to_string(),
                entity_id: Some(id.to_string()),
                entity_title: Some(utf16_prefix(&entity_title, MAX_ENTITY_TITLE_LENGTH)),
                resource_type: None,
                subresource: None,
                page: None,
            },
            title,
            summary: lines.join("\n"),
        }
    }
}

/// The record's latest investigation, and its report
/// (`InvestigationThreadLatestInvestigation`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct LatestInvestigation {
    /// Where it stands; `None` when none has run.
    status: Option<String>,
    started_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
    error_message: Option<String>,
    report: Option<String>,
}

impl LatestInvestigation {
    async fn load(
        pool: &PgPool,
        project_id: Uuid,
        kind: SubjectKind,
        subject_id: Uuid,
    ) -> Result<Self, CardError> {
        let Some(run) = latest_run(pool, project_id, kind, subject_id).await? else {
            return Ok(Self::default());
        };
        let report = if run.status == "Completed" {
            posted_report(pool, kind, subject_id, run.id, run.completed_at).await?
        } else {
            None
        };
        Ok(Self {
            status: Some(run.status),
            started_at: run.started_at,
            completed_at: run.completed_at,
            error_message: run.error_message.filter(|message| !message.is_empty()),
            report,
        })
    }
}

/// What the thread is told of the investigation (`buildInvestigationSection`).
fn investigation_section(latest: &LatestInvestigation, noun: &str) -> String {
    const HEADING: &str = "# The autonomous investigation";
    let Some(status) = latest.status.as_deref() else {
        return format!("{HEADING}\nNo autonomous AI investigation has run for this {noun}. You are the first to look: investigate from scratch with your tools.");
    };
    if matches!(status, "Queued" | "Running") {
        let stands = if status == "Queued" {
            "queued"
        } else {
            "running"
        };
        let started = latest
            .started_at
            .map(|at| format!(" (started {})", formatted_date(at)))
            .unwrap_or_default();
        return format!("{HEADING}\nOneUptime AI's autonomous investigation of this {noun} is still {stands}{started}. Its report is not ready yet — answer from your own queries, and say so if the question is really \"what is the root cause\" (the report will appear above this conversation when it lands).");
    }
    if status != "Completed" {
        let why = latest
            .error_message
            .as_deref()
            .map(|message| format!(" ({message})"))
            .unwrap_or_default();
        return format!("{HEADING}\nThe autonomous investigation of this {noun} did not finish{why}. Investigate from scratch with your tools.");
    }
    let Some(report) = latest.report.as_deref().filter(|report| !report.is_empty()) else {
        return format!("{HEADING}\nThe autonomous investigation of this {noun} finished without publishing a report. Investigate with your tools.");
    };
    let shown = if report.encode_utf16().count() > MAX_THREAD_REPORT_CHARS {
        format!(
            "{}\n… [the rest of the report is on the {noun} timeline]",
            utf16_prefix(report, MAX_THREAD_REPORT_CHARS)
        )
    } else {
        report.to_string()
    };
    let finished = latest
        .completed_at
        .map(|at| format!(" (finished {})", formatted_date(at)))
        .unwrap_or_default();
    format!(
        "{HEADING}\nOneUptime AI already investigated this {noun}{finished} and posted the report below — the responders are looking at it right above this conversation. Treat it as your own earlier work: build on it, correct it when fresh data disagrees, and do not repeat it back unless asked. Its [C#] markers belong to that run, not to this conversation, so never cite them — cite only results you fetch here.\n<investigation_report>\n{}\n</investigation_report>",
        without_citation_markers(&shown)
    )
}

/// The thread's standing instructions (`InvestigationThread.buildThreadInstructions`).
fn thread_instructions(
    record: &RecordDetails,
    kind: SubjectKind,
    has_cluster_access: bool,
    has_infrastructure_access: bool,
) -> String {
    let noun = kind.name();
    let mut lines = vec![
        "# This conversation".to_string(),
        format!(
            "You are OneUptime AI, working alongside the responders on {label} \"{title}\", inside its AI investigation box. This is a SHARED thread: every responder who can see this {noun} reads it and can ask you questions or ask you to do things. Each question starts with \"[Name asks]\" — answer that person, and use what others asked earlier in the thread.",
            label = record.label,
            title = record.title,
        ),
        String::new(),
        "How to work:".to_string(),
        "- Lead with the answer, then the evidence. Be conversational and concise: short paragraphs and bullets, no report headings unless someone asks for a report.".to_string(),
        "- Ground every factual claim in data you fetched in THIS conversation and cite it [C#]. Things change during an incident — when a question is about current state, query it fresh instead of repeating older findings.".to_string(),
        "- Investigate as deeply as the question needs — run as many queries and commands as it takes — then answer.".to_string(),
        "- A long tool output is cut short, and says so: narrow the query to see the rest. Never say something was not in an output you did not see whole.".to_string(),
        "- When someone asks you to DO something (acknowledge or resolve, post a status update or internal note, change severity, page on-call, run a runbook, start a new investigation, …), use the matching tool, then say exactly what you did. Only act on what a responder clearly asked for; if the request is ambiguous, ask one short clarifying question instead of guessing.".to_string(),
        "- If you could not do something (no permission, the action was denied, a cluster is unreachable), say so plainly and say what would unblock it.".to_string(),
    ];

    if has_cluster_access {
        lines.push(
            "- You can open a read-only terminal on the linked Kubernetes cluster(s) with run_kubectl (list targets with list_command_targets): get/describe/logs/events/top/rollout status. Use it the way an on-call engineer would — e.g. `kubectl top pods -A --sort-by=memory`, `kubectl describe node <name>`, `kubectl get events -n <ns> --sort-by=.lastTimestamp`.".to_string(),
        );
    }

    if has_infrastructure_access {
        lines.push(
            "- You can run read-only commands on the linked infrastructure resources with run_infrastructure_command (list targets with list_command_targets).".to_string(),
        );
    }

    if has_cluster_access || has_infrastructure_access {
        lines.push(READ_ON_IN_OUTPUTS.to_string());
        lines.push(
            "- Commands here are read-only. When the fix is a change on the infrastructure (restart, scale, roll back, …), give the exact command and what it will change, and tell the responders it can be applied from the cluster's AI remediation (or by them) — never claim you changed infrastructure.".to_string(),
        );
    }

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    fn at(hour: u32) -> Option<DateTime<Utc>> {
        Utc.with_ymd_and_hms(2026, 3, 5, hour, 7, 0).single()
    }

    #[test]
    fn an_incident_is_described_with_what_its_responders_know() {
        let id = Uuid::from_u128(7);
        let record = RecordDetails::describe(
            SubjectKind::Incident,
            id,
            &RecordRow {
                title: Some("Checkout is down".to_string()),
                description: Some("5xx from eu-west-1".to_string()),
                number: Some(42),
                number_with_prefix: Some("INC-42".to_string()),
                started_at: at(9),
                root_cause: Some("The pool was exhausted.".to_string()),
                severity: Some("Sev1".to_string()),
                state: None,
                monitors: vec!["checkout".to_string(), "payments".to_string()],
                labels: vec!["prod".to_string()],
            },
        );
        assert_eq!(record.label, "Incident INC-42");
        assert_eq!(
            record.summary,
            format!("# Incident INC-42: Checkout is down\nincidentId: {id}\nDescription: 5xx from eu-west-1\nSeverity: Sev1\nCurrent state: N/A\nDeclared at: Mar 5, 2026, 09:07 UTC\nAffected monitors: checkout, payments\nLabels: prod\nRoot cause (as recorded by responders): The pool was exhausted.")
        );
        assert_eq!(record.page_context.kind, "Incident");
        assert_eq!(
            record.page_context.entity_title.as_deref(),
            Some("INC-42 Checkout is down")
        );
    }

    #[test]
    fn an_alert_from_before_prefixes_is_named_by_its_number() {
        let record = RecordDetails::describe(
            SubjectKind::Alert,
            Uuid::from_u128(8),
            &RecordRow {
                number: Some(7),
                monitors: vec!["api".to_string()],
                ..RecordRow::default()
            },
        );
        assert_eq!(record.label, "Alert #7");
        assert_eq!(record.title, "Untitled alert");
        assert!(
            record.summary.ends_with("Monitor: api"),
            "{}",
            record.summary
        );
        assert_eq!(
            RecordDetails::describe(
                SubjectKind::Alert,
                Uuid::from_u128(8),
                &RecordRow::default()
            )
            .label,
            "Alert"
        );
    }

    #[test]
    fn the_thread_is_told_where_the_investigation_stands() {
        let section = |status: Option<&str>, report: Option<&str>, error: Option<&str>| {
            investigation_section(
                &LatestInvestigation {
                    status: status.map(str::to_string),
                    started_at: at(9),
                    completed_at: at(10),
                    error_message: error.map(str::to_string),
                    report: report.map(str::to_string),
                },
                "incident",
            )
        };
        assert!(section(None, None, None).contains("You are the first to look"));
        assert!(section(Some("Running"), None, None)
            .contains("is still running (started Mar 5, 2026, 09:07 UTC)"));
        assert!(section(Some("Error"), None, Some("No credits left."))
            .contains("did not finish (No credits left.). Investigate from scratch"));
        assert!(section(Some("Completed"), None, None).contains("without publishing a report"));
        let done = section(
            Some("Completed"),
            Some("The pool was exhausted [C1]."),
            None,
        );
        assert!(done.contains("(finished Mar 5, 2026, 10:07 UTC)"));
        assert!(done
            .ends_with("<investigation_report>\nThe pool was exhausted.\n</investigation_report>"));
        let long = "é".repeat(MAX_THREAD_REPORT_CHARS + 5);
        assert!(section(Some("Completed"), Some(&long), None)
            .contains("… [the rest of the report is on the incident timeline]"));
    }

    #[test]
    fn thread_instructions_align_with_offered_actions_and_command_tools() {
        let record = RecordDetails::describe(
            SubjectKind::Incident,
            Uuid::from_u128(9),
            &RecordRow {
                title: Some("API latency spike".to_string()),
                number: Some(9),
                ..RecordRow::default()
            },
        );
        let no_cmd = thread_instructions(&record, SubjectKind::Incident, false, false);
        assert!(no_cmd.contains("use the matching tool"));
        assert!(!no_cmd.contains("OneUptime AI cannot do it on this server yet"));
        assert!(!no_cmd.contains("You cannot open a terminal"));
        assert!(!no_cmd.contains("run_kubectl"));
        assert!(!no_cmd.contains("run_infrastructure_command"));

        let with_both = thread_instructions(&record, SubjectKind::Incident, true, true);
        assert!(with_both.contains("run_kubectl"));
        assert!(with_both.contains("run_infrastructure_command"));
        assert!(with_both.contains("Commands here are read-only"));

        let mut tools = vec!["query_monitors".to_string()];
        attach_command_tools(
            &mut tools,
            ThreadCommandAccess {
                has_cluster_access: true,
                has_infrastructure_access: false,
                some_out_of_view: false,
            },
        );
        assert!(tools.contains(&"list_command_targets".to_string()));
        assert!(tools.contains(&"run_kubectl".to_string()));
        assert!(!tools.contains(&"run_infrastructure_command".to_string()));
    }
}
