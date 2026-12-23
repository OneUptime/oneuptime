//! The Ask AI routes the Dashboard calls (Node's `AIChatAPI`): each takes Node's body, answers
//! Node's keys, refuses in Node's words with Node's status codes, and reads and writes the rows
//! Node's routes do, as `ou_db_pg` and Node's services would write them.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_base_api::router::{middleware_error_answer, route_error_answer};
use ou_base_api::{resolve_caller, AuthRefusal, AuthRequestInput, RefusedBy};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::table_permission::{check_model_permissions, ModelPermissions};
use ou_db_pg::{find_table, DatabaseRequestType, DbError, InteractionProps, PlanType};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::api::{
    assert_authenticated_project_member, assert_authenticated_project_principal, body_of,
    holds_any_of, next_err, request_id_of, wire, AUTHENTICATION_REQUIRED_MESSAGE,
    NOT_AUTHORIZED_FOR_PROJECT_MESSAGE,
};
use crate::external_mcp::toolkit::may_use_servers;
use crate::governance::AI_DISABLED_MESSAGE;
use crate::incidents_tool_reads::WHO_IS_TOLD;
use crate::llm::is_js_white_space;
use crate::pipelines::{AiState, SPOOFABLE_HEADERS};
use crate::provider_test::READ_ONLY_CREDENTIAL_MESSAGE;
use crate::setup_actions::runner::{
    is_run_outside_chat, run as run_setup_action_outside_chat, RunRefusal,
};
use crate::setup_actions::{setup_action, SetupActionContext};

use super::actions::{decisions_of, pending_action_ids, PermissionMode};
use super::page_context::{collapse_white_space, is_uuid_text, utf16_prefix, RequestedPageContext};
use super::prompt::{requested_reader_language, requested_timezone};
use super::store::{AskAiStore, RunEvent};
use super::test_page::{
    is_test_page_of_offer, kind_of, offer_on_card, sent_of, with_test_page_sent,
};
use super::tools::offered_tool_names;
use super::turn::{spawn_resume, spawn_turn, TurnDeps, TurnRequest, TERMINAL_EVENT_SEQUENCE};
use crate::service::ProjectLlm;

/// The longest question a person may ask (`MAX_USER_MESSAGE_LENGTH`).
pub const MAX_USER_MESSAGE_LENGTH: usize = 8_000;
/// The longest title a conversation may be given (`MAX_CONVERSATION_TITLE_LENGTH`).
pub const MAX_CONVERSATION_TITLE_LENGTH: usize = 100;
/// The most answers a project's Ask AI writes at once (`MAX_CONCURRENT_RUNS_PER_PROJECT`).
pub const MAX_CONCURRENT_RUNS_PER_PROJECT: i64 = 3;
/// A conversation's first title: the start of its first question.
const FIRST_TITLE_LENGTH: usize = 90;
/// What a stopped answer says, and why its run ended (`STOPPED_BY_USER_TEXT`).
pub const STOPPED_BY_USER_TEXT: &str = "Stopped by user.";
/// The permission modes a conversation can be in (`AIChatPermissionMode`), the default first.
const PERMISSION_MODES: [&str; 3] = ["AskForApproval", "AutoRun", "ReadOnly"];

/// Ask AI without the server's PostgreSQL database, which a server always has.
const NEEDS_POSTGRES: &str =
    "Ask AI needs this server's PostgreSQL database, and this server was started without it.";

/// Ask AI without the server's AI service, which a server always has.
pub(crate) const NEEDS_AI_SERVICE: &str =
    "Ask AI needs this server's AI service, and this server was started without it.";

/// A bad request, in Node's words.
fn bad(message: &str) -> DbError {
    DbError::BadData(message.to_string())
}

/// Refuses credentials issued for reading only (e.g. `mcp:read` OAuth delegation tokens).
fn assert_writable_credential(props: &InteractionProps) -> Result<(), DbError> {
    if props.is_read_only_credential {
        return Err(DbError::Forbidden(READ_ONLY_CREDENTIAL_MESSAGE.to_string()));
    }
    Ok(())
}

/// What a turn needs from the server: Ask AI's rows, the project's AI service, the tools, and
/// what its actions are made with. Live PostgreSQL/ClickHouse tools execute through
/// [`crate::evidence_for_viewer::ViewerScopedToolExecutor`] under `reader`'s `InteractionProps`
/// (with `PgService` RBAC, `telemetry_scopes`, and `LlmConversationPrivacy`).
pub(crate) fn turn_deps(
    state: &AiState,
    store: AskAiStore,
    llm: Arc<dyn ProjectLlm>,
    (reader, project_id): (&InteractionProps, Uuid),
) -> TurnDeps {
    turn_deps_for_run(state, store, llm, (reader, project_id), None)
}

