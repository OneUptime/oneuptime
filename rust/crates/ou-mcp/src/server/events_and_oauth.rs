//! Live closed-loop SSE events (`/mcp/events`), outbound webhooks (`/mcp/webhooks`), and OAuth 2.1 HTTP handlers.

use crate::authorization::authorization_location;
use crate::catalog::WritePolicy;
use crate::closed_loop_events::{
    format_sse_comment, format_sse_event, format_sse_retry, parse_mcp_event_filter_query,
    to_public_webhook_subscription, validate_webhook_subscription_input, McpEventFilterQueryInput,
};
use crate::consent::{self, ConsentCall};
use crate::event_broadcaster::{
    McpSseSubscribeRefusal, McpSseSubscription, RegisterWebhookRequest, WebhookRegistrationError,
};
use crate::oauth::{
    AuthorizeParams, BearerChallenge, ClientMetadata, McpRateLimitBucket, OAuthParameters,
    RevocationParams, TokenEndpointParams,
};
use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::http::{header, Extensions, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use futures::stream;
use ou_db_pg::holds_project_wide;
use ou_security::request_body::charset_of;
use ou_security::{is_json_body_content_type, qs};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::convert::Infallible;
use std::sync::Arc;

/// Supported MCP protocol revisions (oldest-first for highest-common-version negotiation).
///
/// The MCP SDK's own list, which Node's server speaks (`SUPPORTED_PROTOCOL_VERSIONS` in
/// `@modelcontextprotocol/sdk`), oldest first.
use super::*;

// ============================================================================
// 6. Live Closed-Loop SSE Events (`/mcp/events`) & Outbound Webhooks (`/mcp/webhooks`)
// ============================================================================
//
// Full port of Node's `McpEventsRouteHandler`:
//   - `GET    /mcp/events`       Authenticated, tenant-scoped live SSE notification stream
//   - `POST   /mcp/webhooks`     Register a signed outbound agent event webhook
//   - `GET    /mcp/webhooks`     List registered agent event webhooks (secrets omitted)
//   - `DELETE /mcp/webhooks/:id` Delete a registered agent event webhook

const EVENTS_SIGN_IN_REQUIRED_DESCRIPTION: &str = "Authentication is required for MCP events and webhooks. Sign in with OneUptime, or send a OneUptime API key in the x-api-key header.";
const EVENTS_READ_ONLY_SCOPE_DESCRIPTION: &str = "This connection was authorized as read-only, and managing MCP event webhooks makes changes. Authorize again and allow read and write access to use it.";

fn no_store_json(status: StatusCode, body: Value) -> Response {
    let mut resp = (status, Json(body)).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn events_write_policy_refusal(policy: WritePolicy) -> &'static str {
    if policy.read_only {
        "This MCP server is running in read-only mode (MCP_READ_ONLY), so managing MCP event webhooks is disabled."
    } else {
        "Destructive operations are disabled on this MCP server (MCP_ALLOW_DESTRUCTIVE=false), so deleting MCP event webhooks is disabled."
    }
}

struct AuthenticatedEventContext {
    project_id: String,
}

async fn authenticate_mcp_event_request(
    state: &McpState,
    headers: &HeaderMap,
    require_write: bool,
) -> Result<AuthenticatedEventContext, Response> {
    let cred = resolve_request_credential(state, headers)
        .await
        .map_err(challenge_to_response)?;

    let required_permissions = if require_write {
        MCP_WEBHOOKS_WRITE_PERMISSIONS
    } else {
        MCP_EVENTS_READ_PERMISSIONS
    };

    match cred {
        McpCredential::None => {
            if !state.oauth.config.disabled {
                return Err(challenge_to_response(BearerChallenge::unauthorized(
                    &state.oauth.config,
                    EVENTS_SIGN_IN_REQUIRED_DESCRIPTION,
                )));
            }
            Err(no_store_json(
                StatusCode::UNAUTHORIZED,
                json!({
                    "error": "unauthorized",
                    "error_description": EVENTS_SIGN_IN_REQUIRED_DESCRIPTION
                }),
            ))
        }
        McpCredential::OAuth(principal) => {
            if require_write && !principal.can_write {
                return Err(challenge_to_response(BearerChallenge::insufficient_scope(
                    &state.oauth.config,
                    EVENTS_READ_ONLY_SCOPE_DESCRIPTION,
                )));
            }
            let project_id = principal.project_id.trim().to_string();
            if project_id.is_empty() {
                return Err(challenge_to_response(BearerChallenge::unauthorized(
                    &state.oauth.config,
                    "The access token is not bound to a project.",
                )));
            }
            refuse_blocked_project(state, &project_id).await?;
            if !holds_project_wide(&principal.permissions, required_permissions) {
                return Err(no_store_json(
                    StatusCode::FORBIDDEN,
                    json!({
                        "error": "forbidden",
                        "error_description": if require_write {
                            "You do not have permission to manage MCP event webhooks in this project."
                        } else {
                            "You do not have permission to read MCP events in this project."
                        }
                    }),
                ));
            }
            Ok(AuthenticatedEventContext { project_id })
        }
        McpCredential::ApiKey {
            identity: None,
            error: Some(ApiKeyVerificationError::PaymentRequired(reason)),
            ..
        } => Err(no_store_json(
            StatusCode::PAYMENT_REQUIRED,
            json!({
                "error": "payment_required",
                "error_description": reason
            }),
        )),
        McpCredential::ApiKey {
            identity: None,
            error: Some(ApiKeyVerificationError::Blocked(reason)),
            ..
        } => Err(no_store_json(
            StatusCode::FORBIDDEN,
            json!({
                "error": "project_blocked",
                "error_description": reason
            }),
        )),
        McpCredential::ApiKey {
            identity: None,
            error: Some(ApiKeyVerificationError::Internal(_)),
            ..
        } => Err(no_store_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({
                "error": "server_error",
                "error_description": "Failed to verify API Key."
            }),
        )),
        McpCredential::ApiKey { identity: None, .. } => Err(no_store_json(
            StatusCode::UNAUTHORIZED,
            json!({
                "error": "invalid_api_key",
                "error_description": "Invalid API Key."
            }),
        )),
        McpCredential::ApiKey {
            identity: Some(id), ..
        } => {
            let Some(project_id) = id
                .project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
            else {
                return Err(no_store_json(
                    StatusCode::UNAUTHORIZED,
                    json!({
                        "error": "invalid_api_key",
                        "error_description": "Invalid API Key."
                    }),
                ));
            };
            refuse_blocked_project(state, &project_id).await?;
            if let Some(guard) = &state.project_event_guard {
                if let Some(reason) = guard.api_key_plan_cutoff_refusal(&project_id).await {
                    return Err(no_store_json(
                        StatusCode::PAYMENT_REQUIRED,
                        json!({
                            "error": "payment_required",
                            "error_description": reason
                        }),
                    ));
                }
            }
            if require_write && !id.can_write {
                return Err(no_store_json(
                    StatusCode::FORBIDDEN,
                    json!({
                        "error": "insufficient_scope",
                        "error_description": EVENTS_READ_ONLY_SCOPE_DESCRIPTION
                    }),
                ));
            }
            // Events are the whole project's, so a key limited to some of its labels reads none.
            if !id.is_master_admin && !holds_project_wide(&id.permissions, required_permissions) {
                return Err(no_store_json(
                    StatusCode::FORBIDDEN,
                    json!({
                        "error": "forbidden",
                        "error_description": if require_write {
                            "This API key does not have permission to manage MCP event webhooks in this project."
                        } else {
                            "This API key does not have permission to read MCP events in this project."
                        }
                    }),
                ));
            }
            Ok(AuthenticatedEventContext { project_id })
        }
    }
}

