//! MCP Streamable HTTP JSON-RPC handlers (`/mcp`, `/mcp/tools`, `/mcp/health`).

use crate::always_ask::{ASKS_IN_EVERY_MODE_REFUSAL_PREFIX, ASKS_IN_EVERY_MODE_SUGGESTION};
use crate::api_calls::suggestion_for_failure;
use crate::catalog::{
    McpToolAccess, McpToolDescriptor, McpToolFailure, ToolCallRefusal, CALL_READ_TOOL_NAME,
    NOT_OFFERED_YET_SUGGESTION,
};
use crate::helper_tools::{is_helper_tool, run_helper_tool};
use crate::sdk_schema;
use crate::toolsets::{parse_toolsets_param, unknown_toolsets_message, AVAILABLE_TOOLSETS};
use axum::body::Body;
use axum::extract::{RawQuery, State};
use axum::http::{header, Extensions, HeaderMap, HeaderName, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_config::js_json::JsValue;
use ou_runtime::answer_memory;
use ou_runtime::app_metrics::automation;
use ou_security::qs;
use ou_wire::keys_as_written;
use serde_json::value::RawValue;
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::fmt::Display;
use std::sync::Arc;
use std::time::Instant;

/// Supported MCP protocol revisions (oldest-first for highest-common-version negotiation).
///
/// The MCP SDK's own list, which Node's server speaks (`SUPPORTED_PROTOCOL_VERSIONS` in
/// `@modelcontextprotocol/sdk`), oldest first.
use super::*;

// ============================================================================
// 5. MCP Streamable HTTP Endpoints (`/mcp`, `/mcp/tools`, `/mcp/health`)
// ============================================================================

/// What the answers to one batch may come to before no more of its requests are run. A lone
/// request is always answered whole.
const MAX_BATCH_ANSWER_BYTES: usize = 16 * 1024 * 1024;
/// The same for a caller who showed no credential, or none that is somebody's. The longest answer
/// they get, the list of all tools, has half a megabyte.
const MAX_UNVERIFIED_BATCH_ANSWER_BYTES: usize = 2 * 1024 * 1024;
/// What a request of a batch is answered when the answers before it came to more than that.
const BATCH_ANSWERS_TOO_LARGE: &str = "The answers to this batch are too large to send together, so this request was not run. Send it again in a smaller batch.";
/// What it is answered when other requests hold the memory that the answers need.
const ANSWER_MEMORY_HELD: &str = "OneUptime is answering many large requests right now, so this request was not run. Send it again in a moment.";

/// Every value a query gives `toolsets`, as Express's query parser (`qs`) gathers them: the
/// parameter repeated, or written `toolsets[]`, makes an array of its values. qs's other forms
/// (`toolsets[0]`, `toolsets[name]`) are not read, as no client writes them.
pub(super) fn toolsets_query_values(query: Option<&str>) -> Vec<String> {
    // `parseToolsetsQuery(req.query.toolsets)`: a string, or the strings in an array.
    match qs::parse_query(query.unwrap_or_default()).take("toolsets") {
        Some(JsValue::String(toolsets)) => vec![toolsets],
        Some(JsValue::Array(entries)) => entries
            .into_iter()
            .filter_map(|entry| match entry {
                JsValue::String(toolsets) => Some(toolsets),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The toolsets a request asked for, or Node's refusal of those it does not know.
pub(super) fn requested_toolsets(
    query: Option<&str>,
) -> Result<Option<Vec<&'static str>>, Vec<String>> {
    let values = toolsets_query_values(query);
    parse_toolsets_param(values.iter().map(String::as_str))
}

pub(super) async fn mcp_post_handler(
    State(state): State<Arc<McpState>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    extensions: Extensions,
    body: Body,
) -> Response {
    // 0. Rate limits, before anything else is read (Node's mcpRateLimitMiddleware)
    if let Err(refusal) = check_mcp_request_rate_limits(&state, &headers, &extensions).await {
        return mcp_rate_limit_refusal(refusal);
    }
    let limit = state.request_body_limit;
    let raw_body = match read_bounded_body(body, limit.bytes).await {
        Ok(raw) => raw,
        Err(refusal) => return refusal.into_response(),
    };

    // 1. The body, bounded, and read as JSON when it is labelled JSON or - with a body - labelled
    //    as plain text or bytes, or not at all (labelJsonRpcBodyAsJson). Under any other label
    //    it is not read, and the transport refuses it below, once the caller is known.
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    let read_as_json = reads_mcp_body_as_json(content_type, !raw_body.is_empty());
    //    Its JSON values are counted whatever its label. Node's App counts those of a body
    //    labelled JSON as it reads it, and the route then parses one it relabelled uncounted,
    //    which would let any caller past the limit by labelling its body text/plain.
    let read = match read_as_json {
        true => decode_bounded_body(&headers, &raw_body, limit, true).and_then(|decoded| {
            let parsed = parse_json_body(&decoded)?;
            let sort_orders = sort_orders(&parsed, &decoded);
            Ok((parsed, sort_orders))
        }),
        false => Ok((Value::Null, Vec::new())),
    };
    let (parsed, sort_orders) = match read {
        Ok(read) => read,
        Err(refusal) => return refusal.into_response(),
    };

    // 2. The toolsets asked for; any it does not know is refused, all of them named
    let explicit_toolsets = match requested_toolsets(query.as_deref()) {
        Ok(toolsets) => toolsets,
        Err(invalid) => {
            let data = json!({
                "invalidToolsets": invalid,
                "availableToolsets": AVAILABLE_TOOLSETS,
            });
            let message = unknown_toolsets_message(&invalid);
            return transport_refusal_with(
                StatusCode::BAD_REQUEST,
                JSONRPC_INVALID_PARAMS,
                &message,
                data,
            );
        }
    };

    // 3. Resolve the credential
    let cred = match resolve_request_credential(&state, &headers).await {
        Ok(c) => c,
        Err(ch) => return challenge_to_response(ch),
    };

    // 4. No more messages than one batch may hold, before any tool that they name is looked up
    if parsed.as_array().map_or(0, Vec::len) > MAX_JSONRPC_BATCH_SIZE {
        let message =
            format!("Invalid Request: Batch must not exceed {MAX_JSONRPC_BATCH_SIZE} messages");
        return transport_refusal(StatusCode::BAD_REQUEST, JSONRPC_INVALID_REQUEST, &message);
    }

    // 5. Lazy RequestGate BEFORE JSON-RPC dispatch
    let explicit = explicit_toolsets.as_deref();
    if let Err(ch) = check_lazy_request_gate(&state, &parsed, explicit, &cred) {
        return challenge_to_response(ch);
    }

    // 6. MCP-Protocol-Version negotiation (an unusable header is dropped on `initialize`)
    let proto_hdr = headers
        .get(HEADER_MCP_PROTOCOL_VERSION)
        .and_then(|v| v.to_str().ok());
    // A newer dated version is taken as the newest spoken; nothing is said of it in the answer,
    // as the SDK says nothing of the version a request was answered on.
    match negotiate_protocol_version(proto_hdr) {
        ProtocolNegotiationOutcome::Unsupported(requested) if !is_initialize_body(&parsed) => {
            let supported = SUPPORTED_PROTOCOL_VERSIONS.join(", ");
            let message = format!("Bad Request: Unsupported MCP protocol version: {requested}. This server supports {supported}. Send an MCP-Protocol-Version header with one of those versions, or omit the header to use the version agreed during initialize.");
            let data = json!({
                "requestedProtocolVersion": requested,
                "supportedProtocolVersions": SUPPORTED_PROTOCOL_VERSIONS,
            });
            return transport_refusal_with(StatusCode::BAD_REQUEST, -32000, &message, data);
        }
        _ => {}
    }

    // 7. Accept header negotiation (Node reads repeated headers as one, joined with ", ")
    let accept = joined_header(&headers, header::ACCEPT);
    let format = negotiate_response_format(accept.as_deref());
    if format == ResponseFormat::Unacceptable {
        let requested = accept.as_deref().map(str::trim).unwrap_or_default();
        let message = format!("Not Acceptable: This endpoint responds with application/json or text/event-stream, but the request's Accept header (\"{requested}\") allows neither.");
        let data = json!({
            "requestedAccept": requested,
            "supportedContentTypes": ["application/json", "text/event-stream"],
        });
        return transport_refusal_with(StatusCode::NOT_ACCEPTABLE, -32000, &message, data);
    }

    // 8. A body under a label the route does not read, refused as the SDK's transport refuses it
    if !read_as_json {
        let message = "Unsupported Media Type: Content-Type must be application/json";
        return transport_refusal(StatusCode::UNSUPPORTED_MEDIA_TYPE, -32000, message);
    }

    // 9. The messages, read and refused as the MCP SDK's transport reads and refuses them
    let items = match parsed {
        Value::Array(items) => items,
        single => vec![single],
    };
    let initializes_among_others = items.len() > 1 && items.iter().any(is_initialize_request);
    let Some(messages) = items
        .into_iter()
        .map(read_jsonrpc_message)
        .collect::<Option<Vec<_>>>()
    else {
        let message = "Parse error: Invalid JSON-RPC message";
        return transport_refusal(StatusCode::BAD_REQUEST, JSONRPC_PARSE_ERROR, message);
    };
    if initializes_among_others {
        let message = "Invalid Request: Only one initialization request is allowed";
        return transport_refusal(StatusCode::BAD_REQUEST, JSONRPC_INVALID_REQUEST, message);
    }

    // 10. Each request answered in turn; notifications and responses are answered with nothing.
    //     An answer is kept as the text that is sent. Once the answers hold as much as they may,
    //     the requests that are left are told to come again. The answer that was made last is
    //     sent all the same, as it may be the only word of something that was done.
    let most_bytes = match &cred {
        McpCredential::OAuth(_)
        | McpCredential::ApiKey {
            identity: Some(_), ..
        } => MAX_BATCH_ANSWER_BYTES,
        McpCredential::None | McpCredential::ApiKey { identity: None, .. } => {
            MAX_UNVERIFIED_BATCH_ANSWER_BYTES
        }
    };
    let mut answers = String::new();
    let mut answered = 0;
    let mut not_run = None;
    for (index, message) in messages.into_iter().enumerate() {
        let JsonRpcMessage::Request(request) = message else {
            continue;
        };
        let answer = match not_run {
            Some(why) => jsonrpc_error(request.id, -32000, why).to_string(),
            None => {
                let explicit = explicit_toolsets.as_deref();
                let sort_order = sort_orders.get(index).map(Vec::as_slice);
                let sort_order = sort_order.unwrap_or_default();
                dispatch_jsonrpc_request(&state, request, sort_order, explicit, &cred).await
            }
        };
        let (before, after) = match format {
            ResponseFormat::ServerSentEvents => ("event: message\ndata: ", "\n\n"),
            _ if answered == 0 => ("", ""),
            _ => (",", ""),
        };
        answers.extend([before, answer.as_str(), after]);
        answered += 1;
        if answers.len() > most_bytes {
            not_run = not_run.or(Some(BATCH_ANSWERS_TOO_LARGE));
        } else if answer_memory::hold(answers.len()).is_err() {
            not_run = not_run.or(Some(ANSWER_MEMORY_HELD));
        }
    }

    // 11. Answered as the SDK's stateless transport answers - with no session, and nothing said
    //     of the version: nothing to answer is a 202; otherwise a lone answer as itself and
    //     several as an array, or each as an event of its own on an event stream.
    if answered == 0 {
        return StatusCode::ACCEPTED.into_response();
    }
    match format {
        ResponseFormat::ServerSentEvents => {
            let headers = [
                (header::CONTENT_TYPE, "text/event-stream"),
                (header::CACHE_CONTROL, "no-cache, no-transform"),
                (HeaderName::from_static("x-accel-buffering"), "no"),
            ];
            (StatusCode::OK, headers, answers).into_response()
        }
        ResponseFormat::Json | ResponseFormat::Unacceptable => {
            if answered > 1 {
                answers.insert(0, '[');
                answers.push(']');
            }
            let headers = [(header::CONTENT_TYPE, "application/json")];
            (StatusCode::OK, headers, answers).into_response()
        }
    }
}

/// For each message of `body`, which holds one or a batch and is read as `parsed`, the columns
/// that its call sorts by ([`ToolExecutionContext::sort_order`]).
fn sort_orders(parsed: &Value, body: &[u8]) -> Vec<Vec<String>> {
    let Value::Array(messages) = parsed else {
        return vec![sort_order_of(parsed, body)];
    };
    let texts: Vec<&RawValue> = serde_json::borrowed_from_slice(body).unwrap_or_default();
    messages
        .iter()
        .zip(texts)
        .map(|(message, text)| sort_order_of(message, text.get().as_bytes()))
        .collect()
}

/// The columns the `sort` of a list tool's call names, in the order `text`, the call's message as
/// it was sent, names them: `message` holds them by name.
fn sort_order_of(message: &Value, text: &[u8]) -> Vec<String> {
    let tool = message.pointer("/params/name").and_then(Value::as_str);
    let path: &[&str] = match tool {
        Some(CALL_READ_TOOL_NAME) => &["params", "arguments", "arguments", "sort"],
        _ => &["params", "arguments", "sort"],
    };
    let sort = path
        .iter()
        .try_fold(message, |value, member| value.get(member));
    match sort.and_then(Value::as_object) {
        Some(columns) if columns.len() > 1 => keys_as_written(text, path),
        _ => Vec::new(),
    }
}

/// A JSON-RPC request: a message that expects an answer.
#[derive(Debug)]
struct JsonRpcRequest {
    id: Value,
    method: String,
    /// An object, if any.
    params: Option<Value>,
}

/// What a JSON-RPC message is, read as the MCP SDK's transport reads one
/// (`JSONRPCMessageSchema`): each kind strict, holding no member beyond its own. Notifications
/// (`notifications/initialized`, `notifications/cancelled`, ...) and a client's answers to a
/// server's requests - this server sends none - are taken and answered with nothing.
#[derive(Debug)]
enum JsonRpcMessage {
    Request(JsonRpcRequest),
    NotificationOrResponse,
}

/// A JavaScript safe integer, as zod's `number().int()` takes one.
fn is_safe_integer(value: &Value) -> bool {
    const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    value
        .as_f64()
        .is_some_and(|n| n.fract() == 0.0 && n.abs() <= MAX_SAFE_INTEGER)
}

/// A request id, as the SDK's `RequestIdSchema` takes one: a string or a safe integer (no null).
fn is_request_id(value: &Value) -> bool {
    value.is_string() || is_safe_integer(value)
}

/// Params or a result, as the SDK reads them: an object whose `_meta`, if any, is an object whose
/// progress token is an id and whose related task names its own (`RequestMetaSchema`).
fn has_valid_meta(object: &Map<String, Value>) -> bool {
    match object.get("_meta") {
        None => true,
        Some(Value::Object(meta)) => {
            meta.get("progressToken").is_none_or(is_request_id)
                && meta
                    .get(RELATED_TASK_META_KEY)
                    .is_none_or(|task| task.get("taskId").is_some_and(Value::is_string))
        }
        Some(_) => false,
    }
}

fn read_jsonrpc_message(mut value: Value) -> Option<JsonRpcMessage> {
    let message = value
        .as_object()
        .filter(|m| m.get("jsonrpc").and_then(Value::as_str) == Some("2.0"))?;
    let has_only = |members: &[&str]| message.keys().all(|key| members.contains(&key.as_str()));
    let has_params = match message.get("params") {
        None => false,
        Some(Value::Object(params)) if has_valid_meta(params) => true,
        Some(_) => return None,
    };
    let id = message.get("id");
    match message.get("method") {
        Some(Value::String(method)) => match id {
            Some(id) if is_request_id(id) && has_only(&["jsonrpc", "id", "method", "params"]) => {
                Some(JsonRpcMessage::Request(JsonRpcRequest {
                    id: id.clone(),
                    method: method.clone(),
                    // Taken and not copied: they may be as long as a body.
                    params: has_params.then(|| value["params"].take()),
                }))
            }
            None if has_only(&["jsonrpc", "method", "params"]) => {
                Some(JsonRpcMessage::NotificationOrResponse)
            }
            _ => None,
        },
        Some(_) => None,
        None => {
            let result = id.is_some_and(is_request_id)
                && has_only(&["jsonrpc", "id", "result"])
                && message
                    .get("result")
                    .and_then(Value::as_object)
                    .is_some_and(has_valid_meta);
            let error = id.is_none_or(is_request_id)
                && has_only(&["jsonrpc", "id", "error"])
                && message.get("error").is_some_and(|error| {
                    error.get("code").is_some_and(is_safe_integer)
                        && error.get("message").is_some_and(Value::is_string)
                });
            (result || error).then_some(JsonRpcMessage::NotificationOrResponse)
        }
    }
}

/// An `initialize` request, as the SDK's `isInitializeRequest` tells one: with the protocol
/// version, capabilities and client name and version its `InitializeRequestSchema` requires.
pub(super) fn is_initialize_request(message: &Value) -> bool {
    let params = message.get("params");
    let client = params.and_then(|p| p.get("clientInfo"));
    message.get("method").and_then(Value::as_str) == Some("initialize")
        && params
            .and_then(|p| p.get("protocolVersion"))
            .is_some_and(Value::is_string)
        && params
            .and_then(|p| p.get("capabilities"))
            .is_some_and(Value::is_object)
        && client
            .and_then(|c| c.get("name"))
            .is_some_and(Value::is_string)
        && client
            .and_then(|c| c.get("version"))
            .is_some_and(Value::is_string)
}

/// A request the MCP SDK's transport refuses as a whole, as it refuses one
/// (`createJsonErrorResponse`): a JSON-RPC error with no id.
pub(super) fn transport_refusal(status: StatusCode, code: i64, message: &str) -> Response {
    (status, Json(jsonrpc_error(Value::Null, code, message))).into_response()
}

/// A refusal of Node's own negotiation (`RouteHandler`), shaped as the SDK's, with `data`.
pub(super) fn transport_refusal_with(
    status: StatusCode,
    code: i64,
    message: &str,
    data: Value,
) -> Response {
    let mut refusal = jsonrpc_error(Value::Null, code, message);
    refusal["error"]["data"] = data;
    (status, Json(refusal)).into_response()
}

/// A header as Node reads it: its values joined with ", " (as Node's HTTP parser joins repeated
/// headers), or nothing when there is none.
pub(super) fn joined_header(headers: &HeaderMap, name: HeaderName) -> Option<String> {
    let values: Vec<&str> = headers
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// The text of the answer to one request, which is answered as Node's `McpServer` does: it offers
/// tools alone, so `initialize`, `ping`, `tools/list` and `tools/call` are answered and every
/// other method is "Method not found" (the SDK's `Protocol`). A request asking for a task is
/// refused before its params are read, as the server offers no tasks; params that do not fit the
/// SDK's schema for the method are refused with zod's issue list (`sdk_schema`).
async fn dispatch_jsonrpc_request(
    state: &McpState,
    request: JsonRpcRequest,
    sort_order: &[String],
    explicit_toolsets: Option<&[&str]>,
    cred: &McpCredential,
) -> String {
    let JsonRpcRequest {
        id,
        method,
        mut params,
    } = request;
    let refused = |code: i64, message: &str| jsonrpc_error(id.clone(), code, message).to_string();
    let read: fn(Option<&Value>) -> Result<(), String> = match method.as_str() {
        "initialize" => sdk_schema::read_initialize_params,
        "ping" => |_: Option<&Value>| Ok(()),
        "tools/list" => sdk_schema::read_list_tools_params,
        "tools/call" => sdk_schema::read_call_tool_params,
        _ => return refused(JSONRPC_METHOD_NOT_FOUND, "Method not found"),
    };
    if sdk_schema::asks_for_task(params.as_ref()) {
        let message = format!("Server does not support task creation (required for {method})");
        return refused(JSONRPC_INTERNAL_ERROR, &message);
    }
    if let Err(issues) = read(params.as_ref()) {
        return refused(JSONRPC_INTERNAL_ERROR, &issues);
    }
    match method.as_str() {
        "initialize" => {
            // The version asked for when it is spoken, else the newest (the SDK's
            // `_oninitialize`); no session is opened, as none is in stateless mode.
            let requested = params.as_ref().and_then(|p| p.get("protocolVersion"));
            let requested = requested.and_then(Value::as_str);
            let agreed = requested
                .filter(|v| SUPPORTED_PROTOCOL_VERSIONS.contains(v))
                .unwrap_or(LATEST_PROTOCOL_VERSION);
            let result = json!({
                "protocolVersion": agreed,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": MCP_SERVER_NAME, "version": state.server_version },
            });
            jsonrpc_ok(&id, &result)
        }
        "tools/list" => {
            let list = state
                .catalog
                .tool_list_json(explicit_toolsets, state.write_policy);
            jsonrpc_ok(&id, list)
        }
        "tools/call" => {
            let arguments = params.as_mut().and_then(|p| p.get_mut("arguments"));
            let arguments = match arguments.map(Value::take) {
                Some(Value::Object(arguments)) => arguments,
                _ => Map::new(),
            };
            let name = params.as_ref().and_then(|p| p.get("name"));
            let name = name.and_then(Value::as_str).unwrap_or_default();
            let called = call_tool(state, name, &arguments, sort_order, explicit_toolsets, cred);
            match called.await {
                Ok(result) => jsonrpc_ok(&id, &result),
                // As the SDK Node uses words its own errors (`McpError`).
                Err(message) => refused(
                    JSONRPC_METHOD_NOT_FOUND,
                    &format!("MCP error {JSONRPC_METHOD_NOT_FOUND}: {message}"),
                ),
            }
        }
        _ => jsonrpc_ok(&id, "{}"),
    }
}

/// Runs a tool as Node's tool handler runs one (`executeCallTool`), answering with its result,
/// or with an error result the agent can read; a tool the request may not call by that name is
/// a protocol error (`Err`, "Method not found").
///
/// Node holds a read-only connection's call of a tool that writes a second time here; the gate
/// before dispatch is the only way to a tool in this port and refuses it, so it is held once.
async fn call_tool(
    state: &McpState,
    name: &str,
    arguments: &Map<String, Value>,
    sort_order: &[String],
    explicit_toolsets: Option<&[&str]>,
    cred: &McpCredential,
) -> Result<Value, String> {
    let started = Instant::now();
    let answered =
        call_tool_uncounted(state, name, arguments, sort_order, explicit_toolsets, cred).await;
    count_tool_call(state, name, &answered, started);
    answered
}

/// Counts a tool call in OneUptime's own metrics, as Node's tool handler counted it
/// (`recordToolMetric`): by the tool's name, `unknown` for a name no tool has, and by outcome:
/// `success`, `refused` for an error result the agent reads, `error` for a call that failed.
fn count_tool_call(
    state: &McpState,
    name: &str,
    answered: &Result<Value, String>,
    started: Instant,
) {
    let called = state
        .catalog
        .resolve_callable_tool(name, None, state.write_policy);
    let name = match &called {
        Ok(tool) => tool.name.as_str(),
        Err(ToolCallRefusal::Unknown { .. }) => "unknown",
        Err(_) => name,
    };
    let outcome = match answered {
        Ok(result) if result.get("isError").and_then(Value::as_bool) == Some(true) => "refused",
        Ok(_) => "success",
        Err(_) => "error",
    };
    automation::record(
        &automation::MCP_TOOL_CALL_COUNT,
        &automation::MCP_TOOL_CALL_DURATION,
        started.elapsed().as_secs_f64() * 1000.0,
        &[("mcp.tool.name", name), ("outcome", outcome)],
    );
}

async fn call_tool_uncounted(
    state: &McpState,
    name: &str,
    arguments: &Map<String, Value>,
    sort_order: &[String],
    explicit_toolsets: Option<&[&str]>,
    cred: &McpCredential,
) -> Result<Value, String> {
    let tool = match state.catalog.resolve_callable_tool(
        name,
        explicit_toolsets,
        state.write_policy,
    ) {
        Ok(tool) => tool,
        Err(refusal @ ToolCallRefusal::TurnedOff(_)) => {
            let suggestion = "Do not retry this tool: it is turned off on this server. The tools it lists still work.";
            return Ok(tool_error_result(
                name,
                &refusal.message(),
                Some(suggestion),
            ));
        }
        // One of OneUptime's tools this server does not offer yet: in-band, so the agent reads
        // that nothing was done rather than a protocol error it may not show (#14465).
        Err(refusal @ ToolCallRefusal::NotOfferedYet { .. }) => {
            return Ok(tool_error_result(
                name,
                &refusal.message(),
                Some(NOT_OFFERED_YET_SUGGESTION),
            ));
        }
        Err(ToolCallRefusal::Unknown { name, .. }) => {
            let suggestions =
                state
                    .catalog
                    .closest_tools(&name, explicit_toolsets, state.write_policy);
            return Err(ToolCallRefusal::Unknown { name, suggestions }.message());
        }
        Err(refusal @ ToolCallRefusal::NotInToolsets { .. }) => return Err(refusal.message()),
    };
    // `oneuptime_call_read_tool` runs the read-only tool it names, as that tool is run.
    let mut target_arguments = None;
    let tool = if tool.name == CALL_READ_TOOL_NAME {
        match resolve_read_tool_call(state, arguments, explicit_toolsets) {
            Ok((target, target_args)) => {
                target_arguments = Some(target_args);
                target
            }
            Err((error, suggestion)) => {
                return Ok(tool_error_result(
                    CALL_READ_TOOL_NAME,
                    &error,
                    Some(&suggestion),
                ));
            }
        }
    } else {
        tool
    };
    let arguments = target_arguments.as_deref().unwrap_or(arguments);
    if matches!(cred, McpCredential::None) && tool.access != McpToolAccess::Public {
        // Node's generated tools say where to learn more; its workflow tools do not.
        let message = match tool.table_name {
            Some(_) => "API key is required. Please provide the x-api-key header in your MCP server configuration. Use 'oneuptime_help' to learn more.",
            None => "API key is required. Please provide the x-api-key header in your MCP server configuration.",
        };
        return Ok(tool_error_result(name, message, None));
    }

    let ctx = ToolExecutionContext {
        sort_order: sort_order.to_vec(),
        ..cred.to_execution_context()
    };
    // Removing a store's owners deletes them: refused when MCP_ALLOW_DESTRUCTIVE=false.
    if !state.write_policy.allow_destructive
        && ctx.is_oauth
        && crate::data_security_tools::is_deleting_call(&tool.name, arguments)
    {
        return Ok(tool_error_result(name, state.write_policy.refusal(), None));
    }
    let result = if is_helper_tool(&tool.name) {
        let callable = state
            .catalog
            .callable_tools(explicit_toolsets, state.write_policy);
        run_helper_tool(&callable, &tool.name, arguments)
    } else {
        state
            .backend
            .execute_tool_reporting_status(tool, arguments, &ctx)
            .await
    };
    state.record_audit(McpAuditEntry {
        timestamp: Utc::now(),
        tool_name: tool.name.clone(),
        project_id: ctx.project_id.clone(),
        user_id: ctx.user_id.clone(),
        mcp_client_id: ctx.mcp_client_id.clone(),
        mcp_client_name: ctx.mcp_client_name.clone(),
        success: result.is_ok(),
    });
    Ok(match result {
        Ok(value) => tool_result(value),
        Err(failure) => {
            // A write OneUptime asks a person about is never retried (getAsksAPersonSuggestion).
            let asks = is_asks_in_every_mode_failure(&failure.message);
            let suggestion = if asks {
                Some(ASKS_IN_EVERY_MODE_SUGGESTION)
            } else if crate::docs_tools::is_docs_tool(&tool.name) {
                // The docs this server could not read are read where OneUptime publishes them.
                Some(crate::docs_tools::NO_DOCS_SUGGESTION)
            } else {
                suggestion_for_failure(&failure, ctx.is_oauth)
            };
            api_error_result(name, &failure, suggestion)
        }
    })
}

/// Matches Node's `getAsksAPersonSuggestion`: strips the `"API request failed: <status> - "`
/// prefix before checking whether the underlying refusal starts with
/// [`ASKS_IN_EVERY_MODE_REFUSAL_PREFIX`].
pub(super) fn is_asks_in_every_mode_failure(message: &str) -> bool {
    let body = message
        .strip_prefix("API request failed: ")
        .and_then(|rest| {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0 {
                rest[digits..].strip_prefix(" - ")
            } else {
                None
            }
        })
        .unwrap_or(message);
    body.starts_with(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX)
}

/// Why `oneuptime_call_read_tool` runs nothing, and what to do next.
type ReadToolCallRefusal = (String, String);

/// The tool that `oneuptime_call_read_tool` runs, and with which arguments.
type ReadToolCall<'a> = (&'a McpToolDescriptor, Cow<'a, Map<String, Value>>);

/// What `oneuptime_call_read_tool` runs (`resolveReadToolCall`): the read-only tool its `tool`
/// names, among those the request may call, with its `arguments` - or what it is told instead,
/// and what to do next.
pub(super) fn resolve_read_tool_call<'a>(
    state: &'a McpState,
    arguments: &'a Map<String, Value>,
    explicit_toolsets: Option<&[&str]>,
) -> Result<ReadToolCall<'a>, ReadToolCallRefusal> {
    let Some(target_name) = arguments
        .get("tool")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return Err((
            "Missing required string parameter 'tool'.".to_owned(),
            "Pass the name of a read-only tool (such as 'list_security_events', 'get_runbook', or 'list_incidents'). Use 'oneuptime_list_resources' to discover tool names.".to_owned(),
        ));
    };
    let target_args = match arguments.get("arguments") {
        None => Cow::Owned(Map::new()),
        Some(Value::Object(args)) => Cow::Borrowed(args),
        Some(_) => {
            return Err((
                "Parameter 'arguments' must be a JSON object.".to_owned(),
                "Pass an object matching the target tool's parameters, or omit 'arguments' if the tool takes none.".to_owned(),
            ));
        }
    };
    if target_name == CALL_READ_TOOL_NAME {
        return Err((
            format!("Cannot invoke '{CALL_READ_TOOL_NAME}' recursively."),
            "Pass the name of the read-only resource or workflow tool directly in 'tool'."
                .to_owned(),
        ));
    }
    let modifies = |target_name: &str, reconnect: String| {
        (
            format!("Tool '{target_name}' modifies data and cannot be invoked through '{CALL_READ_TOOL_NAME}', which is strictly read-only."),
            format!("Do not retry write tools through '{CALL_READ_TOOL_NAME}'. {reconnect}"),
        )
    };
    let target = match state.catalog.resolve_callable_tool(
        target_name,
        explicit_toolsets,
        state.write_policy,
    ) {
        Ok(target) => target,
        Err(refusal @ ToolCallRefusal::NotOfferedYet { .. }) => {
            return Err((refusal.message(), NOT_OFFERED_YET_SUGGESTION.to_owned()));
        }
        Err(_)
            if crate::workflow_tools::is_workflow_tool(target_name)
                || crate::setup_tools::is_mutating_setup_tool(target_name)
                || crate::data_security_tools::is_mutating_data_security_tool(target_name)
                || crate::closed_loop_tools::is_closed_loop_tool(target_name) =>
        {
            return Err(modifies(
                target_name,
                format!("Connect with ?toolsets=all (when write tools are enabled on this server) to call '{target_name}' directly."),
            ));
        }
        Err(_) => {
            return Err((
                format!("Tool '{target_name}' is not available in the active toolsets (or does not exist)."),
                "Use 'oneuptime_list_resources' to see available resources and their read-only tools, or connect with ?toolsets=all.".to_owned(),
            ));
        }
    };
    let direct =
        || format!("Call '{target_name}' directly instead of through '{CALL_READ_TOOL_NAME}'.");
    if target.access == McpToolAccess::Public {
        return Err((
            format!("Tool '{target_name}' is a public tool already listed directly on this server and does not run through '{CALL_READ_TOOL_NAME}'."),
            direct(),
        ));
    }
    if target.access != McpToolAccess::Read || !target.annotations.read_only_hint {
        let reconnect = match state.catalog.domain_toolsets_of(target).first() {
            Some(toolset) => format!(
                "Reconnect with ?toolsets=core,{toolset} or ?toolsets=all to call '{target_name}' directly."
            ),
            None => format!("Reconnect with ?toolsets=all to call '{target_name}' directly."),
        };
        return Err(modifies(target_name, reconnect));
    }
    if target.annotations.open_world_hint {
        return Err((
            format!("Tool '{target_name}' reaches outside the project and cannot be invoked through '{CALL_READ_TOOL_NAME}'."),
            direct(),
        ));
    }
    Ok((target, target_args))
}

/// A tool's result as Node answers it (`toToolResult`, `textToToolResult`): its JSON as text for
/// every client, and as `structuredContent` too when it is an object.
pub(super) fn tool_result(value: Value) -> Value {
    let mut result = json!({ "content": [{ "type": "text", "text": value.to_string() }] });
    if value.is_object() {
        result["structuredContent"] = value;
    }
    result
}

/// A tool call that failed, as Node answers one so the agent can read why and correct itself
/// (`buildErrorResult`): `isError`, with what failed and what to try next, as text and as
/// `structuredContent`.
pub(super) fn tool_error_result(tool: &str, error: &str, suggestion: Option<&str>) -> Value {
    api_error_result(tool, &McpToolFailure::from(error.to_owned()), suggestion)
}

/// A failed tool call as Node's `buildErrorResult` answered it: what went wrong and what to do
/// next, and for a request one of OneUptime's routes refused, the status code it answered with
/// and what it answered (`statusCode`, `details`).
pub(super) fn api_error_result(
    tool: &str,
    failure: &McpToolFailure,
    suggestion: Option<&str>,
) -> Value {
    let default =
        "Check the tool's input schema for required parameters. Use 'oneuptime_help' for guidance.";
    let mut payload = Map::new();
    payload.insert("success".to_owned(), Value::Bool(false));
    payload.insert("tool".to_owned(), json!(tool));
    payload.insert("error".to_owned(), json!(failure.message));
    if let Some(status_code) = failure.status_code {
        payload.insert("statusCode".to_owned(), json!(status_code));
        if let Some(details) = failure.details.clone() {
            payload.insert("details".to_owned(), details);
        }
    }
    payload.insert(
        "suggestion".to_owned(),
        json!(suggestion.unwrap_or(default)),
    );
    let payload = Value::Object(payload);
    json!({
        "content": [{ "type": "text", "text": payload.to_string() }],
        "structuredContent": payload,
        "isError": true,
    })
}

/// The text of the answer to the request `id`, whose `result` is written as JSON.
fn jsonrpc_ok(id: &Value, result: impl Display) -> String {
    format!(r#"{{"id":{id},"jsonrpc":"2.0","result":{result}}}"#)
}

pub(super) fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

/// `GET /mcp` (createMCPHandler): a browser or probe gets a discovery payload naming the protocol
/// versions this build speaks; a client asking for a standalone SSE stream is told there is none
/// in stateless mode (`405`), which compliant clients take in their stride.
pub(super) async fn mcp_get_handler(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
) -> Response {
    // Node reads the header as one string, repeated headers joined with ", ".
    let accept: Vec<&str> = headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    if accept.join(", ").contains("text/event-stream") {
        let body = json!({
            "jsonrpc": "2.0",
            "error": {
                "code": -32000,
                "message": "Method Not Allowed: this server does not offer a standalone SSE stream (stateless mode).",
            },
            "id": null,
        });
        return (StatusCode::METHOD_NOT_ALLOWED, Json(body)).into_response();
    }
    let mut body = json!({
        "name": "oneuptime-mcp",
        "status": "running",
        "message": "This is a Model Context Protocol (MCP) server endpoint. Use an MCP client to connect.",
        "protocolVersions": SUPPORTED_PROTOCOL_VERSIONS,
        "latestProtocolVersion": LATEST_PROTOCOL_VERSION,
    });
    if !state.oauth.config.disabled {
        body["oauth"] = json!({
            "protectedResourceMetadata": state.oauth.config.protected_resource_metadata_url(),
        });
    }
    Json(body).into_response()
}

/// `DELETE /mcp`: there is no server-side session to end in Node's stateless mode, so it answers
/// `200` with nothing.
pub(super) async fn mcp_delete_handler() -> StatusCode {
    StatusCode::OK
}

pub(super) async fn mcp_tools_rest_handler(
    State(state): State<Arc<McpState>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    if let Err(refusal) = check_mcp_request_rate_limits(&state, &headers, &extensions).await {
        return mcp_rate_limit_refusal(refusal);
    }
    let explicit = match requested_toolsets(query.as_deref()) {
        Ok(toolsets) => toolsets,
        Err(invalid) => {
            let body = json!({
                "error": unknown_toolsets_message(&invalid),
                "invalidToolsets": invalid,
                "availableToolsets": AVAILABLE_TOOLSETS,
            });
            return (StatusCode::BAD_REQUEST, Json(body)).into_response();
        }
    };
    let tools: Vec<Value> = state
        .catalog
        .list_tools(explicit.as_deref(), state.write_policy)
        .into_iter()
        .map(|tool| json!({ "name": tool.name, "description": tool.description }))
        .collect();
    let active = explicit.unwrap_or_else(|| vec!["core"]);
    Json(json!({
        "tools": tools,
        "count": tools.len(),
        "activeToolsets": active,
        "availableToolsets": AVAILABLE_TOOLSETS,
    }))
    .into_response()
}

/// `GET /mcp/health` (`setupHealthEndpoint`): what this server is, and how many tools it holds
/// once its write policy is applied. It keeps no sessions, so it counts none.
pub(super) async fn mcp_health_handler(State(state): State<Arc<McpState>>) -> Json<Value> {
    let tools = state
        .catalog
        .list_tools(Some(&["all"]), state.write_policy)
        .len();
    let mut body = json!({
        "status": "healthy",
        "service": "oneuptime-mcp",
        "mode": "stateless",
        "tools": tools,
        "activeSessions": 0,
        "protocolVersions": SUPPORTED_PROTOCOL_VERSIONS,
        "latestProtocolVersion": LATEST_PROTOCOL_VERSION,
    });
    if !state.oauth.config.disabled {
        body["oauth"] = json!({
            "protectedResourceMetadata": state.oauth.config.protected_resource_metadata_url(),
        });
    }
    Json(body)
}
