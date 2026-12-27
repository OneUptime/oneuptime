//! The answers the Node app gives whatever the route: an error a route hands
//! to StartServer's `expressErrorHandler` (`next(err)`), and the body
//! Express's JSON parser leaves in `req.body`.

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_wire::{
    build_error_response, is_valid_request_id, ErrorField, ExceptionCode, HEADER_REQUEST_ID,
};
use serde::Serialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// StartServer's answer to JSON that does not parse, or whose top level is no
/// object or list (`REQUEST_BODY_REFUSAL_MESSAGES.invalidJson`).
pub const INVALID_JSON_BODY_MESSAGE: &str = "The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again.";

/// `value` as JSON that nothing between the server and its reader keeps: it says what is so now.
pub(crate) fn json_ok(value: impl Serialize) -> Response {
    let headers = [
        (header::CONTENT_TYPE, "application/json; charset=utf-8"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    let body = serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string());
    (headers, body).into_response()
}

/// The id a request is known by, whose first eight hex digits a 5xx answer
/// names as its `reference`: its `X-Request-Id` when that is one OneUptime
/// keeps, else a new one, as Node's `RequestId.resolveRequestId` gives every
/// request.
pub fn request_id(headers: &HeaderMap) -> String {
    headers
        .get(HEADER_REQUEST_ID)
        .and_then(|value| value.to_str().ok())
        .filter(|id| is_valid_request_id(id))
        .map_or_else(|| Uuid::new_v4().to_string(), str::to_owned)
}

fn wire_answer(code: ExceptionCode, message: &str, request_id: &str) -> Response {
    let wire = build_error_response(
        code,
        message,
        ErrorField::Error,
        None,
        Some(request_id),
        None,
    );
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(Value::Object(wire.body))).into_response()
}

/// A route's `next(new <Exception>(message))`, as `expressErrorHandler`
/// answers it: the exception's status and `{ "error": message }`, with the
/// request's `reference` beside it on a 5xx.
pub fn exception_answer(code: ExceptionCode, message: &str, request_id: &str) -> Response {
    wire_answer(code, message, request_id)
}

/// A route's `next(new BadDataExceptionWithDetails(message, details))`: the
/// exception's status and `{ "error": message }`, with `details` - a
/// refusal's `refusalCode`, and what goes with it - beside the message.
pub fn exception_answer_with_details(
    code: ExceptionCode,
    message: &str,
    details: &Map<String, Value>,
    request_id: &str,
) -> Response {
    let wire = build_error_response(
        code,
        message,
        ErrorField::Error,
        Some(details),
        Some(request_id),
        None,
    );
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(Value::Object(wire.body))).into_response()
}

/// A route's `next(err)` with an error that is no OneUptime exception (a
/// lost database connection): `500` and the sentence that says the server
/// could not explain it, with the request's `reference`.
pub fn unexplained_answer(request_id: &str) -> Response {
    wire_answer(ExceptionCode::ServerException, "", request_id)
}

/// The body's media type, in lower case and without its parameters.
fn media_type(headers: &HeaderMap) -> String {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let is_scim = content_type.contains("application/scim+json");
    let media_type = content_type.split(';').next().unwrap_or_default();
    // SCIM's JSON is read as JSON (StartServer).
    if is_scim {
        return "application/json".to_string();
    }
    media_type.trim().to_ascii_lowercase()
}

/// A form's fields: each name's value, or the list of its values when it is
/// sent more than once.
fn form_body(raw: &[u8]) -> Value {
    let mut fields = Map::new();
    for (name, value) in url::form_urlencoded::parse(raw) {
        let value = Value::String(value.into_owned());
        match fields.get_mut(name.as_ref()) {
            Some(Value::Array(values)) => values.push(value),
            Some(first) => *first = Value::Array(vec![first.take(), value]),
            None => {
                fields.insert(name.into_owned(), value);
            }
        }
    }
    Value::Object(fields)
}

/// `req.body` as the App's body parsers leave it: body-parser's strict JSON
/// for `application/json` (an empty body is `{}`; JSON that does not parse,
/// or whose top level is neither an object nor a list, is refused with
/// `400`), a form's fields for `application/x-www-form-urlencoded`, and `{}`
/// for any other type.
///
/// Not ported: qs's nested names (`a[b]=c`) in a form, read here as the names
/// they are written as; charsets other than UTF-8; and gzip-encoded bodies.
pub fn express_body(headers: &HeaderMap, raw: &[u8], request_id: &str) -> Result<Value, Response> {
    let media_type = media_type(headers);
    if media_type == "application/x-www-form-urlencoded" {
        return Ok(form_body(raw));
    }
    if media_type != "application/json" {
        return Ok(json!({}));
    }
    let text = String::from_utf8_lossy(raw);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if text.is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str::<Value>(text) {
        Ok(value) if value.is_object() || value.is_array() => Ok(value),
        _ => Err(exception_answer(
            ExceptionCode::BadDataException,
            INVALID_JSON_BODY_MESSAGE,
            request_id,
        )),
    }
}
