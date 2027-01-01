//! Helper extractors, error mapping, and `/runbook/*` operator/webhook handlers.

use super::*;
use crate::engine::{
    person_of, EngineError, ManualStepAction, RunbookExecution, StartRunbookRequest,
};
use crate::governance::{
    generate_webhook_secret_key, is_webhook_secret_key_shape, validate_runbook_inputs,
    RunbookInputsRefusal, RUNBOOK_INPUTS_MAX_BYTES,
};
use crate::linked_records::{Linked, RUN_NOT_FOUND_MESSAGE};
use axum::{
    body::Bytes,
    extract::{ConnectInfo, FromRequestParts, Path, State},
    http::{header, request::Parts, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use flate2::read::MultiGzDecoder;
use ou_base_api::router::route_error_answer;
use ou_base_api::{resolve_user_middleware, AuthRequestInput};
use ou_config::js_json;
use ou_crypto::timing_safe_equal;
use ou_db_pg::props::{DbError, InteractionProps, UserType};
use ou_db_pg::{extract_uuid, invalid_id_in_query, AuditEvent, AuditUpdate};
use ou_model_hooks::cloud_cost_report::holds_any_of;
use ou_model_hooks::runbook::RUNBOOK_RUN_PERMISSIONS;
use ou_model_hooks::runbook_access::{
    RUNBOOK_ADVANCE_GRANULAR_PERMISSIONS, RUNBOOK_RUN_GRANULAR_PERMISSIONS,
    RUNBOOK_RUN_REFUSED_MESSAGE,
};
use ou_model_hooks::runbook_execution::run_started_by;
use ou_runtime::requests::answer_unexplained;
use ou_security::http_guards::count_json_values;
use ou_security::request_body::{media_type_of, read_body};
use ou_security::RequestBodyLimit;
use ou_wire::ErrorField;
use serde::de::IgnoredAny;
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Read as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Helper Extractors & Error Mapping
// ============================================================================

/// Permissions that grant advancing/cancelling runbook executions (`RUNBOOK_ADVANCE_PERMISSIONS`).
pub(super) const RUNBOOK_ADVANCE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreateRunbookExecution",
    "ProjectMember",
    "RunbookAdmin",
    "RunbookMember",
    "EditRunbookExecution",
];

/// Permissions that grant editing runbook definitions (required alongside run permission for webhooks).
pub(super) const RUNBOOK_EDIT_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "EditRunbook",
    "RunbookAdmin",
];

pub(super) struct OperatorPrincipal {
    /// The person who asks: none for an API key, whose runs and actions name no one, as Node's
    /// (`props.userId`).
    pub(super) person_id: Option<Uuid>,
    pub(super) project_id: Uuid,
    pub(super) can_execute: bool,
    pub(super) can_advance: bool,
    pub(super) can_manage_webhook: bool,
    /// Who they are to the database, when this server read it (`auth_resolver`).
    pub(super) props: Option<InteractionProps>,
}

impl OperatorPrincipal {
    /// Whom the audit log names for what OneUptime does to a run because they asked for it
    /// (Node's `OnBehalfOfProps`).
    fn on_behalf_of(&self) -> InteractionProps {
        let props = self.props.as_ref().map(InteractionProps::on_behalf_of);
        props.unwrap_or_else(|| run_started_by(self.person_id))
    }
}

pub(super) fn extract_operator_principal(
    headers: &HeaderMap,
) -> Result<OperatorPrincipal, Response> {
    let user_id = headers
        .get("x-user-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| json_error(StatusCode::UNAUTHORIZED, AUTHENTICATION_REQUIRED_MESSAGE))?;

    let project_id = headers
        .get("x-project-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| json_error(StatusCode::BAD_REQUEST, "Project ID is required"))?;

    // The caller's runbook grants, as the gateway in front of this router
    // computed them. A caller whose grants were not given holds none (Node
    // asks RunbookExecutePermission and RunbookTriggerAccess of every
    // caller), so a request that skipped the gateway can start nothing.
    let perms = headers
        .get("x-permissions")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let can_execute = perms.split(',').any(|p| p.trim() == "runbook:execute");
    let can_manage_webhook = perms
        .split(',')
        .any(|p| p.trim() == "runbook:manage-webhook");

    Ok(OperatorPrincipal {
        person_id: Some(user_id),
        project_id,
        can_execute,
        can_advance: can_execute,
        can_manage_webhook,
        props: None,
    })
}

pub(super) fn principal_from_interaction_props(
    props: &InteractionProps,
    headers: &HeaderMap,
) -> Result<OperatorPrincipal, Response> {
    if props.user_type == UserType::Public
        && props.user_id.is_none()
        && !props.is_master_admin
        && !props.is_root
    {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            AUTHENTICATION_REQUIRED_MESSAGE,
        ));
    }

    let is_somebody = [&props.user_id, &props.api_key_id]
        .into_iter()
        .flatten()
        .any(|id| Uuid::parse_str(id).is_ok());
    if !is_somebody {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            AUTHENTICATION_REQUIRED_MESSAGE,
        ));
    }
    let person_id = person_of(props);

    let project_id = props
        .tenant_id
        .as_deref()
        .or_else(|| headers.get("x-project-id").and_then(|v| v.to_str().ok()))
        .or_else(|| headers.get("projectid").and_then(|v| v.to_str().ok()))
        .or_else(|| headers.get("tenantid").and_then(|v| v.to_str().ok()))
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| json_error(StatusCode::BAD_REQUEST, "Project ID is required"))?;

    let in_project = Some(InteractionProps {
        tenant_id: Some(project_id.to_string()),
        ..props.clone()
    });
    if props.is_root || props.is_master_admin {
        let can_write = !props.is_read_only_credential;
        return Ok(OperatorPrincipal {
            person_id,
            project_id,
            can_execute: can_write,
            can_advance: can_write,
            can_manage_webhook: can_write,
            props: in_project,
        });
    }

    // A block on any permission of a list refuses whoever else the caller is
    // (`assertCanExecuteRunbooks`, `assertCanAdvanceRunbookExecutions`).
    let project = project_id.to_string();
    let holds = |accepted: &[&str]| {
        !props.is_read_only_credential && holds_any_of(props, &project, accepted)
    };
    let can_execute = holds(RUNBOOK_RUN_PERMISSIONS);
    let can_advance = holds(RUNBOOK_ADVANCE_PERMISSIONS);
    let can_manage_webhook = can_execute && holds(RUNBOOK_EDIT_PERMISSIONS);

    Ok(OperatorPrincipal {
        person_id,
        project_id,
        can_execute,
        can_advance,
        can_manage_webhook,
        props: in_project,
    })
}