/// Refuses a request about the events of a project that is blocked.
async fn refuse_blocked_project(state: &McpState, project_id: &str) -> Result<(), Response> {
    let Some(guard) = &state.project_event_guard else {
        return Ok(());
    };
    match guard.is_project_blocked(project_id).await {
        Ok(false) => Ok(()),
        Ok(true) => Err(no_store_json(
            StatusCode::FORBIDDEN,
            json!({
                "error": "project_blocked",
                "error_description": "This project has been blocked."
            }),
        )),
        Err(why) => {
            ou_runtime::requests::failed_because(why);
            Err(no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({
                    "error": "server_error",
                    "error_description": "Failed to read the project. Please try again."
                }),
            ))
        }
    }
}

fn reject_if_cross_tenant_project(
    requested_project_id: Option<&Value>,
    authenticated_project_id: &str,
) -> Option<Response> {
    let val = requested_project_id?;
    if val.is_null() {
        return None;
    }
    let candidate = match val {
        Value::String(s) => s.trim().to_ascii_lowercase(),
        Value::Array(items) => items
            .first()
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default(),
        other => other.to_string().trim().to_ascii_lowercase(),
    };
    if !candidate.is_empty() && candidate != authenticated_project_id.trim().to_ascii_lowercase() {
        return Some(no_store_json(
            StatusCode::FORBIDDEN,
            json!({
                "error": "forbidden",
                "error_description": "The requested projectId does not match the authenticated project."
            }),
        ));
    }
    None
}

