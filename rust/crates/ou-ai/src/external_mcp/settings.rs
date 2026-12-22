//! What a project's MCP server must say about itself to be saved (Node's
//! `ExternalMcpServerSettingsCheck` and `ExternalMcpServerAuthType`), in Node's words: its URL,
//! how OneUptime signs in to it, and its tool call timeout.

use serde_json::{Map, Value};

use super::js_json::{js_slice, utf16_len};
use super::limits::{
    MAX_EXTERNAL_MCP_HEADER_NAME_CHARS, MAX_EXTERNAL_MCP_HEADER_VALUE_CHARS,
    MAX_EXTERNAL_MCP_SECRET_CHARS, MAX_EXTERNAL_MCP_SERVER_HEADERS,
    MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS, MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_SECONDS,
    MAX_EXTERNAL_MCP_URL_CHARS, MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
    MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_SECONDS,
};
use super::runner_proxy::{validate_runner_proxy_config, RUNNER_PROXY_METADATA_KEY};

/// How OneUptime signs in to an MCP server (`ExternalMcpServerAuthType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalMcpServerAuthType {
    /// No sign-in.
    None,
    /// `Authorization: Bearer <token>`.
    BearerToken,
    /// Headers of the project's own.
    Headers,
    /// A token OAuth client credentials are traded for.
    OAuthClientCredentials,
}

impl ExternalMcpServerAuthType {
    /// The type `value` names (`isExternalMcpServerAuthType`), if it names one.
    pub fn of(value: Option<&Value>) -> Option<Self> {
        match value.and_then(Value::as_str)? {
            "None" => Some(Self::None),
            "BearerToken" => Some(Self::BearerToken),
            "Headers" => Some(Self::Headers),
            "OAuthClientCredentials" => Some(Self::OAuthClientCredentials),
            _ => None,
        }
    }

    /// `readExternalMcpServerAuthType`: the type `value` names, else `None`.
    pub fn read(value: Option<&Value>) -> Self {
        Self::of(value).unwrap_or(Self::None)
    }
}

/// `text.trim()`, as JavaScript trims.
pub(crate) fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// The text of `value` when it is text with something in it.
fn filled_text(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !js_trim(text).is_empty())
}

/// `getExternalMcpServerUrlProblem`: what is wrong with `value` as `label`, if anything.
pub fn url_problem(value: Option<&Value>, label: &str) -> Option<String> {
    let Some(text) = filled_text(value).map(js_trim) else {
        return Some(format!("{label} is required."));
    };
    if utf16_len(text) > MAX_EXTERNAL_MCP_URL_CHARS {
        return Some(format!(
            "{label} can be at most {MAX_EXTERNAL_MCP_URL_CHARS} characters long."
        ));
    }
    let Ok(url) = url::Url::parse(text) else {
        return Some(format!(
            "{label} is not a valid URL. Use the full address, such as https://mcp.example.com/mcp."
        ));
    };
    if !matches!(url.scheme(), "https" | "http") {
        return Some(format!("{label} must start with https:// or http://."));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Some(format!("{label} has no host name."));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Some(format!(
            "{label} cannot hold a user name or password. Put the sign-in under Authentication instead."
        ));
    }
    None
}

/// `getExternalMcpServerUrlProblem` of the server's own URL.
pub fn server_url_problem(value: Option<&Value>) -> Option<String> {
    url_problem(value, "The MCP server's URL")
}

/// Headers OneUptime sets itself (`RESERVED_EXTERNAL_MCP_HEADER_NAMES`).
pub const RESERVED_EXTERNAL_MCP_HEADER_NAMES: &[&str] = &[
    "accept",
    "connection",
    "content-length",
    "content-type",
    "cookie",
    "expect",
    "host",
    "keep-alive",
    "last-event-id",
    "mcp-protocol-version",
    "mcp-session-id",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "user-agent",
];

/// `isValidExternalMcpHeaderName`: an HTTP token.
fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && utf16_len(name) <= MAX_EXTERNAL_MCP_HEADER_NAME_CHARS
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c))
}

/// `isValidExternalMcpHeaderValue`: no control character but a tab, no longer than a value
/// may be.
fn is_valid_header_value(value: &str) -> bool {
    !value.is_empty()
        && utf16_len(value) <= MAX_EXTERNAL_MCP_HEADER_VALUE_CHARS
        && value
            .chars()
            .all(|c| !((c < ' ' && c != '\t') || c == '\u{7f}'))
}

/// `readExternalMcpServerHeaders`: the headers `value` holds, each name and value trimmed,
/// those with both; a name given twice keeps its first place and its last value.
pub fn read_headers(value: Option<&Value>) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = Vec::new();
    let Some(Value::Object(entries)) = value else {
        return headers;
    };
    for (name, header_value) in entries {
        let Value::String(header_value) = header_value else {
            continue;
        };
        let (name, header_value) = (js_trim(name), js_trim(header_value));
        if name.is_empty() || header_value.is_empty() {
            continue;
        }
        match headers.iter_mut().find(|(known, _)| known == name) {
            Some(entry) => entry.1 = header_value.to_string(),
            None => headers.push((name.to_string(), header_value.to_string())),
        }
    }
    headers
}