pub(super) async fn resolve_operator_principal(
    state: &RunbookServerState,
    headers: &HeaderMap,
) -> Result<OperatorPrincipal, Response> {
    if let Some(ref resolver) = state.auth_resolver {
        let mut normalized_headers = headers.clone();
        normalized_headers.remove("x-user-id");
        normalized_headers.remove("x-permissions");
        if !normalized_headers.contains_key("projectid")
            && !normalized_headers.contains_key("tenantid")
        {
            if let Some(pid) = headers.get("x-project-id").cloned() {
                normalized_headers.insert(header::HeaderName::from_static("projectid"), pid);
            }
        }
        let input = AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: normalized_headers,
            body: None,
        };
        let props = resolve_user_middleware(resolver.as_ref(), &input)
            .await
            .map_err(|refusal| refusal_of(&refusal.error))?;
        return principal_from_interaction_props(&props, headers);
    }
    extract_operator_principal(headers)
}

/// The address a request is attributed to for rate limits and lockouts, or
/// `None` when none can be established (Node's `resolveClientIp`).
pub(super) struct ClientAddress(Option<String>);

impl ClientAddress {
    /// What a rate limit counts the caller as: its address, lower-cased, or
    /// `"unknown"` for every caller that cannot be placed (Node's
    /// `RunbookWebhookRateLimit.getAddressKey`).
    pub(super) fn key(&self) -> String {
        self.0
            .as_deref()
            .map_or_else(|| "unknown".to_string(), str::to_lowercase)
    }
}

impl FromRequestParts<Arc<RunbookServerState>> for ClientAddress {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<RunbookServerState>,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0.ip());
        Ok(Self(resolve_client_ip(
            &parts.headers,
            peer,
            state.security.trusted_proxy_hops,
        )))
    }
}

/// Node's `resolveClientIp` (ClientIp.ts). Every proxy appends the peer it
/// accepted the connection from to `X-Forwarded-For`, so only the
/// right-hand end is trustworthy: the entry `trusted_proxy_hops` in from the
/// right is the caller, and one there that is no address is no caller (the
/// entries left of it are whatever the caller sent). With fewer entries
/// than proxies the request did not come through them, and the
/// connection's own peer is the caller.
pub(super) fn resolve_client_ip(
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    trusted_proxy_hops: usize,
) -> Option<String> {
    let peer = peer.and_then(|ip| normalize_ip_candidate(&ip.to_string()));
    if trusted_proxy_hops == 0 {
        return peer;
    }
    // Repeated headers join in wire order; an entry is never dropped, so a
    // caller cannot slide its own value into the position read.
    let raw = headers
        .get_all("x-forwarded-for")
        .iter()
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
        .collect::<Vec<_>>()
        .join(",");
    let entries: Vec<&str> = if raw.trim().is_empty() {
        Vec::new()
    } else {
        raw.split(',').collect()
    };
    match entries.len().checked_sub(trusted_proxy_hops) {
        Some(position) => entries
            .get(position)
            .and_then(|entry| normalize_ip_candidate(entry)),
        None => peer,
    }
}

/// Node's `normalizeIpCandidate`: one `X-Forwarded-For` entry or socket
/// address as a bare IP literal (quotes, `[v6]:port`, `v4:port` and the
/// `::ffff:` mapping of an IPv4 host taken off), or `None` for anything that
/// is not an address, such as Nginx's `unknown`.
pub(super) fn normalize_ip_candidate(candidate: &str) -> Option<String> {
    if candidate.is_empty() || candidate.len() > MAX_IP_CANDIDATE_LENGTH {
        return None;
    }
    let trimmed = candidate.trim();
    let unquoted = trimmed.strip_prefix('"').unwrap_or(trimmed);
    let unquoted = unquoted.strip_suffix('"').unwrap_or(unquoted).trim();
    let mut value = match unquoted
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
    {
        Some((inside, "")) => inside,
        Some((inside, port))
            if port.strip_prefix(':').is_some_and(|digits| {
                !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
            }) =>
        {
            inside
        }
        _ => unquoted,
    };
    if value.contains('.') && value.matches(':').count() == 1 {
        value = value.split(':').next().unwrap_or(value);
    }
    if let Some(mapped) = value
        .get(..7)
        .filter(|prefix| prefix.eq_ignore_ascii_case("::ffff:"))
        .and_then(|_| value.get(7..))
        .filter(|tail| tail.parse::<Ipv4Addr>().is_ok())
    {
        value = mapped;
    }
    value.parse::<IpAddr>().ok().map(|_| value.to_string())
}

/// Why a runbook webhook call was not counted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WebhookBudgetRefusal {
    /// Past the limit: the seconds left in the minute.
    RateLimited(u64),
    /// The shared counter is configured but could not be reached.
    CounterUnavailable,
}

/// What a webhook call is counted against (`RunbookWebhookRateLimit`'s counters).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WebhookCount<'a> {
    /// Its caller, by address and, for IPv6, by network, across every runbook
    /// (`consumeForAddress`).
    Caller(&'a str),
    /// The runbook the call would run (`consumeForRunbook`).
    Runbook(Uuid),
}