fn query_strings(query: &Map<String, Value>, key: &str) -> Vec<String> {
    match query.get(key) {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(ToString::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether the caller who opened a stream of `project_id`'s events with `headers` may still read
/// them: `None` when that could not be found out, or not before the next heartbeat.
async fn may_still_read_events(
    state: &McpState,
    headers: &HeaderMap,
    project_id: &str,
) -> Option<bool> {
    let asked = authenticate_mcp_event_request(state, headers, false);
    match tokio::time::timeout(state.sse_heartbeat_interval, asked).await {
        Ok(Ok(caller)) => Some(caller.project_id == project_id),
        Ok(Err(refusal)) if !refusal.status().is_server_error() => Some(false),
        Ok(Err(_)) | Err(_) => None,
    }
}

pub(super) async fn mcp_events_sse_handler(
    State(state): State<Arc<McpState>>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    // Rate limits, before anything else is read (Node's mcpRateLimitMiddleware on these routes).
    if let Err(refusal) = check_mcp_request_rate_limits(&state, &headers, &extensions).await {
        return mcp_rate_limit_refusal(refusal);
    }
    let auth = match authenticate_mcp_event_request(&state, &headers, false).await {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };

    let query_map = Map::from(qs::parse_query(raw_query.as_deref().unwrap_or("")));

    if let Some(resp) = reject_if_cross_tenant_project(query_map.get("projectId"), &auth.project_id)
    {
        return resp;
    }

    let filter_input = McpEventFilterQueryInput {
        types: query_strings(&query_map, "types"),
        event_types: query_strings(&query_map, "eventTypes"),
        service_id: query_strings(&query_map, "serviceId"),
        service_ids: query_strings(&query_map, "serviceIds"),
        repository_id: query_strings(&query_map, "repositoryId"),
        code_repository_id: query_strings(&query_map, "codeRepositoryId"),
        code_repository_ids: query_strings(&query_map, "codeRepositoryIds"),
    };
    let filter = match parse_mcp_event_filter_query(&filter_input) {
        Ok(filter) => filter,
        Err(err) => {
            return no_store_json(
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "invalid_filter",
                    "error_description": err
                }),
            );
        }
    };

    let subscription =
        match state
            .broadcaster
            .register_sse_subscriber(&auth.project_id, filter.clone(), None)
        {
            Ok(sub) => sub,
            Err(refusal) => {
                let status = match refusal {
                    McpSseSubscribeRefusal::ProjectLimitReached { .. } => {
                        StatusCode::TOO_MANY_REQUESTS
                    }
                    McpSseSubscribeRefusal::GlobalLimitReached { .. } => {
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                };
                return no_store_json(
                    status,
                    json!({
                        "error": refusal.error_code(),
                        "error_description": refusal.message()
                    }),
                );
            }
        };

    let mut initial = format!(
        "{}{}",
        format_sse_retry(MCP_EVENTS_RETRY_MS),
        format_sse_comment("connected")
    );
    let mut replayed_ids = HashSet::new();
    if let Some(last_id) = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        for ev in state
            .broadcaster
            .replay_after(&auth.project_id, &filter, last_id)
        {
            replayed_ids.insert(ev.event_id.clone());
            initial.push_str(&format_sse_event(&ev));
        }
    }

    let heartbeat_period = state.sse_heartbeat_interval;
    let mut heartbeat = tokio::time::interval(heartbeat_period);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Consume the immediate first tick so the first heartbeat fires after one full interval.
    heartbeat.tick().await;

    struct SseStreamState {
        pending_initial: Option<Bytes>,
        subscription: McpSseSubscription,
        replayed_ids: HashSet<String>,
        heartbeat: tokio::time::Interval,
        state: Arc<McpState>,
        headers: HeaderMap,
        project_id: String,
        /// Whether its caller's access could be checked at the last heartbeat: the events wait
        /// until it can be.
        is_checked: bool,
    }

    let sse_stream = stream::unfold(
        SseStreamState {
            pending_initial: Some(Bytes::from(initial)),
            subscription,
            replayed_ids,
            heartbeat,
            state,
            headers,
            project_id: auth.project_id,
            is_checked: true,
        },
        |mut st| async move {
            if let Some(first_chunk) = st.pending_initial.take() {
                return Some((Ok::<Bytes, Infallible>(first_chunk), st));
            }
            loop {
                tokio::select! {
                    // The heartbeat first: what waited while nobody read the stream is told only
                    // after the check that is due.
                    biased;
                    _ = st.heartbeat.tick() => {
                        let may_read =
                            may_still_read_events(&st.state, &st.headers, &st.project_id).await;
                        if may_read == Some(false) {
                            return None;
                        }
                        if may_read.is_none() && st.is_checked {
                            tracing::warn!(project_id = %st.project_id, "MCP events: the access of a live stream's caller could not be checked, so the stream tells no event until it can be.");
                        }
                        st.is_checked = may_read.is_some();
                        let comment = format_sse_comment(&format!("heartbeat {}", Utc::now().to_rfc3339()));
                        return Some((Ok(Bytes::from(comment)), st));
                    }
                    maybe_event = st.subscription.recv(), if st.is_checked => {
                        let event = maybe_event?;
                        if st.replayed_ids.remove(&event.event_id) {
                            continue;
                        }
                        let frame = format_sse_event(&event);
                        return Some((Ok(Bytes::from(frame)), st));
                    }
                }
            }
        },
    );

    let mut resp = Response::new(Body::from_stream(sse_stream));
    *resp.status_mut() = StatusCode::OK;
    let resp_headers = resp.headers_mut();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    resp_headers.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    resp
}

pub(super) async fn mcp_webhook_create(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Body,
) -> Response {
    // Rate limits, before anything else is read (Node's mcpRateLimitMiddleware on these routes).
    if let Err(refusal) = check_mcp_request_rate_limits(&state, &headers, &extensions).await {
        return mcp_rate_limit_refusal(refusal);
    }
    if state.write_policy.read_only {
        return no_store_json(
            StatusCode::FORBIDDEN,
            json!({
                "error": "read_only",
                "error_description": events_write_policy_refusal(state.write_policy)
            }),
        );
    }

    let auth = match authenticate_mcp_event_request(&state, &headers, true).await {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };

    let raw_body = match read_bounded_body(body, OAUTH_REQUEST_BODY_LIMIT.bytes).await {
        Ok(raw) => raw,
        Err(refusal) => return refusal.into_response(),
    };
    let decoded = match decode_bounded_body(&headers, &raw_body, OAUTH_REQUEST_BODY_LIMIT, true) {
        Ok(bytes) => bytes,
        Err(refusal) => return refusal.into_response(),
    };

    let body_value: Value = match serde_json::from_slice(&decoded) {
        Ok(v) => v,
        Err(_) => {
            return no_store_json(
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "invalid_webhook_subscription",
                    "error_description": "Request body must be a JSON object."
                }),
            );
        }
    };

    if let Some(obj) = body_value.as_object() {
        if let Some(resp) = reject_if_cross_tenant_project(obj.get("projectId"), &auth.project_id) {
            return resp;
        }
    }

    let validated = match validate_webhook_subscription_input(&body_value) {
        Ok(data) => data,
        Err(err) => {
            return no_store_json(
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "invalid_webhook_subscription",
                    "error_description": err
                }),
            );
        }
    };

    match state
        .broadcaster
        .register_webhook_subscription(RegisterWebhookRequest {
            project_id: auth.project_id,
            url: validated.url,
            secret: validated.secret,
            event_types: Some(validated.event_types),
            service_ids: validated.service_ids,
            code_repository_ids: validated.code_repository_ids,
            enabled: Some(validated.enabled),
        })
        .await
    {
        Ok(created) => {
            let public = to_public_webhook_subscription(&created);
            no_store_json(
                StatusCode::CREATED,
                json!({
                    "subscription": public,
                    "secret": created.secret
                }),
            )
        }
        Err(WebhookRegistrationError::BadData(msg)) => no_store_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "invalid_webhook_url",
                "error_description": msg
            }),
        ),
        Err(WebhookRegistrationError::Store(msg)) => {
            tracing::error!(error = %msg, "MCP webhook registration failed");
            no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({
                    "error": "server_error",
                    "error_description": "Failed to persist webhook subscription."
                }),
            )
        }
    }
}

