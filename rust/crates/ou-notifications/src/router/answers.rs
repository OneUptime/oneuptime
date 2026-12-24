//! The answers the Node notification routes give whatever their route: a failure
//! handed to StartServer's `expressErrorHandler` (`next(err)`), one a route answers
//! itself with `Response.sendErrorResponse`, `Response.sendEmptySuccessResponse`, and
//! the body Express's parsers leave in `req.body`.

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_base_api::router::route_error_answer;
use ou_db_pg::DbError;
use ou_security::qs::FORM_FIELD_LIMIT;
use ou_wire::{
    build_error_response, is_valid_request_id, ErrorField, ExceptionCode, HEADER_REQUEST_ID,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// StartServer's answer to JSON that does not parse, or whose top level is no object
/// or list (`REQUEST_BODY_REFUSAL_MESSAGES.invalidJson`, `Server/Utils/RequestBodyRefusal.ts`).
pub(crate) const INVALID_JSON_BODY_MESSAGE: &str = "The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again.";

/// The id a request is known by, whose first eight hex digits a 5xx answer names as its
/// `reference`: its `X-Request-Id` when that is one OneUptime keeps, else a new one, as
/// Node's `RequestId.resolveRequestId` gives every request.
pub(crate) fn request_id(headers: &HeaderMap) -> String {
    headers
        .get(HEADER_REQUEST_ID)
        .and_then(|value| value.to_str().ok())
        .filter(|id| is_valid_request_id(id))
        .map_or_else(|| Uuid::new_v4().to_string(), str::to_owned)
}

/// An answer [`build_error_response`] built, as Express sends it.
fn wire_answer(
    code: ExceptionCode,
    message: &str,
    field: ErrorField,
    request_id: &str,
) -> Response {
    let wire = build_error_response(code, message, field, None, Some(request_id), None);
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(Value::Object(wire.body))).into_response()
}

/// A route's `next(new <Exception>(message))`, as `expressErrorHandler` answers it:
/// the exception's status and `{ "error": message }`, with the request's `reference`
/// beside it on a 5xx.
pub(crate) fn exception_answer(code: ExceptionCode, message: &str, request_id: &str) -> Response {
    wire_answer(code, message, ErrorField::Error, request_id)
}

/// A route's `next(err)` with an `Error` that is no OneUptime exception (a failed
/// request to a provider, a timeout): `500` and the sentence that says the server could
/// not explain it, with the request's `reference` (`sendUnexplainedError`).
pub(crate) fn unexplained_answer(request_id: &str) -> Response {
    wire_answer(
        ExceptionCode::ServerException,
        "",
        ErrorField::Error,
        request_id,
    )
}

/// A route's `next(err)` with what the database refused or failed to do: the exception's own
/// status and sentence, and the unexplained `500` for a failure that is none of OneUptime's.
pub(crate) fn db_error_answer(error: &DbError, request_id: &str) -> Response {
    let wire = route_error_answer(error, Some(request_id));
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(Value::Object(wire.body))).into_response()
}

/// `Response.sendErrorResponse`: the exception's status and `{ "message": message }`,
/// with the request's `reference` beside it on a 5xx.
pub(crate) fn error_response(code: ExceptionCode, message: &str, request_id: &str) -> Response {
    wire_answer(code, message, ErrorField::Message, request_id)
}

/// The request's media type: its `Content-Type` without parameters, lower-cased.
fn media_type(headers: &HeaderMap) -> String {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let media_type = content_type.split(';').next().unwrap_or_default();
    media_type.trim().to_ascii_lowercase()
}

/// Whether the request says its body is JSON, which body-parser's `express.json()` reads.
pub(crate) fn is_json_body(headers: &HeaderMap) -> bool {
    media_type(headers) == "application/json"
}

/// `req.body` as the App's parsers leave it: body-parser's strict JSON for
/// `application/json` (an empty body is `{}`; JSON that does not parse, or whose top
/// level is neither an object nor a list, is refused with `400`), the fields of a
/// `application/x-www-form-urlencoded` form (a name sent more than once is a list of
/// its values), and `{}` for any other type.
///
/// Not ported: qs's nested names (`a[b]=c`) in a form, which are read here as the names
/// they are written as, and charsets other than UTF-8.
pub(crate) fn express_body(
    headers: &HeaderMap,
    raw: &[u8],
    request_id: &str,
) -> Result<Value, Response> {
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

/// A form's fields: each name's value, or the list of its values when it is sent more
/// than once.
fn form_body(raw: &[u8]) -> Value {
    let mut fields = Map::new();
    for (name, value) in url::form_urlencoded::parse(raw).take(FORM_FIELD_LIMIT) {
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