impl WebhookBudgetRefusal {
    /// `429` with `rate_limited` and `Retry-After`, or `503` while the counter is away (Node's
    /// `throwRateLimited`).
    pub(super) fn into_response(self, rate_limited: &str) -> Response {
        match self {
            Self::RateLimited(retry_after) => json_error_with_retry_after(
                StatusCode::TOO_MANY_REQUESTS,
                error_body(rate_limited),
                retry_after,
            ),
            Self::CounterUnavailable => json_error(
                StatusCode::SERVICE_UNAVAILABLE,
                RUNBOOK_WEBHOOK_COUNTER_UNAVAILABLE_MESSAGE,
            ),
        }
    }
}

/// A refusal of one of these routes.
pub(super) fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(error_body(message))).into_response()
}

/// What a refusal says: under `error`, as every route of the server has it, and under `message`,
/// for those who read it there.
pub(super) fn error_body(message: &str) -> Value {
    json!({ "error": message, "message": message })
}

/// What a caller is answered when PostgreSQL could not be asked or told something for it: that
/// the server failed, so that it tries again. Why is in the log.
pub(super) fn storage_failed(error: &PgRunbookStoreError, message: &'static str) -> Response {
    tracing::error!(%error, "{message}");
    json_error(StatusCode::INTERNAL_SERVER_ERROR, message)
}

pub(super) fn json_error_with_retry_after(
    status: StatusCode,
    body: Value,
    retry_after_secs: u64,
) -> Response {
    let mut resp = (status, Json(body)).into_response();
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(retry_after_secs));
    resp
}

/// Parses a Runner or AI agent ingest JSON request body, inflating bounded
/// `Content-Encoding: gzip` payloads (`InflatedJsonBody.ts`, `#14412`).
pub fn inflate_ingest_json_body(
    headers: &HeaderMap,
    raw: &[u8],
    max_decompressed_bytes: usize,
) -> Result<Value, Response> {
    let mut codings: Vec<String> = Vec::new();
    for val in headers.get_all(header::CONTENT_ENCODING) {
        let Ok(text) = val.to_str() else {
            return Err(json_error(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Unsupported Content-Encoding header. Only gzip is supported on this endpoint.",
            ));
        };
        for part in text.split(',') {
            let token = part.trim().to_ascii_lowercase();
            if !token.is_empty() {
                codings.push(token);
            }
        }
    }
    let is_gzip = match codings.as_slice() {
        [] => false,
        [only] if only == "identity" => false,
        [only] if only == "gzip" || only == "x-gzip" => true,
        _ => {
            return Err(json_error(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Unsupported Content-Encoding header. Only gzip is supported on this endpoint.",
            ));
        }
    };

    let json_bytes: Cow<'_, [u8]> = if is_gzip {
        if raw.is_empty() {
            return Err(json_error(StatusCode::BAD_REQUEST, "Invalid gzip payload."));
        }
        let limit = u64::try_from(max_decompressed_bytes)
            .unwrap_or(u64::MAX - 1)
            .saturating_add(1);
        let mut decoder = MultiGzDecoder::new(raw).take(limit);
        let mut out = Vec::new();
        if decoder.read_to_end(&mut out).is_err() {
            return Err(json_error(StatusCode::BAD_REQUEST, "Invalid gzip payload."));
        }
        if out.len() > max_decompressed_bytes {
            return Err(json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Decompressed request body exceeds maximum allowed size.",
            ));
        }
        Cow::Owned(out)
    } else {
        if raw.is_empty() {
            return Ok(Value::Object(Map::new()));
        }
        Cow::Borrowed(raw)
    };

    // Counted before it is parsed.
    count_json_values(&json_bytes, RequestBodyLimit::large())
        .map_err(IntoResponse::into_response)?;
    let text = std::str::from_utf8(&json_bytes)
        .map_err(|_| json_error(StatusCode::BAD_REQUEST, "Invalid JSON payload."))?;
    let parsed: Value = js_json::from_str(text)
        .map_err(|_| json_error(StatusCode::BAD_REQUEST, "Invalid JSON payload."))?;
    if is_gzip && !parsed.is_object() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Request body must be a JSON object.",
        ));
    }
    Ok(parsed)
}

pub(super) fn map_inputs_refusal(refusal: RunbookInputsRefusal) -> Response {
    match refusal {
        RunbookInputsRefusal::TooLarge => json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            webhook_messages::BODY_TOO_LARGE,
        ),
        RunbookInputsRefusal::TooDeep => {
            json_error(StatusCode::BAD_REQUEST, webhook_messages::BODY_TOO_DEEP)
        }
        RunbookInputsRefusal::NulCharacter => {
            json_error(StatusCode::BAD_REQUEST, webhook_messages::NUL_CHARACTER)
        }
        RunbookInputsRefusal::NotAnObject => json_error(
            StatusCode::BAD_REQUEST,
            webhook_messages::BODY_NOT_AN_OBJECT,
        ),
    }
}

/// What whoever starts a run or moves it along is told when the queue did not take it.
const RUN_NOT_QUEUED_MESSAGE: &str = "OneUptime could not queue this run. Please try again.";