pub(super) async fn mcp_webhook_list(
    State(state): State<Arc<McpState>>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    // Rate limits, before anything else is read (Node's mcpRateLimitMiddleware on these routes).
    if let Err(refusal) = check_mcp_request_rate_limits(&state, &headers, &extensions).await {
        return mcp_rate_limit_refusal(refusal);
    }
    let auth = match authenticate_mcp_event_request(&state, &headers, false).await {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };

    let query_map = Map::from(qs::parse_query(raw_query.as_deref().unwrap_or("")));
    if let Some(resp) = reject_if_cross_tenant_project(query_map.get("projectId"), &auth.project_id)
    {
        return resp;
    }

    match state
        .broadcaster
        .list_webhook_subscriptions(&auth.project_id)
        .await
    {
        Ok(subs) => {
            let public_list: Vec<_> = subs.iter().map(to_public_webhook_subscription).collect();
            let count = public_list.len();
            no_store_json(
                StatusCode::OK,
                json!({
                    "subscriptions": public_list,
                    "count": count
                }),
            )
        }
        Err(err) => {
            tracing::error!(error = %err, "Failed to list MCP webhook subscriptions");
            no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({
                    "error": "server_error",
                    "error_description": "Failed to list webhook subscriptions."
                }),
            )
        }
    }
}

