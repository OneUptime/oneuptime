//! OneUptime HTTP error response envelopes, `ExceptionCode` status mappings,
//! `isEmptyErrorPhrase` sanitization, and 5xx `reference` correlation matching
//! `packages/Common/Types/Exception/*` and `packages/Common/Server/Utils/Response.ts`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Exact OneUptime `ExceptionCode` numeric codes and HTTP status mappings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u16)]
pub enum ExceptionCode {
    /// Not implemented (numeric 0 -> HTTP 500).
    NotImplementedException = 0,
    /// General exception (numeric 1 -> HTTP 500).
    GeneralException = 1,
    /// API exception (numeric 2 -> HTTP 500).
    ApiException = 2,
    /// Bad operation (numeric 5 -> HTTP 500).
    BadOperationException = 5,
    /// Web request exception (numeric 6 -> HTTP 500).
    WebRequestException = 6,
    /// Bad data (HTTP 400).
    BadDataException = 400,
    /// Not authenticated (HTTP 401).
    NotAuthenticatedException = 401,
    /// Payment required (HTTP 402).
    PaymentRequiredException = 402,
    /// Forbidden (HTTP 403).
    ForbiddenException = 403,
    /// Not found (HTTP 404).
    NotFoundException = 404,
    /// Tenant not found (HTTP 405).
    TenantNotFoundException = 405,
    /// SSO authorization required (HTTP 406).
    SsoAuthorizationException = 406,
    /// Request timeout (HTTP 408).
    TimeoutException = 408,
    /// Conflict (HTTP 409).
    ConflictException = 409,
    /// Payload too large (HTTP 413).
    PayloadTooLargeException = 413,
    /// Unable to reach server (HTTP 415).
    UnableToReachServerException = 415,
    /// Not authorized (NOTE: OneUptime maps `NotAuthorizedException` to HTTP 422!).
    NotAuthorizedException = 422,
    /// Too many requests (HTTP 429).
    TooManyRequestsException = 429,
    /// Internal server error (HTTP 500).
    ServerException = 500,
    /// Service unavailable (HTTP 503).
    ServiceUnavailableException = 503,
    /// Query timeout (HTTP 504).
    QueryTimeoutException = 504,
}

impl ExceptionCode {
    /// Maps this `ExceptionCode` to a valid HTTP status (`100..=599`), falling
    /// back to `500` for non-HTTP codes (`0..=6`).
    pub const fn http_status(self) -> u16 {
        let code = self as u16;
        if is_valid_http_status(code) {
            code
        } else {
            500
        }
    }
}

/// Returns `true` if `code` is in the valid HTTP status range `100..=599`.
pub const fn is_valid_http_status(code: u16) -> bool {
    code >= 100 && code <= 599
}

/// Which JSON field carries the error text: `"message"` (`Response.sendErrorResponse`)
/// or `"error"` (`StartServer.expressErrorHandler`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorField {
    /// Used by `Response.sendErrorResponse`.
    Message,
    /// Used by Express error middleware.
    Error,
}

impl ErrorField {
    /// Exact JSON property name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Error => "error",
        }
    }
}

/// What the answer to a failure nothing explained begins with: what failed is in the log.
pub const UNEXPLAINED_SERVER_ERROR: &str =
    "The server ran into a problem it could not explain, so this did not finish.";

const EMPTY_ERROR_PHRASES: &[&str] = &[
    "server error",
    "internal server error",
    "something went wrong",
    "oops something went wrong",
    "sorry something went wrong",
    "invalid request",
    "bad request",
    "an error occurred",
    "an error has occurred",
    "an unexpected error occurred",
    "an unexpected error has occurred",
    "unknown error",
    "error",
    "request failed",
    "failed",
    "bad gateway",
    "service unavailable",
];

const TRAILING_RETRY_SUFFIXES: &[&str] = &[
    "please try again later",
    "please try again",
    "try again later",
    "try again",
];