/// What an operator route answers for an engine refusal, in Node's words
/// where Node has them (RunbookAPI: "Runbook not found", "Runbook is
/// disabled", "Runbook has no steps to run").
pub(super) fn map_engine_error(err: EngineError) -> Response {
    match err {
        EngineError::ProjectMismatch => {
            json_error(StatusCode::UNPROCESSABLE_ENTITY, OTHER_PROJECT_MESSAGE)
        }
        EngineError::LinkedRecordOfAnotherProject(_) => {
            json_error(StatusCode::BAD_REQUEST, &err.to_string())
        }
        EngineError::InvalidInputs(r) => map_inputs_refusal(r),
        // A step action the run's state refuses (Node's BadDataException).
        EngineError::Conflict(msg) => json_error(StatusCode::BAD_REQUEST, &msg),
        EngineError::QueueDispatchFailed(why) => {
            tracing::error!(%why, "A runbook's run could not be queued");
            json_error(StatusCode::SERVICE_UNAVAILABLE, RUN_NOT_QUEUED_MESSAGE)
        }
        EngineError::Storage(why) => answer_unexplained(why, ErrorField::Error),
        // A run or step gone between its lookup and the engine's (a race),
        // and a governance refusal, which no engine call these routes make
        // returns, answer alike in the engine's words.
        EngineError::RunbookNotFound
        | EngineError::ExecutionNotFound
        | EngineError::StepNotFound => json_error(StatusCode::NOT_FOUND, &as_sentence(&err)),
        EngineError::RunbookDisabled | EngineError::NoSteps | EngineError::Governance(_) => {
            json_error(StatusCode::BAD_REQUEST, &as_sentence(&err))
        }
    }
}

/// The engine's message as a sentence ("runbook is disabled" becomes Node's
/// "Runbook is disabled").
pub(super) fn as_sentence(err: &EngineError) -> String {
    let message = err.to_string();
    let mut chars = message.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

// ============================================================================
// Operator & Webhook Handlers (`/runbook/*`)
// ============================================================================

/// What an operator route answers for a refusal of the database's own. What a database that
/// failed says is for the log alone.
pub(super) fn refusal_of(refused: &DbError) -> Response {
    if let DbError::Database(why) = refused {
        return answer_unexplained(why, ErrorField::Error);
    }
    let status =
        StatusCode::from_u16(refused.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_error(status, &refused.to_string())
}

/// Reads the ID `given` for `name`. What is no ID is refused, naming it.
fn read_id(name: &str, given: &Value) -> Result<Uuid, Response> {
    extract_uuid(given).map_err(|_not_an_id| refusal_of(&invalid_id_in_query(name, given)))
}

/// The records the body of a run's start links it to. A field that is missing, null or an empty
/// text links it to none.
fn linked_records(body: &Value) -> Result<Linked, Response> {
    let linked = |field: &str| {
        body.get(field)
            .filter(|id| !id.is_null() && id.as_str() != Some(""))
            .map(|id| read_id(field, id))
            .transpose()
    };
    Ok(Linked {
        incident: linked("incidentId")?,
        alert: linked("alertId")?,
        scheduled_maintenance: linked("scheduledMaintenanceId")?,
    })
}

/// Refuses `principal` who may not move `run` along for the private record it is linked to. One
/// who does not see that record is told `not_found`, which is what the route says of a run that
/// is not there. A run of another project is left to the engine, which refuses it.
pub(super) async fn check_may_advance(
    state: &RunbookServerState,
    principal: &OperatorPrincipal,
    run: Option<&RunbookExecution>,
    not_found: &str,
) -> Result<(), Response> {
    let run = run.filter(|run| run.project_id == principal.project_id);
    let (Some(records), Some(props), Some(run)) = (&state.linked_records, &principal.props, run)
    else {
        return Ok(());
    };
    let linked = Linked {
        incident: run.incident_id,
        alert: run.alert_id,
        ..Linked::default()
    };
    records
        .check_may_advance(run.id, linked, props)
        .await
        .map_err(|refused| match refused {
            DbError::NotFound(_) => json_error(StatusCode::NOT_FOUND, not_found),
            refused => refusal_of(&refused),
        })?;
    // Whoever may run its runbook moves a run along (`RunbookRunAccess.assertMayAdvance`).
    match records
        .reaches_runbook(
            principal.project_id,
            run.runbook_id,
            props,
            &RUNBOOK_ADVANCE_GRANULAR_PERMISSIONS,
        )
        .await
    {
        Ok(true) => Ok(()),
        Ok(false) => Err(json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            RUNBOOK_ADVANCE_REFUSED_MESSAGE,
        )),
        Err(refused) => Err(refusal_of(&refused)),
    }
}

/// Refuses operator Runbook routes with HTTP 403 (`ProductSwitchedOffException`) while
/// `ProductKey::Runbooks` is switched off on the server
/// (`ServerProductRoutes.refuseWhileOff(ProductKey.Runbooks)`).
pub(super) async fn refuse_while_runbooks_off(state: &RunbookServerState) -> Result<(), Response> {
    let Some(products) = state.server_products() else {
        return Ok(());
    };
    if let Err(err) = products.assert_product_is_on(ProductKey::Runbooks).await {
        let wire = route_error_answer(&err, None);
        let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::FORBIDDEN);
        return Err((status, Json(Value::Object(wire.body))).into_response());
    }
    Ok(())
}

/// What whoever completes or skips a step is told when there is no such step or run.
const STEP_OR_RUN_NOT_FOUND_MESSAGE: &str = "Step or execution not found";

/// What whoever starts a run is told when the records it is to be linked to could not be read.
const LINKED_RECORDS_UNREAD_MESSAGE: &str =
    "OneUptime could not read what this run is linked to, so it did not start. Please try again.";