pub(super) async fn mcp_webhook_delete(
    State(state): State<Arc<McpState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    // Rate limits, before anything else is read (Node's mcpRateLimitMiddleware on these routes).
    if let Err(refusal) = check_mcp_request_rate_limits(&state, &headers, &extensions).await {
        return mcp_rate_limit_refusal(refusal);
    }
    if state.write_policy.read_only || !state.write_policy.allow_destructive {
        return no_store_json(
            StatusCode::FORBIDDEN,
            json!({
                "error": "read_only",
                "error_description": events_write_policy_refusal(state.write_policy)
            }),
        );
    }

    let auth = match authenticate_mcp_event_request(&state, &headers, true).await {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };

    let subscription_id = id.trim().to_string();
    if subscription_id.is_empty() {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "invalid_subscription_id",
                "error_description": "Webhook subscription id is required."
            }),
        );
    }

    match state
        .broadcaster
        .delete_webhook_subscription(&auth.project_id, &subscription_id)
        .await
    {
        Ok(true) => no_store_json(
            StatusCode::OK,
            json!({
                "deleted": true,
                "id": subscription_id
            }),
        ),
        Ok(false) => no_store_json(
            StatusCode::NOT_FOUND,
            json!({
                "error": "not_found",
                "error_description": "Webhook subscription not found."
            }),
        ),
        Err(err) => {
            tracing::error!(error = %err, "Failed to delete MCP webhook subscription");
            no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({
                    "error": "server_error",
                    "error_description": "Failed to delete webhook subscription."
                }),
            )
        }
    }
}