/// Exact Rust port of `isEmptyErrorPhrase` (`packages/Common/Types/Exception/ErrorMessageRule.ts`)
/// using linear scanning with zero regexes.
pub fn is_empty_error_phrase(message: &str) -> bool {
    let mut normalized = String::with_capacity(message.len());
    let mut prev_space = true;
    for ch in message.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                normalized.push(lower);
            }
            prev_space = false;
        } else if !prev_space {
            normalized.push(' ');
            prev_space = true;
        }
    }
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return true;
    }

    let mut core = trimmed;
    for suffix in TRAILING_RETRY_SUFFIXES {
        if core == *suffix {
            return true;
        }
        if let Some(prefix) = core.strip_suffix(suffix) {
            if prefix.ends_with(' ') {
                core = prefix.trim_end();
                break;
            }
        }
    }

    EMPTY_ERROR_PHRASES.contains(&core)
}

/// The most of a refused value a message repeats, in UTF-16 units (`MAX_REFUSED_VALUE_LENGTH`).
const MAX_REFUSED_VALUE_LENGTH: usize = 80;

/// As much of a refused value as its message repeats (`refusedValue`): 80 UTF-16 units, never
/// half of an astral character, then `…`.
pub fn refused_value(text: &str) -> String {
    let mut length = 0;
    let cut = text.char_indices().find(|(_, letter)| {
        length += letter.len_utf16();
        length > MAX_REFUSED_VALUE_LENGTH
    });
    cut.map_or_else(|| text.to_string(), |(at, _)| format!("{}…", &text[..at]))
}

/// Extracts the first 8 lowercase hex characters from `request_id`, returning
/// `None` if fewer than 8 hex digits exist (`toErrorReference` in `UnexplainedError.ts`).
pub fn to_error_reference(request_id: &str) -> Option<String> {
    let mut out = String::with_capacity(8);
    for ch in request_id.chars() {
        if ch.is_ascii_hexdigit() {
            out.push(ch.to_ascii_lowercase());
            if out.len() == 8 {
                return Some(out);
            }
        }
    }
    None
}

/// Attaches `"reference"` to `body` when `status` is `500..=599`, `body` does
/// not already have `"reference"`, and `request_id` yields an 8-hex reference.
pub fn with_server_error_reference(
    body: &mut Map<String, Value>,
    status: u16,
    request_id: Option<&str>,
) {
    if !(500..=599).contains(&status) || body.contains_key("reference") {
        return;
    }
    if let Some(reference) = request_id.and_then(to_error_reference) {
        body.insert("reference".to_string(), Value::String(reference));
    }
}

/// Wire HTTP error response ready for transmission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireErrorResponse {
    /// HTTP status code (`100..=599`).
    pub status: u16,
    /// Optional `Retry-After` header value in whole seconds.
    pub retry_after: Option<String>,
    /// JSON response body.
    pub body: Map<String, Value>,
}

/// Builds an exact OneUptime HTTP error response envelope.
pub fn build_error_response(
    code: ExceptionCode,
    message: &str,
    field: ErrorField,
    details: Option<&Map<String, Value>>,
    request_id: Option<&str>,
    retry_after_seconds: Option<f64>,
) -> WireErrorResponse {
    let status = code.http_status();
    let retry_after = if code == ExceptionCode::ServiceUnavailableException {
        retry_after_seconds
            .filter(|s| s.is_finite() && *s > 0.0)
            .map(|s| format!("{}", s.ceil() as u64))
    } else {
        None
    };

    let mut body = details.cloned().unwrap_or_default();
    if is_empty_error_phrase(message) {
        let reference = request_id.and_then(to_error_reference);
        let fallback_msg = match &reference {
            Some(r) => format!(
                "{UNEXPLAINED_SERVER_ERROR} Try again, and if it keeps failing, give this reference to your administrator or OneUptime support: {r}."
            ),
            None => format!("{UNEXPLAINED_SERVER_ERROR} Try again in a moment."),
        };
        body.insert(field.as_str().to_string(), Value::String(fallback_msg));
        if let Some(r) = reference {
            body.insert("reference".to_string(), Value::String(r));
        }
        return WireErrorResponse {
            status,
            retry_after,
            body,
        };
    }

    body.insert(
        field.as_str().to_string(),
        Value::String(message.to_string()),
    );
    with_server_error_reference(&mut body, status, request_id);

    WireErrorResponse {
        status,
        retry_after,
        body,
    }
}