pub(super) async fn handle_operator_run_runbook(
    State(state): State<Arc<RunbookServerState>>,
    Path(runbook_id_str): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(refusal) = refuse_while_runbooks_off(&state).await {
        return refusal;
    }
    let principal = match resolve_operator_principal(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !principal.can_execute {
        return json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            RUNBOOK_RUN_REFUSED_MESSAGE,
        );
    }

    let runbook_id = match read_id("runbookId", &Value::String(runbook_id_str)) {
        Ok(id) => id,
        Err(refused) => return refused,
    };

    if body.len() > RUNBOOK_INPUTS_MAX_BYTES {
        return map_inputs_refusal(RunbookInputsRefusal::TooLarge);
    }

    let parsed_body: Value = if body.is_empty() {
        Value::Object(Map::new())
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(_) => return map_inputs_refusal(RunbookInputsRefusal::NotAnObject),
        }
    };

    let inputs_body = parsed_body.get("inputs").cloned();
    let linked = match linked_records(&parsed_body) {
        Ok(linked) => linked,
        Err(refused) => return refused,
    };

    let runbook = match state.load_runbook(runbook_id).await {
        Ok(runbook) => runbook,
        Err(err) => return answer_unexplained(err, ErrorField::Error),
    };
    // The runbooks the grant that lets them run reaches, by its labels and owned scope
    // (`RunbookRunAccess.assertMayStart`). One that is not there, or another project's, is the
    // engine's to refuse.
    if let (Some(_), Some(records), Some(props)) = (
        runbook.filter(|runbook| runbook.project_id == principal.project_id),
        &state.linked_records,
        &principal.props,
    ) {
        match records
            .reaches_runbook(
                principal.project_id,
                runbook_id,
                props,
                &RUNBOOK_RUN_GRANULAR_PERMISSIONS,
            )
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                return json_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    RUNBOOK_RUN_REFUSED_MESSAGE,
                )
            }
            Err(refused) => return refusal_of(&refused),
        }
    }
    // The record a run is linked to is one its starter may read, and a private one takes a run
    // only from its owners. It is asked first, as it says the same of a record they may not read
    // as of one that is not there.
    if let (Some(records), Some(props)) = (&state.linked_records, &principal.props) {
        let may_start = records.check_may_start(principal.project_id, linked, props);
        if let Err(refused) = may_start.await {
            return refusal_of(&refused);
        }
    }

    if let Some(ref store) = state.pg_store {
        let not_the_projects = store
            .linked_record_of_another_project(
                principal.project_id,
                linked.incident,
                linked.alert,
                linked.scheduled_maintenance,
            )
            .await;
        match not_the_projects {
            Ok(None) => {
                for linked_id in [linked.incident, linked.alert, linked.scheduled_maintenance]
                    .into_iter()
                    .flatten()
                {
                    state
                        .engine
                        .register_linked_record(linked_id, principal.project_id);
                }
            }
            Ok(Some(kind)) => {
                return map_engine_error(EngineError::LinkedRecordOfAnotherProject(kind))
            }
            Err(error) => return storage_failed(&error, LINKED_RECORDS_UNREAD_MESSAGE),
        }
    }

    // The `RunbookExecution` row is written to PostgreSQL BEFORE the 1-attempt
    // `Runbook:Execute` job is enqueued (#14460 Finding 7).
    match state
        .engine
        .start_execution_by(
            StartRunbookRequest {
                runbook_id,
                project_id: principal.project_id,
                trigger_type: crate::engine::RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body,
                raw_body_len: Some(body.len()),
                incident_id: linked.incident,
                alert_id: linked.alert,
                scheduled_maintenance_id: linked.scheduled_maintenance,
                triggered_by_user_id: principal.person_id,
            },
            &principal.on_behalf_of(),
            Utc::now(),
        )
        .await
    {
        Ok(exec) => (
            StatusCode::OK,
            Json(json!({
                "runbookExecutionId": exec.id,
                "status": exec.status,
            })),
        )
            .into_response(),
        Err(err) => map_engine_error(err),
    }
}