// ============================================================================
// 7. Well-Known Discovery & OAuth 2.1 HTTP Handlers
// ============================================================================

pub(super) async fn well_known_protected_resource(State(state): State<Arc<McpState>>) -> Response {
    let mut resp = Json(state.oauth.config.protected_resource_metadata()).into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    resp
}

pub(super) async fn well_known_authorization_server(
    State(state): State<Arc<McpState>>,
) -> Response {
    let mut resp = Json(state.oauth.config.authorization_server_metadata()).into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    resp
}

pub(super) async fn oauth_register_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Body,
) -> Response {
    if let Err(refusal) =
        rate_limit(&state, McpRateLimitBucket::Register, &headers, &extensions).await
    {
        return oauth_rate_limit_refusal(refusal);
    }
    let body = match read_oauth_body(&headers, body).await {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    // `ClientMetadata.parseRegistrationRequest(req.body)`: the body itself, whatever it is.
    let registered = match ClientMetadata::parse_registration_request(&body) {
        Ok(metadata) => state.oauth.register_client(metadata, Utc::now()).await,
        Err(err) => Err(err),
    };
    match registered {
        Ok(created) => oauth_json(StatusCode::CREATED, created),
        Err(err) => oauth_err_to_response(err),
    }
}

pub(super) async fn oauth_authorize_get(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    RawQuery(query): RawQuery,
) -> Response {
    if let Err(refusal) =
        rate_limit(&state, McpRateLimitBucket::Authorize, &headers, &extensions).await
    {
        return authorize_rate_limit_refusal(refusal);
    }
    let query = Value::Object(qs::parse_query(query.as_deref().unwrap_or_default()).into());
    start_authorization(&state, &OAuthParameters::from_value(query)).await
}

/// RFC 6749 section 3.1 lets a client POST the authorization parameters as a form.
pub(super) async fn oauth_authorize_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Body,
) -> Response {
    if let Err(refusal) =
        rate_limit(&state, McpRateLimitBucket::Authorize, &headers, &extensions).await
    {
        return authorize_rate_limit_refusal(refusal);
    }
    let body = match read_oauth_body(&headers, body).await {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    start_authorization(&state, &OAuthParameters::from_value(body)).await
}

/// Answers an authorization request whose parameters were read after it was counted, as Node
/// counts it before its handler reads anything (`OAuthRoutes`): always a redirect
/// (`AuthorizationEndpoint.handle`), unless not even the consent page's address can be written.
async fn start_authorization(state: &McpState, parameters: &OAuthParameters) -> Response {
    let params = AuthorizeParams::from_parameters(parameters);
    let checked = state.oauth.check_authorization(params).await;
    match authorization_location(&state.oauth.config, checked, Utc::now()) {
        Ok(location) => authorization_redirect(&location),
        Err(err) => oauth_err_to_response(err),
    }
}

/// A `302` to `location`, never stored and sent on with no `Referer`: the address being left
/// carries the client's `state` and challenge, which are nobody else's business
/// (`AuthorizationEndpoint.redirect`).
///
/// `location` is a URL as WHATWG writes it, which Express's `encodeurl` leaves as it is. The
/// short "Found. Redirecting to ..." body Express negotiates on `Accept` is left out: a browser
/// follows the `Location`.
fn authorization_redirect(location: &str) -> Response {
    let mut resp = StatusCode::FOUND.into_response();
    let headers = resp.headers_mut();
    set_no_store(headers);
    headers.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    headers.extend(
        HeaderValue::from_str(location)
            .ok()
            .map(|value| (header::LOCATION, value)),
    );
    resp
}

pub(super) async fn oauth_consent_details_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    RawQuery(query): RawQuery,
    body: Body,
) -> Response {
    consent_call(
        &state,
        ConsentCall::Details,
        headers,
        extensions,
        query,
        body,
    )
    .await
}