/// `getExternalMcpServerHeadersProblem`.
fn headers_problem(value: Option<&Value>) -> Option<String> {
    const ADD_ONE: &str = "Add at least one header, such as X-API-Key, with its value.";
    let Some(Value::Object(raw)) = value else {
        return Some(ADD_ONE.to_string());
    };
    let mut entries: Vec<(&String, &Value)> = Vec::new();
    for (name, raw_value) in raw {
        if name == RUNNER_PROXY_METADATA_KEY {
            if !raw_value.is_null() {
                if let Err(error) = validate_runner_proxy_config(raw_value) {
                    return Some(error);
                }
            }
            continue;
        }
        entries.push((name, raw_value));
    }
    if entries.is_empty() {
        return Some(ADD_ONE.to_string());
    }
    if entries.len() > MAX_EXTERNAL_MCP_SERVER_HEADERS {
        return Some(format!(
            "An MCP server can have at most {MAX_EXTERNAL_MCP_SERVER_HEADERS} headers."
        ));
    }
    let mut seen: Vec<String> = Vec::new();
    for (raw_name, raw_value) in entries {
        let name = js_trim(raw_name);
        if !is_valid_header_name(name) {
            return Some(format!(
                "\"{}\" is not a valid header name. Use letters, digits and dashes, such as X-API-Key.",
                js_slice(name, 40)
            ));
        }
        let lower = name.to_lowercase();
        if RESERVED_EXTERNAL_MCP_HEADER_NAMES.contains(&lower.as_str()) {
            return Some(format!(
                "OneUptime sets the {name} header itself. Remove it from the headers."
            ));
        }
        if seen.contains(&lower) {
            return Some(format!("The {name} header is there twice. Keep one."));
        }
        seen.push(lower);
        let Some(header_value) = filled_text(Some(raw_value)) else {
            return Some(format!("The {name} header needs a value."));
        };
        if !is_valid_header_value(js_trim(header_value)) {
            return Some(format!(
                "The value of the {name} header is too long, or holds a line break."
            ));
        }
    }
    None
}

/// `getExternalMcpServerSecretProblem`.
fn secret_problem(value: Option<&Value>, label: &str) -> Option<String> {
    let Some(text) = filled_text(value).map(js_trim) else {
        return Some(format!("{label} is required."));
    };
    if utf16_len(text) > MAX_EXTERNAL_MCP_SECRET_CHARS {
        return Some(format!(
            "{label} can be at most {MAX_EXTERNAL_MCP_SECRET_CHARS} characters long."
        ));
    }
    if text.chars().any(|c| c < ' ' || c == '\u{7f}') {
        return Some(format!(
            "{label} cannot hold a line break or another control character."
        ));
    }
    None
}

/// `getExternalMcpServerSignInProblem`: what the sign-in `settings` describe lacks. On an edit
/// (`is_edit`), a value the edit leaves out is not checked: the stored one stays.
pub fn sign_in_problem(settings: &Map<String, Value>, is_edit: bool) -> Option<String> {
    let given = |column: &str| settings.get(column);
    let checked = |column: &str| !is_edit || settings.contains_key(column);
    match settings.get("authType") {
        None | Some(Value::Null) => None,
        Some(Value::String(auth_type)) if auth_type == "None" => None,
        Some(Value::String(auth_type)) if auth_type == "BearerToken" => checked("bearerToken")
            .then(|| secret_problem(given("bearerToken"), "The token"))
            .flatten(),
        Some(Value::String(auth_type)) if auth_type == "Headers" => checked("headers")
            .then(|| headers_problem(given("headers")))
            .flatten(),
        Some(Value::String(auth_type)) if auth_type == "OAuthClientCredentials" => {
            if checked("oauthTokenUrl") {
                if let Some(problem) = url_problem(given("oauthTokenUrl"), "The token URL") {
                    return Some(problem);
                }
            }
            if checked("oauthClientId") {
                if let Some(problem) = secret_problem(given("oauthClientId"), "The client ID") {
                    return Some(problem);
                }
            }
            checked("oauthClientSecret")
                .then(|| secret_problem(given("oauthClientSecret"), "The client secret"))
                .flatten()
        }
        Some(_) => Some(
            "Choose how OneUptime signs in to the MCP server: None, Bearer token, Headers or OAuth client credentials."
                .to_string(),
        ),
    }
}

/// A whole number of ASCII digits.
fn is_ascii_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `getExternalMcpServerToolCallTimeoutProblem`.
pub fn tool_call_timeout_problem(value: Option<&Value>) -> Option<String> {
    let parsed = match value {
        None | Some(Value::Null) => return None,
        Some(Value::String(text)) if text.is_empty() => return None,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => {
            let trimmed = js_trim(text);
            if trimmed.is_empty() {
                return None;
            }
            match is_ascii_digits(trimmed) {
                true => trimmed.parse::<f64>().unwrap_or(f64::NAN),
                false => f64::NAN,
            }
        }
        Some(_) => f64::NAN,
    };
    let within = parsed.is_finite()
        && parsed.fract() == 0.0
        && parsed >= MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_SECONDS as f64
        && parsed <= MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_SECONDS as f64;
    (!within).then(|| {
        format!(
            "The tool call timeout must be a whole number of seconds from {MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_SECONDS} to {MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_SECONDS}. Leave it empty for the default."
        )
    })
}

/// `readExternalMcpServerToolCallTimeoutMs`: the server's own tool call timeout, in
/// milliseconds, held to the range OneUptime waits; `None` when it sets none.
pub fn read_tool_call_timeout_ms(value: Option<&Value>) -> Option<u64> {
    let seconds = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) if !js_trim(text).is_empty() => {
            js_trim(text).parse::<f64>().unwrap_or(f64::NAN)
        }
        _ => return None,
    };
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    let ms = (seconds + 0.5).floor() * 1000.0;
    Some(ms.clamp(
        MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS as f64,
        MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS as f64,
    ) as u64)
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod coverage_tests;