/// Same as [`turn_deps`], binding an active `AIRun` ID to the viewer-scoped read-only command
/// tools (`run_kubectl`, `run_infrastructure_command`).
pub(crate) fn turn_deps_for_run(
    state: &AiState,
    store: AskAiStore,
    llm: Arc<dyn ProjectLlm>,
    (reader, project_id): (&InteractionProps, Uuid),
    ai_run_id: Option<Uuid>,
) -> TurnDeps {
    let tools: Arc<dyn crate::agentic::ObservabilityToolExecutor> =
        if state.observability_executor.is_live_toolbox() {
            if let (Some(pool), Some(service)) = (
                state.pipeline_store.pg_pool(),
                state.pipeline_store.pg_service(),
            ) {
                Arc::new(
                    crate::evidence_for_viewer::ViewerScopedToolExecutor::new(
                        pool.clone(),
                        service,
                        state.clickhouse_client.clone(),
                        state.telemetry_read_scopes().cloned(),
                        reader.clone(),
                        project_id,
                    )
                    .with_ai_run_id(ai_run_id)
                    .with_code_commits(state.code_commits.clone()),
                )
            } else {
                crate::telemetry_read_scope::reads_company_ai_chats(reader, project_id)
                    .then(|| state.observability_executor.for_company_ai_chat_readers())
                    .flatten()
                    .unwrap_or_else(|| Arc::clone(&state.observability_executor))
            }
        } else {
            crate::telemetry_read_scope::reads_company_ai_chats(reader, project_id)
                .then(|| state.observability_executor.for_company_ai_chat_readers())
                .flatten()
                .unwrap_or_else(|| Arc::clone(&state.observability_executor))
        };
    TurnDeps {
        store,
        llm,
        tools,
        run_limits: state.run_limits_source(),
        external_mcp: state.external_mcp_access(),
        actions: state.action_deps(),
    }
}

/// Whether a JSON value is one JavaScript reads as true.
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// An id a body holds, when it is one (`readBodyObjectId`).
fn body_id(body: &Map<String, Value>, key: &str) -> Option<Uuid> {
    body.get(key)
        .and_then(Value::as_str)
        .filter(|text| is_uuid_text(text))
        .and_then(|text| Uuid::parse_str(text).ok())
}

/// The permissions of one of Ask AI's tables.
fn permissions_of(table: &str) -> Result<ModelPermissions, DbError> {
    find_table(table)
        .map(ModelPermissions::for_table)
        .ok_or_else(|| DbError::Database(format!("the table {table} is not known")))
}

/// The person asking, as their id.
fn caller_id(props: &InteractionProps) -> Result<Uuid, DbError> {
    props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| DbError::NotAuthorized(NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string()))
}

/// Whose rows the caller reads (`pinQueryToRequestingUser`): everyone's for OneUptime and a
/// server admin, else their own.
fn pin_of(props: &InteractionProps, caller: Uuid) -> Option<Uuid> {
    (!(props.is_root || props.is_master_admin)).then_some(caller)
}

/// Ask AI's rows, on the server's PostgreSQL database.
fn store_of(state: &AiState) -> Result<AskAiStore, DbError> {
    state
        .pipeline_store
        .pg_pool()
        .cloned()
        .map(AskAiStore::new)
        .ok_or_else(|| DbError::ServiceUnavailable(NEEDS_POSTGRES.to_string()))
}

/// Refused while the server has switched Ask AI off (`refuseWhileOff(ProductKey.AIChat)`).
async fn assert_ask_ai_is_on(state: &AiState) -> Result<(), DbError> {
    match state.server_products() {
        Some(products) => products.assert_product_is_on(ProductKey::AIChat).await,
        None => Ok(()),
    }
}

/// The request's caller (`UserMiddleware.getUserMiddleware`), or the answer to its refusal;
/// with no way to tell callers apart, no one.
async fn caller(
    state: &AiState,
    headers: HeaderMap,
    query: HashMap<String, String>,
    body: Option<Map<String, Value>>,
) -> Result<InteractionProps, Response> {
    let request_id = request_id_of(&headers);
    let Some(resolver) = state.auth_resolver.as_ref() else {
        let refusal = DbError::NotAuthenticated(AUTHENTICATION_REQUIRED_MESSAGE.to_string());
        return Err(wire(route_error_answer(&refusal, request_id.as_deref())));
    };
    let mut headers = headers;
    for name in SPOOFABLE_HEADERS {
        headers.remove(*name);
    }
    let input = AuthRequestInput {
        path_params: HashMap::new(),
        query_params: query,
        headers,
        body,
    };
    resolve_caller(resolver.as_ref(), &input)
        .await
        .map_err(|AuthRefusal { error, refused_by }| {
            wire(match refused_by {
                RefusedBy::Middleware => middleware_error_answer(&error, request_id.as_deref()),
                RefusedBy::ErrorHandler => route_error_answer(&error, request_id.as_deref()),
            })
        })
}