pub(super) async fn oauth_consent_approve_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    RawQuery(query): RawQuery,
    body: Body,
) -> Response {
    consent_call(
        &state,
        ConsentCall::Approve,
        headers,
        extensions,
        query,
        body,
    )
    .await
}

pub(super) async fn oauth_consent_deny_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    RawQuery(query): RawQuery,
    body: Body,
) -> Response {
    consent_call(&state, ConsentCall::Deny, headers, extensions, query, body).await
}

/// A consent call through Node's chain (`OAuthRoutes`): the call counted and refused in the API's
/// envelope (`rejectAsApiError`), then the body read as the App reads it, `UserMiddleware` and
/// the endpoint (`ConsentEndpoint`). Node read the body first, also of a caller over the limit.
async fn consent_call(
    state: &McpState,
    call: ConsentCall,
    headers: HeaderMap,
    extensions: Extensions,
    query: Option<String>,
    body: Body,
) -> Response {
    let request_id = request_id_of(&headers);
    if let Err(refusal) =
        rate_limit(state, McpRateLimitBucket::Consent, &headers, &extensions).await
    {
        return with_retry_after(consent::rate_limit_refusal(refusal, &request_id), refusal);
    }
    let body = match read_oauth_body(&headers, body).await {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    let query_params = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .into_owned()
        .collect();
    consent::answer(state, call, &headers, query_params, &body, &request_id).await
}

pub(super) async fn oauth_token_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Body,
) -> Response {
    if let Err(refusal) = rate_limit(&state, McpRateLimitBucket::Token, &headers, &extensions).await
    {
        return oauth_rate_limit_refusal(refusal);
    }
    let body = match read_oauth_body(&headers, body).await {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    let now = Utc::now();
    let params = TokenEndpointParams::from_parameters(&OAuthParameters::from_value(body));
    let authorization = authorization_header(&headers);
    match state
        .oauth
        .exchange_token(params, authorization.as_deref(), now)
        .await
    {
        Ok(token_resp) => oauth_json(StatusCode::OK, token_resp),
        Err(err) => oauth_err_to_response(err),
    }
}

pub(super) async fn oauth_revoke_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Body,
) -> Response {
    if let Err(refusal) =
        rate_limit(&state, McpRateLimitBucket::Revoke, &headers, &extensions).await
    {
        return oauth_rate_limit_refusal(refusal);
    }
    let body = match read_oauth_body(&headers, body).await {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    let params = RevocationParams::from_parameters(&OAuthParameters::from_value(body));
    let authorization = authorization_header(&headers);
    match state
        .oauth
        .revoke_token(params, authorization.as_deref())
        .await
    {
        Ok(()) => oauth_json(StatusCode::OK, json!({})),
        Err(err) => oauth_err_to_response(err),
    }
}

/// What an OAuth endpoint finds in `req.body`, read and refused as Node's App reads a body before
/// any route (`AppBodyParsers`), under `OAUTH_REQUEST_BODY_LIMIT`:
///
/// - `application/json`: parsed, its values counted, in UTF-8 only (`express.json` and its
///   `verify`);
/// - a form: parsed as body-parser's extended reader parses one (`qs`), in UTF-8 only;
/// - a body whose `Content-Encoding` names gzip in lower case: inflated, a JSON one's values
///   counted, and handed to the route as its bytes (`GzipRequestBody`), which hold no parameters
///   when an endpoint reads them as an object - so a gzipped OAuth request reads as an empty one,
///   as it does in Node;
/// - anything else: not read, and `{}`.
pub(super) async fn read_oauth_body(headers: &HeaderMap, body: Body) -> Result<Value, BodyRefusal> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    let media_type = content_type.map(|value| {
        let media = value.split(';').next().unwrap_or_default();
        media.trim().to_ascii_lowercase()
    });
    let charset = content_type.and_then(charset_of);
    let gzip = headers
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .any(|value| String::from_utf8_lossy(value.as_bytes()).contains("gzip"));
    let is_json = media_type.as_deref() == Some("application/json");
    let is_form = media_type.as_deref() == Some("application/x-www-form-urlencoded");
    if !gzip && !is_json && !is_form {
        return Ok(Value::Object(Map::new()));
    }
    // body-parser refuses a charset it cannot decode before it reads a byte: JSON in no
    // `utf-*`, a form in anything but UTF-8. The App's JSON `verify` then refuses the other
    // `utf-*`s, before it counts the values.
    let utf8 = charset.as_deref().is_none_or(|charset| charset == "utf-8");
    let unreadable = match charset.as_deref() {
        Some(charset) if is_json => !charset.starts_with("utf-"),
        _ => is_form && !utf8,
    };
    if !gzip && unreadable {
        return Err(BodyRefusal::CharsetUnsupported);
    }
    let raw = read_bounded_body(body, OAUTH_REQUEST_BODY_LIMIT.bytes).await?;
    let count_json_values = is_json_body_content_type(content_type) && (gzip || utf8);
    let decoded = decode_bounded_body(headers, &raw, OAUTH_REQUEST_BODY_LIMIT, count_json_values)?;
    if gzip {
        return Ok(Value::Object(Map::new()));
    }
    if is_form {
        let form = qs::parse_form(&String::from_utf8_lossy(&decoded))?;
        return Ok(Value::Object(form.into()));
    }
    if !utf8 {
        return Err(BodyRefusal::CharsetUnsupported);
    }
    parse_json_body(&decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_if_cross_tenant_project_query_strings_and_charset_cover_all_variants() {
        assert!(reject_if_cross_tenant_project(None, "proj-a").is_none());
        assert!(reject_if_cross_tenant_project(Some(&Value::Null), "proj-a").is_none());
        assert!(reject_if_cross_tenant_project(Some(&json!("PROJ-A")), "proj-a").is_none());
        assert!(reject_if_cross_tenant_project(Some(&json!(["proj-a"])), "proj-a").is_none());
        assert_eq!(
            reject_if_cross_tenant_project(Some(&json!("proj-b")), "proj-a").map(|r| r.status()),
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(
            reject_if_cross_tenant_project(Some(&json!(["proj-b"])), "proj-a").map(|r| r.status()),
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(
            reject_if_cross_tenant_project(Some(&json!(12345)), "proj-a").map(|r| r.status()),
            Some(StatusCode::FORBIDDEN)
        );

        let mut q = Map::new();
        q.insert("single".to_string(), json!("one"));
        q.insert("many".to_string(), json!(["a", 1, "b"]));
        q.insert("other".to_string(), json!(true));
        assert_eq!(query_strings(&q, "single"), vec!["one"]);
        assert_eq!(query_strings(&q, "many"), vec!["a", "b"]);
        assert!(query_strings(&q, "other").is_empty());
        assert!(query_strings(&q, "missing").is_empty());

        assert_eq!(
            charset_of("application/json; charset=\"UTF-8\""),
            Some("utf-8".to_string())
        );
        assert_eq!(charset_of("application/json"), None);
    }
}