/// The text a step action carries in `field` (Node reads `notes` to
/// complete and `reason` to skip), when it is text; a body that is not a
/// JSON object carries none.
pub(super) fn step_action_note(body: &Bytes, field: &str) -> Option<String> {
    serde_json::from_slice::<Value>(body)
        .unwrap_or(Value::Null)
        .get(field)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

pub(super) async fn handle_complete_manual_step(
    State(state): State<Arc<RunbookServerState>>,
    Path((execution_id_str, step_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle_manual_step_action(
        state,
        execution_id_str,
        step_id,
        headers,
        step_action_note(&body, "notes"),
        ManualStepAction::Complete,
    )
    .await
}

pub(super) async fn handle_skip_manual_step(
    State(state): State<Arc<RunbookServerState>>,
    Path((execution_id_str, step_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle_manual_step_action(
        state,
        execution_id_str,
        step_id,
        headers,
        step_action_note(&body, "reason"),
        ManualStepAction::Skip,
    )
    .await
}

/// Node's RunbookAPI `advanceStep`: no version is asked of the client (the
/// run's own state guards the write), a run or step that is not there is
/// one 404, and a refused action is a 400 (`map_engine_error`).
pub(super) async fn handle_manual_step_action(
    state: Arc<RunbookServerState>,
    execution_id_str: String,
    step_id: String,
    headers: HeaderMap,
    note: Option<String>,
    action: ManualStepAction,
) -> Response {
    if let Err(refusal) = refuse_while_runbooks_off(&state).await {
        return refusal;
    }
    let principal = match resolve_operator_principal(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !principal.can_advance {
        return json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            RUNBOOK_ADVANCE_REFUSED_MESSAGE,
        );
    }
    let execution_id = match read_id("executionId", &Value::String(execution_id_str)) {
        Ok(id) => id,
        Err(refused) => return refused,
    };
    // Node looks the run and its step up before deciding anything: a run or
    // a step of it that is not there is one 404, whatever state the run is
    // in (another project's run is refused by the engine).
    let loaded_exec = match state.load_execution(execution_id).await {
        Ok(exec) => exec,
        Err(err) => return answer_unexplained(err, ErrorField::Error),
    };
    let is_known = loaded_exec.as_ref().is_some_and(|exec| {
        exec.project_id != principal.project_id
            || exec.step_executions.iter().any(|s| s.step.id == step_id)
    });
    if !is_known {
        return json_error(StatusCode::NOT_FOUND, STEP_OR_RUN_NOT_FOUND_MESSAGE);
    }
    let may_advance = check_may_advance(
        &state,
        &principal,
        loaded_exec.as_ref(),
        STEP_OR_RUN_NOT_FOUND_MESSAGE,
    );
    if let Err(refused) = may_advance.await {
        return refused;
    }

    match state
        .engine
        .complete_or_skip_manual_step(
            execution_id,
            principal.project_id,
            &step_id,
            action,
            None,
            &principal.on_behalf_of(),
            note,
            Utc::now(),
        )
        .await
    {
        Ok(_updated) => (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response(),
        Err(err) => map_engine_error(err),
    }
}

pub(super) async fn handle_cancel_execution(
    State(state): State<Arc<RunbookServerState>>,
    Path(execution_id_str): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(refusal) = refuse_while_runbooks_off(&state).await {
        return refusal;
    }
    let principal = match resolve_operator_principal(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !principal.can_advance {
        return json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            RUNBOOK_ADVANCE_REFUSED_MESSAGE,
        );
    }
    let execution_id = match read_id("executionId", &Value::String(execution_id_str)) {
        Ok(id) => id,
        Err(refused) => return refused,
    };
    let run = match state.load_execution(execution_id).await {
        Ok(run) => run,
        Err(err) => return answer_unexplained(err, ErrorField::Error),
    };
    let may_advance = check_may_advance(&state, &principal, run.as_ref(), RUN_NOT_FOUND_MESSAGE);
    if let Err(refused) = may_advance.await {
        return refused;
    }

    match state
        .engine
        .cancel_execution(
            execution_id,
            principal.project_id,
            &principal.on_behalf_of(),
            Utc::now(),
        )
        .await
    {
        Ok(run) => (StatusCode::OK, Json(json!({ "status": run.status }))).into_response(),
        // A run that ended first is left as it is, and the answer says how it ended.
        Err(EngineError::Conflict(message)) => match state.load_execution(execution_id).await {
            Ok(Some(run)) if run.status.is_terminal() => {
                (StatusCode::OK, Json(json!({ "status": run.status }))).into_response()
            }
            Ok(_) => map_engine_error(EngineError::Conflict(message)),
            Err(err) => answer_unexplained(err, ErrorField::Error),
        },
        Err(EngineError::ExecutionNotFound) => {
            json_error(StatusCode::NOT_FOUND, RUN_NOT_FOUND_MESSAGE)
        }
        Err(err) => map_engine_error(err),
    }
}

/// `GET /runbook/webhook/{runbookId}/{secretKey}` -> `405 Method Not Allowed` with `Allow: POST`.
pub(super) async fn handle_webhook_get_refused() -> Response {
    let mut resp = json_error(
        StatusCode::METHOD_NOT_ALLOWED,
        webhook_messages::GET_NOT_ALLOWED,
    );
    resp.headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("POST"));
    resp
}

/// Exact `ProjectBlockedException` message (`ExceptionMessages.ProjectBlocked`).
const PROJECT_BLOCKED_MESSAGE: &str =
    "This project has been blocked. Please contact your administrator.";

/// The inputs a webhook call's body gives its run: a JSON object's values, whatever the
/// `Content-Type` says it is, or a form's fields. A body of another type that is no JSON object
/// (text, XML, a file) is not read, as on Node: the run starts without inputs.
fn webhook_inputs(headers: &HeaderMap, body: &[u8]) -> Result<Value, Response> {
    let text = std::str::from_utf8(body).unwrap_or_default();
    if body.len() > RUNBOOK_INPUTS_MAX_BYTES {
        let is_read = match media_type_of(headers).as_str() {
            "application/json" | "application/x-www-form-urlencoded" => true,
            _ => is_json_object(text),
        };
        return if is_read {
            Err(map_inputs_refusal(RunbookInputsRefusal::TooLarge))
        } else {
            Ok(json!({}))
        };
    }
    match js_json::from_str::<Value>(text) {
        Ok(object) if object.is_object() => Ok(object),
        _ => read_body(headers, body, RequestBodyLimit::large())
            .map(Value::from)
            .map_err(IntoResponse::into_response),
    }
}

/// What a webhook call is answered when the engine did not start its run
/// (`getStartRefusalException`).
fn map_webhook_start_error(err: EngineError) -> Response {
    match err {
        EngineError::RunbookNotFound => {
            json_error(StatusCode::NOT_FOUND, webhook_messages::NOT_FOUND)
        }
        EngineError::RunbookDisabled => {
            json_error(StatusCode::FORBIDDEN, webhook_messages::RUNBOOK_OFF)
        }
        EngineError::NoSteps => json_error(StatusCode::BAD_REQUEST, webhook_messages::NO_STEPS),
        EngineError::QueueDispatchFailed(why) => {
            tracing::error!(%why, "The run of a webhook call could not be queued");
            json_error(
                StatusCode::SERVICE_UNAVAILABLE,
                RUNBOOK_WEBHOOK_COUNTER_UNAVAILABLE_MESSAGE,
            )
        }
        other => map_engine_error(other),
    }
}

/// Whether `text` is a JSON object, found without keeping what it holds.
fn is_json_object(text: &str) -> bool {
    let json = text.trim_start_matches('\u{feff}').trim_start();
    json.starts_with('{') && serde_json::from_str::<IgnoredAny>(json).is_ok()
}

/// `POST /runbook/webhook/{runbookId}/{secretKey}` enforcing the exact 8-step security order:
/// 1. Rate-limit of the caller's address and, for IPv6, of its network
/// 2. Constant-time SHA-256 secret compare
/// 3. `404` anti-oracle on missing runbook / bad UUID / missing or mismatched secret
/// 4. `403` if webhook or runbook disabled, or owning project is blocked
/// 5. 64 KiB / JSON object / depth-32 / zero-NUL input validation
/// 6. Per-runbook rate-limit
/// 7. `RUNBOOK_WEBHOOK_MAX_ACTIVE_RUNS` concurrency cap
/// 8. Start execution via `engine.start_execution`
pub(super) async fn handle_webhook_post(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    Path((runbook_id_str, secret_key)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let now = Utc::now();

    // Step 1: rate-limit of the caller (even for wrong keys / missing runbooks).
    if let Err(refusal) = state
        .count_webhook_call(WebhookCount::Caller(&client.key()))
        .await
    {
        return refusal.into_response(webhook_messages::TOO_MANY_CALLS);
    }

    // Step 2 & 3: Constant-time SHA-256 secret compare + 404 anti-oracle.
    let runbook_id = Uuid::parse_str(&runbook_id_str).ok();
    let runbook = match runbook_id {
        Some(id) => match state.load_runbook(id).await {
            Ok(rb) => rb,
            Err(err) => return answer_unexplained(err, ErrorField::Error),
        },
        None => None,
    };
    let stored_secret = runbook
        .as_ref()
        .and_then(|rb| rb.webhook_secret_key.as_deref())
        .unwrap_or("");
    let matched =
        timing_safe_equal(&secret_key, stored_secret) && is_webhook_secret_key_shape(stored_secret);

    let Some(runbook) = runbook.filter(|_| matched) else {
        return json_error(StatusCode::NOT_FOUND, webhook_messages::NOT_FOUND);
    };

    // Step 4: 403 if webhook or runbook is disabled, or owning project is blocked
    // (caller holds valid secret key — anti-oracle 404 already ran above).
    if !runbook.is_webhook_enabled {
        return json_error(StatusCode::FORBIDDEN, webhook_messages::WEBHOOK_OFF);
    }
    if !runbook.is_enabled {
        return json_error(StatusCode::FORBIDDEN, webhook_messages::RUNBOOK_OFF);
    }
    if let Some(store) = &state.pg_store {
        let blocked: Option<bool> = match sqlx::query_scalar(
            r#"SELECT COALESCE("isBlocked", FALSE)
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(runbook.project_id)
        .fetch_optional(store.pool())
        .await
        {
            Ok(val) => val,
            Err(err) => return answer_unexplained(err, ErrorField::Error),
        };
        if blocked == Some(true) {
            return json_error(StatusCode::FORBIDDEN, PROJECT_BLOCKED_MESSAGE);
        }
    }

    // Step 5: 64 KiB / JSON object / depth-32 / zero-NUL input validation.
    let inputs = match webhook_inputs(&headers, &body) {
        Ok(inputs) => inputs,
        Err(refusal) => return refusal,
    };
    if let Err(refusal) = validate_runbook_inputs(Some(&inputs), None) {
        return map_inputs_refusal(refusal);
    }

    // Step 6: Per-runbook rate-limit.
    if let Err(refusal) = state
        .count_webhook_call(WebhookCount::Runbook(runbook.id))
        .await
    {
        let limit = state.security.webhook_runbook_per_minute;
        return refusal.into_response(&webhook_messages::too_many_starts(limit));
    }

    // Step 7: Concurrency cap (`RUNBOOK_WEBHOOK_MAX_ACTIVE_RUNS`).
    let active_runs = match &state.pg_store {
        Some(store) => match store.count_active_webhook_runs(runbook.id).await {
            Ok(count) => count,
            Err(err) => return answer_unexplained(err, ErrorField::Error),
        },
        None => state.engine.count_active_webhook_runs(runbook.id),
    };
    if active_runs >= state.security.webhook_max_active_runs {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            &webhook_messages::too_many_active_runs(state.security.webhook_max_active_runs),
        );
    }

    // Step 8: Start execution through `RunbookExecutionEngine` (writes row before enqueue).
    match state
        .engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: runbook.id,
                project_id: runbook.project_id,
                trigger_type: crate::engine::RunbookTriggerType::Webhook,
                trigger_details: client
                    .0
                    .as_ref()
                    .map(|ip| Map::from_iter([("callerIp".to_string(), json!(ip))])),
                inputs_body: Some(inputs),
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            now,
        )
        .await
    {
        Ok(exec) => (
            StatusCode::OK,
            Json(json!({
                "runbookExecutionId": exec.id,
                "status": exec.status,
            })),
        )
            .into_response(),
        Err(err) => map_webhook_start_error(err),
    }
}

/// Node's `RunbookWebhookAPI.assertMayManage`: an operator of the project, a
/// runbook of that project (a bad id, a missing runbook and another
/// project's are one 404, so the route says nothing of runbooks the caller
/// cannot reach), and only then the grant to manage its webhook.
pub(super) async fn authorize_webhook_key_route(
    state: &RunbookServerState,
    headers: &HeaderMap,
    runbook_id_str: &str,
) -> Result<(OperatorPrincipal, crate::engine::Runbook), Response> {
    refuse_while_runbooks_off(state).await?;
    let principal = resolve_operator_principal(state, headers).await?;
    let loaded = match Uuid::parse_str(runbook_id_str).ok() {
        Some(id) => state
            .load_runbook(id)
            .await
            .map_err(|err| answer_unexplained(err, ErrorField::Error))?,
        None => None,
    };
    let runbook = loaded
        .filter(|rb| rb.project_id == principal.project_id)
        .ok_or_else(|| json_error(StatusCode::NOT_FOUND, "Runbook not found."))?;
    // Enforce per-record label, owner, block, column-update, and run-reachability RBAC
    // matching Node's `RunbookTriggerAccess.assertMayManageWebhook` when backed by PostgreSQL.
    if let (Some(records), Some(props)) = (&state.linked_records, &principal.props) {
        match records
            .check_may_manage_webhook(principal.project_id, runbook.id, props)
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                return Err(json_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    RUNBOOK_WEBHOOK_URL_REFUSED_MESSAGE,
                ));
            }
            Err(refused) => return Err(refusal_of(&refused)),
        }
    } else if !principal.can_manage_webhook {
        return Err(json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            RUNBOOK_WEBHOOK_URL_REFUSED_MESSAGE,
        ));
    }
    Ok((principal, runbook))
}

/// A webhook key route's answer, never cached.
pub(super) fn no_store_json(body: Value) -> Response {
    let mut resp = (StatusCode::OK, Json(body)).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

pub(super) async fn handle_read_webhook_secret(
    State(state): State<Arc<RunbookServerState>>,
    Path(runbook_id_str): Path<String>,
    headers: HeaderMap,
) -> Response {
    let mut rb = match authorize_webhook_key_route(&state, &headers, &runbook_id_str).await {
        Ok((_, rb)) => rb,
        Err(r) => return r,
    };
    // Node's readSecretKey: only a key the server could have made is shown,
    // and a webhook that is on always has a URL to show, so its key is made
    // on the first read (RunbookService.ensureWebhookSecretKey). Made
    // without an audit entry, as Node's is: nothing a caller sent changed.
    let mut secret_key = rb
        .webhook_secret_key
        .clone()
        .filter(|key| is_webhook_secret_key_shape(key));
    if secret_key.is_none() && rb.is_webhook_enabled {
        let key = generate_webhook_secret_key();
        if let Some(ref store) = state.pg_store {
            match store
                .update_webhook_secret(rb.id, rb.project_id, &key)
                .await
            {
                Ok(true) => {}
                Ok(false) => {
                    return json_error(StatusCode::NOT_FOUND, "Runbook not found.");
                }
                Err(err) => {
                    tracing::error!(
                        runbook_id = %rb.id,
                        error = %err,
                        "failed to persist generated runbook webhook secret"
                    );
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to save runbook webhook secret.",
                    );
                }
            }
        }
        rb.webhook_secret_key = Some(key.clone());
        state.engine.upsert_runbook(rb.clone());
        secret_key = Some(key);
    }
    no_store_json(json!({
        "secretKey": secret_key,
        "isWebhookEnabled": rb.is_webhook_enabled,
    }))
}

/// Records a runbook webhook secret rotation in the project's AuditLog (Node's
/// `RunbookWebhookAPI.resetSecretKey` -> `AuditLogService.recordUpdate` with
/// `includeColumns: ["webhookSecretKey"]`). Uses distinct redacted markers so the audit
/// entry records that the secret changed without placing plaintext keys in audit payloads.
async fn record_webhook_secret_reset_audit(
    state: &RunbookServerState,
    principal: &OperatorPrincipal,
    runbook: &crate::engine::Runbook,
    had_secret_before: bool,
) {
    let Some(audit_emitter) = state.audit_emitter() else {
        return;
    };
    let (user_id, actor_type, actor_id, api_key_name, mcp_client_name, workflow_name) =
        if let Some(ref props) = principal.props {
            let (actor_type, actor_id) = props.actor_attribution();
            (
                props.user_id.clone(),
                actor_type.to_string(),
                actor_id,
                props.api_key_name.clone(),
                props.mcp_client_name.clone(),
                props.workflow_name.clone(),
            )
        } else {
            let uid = principal.person_id.map(|id| id.to_string());
            (uid.clone(), "User".to_string(), uid, None, None, None)
        };
    let before_secret = if had_secret_before {
        Value::String("[REDACTED:previous]".to_string())
    } else {
        Value::Null
    };
    let after_secret = Value::String("[REDACTED:rotated]".to_string());
    audit_emitter
        .record_update(AuditUpdate {
            event: AuditEvent {
                table_name: "Runbook".to_string(),
                operation: "update".to_string(),
                record_id: runbook.id.to_string(),
                tenant_id: Some(principal.project_id.to_string()),
                user_id,
                actor_type,
                actor_id,
                api_key_name,
                mcp_client_name,
                workflow_name,
                workflow_run_as_audit: None,
            },
            before: Map::from_iter([
                ("name".to_string(), Value::String(runbook.name.clone())),
                ("webhookSecretKey".to_string(), before_secret),
            ]),
            after: Map::from_iter([
                ("name".to_string(), Value::String(runbook.name.clone())),
                ("webhookSecretKey".to_string(), after_secret),
            ]),
            include_columns: vec!["webhookSecretKey".to_string()],
        })
        .await;
}

pub(super) async fn handle_reset_webhook_secret(
    State(state): State<Arc<RunbookServerState>>,
    Path(runbook_id_str): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (principal, rb) = match authorize_webhook_key_route(&state, &headers, &runbook_id_str).await
    {
        Ok(found) => found,
        Err(r) => return r,
    };
    let had_secret_before = rb
        .webhook_secret_key
        .as_deref()
        .is_some_and(|key| !key.is_empty());
    let new_key = generate_webhook_secret_key();
    if let Some(ref store) = state.pg_store {
        match store
            .update_webhook_secret(rb.id, principal.project_id, &new_key)
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                return json_error(StatusCode::NOT_FOUND, "Runbook not found.");
            }
            Err(err) => {
                tracing::error!(
                    runbook_id = %rb.id,
                    error = %err,
                    "failed to persist rotated runbook webhook secret"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save rotated runbook webhook secret.",
                );
            }
        }
    }
    let kept = state
        .engine
        .set_webhook_secret(rb.id, principal.project_id, new_key);
    match kept {
        Ok(key) => {
            record_webhook_secret_reset_audit(&state, &principal, &rb, had_secret_before).await;
            no_store_json(json!({ "secretKey": key }))
        }
        Err(err) => map_engine_error(err),
    }
}