/// The caller and the body of a request, or the answer to the caller's refusal.
async fn caller_and_body(
    state: &AiState,
    headers: HeaderMap,
    query: HashMap<String, String>,
    raw: &Bytes,
) -> Result<(InteractionProps, Map<String, Value>), Response> {
    let body = body_of(raw);
    let props = caller(state, headers, query, body.clone()).await?;
    Ok((props, body.unwrap_or_default()))
}

/// A route's answer: what it found, or the express error handler's (`next(err)`).
fn answer(found: Result<Value, DbError>, props: &InteractionProps) -> Response {
    match found {
        Ok(found) => Json(found).into_response(),
        Err(error) => next_err(&error, props),
    }
}

/// Declares a route's handler: its caller, then its work.
macro_rules! route {
    ($(#[$doc:meta])* $handler:ident => $work:ident) => {
        $(#[$doc])*
        pub(crate) async fn $handler(
            State(state): State<Arc<AiState>>,
            headers: HeaderMap,
            Query(query): Query<HashMap<String, String>>,
            raw: Bytes,
        ) -> Response {
            match caller_and_body(&state, headers, query, &raw).await {
                Ok((props, body)) => answer($work(&state, &props, &body).await, &props),
                Err(refusal) => refusal,
            }
        }
    };
}

route!(
    /// `POST /ai-chat/send-message`: a question, answered in the background.
    send_message => send
);
route!(
    /// `POST /ai-chat/respond-to-approval`.
    respond_to_approval => respond
);
route!(
    /// `POST /ai-chat/cancel-run`: Stop.
    cancel_run => cancel
);
route!(
    /// `POST /ai-chat/message-feedback`: thumbs up or down on an answer.
    message_feedback => feedback
);
route!(
    /// `POST /ai-chat/message-test-page`: a test page sent from an answer, recorded on it.
    message_test_page => test_page
);
route!(
    /// `POST /ai-chat/rename-conversation`.
    rename_conversation => rename
);
route!(
    /// `POST /setup-actions/run`: one of Ask AI's setup actions, outside the chat (Node's
    /// `SetupActionAPI`, #7241): the MCP server's setup tools, one call each, as the caller.
    run_setup_action => setup_action_run
);

/// The provider a question asks for, when the project may use it: the server's, or one of the
/// project's own.
async fn chosen_provider(
    store: &AskAiStore,
    value: &Value,
    project_id: Uuid,
) -> Result<Uuid, DbError> {
    let not_available = || bad("The selected LLM provider is not available for this project.");
    let id = value
        .as_str()
        .filter(|text| is_uuid_text(text))
        .and_then(|text| Uuid::parse_str(text).ok())
        .ok_or_else(not_available)?;
    match store.llm_provider_owner(id).await? {
        Some((_, true)) => Ok(id),
        Some((Some(owner), false)) if owner == project_id => Ok(id),
        _ => Err(not_available()),
    }
}

/// `send-message`'s work (Node's order: membership, the product, the question, the provider,
/// the plan, the project's AI switch and its answers in flight, then the conversation).
async fn send(
    state: &AiState,
    props: &InteractionProps,
    body: &Map<String, Value>,
) -> Result<Value, DbError> {
    let project_id = assert_authenticated_project_member(props)?;
    assert_writable_credential(props)?;
    let user_id = caller_id(props)?;
    assert_ask_ai_is_on(state).await?;

    // A question that is no text is no question.
    let content = body.get("content").and_then(Value::as_str).unwrap_or("");
    if content.trim_matches(is_js_white_space).is_empty() {
        return Err(bad("Message content is required."));
    }
    if content.encode_utf16().count() > MAX_USER_MESSAGE_LENGTH {
        return Err(bad(&format!(
            "Message is too long. Maximum length is {MAX_USER_MESSAGE_LENGTH} characters."
        )));
    }
    let store = store_of(state)?;
    let llm = state
        .project_llm_service()
        .ok_or_else(|| DbError::ServiceUnavailable(NEEDS_AI_SERVICE.to_string()))?;

    let requested_provider = match body.get("llmProviderId") {
        value @ Some(chosen) if is_truthy(value) => {
            Some(chosen_provider(&store, chosen, project_id).await?)
        }
        _ => None,
    };
    let requested_mode = body
        .get("permissionMode")
        .and_then(Value::as_str)
        .and_then(|mode| PERMISSION_MODES.iter().find(|known| **known == mode))
        .copied();
    let page_context = RequestedPageContext::of_body(body.get("pageContext"));

    if state.is_billing_enabled() {
        if props
            .current_plan
            .is_some_and(|plan| !plan.satisfies(PlanType::Growth))
        {
            return Err(DbError::PaymentRequired(
                "Please upgrade your plan to Growth to use AI chat.".to_string(),
            ));
        }
        if props.is_subscription_unpaid {
            return Err(DbError::PaymentRequired(
                "Your subscription is unpaid. Please update your payment method to use AI chat."
                    .to_string(),
            ));
        }
    }

    let (enable_ai, running) = tokio::try_join!(
        store.project_enable_ai(project_id),
        store.running_chat_runs(project_id)
    )?;
    if enable_ai == Some(Some(false)) {
        return Err(bad(AI_DISABLED_MESSAGE));
    }
    if running >= MAX_CONCURRENT_RUNS_PER_PROJECT {
        return Err(bad("Too many AI chat responses are being generated in this project right now. Please try again in a moment."));
    }

    let conversations = permissions_of("AIConversation")?;
    let (conversation_id, llm_provider_id, permission_mode) = if is_truthy(
        body.get("conversationId"),
    ) {
        check_model_permissions(&conversations, props, DatabaseRequestType::Read)?;
        let found = match body_id(body, "conversationId") {
            Some(id) => {
                store
                    .find_conversation(project_id, id, pin_of(props, user_id))
                    .await?
            }
            None => None,
        };
        let conversation = found.ok_or_else(|| bad("Conversation not found."))?;
        if let Some(provider) = requested_provider {
            if Some(provider) != conversation.llm_provider_id {
                store
                    .set_conversation_provider(conversation.id, provider)
                    .await?;
            }
        }
        if let Some(mode) = requested_mode {
            if Some(mode) != conversation.permission_mode.as_deref() {
                store
                    .set_conversation_permission_mode(conversation.id, mode)
                    .await?;
            }
        }
        if store.busy_runs(conversation.id).await? > 0 {
            return Err(bad("A response is already being generated (or is waiting for your approval) in this conversation."));
        }
        (
            conversation.id,
            requested_provider.or(conversation.llm_provider_id),
            PermissionMode::parse(requested_mode.or(conversation.permission_mode.as_deref())),
        )
    } else {
        check_model_permissions(&conversations, props, DatabaseRequestType::Create)?;
        let (actor_type, actor_id) = props.actor_attribution();
        let actor_id = actor_id.and_then(|id| Uuid::parse_str(&id).ok());
        let id = store
            .create_conversation(
                project_id,
                user_id,
                (actor_type, actor_id),
                &utf16_prefix(content, FIRST_TITLE_LENGTH),
                requested_mode.unwrap_or(PERMISSION_MODES[0]),
                requested_provider,
            )
            .await?;
        (
            id,
            requested_provider,
            PermissionMode::parse(Some(requested_mode.unwrap_or(PERMISSION_MODES[0]))),
        )
    };

    // The run first, so the race below is read against it.
    let ai_run_id = store
        .create_chat_run(project_id, user_id, conversation_id)
        .await?;
    let running_runs = store.oldest_running_runs(conversation_id).await?;
    if running_runs.len() > 1 && running_runs.first() != Some(&ai_run_id) {
        store
            .cancel_raced_run(
                ai_run_id,
                "Cancelled: another response was already being generated in this conversation.",
            )
            .await?;
        return Err(bad(
            "A response is already being generated in this conversation.",
        ));
    }
    let user_message_id = store
        .create_message(
            project_id,
            conversation_id,
            user_id,
            "User",
            "Completed",
            Some(content),
            None,
        )
        .await?;
    let assistant_message_id = store
        .create_message(
            project_id,
            conversation_id,
            user_id,
            "Assistant",
            "InProgress",
            None,
            Some(ai_run_id),
        )
        .await?;
    store.touch_conversation(conversation_id).await?;

    spawn_turn(
        turn_deps(state, store, llm, (props, project_id)),
        TurnRequest {
            project_id,
            user_id,
            conversation_id,
            assistant_message_id,
            ai_run_id,
            llm_provider_id,
            page_context,
            language: requested_reader_language(body.get("language")),
            timezone: requested_timezone(body.get("timezone")),
            offered_tools: offered_tool_names(props, state.reads_telemetry()),
            shared_thread: None,
            may_use_mcp_servers: may_use_servers(props),
            permission_mode,
            props: props.clone(),
        },
    );

    Ok(json!({
        "conversationId": conversation_id.to_string(),
        "userMessageId": user_message_id.to_string(),
        "assistantMessageId": assistant_message_id.to_string(),
        "aiRunId": ai_run_id.to_string(),
    }))
}

/// The caller's conversation `value` names, read as they may read it; "Conversation not
/// found." when there is none they may.
async fn own_conversation(
    store: &AskAiStore,
    props: &InteractionProps,
    project_id: Uuid,
    user_id: Uuid,
    id: Option<Uuid>,
) -> Result<Uuid, DbError> {
    check_model_permissions(
        &permissions_of("AIConversation")?,
        props,
        DatabaseRequestType::Read,
    )?;
    let found = match id {
        Some(id) => {
            store
                .find_conversation(project_id, id, pin_of(props, user_id))
                .await?
        }
        None => None,
    };
    found
        .map(|conversation| conversation.id)
        .ok_or_else(|| bad("Conversation not found."))
}

/// The caller's message `id` names, and its conversation, read as they may read them;
/// `None` when there is none they may.
async fn own_message(
    store: &AskAiStore,
    props: &InteractionProps,
    project_id: Uuid,
    user_id: Uuid,
    id: Option<Uuid>,
) -> Result<Option<super::store::MessageRow>, DbError> {
    check_model_permissions(
        &permissions_of("AIConversationMessage")?,
        props,
        DatabaseRequestType::Read,
    )?;
    let Some(id) = id else {
        return Ok(None);
    };
    let pin = pin_of(props, user_id);
    let Some(message) = store.find_message(project_id, id, pin).await? else {
        return Ok(None);
    };
    check_model_permissions(
        &permissions_of("AIConversation")?,
        props,
        DatabaseRequestType::Read,
    )?;
    let conversation = store
        .find_conversation(project_id, message.conversation_id, pin)
        .await?;
    Ok(conversation.map(|_| message))
}

/// `respond-to-approval`'s work (Node's order): the caller's conversation and its answer that
/// waits for approval, the decisions - one per action, or one for them all - and its run, then
/// the turn resumed in the background with the decisions, as the person who decided: what an
/// approved action makes is theirs, with their permissions, worded in the language they read.
async fn respond(
    state: &AiState,
    props: &InteractionProps,
    body: &Map<String, Value>,
) -> Result<Value, DbError> {
    assert_ask_ai_is_on(state).await?;
    let project_id = assert_authenticated_project_member(props)?;
    assert_writable_credential(props)?;
    let user_id = caller_id(props)?;
    if !is_truthy(body.get("conversationId")) || !is_truthy(body.get("assistantMessageId")) {
        return Err(bad("conversationId and assistantMessageId are required."));
    }
    let store = store_of(state)?;
    check_model_permissions(
        &permissions_of("AIConversation")?,
        props,
        DatabaseRequestType::Read,
    )?;
    let conversation = match body_id(body, "conversationId") {
        Some(id) => {
            store
                .find_conversation(project_id, id, pin_of(props, user_id))
                .await?
        }
        None => None,
    }
    .ok_or_else(|| bad("Conversation not found."))?;
    let message = own_message(
        &store,
        props,
        project_id,
        user_id,
        body_id(body, "assistantMessageId"),
    )
    .await?
    .filter(|message| message.conversation_id == conversation.id)
    .ok_or_else(|| bad("Message not found."))?;
    let Some(ai_run_id) = message
        .ai_run_id
        .filter(|_| message.status == "WaitingForApproval")
    else {
        return Err(bad("This message is not waiting for approval."));
    };
    let pending = pending_action_ids(&message.tool_actions);
    if pending.is_empty() {
        return Err(bad(
            "There are no actions waiting for approval on this message.",
        ));
    }
    let decisions = decisions_of(body, &pending)
        .ok_or_else(|| bad("Provide either a `decisions` array or an `approved` boolean."))?;
    if store.run_status(ai_run_id).await?.as_deref() != Some("WaitingForApproval") {
        return Err(bad("This turn is no longer awaiting approval."));
    }
    let llm = state
        .project_llm_service()
        .ok_or_else(|| DbError::ServiceUnavailable(NEEDS_AI_SERVICE.to_string()))?;
    spawn_resume(
        turn_deps(state, store, llm, (props, project_id)),
        TurnRequest {
            project_id,
            user_id,
            conversation_id: conversation.id,
            assistant_message_id: message.id,
            ai_run_id,
            llm_provider_id: conversation.llm_provider_id,
            // The paused turn keeps its subject; its tools are built again for it.
            page_context: RequestedPageContext::Keep,
            language: requested_reader_language(body.get("language")),
            timezone: requested_timezone(body.get("timezone")),
            offered_tools: offered_tool_names(props, state.reads_telemetry()),
            shared_thread: None,
            may_use_mcp_servers: may_use_servers(props),
            permission_mode: PermissionMode::parse(conversation.permission_mode.as_deref()),
            props: props.clone(),
        },
        decisions,
    );
    Ok(json!({
        "conversationId": conversation.id.to_string(),
        "assistantMessageId": message.id.to_string(),
        "aiRunId": ai_run_id.to_string(),
    }))
}

/// An Ask AI answer's actions decided from the approval inbox (`AskAiApprovalAdapter.decide`):
/// the caller's answer, as they may read it, that waits for approval in their conversation, its
/// run still waiting, then the turn resumed in the background with what `decide` makes of the
/// actions that wait, as the caller. The conversation, the answer and the run.
pub(crate) async fn resume_from_inbox(
    state: &AiState,
    props: &InteractionProps,
    (project_id, user_id): (Uuid, Uuid),
    (conversation_id, message_id): (Option<Uuid>, Uuid),
    decide: impl FnOnce(&[String]) -> Vec<super::actions::ActionDecision>,
) -> Result<(Uuid, Uuid, Uuid), DbError> {
    assert_writable_credential(props)?;
    assert_ask_ai_is_on(state).await?;
    let store = store_of(state)?;
    let pin = pin_of(props, user_id);
    let message = store
        .find_message(project_id, message_id, pin)
        .await?
        .filter(|message| conversation_id.is_none_or(|id| id == message.conversation_id))
        .ok_or_else(|| DbError::NotFound("Ask AI approval message not found.".to_string()))?;
    let conversation = store
        .find_conversation(project_id, message.conversation_id, pin)
        .await?
        .ok_or_else(|| DbError::NotFound("Conversation not found.".to_string()))?;
    let Some(ai_run_id) = message
        .ai_run_id
        .filter(|_| message.status == "WaitingForApproval")
    else {
        return Err(bad("This message is not waiting for approval."));
    };
    let pending = pending_action_ids(&message.tool_actions);
    if pending.is_empty() {
        return Err(bad(
            "There are no actions waiting for approval on this message.",
        ));
    }
    if store.run_status(ai_run_id).await?.as_deref() != Some("WaitingForApproval") {
        return Err(bad("This turn is no longer awaiting approval."));
    }
    let decisions = decide(&pending);
    let llm = state
        .project_llm_service()
        .ok_or_else(|| DbError::ServiceUnavailable(NEEDS_AI_SERVICE.to_string()))?;
    spawn_resume(
        turn_deps(state, store, llm, (props, project_id)),
        TurnRequest {
            project_id,
            user_id,
            conversation_id: conversation.id,
            assistant_message_id: message.id,
            ai_run_id,
            llm_provider_id: conversation.llm_provider_id,
            page_context: RequestedPageContext::Keep,
            // The inbox sends no language: the records are worded in English.
            language: Some("en"),
            timezone: None,
            offered_tools: offered_tool_names(props, state.reads_telemetry()),
            shared_thread: None,
            may_use_mcp_servers: may_use_servers(props),
            permission_mode: PermissionMode::parse(conversation.permission_mode.as_deref()),
            props: props.clone(),
        },
        decisions,
    );
    Ok((conversation.id, message.id, ai_run_id))
}

/// Stops a conversation's answer in flight (`ChatRunCancellation.cancelActiveRun`), its message
/// saying so and its activity closed - each write only while the row is still in flight, so a
/// turn that finished first keeps what it wrote. The run, and whether this stopped it; `None`
/// when nothing is being answered.
pub(crate) async fn cancel_active_run(
    store: &AskAiStore,
    project_id: Uuid,
    conversation_id: Uuid,
    user_id: Uuid,
) -> Result<Option<(Uuid, bool)>, DbError> {
    let Some(ai_run_id) = store.active_run(project_id, conversation_id).await? else {
        return Ok(None);
    };
    let cancelled = store.stop_run(ai_run_id, STOPPED_BY_USER_TEXT).await?;
    store
        .stop_messages_of_run(ai_run_id, STOPPED_BY_USER_TEXT)
        .await?;
    if cancelled > 0 {
        let event = RunEvent {
            event_type: "RunFailed",
            result_summary: Some(json!({ "errorMessage": STOPPED_BY_USER_TEXT })),
            ..RunEvent::default()
        };
        if let Err(error) = store
            .append_event(
                project_id,
                ai_run_id,
                user_id,
                TERMINAL_EVENT_SEQUENCE,
                event,
            )
            .await
        {
            tracing::error!("Failed to emit AI chat cancel event: {error}");
        }
    }
    Ok(Some((ai_run_id, cancelled > 0)))
}

/// `cancel-run`'s work: Stop, in one of the caller's conversations.
async fn cancel(
    state: &AiState,
    props: &InteractionProps,
    body: &Map<String, Value>,
) -> Result<Value, DbError> {
    assert_ask_ai_is_on(state).await?;
    let project_id = assert_authenticated_project_member(props)?;
    assert_writable_credential(props)?;
    let user_id = caller_id(props)?;
    if !is_truthy(body.get("conversationId")) {
        return Err(bad("conversationId is required."));
    }
    let store = store_of(state)?;
    let conversation_id = own_conversation(
        &store,
        props,
        project_id,
        user_id,
        body_id(body, "conversationId"),
    )
    .await?;
    let (ai_run_id, cancelled) = cancel_active_run(&store, project_id, conversation_id, user_id)
        .await?
        .ok_or_else(|| bad("No response is being generated in this conversation."))?;
    Ok(json!({
        "conversationId": conversation_id.to_string(),
        "aiRunId": ai_run_id.to_string(),
        "cancelled": cancelled,
    }))
}

/// `message-feedback`'s work: "Up", "Down", or none, on one of the caller's answers.
async fn feedback(
    state: &AiState,
    props: &InteractionProps,
    body: &Map<String, Value>,
) -> Result<Value, DbError> {
    assert_ask_ai_is_on(state).await?;
    let project_id = assert_authenticated_project_member(props)?;
    assert_writable_credential(props)?;
    let user_id = caller_id(props)?;
    if !is_truthy(body.get("messageId")) {
        return Err(bad("messageId is required."));
    }
    let Some(raw) = body.get("feedback") else {
        return Err(bad(
            "feedback is required: \"Up\", \"Down\" or null (null clears feedback).",
        ));
    };
    let feedback = match raw {
        Value::Null => None,
        Value::String(text) if text == "Up" || text == "Down" => Some(text.as_str()),
        _ => {
            return Err(bad(
                "feedback must be \"Up\", \"Down\" or null (null clears feedback).",
            ))
        }
    };
    let store = store_of(state)?;
    let message = own_message(
        &store,
        props,
        project_id,
        user_id,
        body_id(body, "messageId"),
    )
    .await?
    .ok_or_else(|| bad("Message not found."))?;
    if message.role != "Assistant" {
        return Err(bad("Feedback can only be left on assistant messages."));
    }
    store.set_message_feedback(message.id, feedback).await?;
    Ok(json!({ "messageId": message.id.to_string(), "feedback": feedback }))
}

/// Who may read a test page's result (`assertMayReadResult`): OneUptime and a server admin,
/// whoever sent it or was paged by it, and whoever may read the project's on-call runs.
const ON_CALL_TEST_PAGE_RESULT_READ_PERMISSIONS: [&str; 8] = [
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "OnCallAdmin",
    "OnCallMember",
    "OnCallViewer",
    "ReadProjectOnCallDutyPolicyExecutionLog",
];

/// `message-test-page`'s work: the test page sent from an answer's offer, recorded on the
/// card that offered it.
async fn test_page(
    state: &AiState,
    props: &InteractionProps,
    body: &Map<String, Value>,
) -> Result<Value, DbError> {
    assert_ask_ai_is_on(state).await?;
    let project_id = assert_authenticated_project_member(props)?;
    assert_writable_credential(props)?;
    let user_id = caller_id(props)?;
    let Some(message_id) = body_id(body, "messageId") else {
        return Err(bad("A message id is required."));
    };
    let Some(execution_log_id) = body_id(body, "executionLogId") else {
        return Err(bad("A test page's run id is required."));
    };
    let store = store_of(state)?;
    let message = own_message(&store, props, project_id, user_id, Some(message_id))
        .await?
        .filter(|message| message.role == "Assistant")
        .ok_or_else(|| bad("Message not found."))?;
    let offer =
        offer_on_card(&message.widgets).ok_or_else(|| bad("This answer offers no test page."))?;

    let run = store
        .test_page_run(project_id, execution_log_id)
        .await?
        .filter(|run| run.user_notification_event_type == "Test Page")
        .ok_or_else(|| bad("Test page not found."))?;
    let recipients = store.test_page_recipients(execution_log_id).await?;
    let may_read = props.is_root
        || props.is_master_admin
        || run.created_by_user_id == Some(user_id)
        || recipients.contains(&Some(user_id))
        || holds_any_of(
            props,
            &project_id.to_string(),
            &ON_CALL_TEST_PAGE_RESULT_READ_PERMISSIONS,
        );
    if !may_read {
        return Err(DbError::NotAuthorized(
            NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
        ));
    }
    let kind = kind_of(
        run.on_call_duty_policy_id,
        run.created_by_user_id,
        &recipients,
    );
    if !is_test_page_of_offer(
        &offer,
        kind,
        run.on_call_duty_policy_id,
        &recipients,
        user_id,
    ) {
        return Err(bad("This test page is not the one this answer offers."));
    }
    let sent = sent_of(
        execution_log_id,
        &run.created_at
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    );
    store
        .set_message_widgets(
            message.id,
            with_test_page_sent(&message.widgets, &offer, &sent),
        )
        .await?;
    Ok(json!({ "messageId": message.id.to_string(), "testPage": sent }))
}

/// `rename-conversation`'s work: only the title of one of the caller's conversations.
async fn rename(
    state: &AiState,
    props: &InteractionProps,
    body: &Map<String, Value>,
) -> Result<Value, DbError> {
    assert_ask_ai_is_on(state).await?;
    let project_id = assert_authenticated_project_member(props)?;
    assert_writable_credential(props)?;
    let user_id = caller_id(props)?;
    let Some(conversation_id) = body_id(body, "conversationId") else {
        return Err(bad("A conversation id is required."));
    };
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .map(collapse_white_space)
        .unwrap_or_default();
    if title.is_empty() {
        return Err(bad("A conversation title is required."));
    }
    if title.encode_utf16().count() > MAX_CONVERSATION_TITLE_LENGTH {
        return Err(bad(&format!(
            "Conversation title cannot exceed {MAX_CONVERSATION_TITLE_LENGTH} characters."
        )));
    }
    let store = store_of(state)?;
    let conversation_id =
        own_conversation(&store, props, project_id, user_id, Some(conversation_id)).await?;
    store
        .set_conversation_title(conversation_id, &title)
        .await?;
    Ok(json!({ "conversationId": conversation_id.to_string(), "title": title }))
}

/// `setup-actions/run`'s work (Node's order: the product of the action the body names, before
/// anything is read - `refuseWhileOffFor(ProductsOfRequest.setupAction)` -, a member or an API
/// key of the project, the action, then [`crate::setup_actions::runner::run`]).
async fn setup_action_run(
    state: &AiState,
    props: &InteractionProps,
    body: &Map<String, Value>,
) -> Result<Value, DbError> {
    let named = body
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if let Some(products) = state.server_products() {
        let required_products: Option<&[ProductKey]> = if named == WHO_IS_TOLD {
            Some(&[ProductKey::Monitors])
        } else {
            setup_action(named)
                .filter(|_| is_run_outside_chat(named))
                .map(|action| action.products())
        };
        if let Some(keys) = required_products {
            if let Some(off) = products.first_off(keys).await {
                return Err(DbError::Forbidden(
                    ou_db_pg::server_products::product_off_message(off),
                ));
            }
        }
    }
    // A member or a project API key of this one project, never anonymous.
    let project_id = assert_authenticated_project_principal(props)?;
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|action| !action.is_empty())
        .ok_or_else(|| {
            bad("Name the setup action to run in action, such as set_up_website_monitoring.")
        })?;
    let deps = state
        .action_deps()
        .ok_or_else(|| DbError::ServiceUnavailable(NEEDS_POSTGRES.to_string()))?;
    let mut person = props.clone();
    person.tenant_id = Some(project_id.to_string());
    let ctx = SetupActionContext {
        project_id,
        props: person,
        service: deps.service,
        pool: deps.pool,
        // Node's route reads no language: what a record says is in English.
        language: None,
        planned: Vec::new(),
        billing_enabled: deps.billing_enabled,
        products: deps.products,
        public_origin: deps.public_origin,
        // The plan is asked before anything is set up, as before a card.
        plan_limits: deps.plan_limits,
        // Run for an MCP client: there is no chat to answer in.
        is_outside_chat: true,
        run_feed: deps.run_feed,
        code_tasks: deps.code_tasks,
    };
    // Arguments that are not given are none; ones that are not an object are refused.
    let arguments = body.get("arguments").cloned().unwrap_or_else(|| json!({}));
    match run_setup_action_outside_chat(action, &arguments, &ctx, props.is_read_only_credential)
        .await
    {
        Ok(result) => Ok(result.to_json()),
        Err(RunRefusal::BadData(message)) => Err(DbError::BadData(message)),
        Err(RunRefusal::Forbidden(message)) => Err(DbError::Forbidden(message)),
        Err(RunRefusal::PaymentRequired(message)) => Err(DbError::PaymentRequired(message)),
        Err(RunRefusal::Conflict(message)) => Err(DbError::Conflict(message)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truthiness_is_javascripts() {
        assert!(!is_truthy(None));
        assert!(!is_truthy(Some(&Value::Null)));
        assert!(!is_truthy(Some(&json!(""))));
        assert!(!is_truthy(Some(&json!(0))));
        assert!(!is_truthy(Some(&json!(false))));
        assert!(is_truthy(Some(&json!("x"))));
        assert!(is_truthy(Some(&json!(2))));
        assert!(is_truthy(Some(&json!({}))));
        assert!(is_truthy(Some(&json!([]))));
    }

    #[test]
    fn an_id_is_read_only_when_it_is_one() {
        let body = json!({
            "a": "0e5c9d1a-2b3c-4d5e-8f90-a1b2c3d4e5f6",
            "b": "nope",
            "c": 5
        });
        let body = body.as_object().cloned().unwrap_or_default();
        assert!(body_id(&body, "a").is_some());
        assert_eq!(body_id(&body, "b"), None);
        assert_eq!(body_id(&body, "c"), None);
        assert_eq!(body_id(&body, "d"), None);
    }
}
