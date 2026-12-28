//! A project's MCP server reached through one of its own Runners (Node's
//! `McpRunnerProxyClient` and `Types/AI/ExternalMcpServer/McpRunnerProxy.ts`): the Runner the
//! server's settings name (`headers._oneuptimeRunnerProxy`) is checked, each MCP operation is
//! sent to it as an `McpProxy` Runner job, waited for as `RunnerJobService.pollUntilTerminal`
//! waits, and its answer read in Node's words.

use ou_runtime::job_places::WaitsOutside;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::client::{ClientInfo, McpServerHandshake, McpTransport, CLIENT_PROTOCOL_VERSION};
use super::error::{FailureKind, McpError, JSON_RPC_METHOD_NOT_FOUND};
use super::js_json::{self, field, js_slice, utf16_len, JsJson};
use super::limits::{
    MAX_EXTERNAL_MCP_RESPONSE_BYTES, MAX_EXTERNAL_MCP_SERVER_TOOLS,
    MAX_EXTERNAL_MCP_SERVER_TOOL_PAGES, MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
    MAX_EXTERNAL_MCP_URL_CHARS, MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS,
};
use super::settings::js_trim;
use super::store::{ExternalMcpServerStore, McpProxyJob, McpProxyRunner, RunnerJobState};
use super::tool::{read_mcp_tool_description, read_text, McpToolList};

/// Where a server's Runner proxy settings are kept, beside its headers
/// (`MCP_RUNNER_PROXY_METADATA_KEY`).
pub const RUNNER_PROXY_METADATA_KEY: &str = ou_model_hooks::saved_credentials::RUNNER_PROXY_KEY;
/// The proxy protocol's version (`MCP_PROXY_PROTOCOL_VERSION`).
const MCP_PROXY_PROTOCOL_VERSION: f64 = 1.0;
/// A proxied operation's timeout: its default and range (`*_MCP_PROXY_TIMEOUT_MS`).
const DEFAULT_MCP_PROXY_TIMEOUT_MS: f64 = 30_000.0;
/// How long a Runner has to pick a job up: its default and range
/// (`*_MCP_PROXY_CLAIM_TIMEOUT_MS`).
const DEFAULT_MCP_PROXY_CLAIM_TIMEOUT_MS: f64 = 30_000.0;
const MIN_MCP_PROXY_CLAIM_TIMEOUT_MS: f64 = 5_000.0;
const MAX_MCP_PROXY_CLAIM_TIMEOUT_MS: f64 = 300_000.0;
/// The most a proxied answer may hold (`*_MCP_PROXY_RESPONSE_BYTES`).
const MIN_MCP_PROXY_RESPONSE_BYTES: f64 = 1_024.0;
const MAX_MCP_PROXY_RESPONSE_BYTES: f64 = MAX_EXTERNAL_MCP_RESPONSE_BYTES as f64;
/// How often a job is looked at while it runs (`POLL_INTERVAL_MS`).
const POLL_INTERVAL: Duration = Duration::from_millis(500);
/// How deep a proxied answer is read.
const MAX_ANSWER_DEPTH: usize = 1_000;
/// What a secret is replaced with in what the Dashboard is told (`REDACTED_MARKER`).
const REDACTED_MARKER: &str = "[redacted]";

/// The longest stdio command, its arguments, working directory and environment
/// (`MAX_MCP_PROXY_STDIO_*`).
const MAX_STDIO_COMMAND_CHARS: usize = 512;
const MAX_STDIO_ARGS: usize = 64;
const MAX_STDIO_ARG_CHARS: usize = 4_096;
const MAX_STDIO_WORKDIR_CHARS: usize = 1_024;
const MAX_STDIO_ENV_ENTRIES: usize = 32;
const MAX_STDIO_ENV_KEY_CHARS: usize = 128;
const MAX_STDIO_ENV_VALUE_CHARS: usize = 4_096;

/// Environment names a stdio server may not be handed, and their prefixes
/// (`MCP_PROXY_BLOCKED_STDIO_ENV_*`).
const BLOCKED_STDIO_ENV_PREFIXES: &[&str] = &["ONEUPTIME_RUNNER_", "LD_", "DYLD_", "BASH_FUNC_"];
const BLOCKED_STDIO_ENV_NAMES: &[&str] = &[
    "ONEUPTIME_INGESTION_KEY",
    "ONEUPTIME_SECRET",
    "ONEUPTIME_GIT_ACCESS_TOKEN",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "PATH",
    "HOME",
    "SHELL",
    "NODE_OPTIONS",
    "NODE_PATH",
    "NODE_EXTRA_CA_CERTS",
    "NODE_TLS_REJECT_UNAUTHORIZED",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "PYTHONHOME",
    "RUBYOPT",
    "RUBYLIB",
    "PERL5OPT",
    "PERL5LIB",
    "BASH_ENV",
    "ENV",
    "CDPATH",
    "IFS",
    "PROMPT_COMMAND",
    "SHELLOPTS",
    "ZDOTDIR",
    "GCONV_PATH",
    "HOSTALIASES",
    "LOCALDOMAIN",
    "RES_OPTIONS",
];

/// Cloud metadata hosts a target URL may not name (`MCP_PROXY_BLOCKED_METADATA_HOSTNAMES`).
const BLOCKED_METADATA_HOSTNAMES: &[&str] = &[
    "metadata.google.internal",
    "metadata.goog",
    "metadata",
    "instance-data",
    "instance-data.ec2.internal",
    "metadata.azure.internal",
    "metadata.tencentyun.com",
    "metadata.packet.net",
    "metadata.platformequinix.com",
    "169.254.169.254",
    "169.254.169.253",
    "169.254.170.2",
    "100.100.100.200",
    "168.63.129.16",
    "192.0.0.192",
    "fd00:ec2::254",
    "fd20:ce::254",
    "::ffff:169.254.169.254",
    "::ffff:a9fe:a9fe",
];

/// Characters a stdio command may not hold (`SHELL_METACHARACTERS`).
const SHELL_METACHARACTERS: &[char] = &[
    ';', '|', '&', '$', '`', '(', ')', '<', '>', '"', '\'', '\\', '*', '?', '[', ']', '{', '}',
    '~', '!', '#', '\n', '\r', '\t', ' ',
];

/// How the Runner reaches the MCP server (`McpProxyTransportMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyTransportMode {
    /// Over HTTP, on the Runner's network.
    PrivateHttp,
    /// A process the Runner starts.
    Stdio,
}

impl ProxyTransportMode {
    /// The mode's name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PrivateHttp => "PrivateHttp",
            Self::Stdio => "Stdio",
        }
    }

    fn of(value: Option<&Value>) -> Option<Self> {
        match value.and_then(Value::as_str)? {
            "PrivateHttp" => Some(Self::PrivateHttp),
            "Stdio" => Some(Self::Stdio),
            _ => None,
        }
    }
}

/// A server's Runner proxy settings, checked (`McpRunnerProxyConfig`).
#[derive(Debug, Clone, PartialEq)]
pub struct RunnerProxyConfig {
    /// The Runner the server is reached through.
    pub runner_id: String,
    /// How the Runner reaches it.
    pub transport_mode: ProxyTransportMode,
    /// The address the Runner reaches it at, when it is not the server's URL.
    pub target_url: Option<String>,
    /// Whether the Runner may reach a private address.
    pub allow_private_network: Option<bool>,
    /// The process a stdio server is, checked.
    pub stdio: Option<Value>,
    /// How long the Runner has to pick a job up.
    pub claim_timeout_ms: Option<f64>,
}

impl RunnerProxyConfig {
    /// The settings as they are kept beside the server's headers.
    pub fn to_value(&self) -> Value {
        let mut config = Map::new();
        config.insert("runnerId".into(), json!(self.runner_id));
        config.insert("transportMode".into(), json!(self.transport_mode.as_str()));
        if let Some(url) = &self.target_url {
            config.insert("targetUrl".into(), json!(url));
        }
        if let Some(allow) = self.allow_private_network {
            config.insert("allowPrivateNetwork".into(), json!(allow));
        }
        if let Some(stdio) = &self.stdio {
            config.insert("stdio".into(), stdio.clone());
        }
        if let Some(claim) = self.claim_timeout_ms {
            config.insert("claimTimeoutMs".into(), json!(claim as u64));
        }
        Value::Object(config)
    }
}

/// `text` has a character below 32, or DEL (`hasControlCharacters`).
fn has_control_characters(text: &str) -> bool {
    text.chars().any(|c| u32::from(c) < 32 || c == '\u{7f}')
}

/// `isValidUuid`.
fn is_valid_uuid(value: Option<&Value>) -> bool {
    let Some(text) = value.and_then(Value::as_str) else {
        return false;
    };
    let text = js_trim(text);
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.chars().all(|c| c.is_ascii_hexdigit()))
}

/// `Math.round` of a positive number.
fn js_round(number: f64) -> f64 {
    (number + 0.5).floor()
}

/// `clampMcpProxyTimeoutMs`.
pub(crate) fn clamp_proxy_timeout_ms(value: f64) -> u64 {
    let clamp = |number: f64| {
        js_round(number).clamp(
            MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS as f64,
            MAX_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS as f64,
        ) as u64
    };
    match value.is_finite() && value > 0.0 {
        true => clamp(value),
        false => clamp(DEFAULT_MCP_PROXY_TIMEOUT_MS),
    }
}

/// `clampMcpProxyClaimTimeoutMs`.
pub(crate) fn clamp_claim_timeout_ms(value: Option<f64>) -> u64 {
    let clamp = |number: f64| {
        js_round(number).clamp(
            MIN_MCP_PROXY_CLAIM_TIMEOUT_MS,
            MAX_MCP_PROXY_CLAIM_TIMEOUT_MS,
        ) as u64
    };
    match value.filter(|number| number.is_finite() && *number > 0.0) {
        Some(number) => clamp(number),
        None => clamp(DEFAULT_MCP_PROXY_CLAIM_TIMEOUT_MS),
    }
}

/// `clampMcpProxyResponseBytes`.
fn clamp_response_bytes(value: f64) -> usize {
    let clamp = |number: f64| {
        js_round(number).clamp(MIN_MCP_PROXY_RESPONSE_BYTES, MAX_MCP_PROXY_RESPONSE_BYTES) as usize
    };
    match value.is_finite() && value > 0.0 {
        true => clamp(value),
        false => clamp(MAX_MCP_PROXY_RESPONSE_BYTES),
    }
}

/// `isBlockedMetadataHostname`.
pub(crate) fn is_blocked_metadata_hostname(hostname: &str) -> bool {
    let lowered = js_trim(hostname).to_lowercase();
    let without_dots = lowered.trim_end_matches('.');
    let without_open = without_dots.strip_prefix('[').unwrap_or(without_dots);
    let normalized = without_open.strip_suffix(']').unwrap_or(without_open);
    normalized.is_empty()
        || BLOCKED_METADATA_HOSTNAMES.contains(&normalized)
        || normalized.starts_with("169.254.")
        || normalized.starts_with("fd00:ec2:")
        || [
            ".metadata.google.internal",
            ".metadata.goog",
            ".metadata.azure.internal",
        ]
        .iter()
        .any(|suffix| normalized.ends_with(suffix))
}

/// `isBlockedMcpStdioEnvName`.
fn is_blocked_stdio_env_name(name: &str) -> bool {
    let upper = js_trim(name).to_uppercase();
    upper.is_empty()
        || BLOCKED_STDIO_ENV_NAMES.contains(&upper.as_str())
        || BLOCKED_STDIO_ENV_PREFIXES
            .iter()
            .any(|prefix| upper.starts_with(prefix))
}

/// `validateMcpStdioCommand`.
fn validate_stdio_command(value: Option<&Value>) -> Result<String, String> {
    let Some(raw) = value.and_then(Value::as_str) else {
        return Err("Stdio command must be a non-empty string.".to_string());
    };
    let command = js_trim(raw);
    if command.is_empty() {
        return Err("Stdio command is required.".to_string());
    }
    if utf16_len(command) > MAX_STDIO_COMMAND_CHARS {
        return Err(format!(
            "Stdio command can be at most {MAX_STDIO_COMMAND_CHARS} characters long."
        ));
    }
    if has_control_characters(command) {
        return Err("Stdio command cannot contain control characters or null bytes.".to_string());
    }
    if command.contains(SHELL_METACHARACTERS) {
        return Err(
            "Stdio command cannot contain whitespace, quotes, or shell metacharacters.".to_string(),
        );
    }
    if command.starts_with('-') {
        return Err("Stdio command cannot start with '-'.".to_string());
    }
    if command.contains('/') {
        if !command.starts_with('/') {
            return Err(
                "Stdio command with a path separator must be an absolute path starting with '/'."
                    .to_string(),
            );
        }
        if command
            .split('/')
            .any(|segment| segment == ".." || segment == ".")
            || command.ends_with('/')
        {
            return Err(
                "Stdio command path cannot contain '.' or '..' traversal segments or end with '/'."
                    .to_string(),
            );
        }
    }
    Ok(command.to_string())
}

/// `validateMcpStdioSpec`: the process a stdio server is, as the request carries it.
fn validate_stdio_spec(raw: Option<&Value>) -> Result<Value, String> {
    let Some(Value::Object(raw)) = raw else {
        return Err("Stdio configuration must be an object.".to_string());
    };
    let mut spec = Map::new();
    spec.insert(
        "command".into(),
        json!(validate_stdio_command(raw.get("command"))?),
    );
    match raw.get("args") {
        None => {}
        Some(Value::Array(items)) => {
            if items.len() > MAX_STDIO_ARGS {
                return Err(format!(
                    "Stdio args can have at most {MAX_STDIO_ARGS} entries."
                ));
            }
            let mut args = Vec::new();
            for item in items {
                let Value::String(arg) = item else {
                    return Err("Each stdio argument must be a string.".to_string());
                };
                if utf16_len(arg) > MAX_STDIO_ARG_CHARS {
                    return Err(format!(
                        "Each stdio argument can be at most {MAX_STDIO_ARG_CHARS} characters long."
                    ));
                }
                if arg.contains('\0') {
                    return Err("Stdio arguments cannot contain null bytes.".to_string());
                }
                args.push(json!(arg));
            }
            spec.insert("args".into(), Value::Array(args));
        }
        Some(_) => return Err("Stdio args must be an array of strings.".to_string()),
    }
    match raw.get("workingDirectory") {
        None => {}
        Some(Value::String(dir)) if dir.is_empty() => {}
        Some(Value::String(dir)) => {
            let dir = js_trim(dir);
            if utf16_len(dir) > MAX_STDIO_WORKDIR_CHARS {
                return Err(format!(
                    "Stdio workingDirectory can be at most {MAX_STDIO_WORKDIR_CHARS} characters long."
                ));
            }
            if has_control_characters(dir) {
                return Err(
                    "Stdio workingDirectory cannot contain control characters or null bytes."
                        .to_string(),
                );
            }
            if !dir.starts_with('/') {
                return Err("Stdio workingDirectory must be an absolute path.".to_string());
            }
            if dir.split('/').any(|segment| segment == "..") {
                return Err(
                    "Stdio workingDirectory cannot contain '..' traversal segments.".to_string(),
                );
            }
            spec.insert("workingDirectory".into(), json!(dir));
        }
        Some(_) => {
            return Err("Stdio workingDirectory must be an absolute path string.".to_string())
        }
    }
    match raw.get("env") {
        None => {}
        Some(Value::Object(entries)) => {
            if entries.len() > MAX_STDIO_ENV_ENTRIES {
                return Err(format!(
                    "Stdio env can have at most {MAX_STDIO_ENV_ENTRIES} entries."
                ));
            }
            let mut env = Map::new();
            for (raw_key, raw_value) in entries {
                let key = js_trim(raw_key);
                let is_name = key
                    .chars()
                    .next()
                    .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
                    && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if !is_name || key.len() > MAX_STDIO_ENV_KEY_CHARS {
                    return Err(format!(
                        "Stdio env key \"{}\" is not a valid environment variable name.",
                        js_slice(key, 40)
                    ));
                }
                if is_blocked_stdio_env_name(key) {
                    return Err(format!(
                        "Stdio env key \"{key}\" is reserved and cannot be set by an MCP server configuration."
                    ));
                }
                let Value::String(value) = raw_value else {
                    return Err(format!("Stdio env value for \"{key}\" must be a string."));
                };
                if utf16_len(value) > MAX_STDIO_ENV_VALUE_CHARS {
                    return Err(format!(
                        "Stdio env value for \"{key}\" can be at most {MAX_STDIO_ENV_VALUE_CHARS} characters long."
                    ));
                }
                if value.contains('\0') {
                    return Err(format!(
                        "Stdio env value for \"{key}\" cannot contain null bytes."
                    ));
                }
                env.insert(key.to_string(), json!(value));
            }
            spec.insert("env".into(), Value::Object(env));
        }
        Some(_) => {
            return Err("Stdio env must be an object of string names and values.".to_string())
        }
    }
    Ok(Value::Object(spec))
}

/// `validateMcpProxyHttpUrl`: the trimmed URL, when it is one a Runner may be sent to.
pub fn validate_proxy_http_url(value: Option<&Value>) -> Result<String, String> {
    let trimmed = value
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or_default();
    if trimmed.is_empty() {
        return Err("Private HTTP MCP target URL is required.".to_string());
    }
    if utf16_len(trimmed) > MAX_EXTERNAL_MCP_URL_CHARS {
        return Err(format!(
            "Private HTTP MCP target URL can be at most {MAX_EXTERNAL_MCP_URL_CHARS} characters long."
        ));
    }
    if has_control_characters(trimmed) {
        return Err(
            "Private HTTP MCP target URL cannot contain control characters or null bytes."
                .to_string(),
        );
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return Err("Private HTTP MCP target URL is not a valid URL.".to_string());
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Private HTTP MCP target URL must use http:// or https://.".to_string());
    }
    let Some(host) = parsed.host_str().filter(|host| !host.is_empty()) else {
        return Err("Private HTTP MCP target URL must include a hostname.".to_string());
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Private HTTP MCP target URL cannot contain embedded credentials. Configure Authentication instead.".to_string());
    }
    if is_blocked_metadata_hostname(host) {
        return Err(
            "Private HTTP MCP target URL points to a blocked cloud metadata host.".to_string(),
        );
    }
    Ok(trimmed.to_string())
}

/// `validateMcpRunnerProxyConfig`.
pub fn validate_runner_proxy_config(raw: &Value) -> Result<RunnerProxyConfig, String> {
    let Value::Object(raw) = raw else {
        return Err("Runner proxy configuration must be an object.".to_string());
    };
    if !is_valid_uuid(raw.get("runnerId")) {
        return Err("Runner proxy configuration requires a valid runnerId UUID.".to_string());
    }
    let runner_id = raw
        .get("runnerId")
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or_default()
        .to_string();
    let Some(transport_mode) = ProxyTransportMode::of(raw.get("transportMode")) else {
        return Err("Runner proxy transportMode must be PrivateHttp or Stdio.".to_string());
    };
    let target_url = match raw.get("targetUrl") {
        None => None,
        Some(Value::String(url)) if url.is_empty() => None,
        Some(url) => Some(validate_proxy_http_url(Some(url))?),
    };
    let allow_private_network = match raw.get("allowPrivateNetwork") {
        None => None,
        Some(Value::Bool(allow)) => Some(*allow),
        Some(_) => return Err("Runner proxy allowPrivateNetwork must be a boolean.".to_string()),
    };
    let stdio = match transport_mode {
        ProxyTransportMode::Stdio => Some(validate_stdio_spec(raw.get("stdio"))?),
        ProxyTransportMode::PrivateHttp if raw.contains_key("stdio") => {
            return Err(
                "Stdio configuration is only allowed when transportMode is Stdio.".to_string(),
            )
        }
        ProxyTransportMode::PrivateHttp => None,
    };
    let claim_timeout_ms = match raw.get("claimTimeoutMs") {
        None => None,
        Some(value) => match value.as_f64().filter(|n| n.is_finite() && *n > 0.0) {
            Some(claim) => Some(clamp_claim_timeout_ms(Some(claim)) as f64),
            None => {
                return Err("Runner proxy claimTimeoutMs must be a positive number.".to_string())
            }
        },
    };
    Ok(RunnerProxyConfig {
        runner_id,
        transport_mode,
        target_url,
        allow_private_network,
        stdio,
        claim_timeout_ms,
    })
}

/// What a server's headers say of a Runner proxy (`ExtractedMcpRunnerProxyConfig`).
#[derive(Debug, Clone, PartialEq)]
pub enum ExtractedProxyConfig {
    /// The server is reached directly.
    None,
    /// The server is reached through the Runner the settings name.
    Valid(RunnerProxyConfig),
    /// The settings are not ones OneUptime can use, and why.
    Invalid(String),
}

/// `extractMcpRunnerProxyConfig` of a server's stored headers.
pub fn extract_runner_proxy_config(headers: Option<&Value>) -> ExtractedProxyConfig {
    let raw = match headers {
        Some(Value::Object(headers)) => headers
            .get(RUNNER_PROXY_METADATA_KEY)
            .filter(|raw| !raw.is_null()),
        _ => None,
    };
    match raw.map(validate_runner_proxy_config) {
        None => ExtractedProxyConfig::None,
        Some(Ok(config)) => ExtractedProxyConfig::Valid(config),
        Some(Err(error)) => ExtractedProxyConfig::Invalid(error),
    }
}

/// `redactSecretValuesInString`, with the client's marker: each secret of at least four
/// characters replaced, the longest first.
fn redact_secret_values(text: &str, secrets: &[String]) -> String {
    let mut ordered: Vec<&String> = Vec::new();
    for secret in secrets {
        if utf16_len(secret) >= 4 && !ordered.contains(&secret) {
            ordered.push(secret);
        }
    }
    ordered.sort_by_key(|secret| std::cmp::Reverse(utf16_len(secret)));
    ordered.iter().fold(text.to_string(), |redacted, secret| {
        redacted.replace(secret.as_str(), REDACTED_MARKER)
    })
}

/// `McpRunnerProxyClient.redact`.
pub(crate) fn proxy_redact(text: &str, secrets: &[String], max_chars: usize) -> String {
    let redacted = redact_secret_values(text, secrets);
    match utf16_len(&redacted) > max_chars {
        true => format!(
            "{}…",
            js_slice(&redacted, max_chars.saturating_sub(1).max(1))
        ),
        false => redacted,
    }
}

/// The proxied operation (`McpProxyOperation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProxyOperation {
    Initialize,
    ListTools,
    CallTool,
}

impl ProxyOperation {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Initialize => "Initialize",
            Self::ListTools => "ListTools",
            Self::CallTool => "CallTool",
        }
    }
}

/// What the Runner answered (`McpProxyResponse`), as `parseMcpProxyResponse` reads it.
#[derive(Debug)]
struct ProxyResponse {
    request_id: String,
    ok: bool,
    resolved_http_transport: Option<McpTransport>,
    result: Option<JsJson>,
    error: Option<McpError>,
}

/// `parseMcpProxyResponse`.
fn parse_proxy_response(raw: &str, max_bytes: usize) -> Result<ProxyResponse, String> {
    let cap = clamp_response_bytes(max_bytes as f64);
    if js_trim(raw).is_empty() {
        return Err("Runner returned an empty MCP proxy response.".to_string());
    }
    if raw.len() > cap {
        return Err(format!(
            "MCP proxy response exceeded the {} KB size limit.",
            super::egress::kilobytes(cap)
        ));
    }
    let Some(parsed) = js_json::parse(raw, MAX_ANSWER_DEPTH) else {
        return Err("Runner returned an invalid JSON MCP proxy response.".to_string());
    };
    let JsJson::Object(_) = parsed else {
        return Err("MCP proxy response must be a JSON object.".to_string());
    };
    let get = |name: &str| field(&parsed, name);
    if !matches!(get("version"), Some(JsJson::Number(v)) if *v == MCP_PROXY_PROTOCOL_VERSION) {
        let version = get("version").map_or_else(|| "undefined".to_string(), js_json::js_string);
        return Err(format!(
            "Unsupported MCP proxy response version: {version}."
        ));
    }
    let request_id = match get("requestId") {
        Some(JsJson::String(id)) if !js_trim(id).is_empty() => js_trim(id).to_string(),
        _ => return Err("MCP proxy response is missing requestId.".to_string()),
    };
    let Some(JsJson::Bool(ok)) = get("ok") else {
        return Err("MCP proxy response is missing boolean ok status.".to_string());
    };
    let is_operation = matches!(get("operation"), Some(JsJson::String(op)) if ["Initialize", "ListTools", "CallTool", "Ping"].contains(&op.as_str()));
    if !is_operation {
        return Err("MCP proxy response has an invalid operation.".to_string());
    }
    let is_mode = matches!(get("transportMode"), Some(JsJson::String(mode)) if mode == "PrivateHttp" || mode == "Stdio");
    if !is_mode {
        return Err("MCP proxy response has an invalid transportMode.".to_string());
    }
    let resolved_http_transport = match get("resolvedHttpTransport") {
        Some(JsJson::String(transport)) if transport == "StreamableHttp" => {
            Some(McpTransport::StreamableHttp)
        }
        Some(JsJson::String(transport)) if transport == "Sse" => Some(McpTransport::Sse),
        _ => None,
    };
    let result = match get("result") {
        None => None,
        Some(result @ JsJson::Object(_)) => Some(result.clone()),
        Some(_) => return Err("MCP proxy response result must be a JSON object.".to_string()),
    };
    let error = match get("error") {
        None => None,
        Some(error @ JsJson::Object(_)) => {
            let kind = match field(error, "kind") {
                Some(JsJson::String(kind)) => FailureKind::from_name(kind),
                _ => None,
            }
            .unwrap_or(FailureKind::Other);
            let message = match field(error, "message") {
                Some(JsJson::String(message)) if !js_trim(message).is_empty() => {
                    js_trim(message).to_string()
                }
                _ => "MCP proxy call failed.".to_string(),
            };
            let number = |name: &str| match field(error, name) {
                Some(JsJson::Number(number)) if number.is_finite() => Some(*number),
                _ => None,
            };
            Some(McpError {
                kind,
                message,
                status: number("status").map(|status| status as u16),
                rpc_code: number("rpcCode"),
            })
        }
        Some(_) => return Err("MCP proxy response error must be an object.".to_string()),
    };
    Ok(ProxyResponse {
        request_id,
        ok: *ok,
        resolved_http_transport,
        result,
        error,
    })
}

/// Node's `isKubernetesAgentRunnerRow`: a Runner named as a cluster's agent, or one that says
/// it runs inside a cluster it names.
pub(crate) fn is_kubernetes_agent_runner_row(
    name: Option<&str>,
    host_info: Option<&Value>,
) -> bool {
    let named = name.is_some_and(|name| {
        js_trim(name)
            .to_lowercase()
            .starts_with("kubernetes-agent/")
    });
    let posture = host_info
        .and_then(|host_info| host_info.as_object())
        .and_then(|host_info| host_info.get("kubernetes"))
        .filter(|posture| posture.is_object() || posture.is_array());
    let in_cluster = posture.is_some_and(|posture| {
        posture.get("inCluster") == Some(&Value::Bool(true))
            && posture
                .get("clusterIdentifier")
                .and_then(Value::as_str)
                .is_some_and(|cluster| !js_trim(cluster).to_lowercase().is_empty())
    });
    named || in_cluster
}

/// `describeSeconds`.
fn describe_seconds(ms: u64) -> String {
    format!("{}s", js_round(ms as f64 / 1000.0).max(1.0))
}

/// Node's `McpRunnerProxyClient` for a connection test.
pub(crate) struct ProxyClient<'a> {
    pub(crate) store: &'a dyn ExternalMcpServerStore,
    pub(crate) project_id: Uuid,
    pub(crate) server_id: String,
    pub(crate) server_is_enabled: Option<bool>,
    pub(crate) url: String,
    pub(crate) config: RunnerProxyConfig,
    pub(crate) client_info: ClientInfo,
    pub(crate) user_agent: String,
    pub(crate) secrets: Vec<String>,
    pub(crate) connect_timeout_ms: u64,
    pub(crate) list_timeout_ms: u64,
    pub(crate) handshake: Option<McpServerHandshake>,
    pub(crate) is_closed: bool,
}

impl ProxyClient<'_> {
    /// How long the Runner has to pick a job up.
    fn claim_timeout_ms(&self) -> u64 {
        clamp_claim_timeout_ms(self.config.claim_timeout_ms)
    }

    /// The most an answer may hold.
    fn max_response_bytes(&self) -> usize {
        clamp_response_bytes(MAX_EXTERNAL_MCP_RESPONSE_BYTES as f64)
    }

    /// `redact`.
    pub(crate) fn redact(&self, text: &str, max_chars: usize) -> String {
        proxy_redact(text, &self.secrets, max_chars)
    }

    fn closed() -> McpError {
        McpError::new(
            FailureKind::Other,
            "The connection to the MCP server was closed.",
        )
    }

    /// `connect`: the server's handshake, through the Runner.
    pub(crate) async fn connect(&mut self) -> Result<McpServerHandshake, McpError> {
        if self.is_closed {
            return Err(Self::closed());
        }
        if let Some(handshake) = &self.handshake {
            return Ok(handshake.clone());
        }
        let client_info = self.client_info.to_json();
        let params = JsJson::Object(vec![
            (
                "protocolVersion".to_string(),
                JsJson::String(CLIENT_PROTOCOL_VERSION.to_string()),
            ),
            ("capabilities".to_string(), JsJson::Object(Vec::new())),
            ("clientInfo".to_string(), client_info),
        ]);
        let response = self
            .send_operation(ProxyOperation::Initialize, params, self.connect_timeout_ms)
            .await?;
        let result = response.result.unwrap_or(JsJson::Null);
        let Some(JsJson::String(protocol_version)) = field(&result, "protocolVersion") else {
            return Err(McpError::new(
                FailureKind::NotAnMcpServer,
                "The proxied server answered the InitializeRequest without a protocol version, so it is not an MCP server OneUptime can use.",
            ));
        };
        let server_info = field(&result, "serverInfo")
            .cloned()
            .unwrap_or(JsJson::Null);
        let offers_tools = match field(&result, "capabilities") {
            Some(capabilities @ JsJson::Object(_)) => {
                matches!(field(capabilities, "tools"), Some(JsJson::Object(_)))
            }
            _ => true,
        };
        let text = |value: Option<&JsJson>, max: usize| {
            read_text(value).map(|text| js_slice(&text, max).to_string())
        };
        let handshake = McpServerHandshake {
            transport: match response.resolved_http_transport {
                Some(McpTransport::Sse) => McpTransport::Sse,
                _ => McpTransport::StreamableHttp,
            },
            proxy_transport_mode: Some(self.config.transport_mode),
            protocol_version: js_slice(protocol_version, 40).to_string(),
            offers_tools,
            server_name: text(field(&server_info, "name"), 200),
            server_title: text(field(&server_info, "title"), 200),
            server_version: text(field(&server_info, "version"), 60),
            instructions: text(field(&result, "instructions"), 4000),
        };
        self.handshake = Some(handshake.clone());
        Ok(handshake)
    }

    /// `listTools`: the server's tools, page by page, through the Runner.
    pub(crate) async fn list_tools(&mut self) -> Result<McpToolList, McpError> {
        if self.is_closed {
            return Err(Self::closed());
        }
        let handshake = self.connect().await?;
        if !handshake.offers_tools {
            return Ok(McpToolList {
                is_complete: true,
                ..McpToolList::default()
            });
        }
        match self.read_tool_pages().await {
            Err(error) if error.rpc_code == Some(JSON_RPC_METHOD_NOT_FOUND) => Ok(McpToolList {
                is_complete: true,
                ..McpToolList::default()
            }),
            outcome => outcome,
        }
    }

    async fn read_tool_pages(&mut self) -> Result<McpToolList, McpError> {
        let mut list = McpToolList::default();
        let mut names: Vec<String> = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            let params = cursor
                .as_ref()
                .map(|cursor| vec![("cursor".to_string(), JsJson::String(cursor.clone()))])
                .unwrap_or_default();
            let response = self
                .send_operation(
                    ProxyOperation::ListTools,
                    JsJson::Object(params),
                    self.list_timeout_ms,
                )
                .await?;
            pages += 1;
            let result = response.result.unwrap_or(JsJson::Null);
            if let Some(JsJson::Array(tools)) = field(&result, "tools") {
                for tool in tools.iter().filter_map(read_mcp_tool_description) {
                    if names.contains(&tool.name) {
                        continue;
                    }
                    names.push(tool.name.clone());
                    if list.tools.len() >= MAX_EXTERNAL_MCP_SERVER_TOOLS {
                        list.left_out += 1;
                        continue;
                    }
                    list.tools.push(tool);
                }
            }
            cursor = read_text(field(&result, "nextCursor"));
            if cursor.is_some() && list.tools.len() >= MAX_EXTERNAL_MCP_SERVER_TOOLS {
                break;
            }
            if cursor.is_none() || pages >= MAX_EXTERNAL_MCP_SERVER_TOOL_PAGES {
                break;
            }
        }
        list.is_complete = cursor.is_none();
        Ok(list)
    }

    /// `callTool`: one tool called through the Runner, and what the server answered.
    pub(crate) async fn call_tool(
        &mut self,
        name: &str,
        arguments: JsJson,
        timeout_ms: u64,
    ) -> Result<JsJson, McpError> {
        if self.is_closed {
            return Err(Self::closed());
        }
        self.connect().await?;
        let params = JsJson::Object(vec![
            ("name".to_string(), JsJson::String(name.to_string())),
            ("arguments".to_string(), arguments),
        ]);
        let response = self
            .send_operation(ProxyOperation::CallTool, params, timeout_ms)
            .await?;
        Ok(response.result.unwrap_or(JsJson::Null))
    }

    /// `close`.
    pub(crate) fn close(&mut self) {
        self.is_closed = true;
        self.handshake = None;
    }

    /// `assertKillSwitchesAndTenantRunner`, for a connection test (which Enable AI does not
    /// hold back).
    async fn assert_tenant_runner(&self) -> Result<Uuid, McpError> {
        if self.server_is_enabled == Some(false) {
            return Err(McpError::new(
                FailureKind::Other,
                "This external MCP server is disabled, so nothing was sent through its Runner.",
            ));
        }
        let unverified = || {
            McpError::new(
                FailureKind::Other,
                "OneUptime could not verify the target Runner for this MCP server, so nothing was sent.",
            )
        };
        let runner_id = Uuid::parse_str(&self.config.runner_id).map_err(|_| unverified())?;
        let runner = self
            .store
            .find_runner(runner_id)
            .await
            .map_err(|_| unverified())?;
        let Some(runner) = runner else {
            return Err(McpError::new(
                FailureKind::Unreachable,
                "The configured Runner for this MCP server was not found or does not belong to this project.",
            ));
        };
        if runner.is_global_runner {
            return Err(McpError::new(
                FailureKind::AddressNotAllowed,
                "Global Runners cannot proxy private-network or stdio MCP servers. Select one of your project's own Runners.",
            ));
        }
        if runner.project_id != Some(self.project_id) {
            return Err(McpError::new(
                FailureKind::AddressNotAllowed,
                "The configured Runner does not belong to this project, so nothing was sent.",
            ));
        }
        if is_kubernetes_agent_runner_row(runner.name.as_deref(), runner.host_info.as_ref()) {
            return Err(McpError::new(
                FailureKind::AddressNotAllowed,
                "An in-cluster Kubernetes agent Runner cannot proxy MCP requests. Select a standard project Runner.",
            ));
        }
        if runner.can_run_runbooks == Some(false) {
            return Err(McpError::new(
                FailureKind::Unreachable,
                "The configured Runner has job execution turned off, so it cannot proxy this MCP request.",
            ));
        }
        Ok(runner_id)
    }

    /// `buildProxyRequest`: the request a job carries, as `validateMcpProxyRequest` keeps it.
    fn build_request(
        &self,
        operation: ProxyOperation,
        params: &JsJson,
        timeout_ms: u64,
    ) -> Result<(String, Map<String, Value>), McpError> {
        let request_id = Uuid::new_v4().to_string();
        let mut request = Map::new();
        request.insert("version".into(), json!(1));
        request.insert("requestId".into(), json!(request_id));
        let server_id = match js_trim(&self.server_id) {
            "" => "external-mcp-server",
            id => id,
        };
        request.insert("serverId".into(), json!(server_id));
        request.insert(
            "transportMode".into(),
            json!(self.config.transport_mode.as_str()),
        );
        request.insert("operation".into(), json!(operation.as_str()));
        request.insert(
            "timeoutMs".into(),
            json!(clamp_proxy_timeout_ms(timeout_ms as f64)),
        );
        request.insert("maxResponseBytes".into(), json!(self.max_response_bytes()));
        request.insert("isConnectionTest".into(), json!(true));
        let mut client_info = Map::new();
        client_info.insert("name".into(), json!(js_slice(&self.client_info.name, 128)));
        client_info.insert(
            "version".into(),
            json!(js_slice(&self.client_info.version, 64)),
        );
        if let Some(title) = self.client_info.title.as_ref().filter(|t| !t.is_empty()) {
            client_info.insert("title".into(), json!(js_slice(title, 128)));
        }
        request.insert("clientInfo".into(), Value::Object(client_info));
        let user_agent = js_trim(&self.user_agent);
        if !user_agent.is_empty() {
            request.insert("userAgent".into(), json!(js_slice(user_agent, 256)));
        }
        match self.config.transport_mode {
            ProxyTransportMode::PrivateHttp => {
                let target = self
                    .config
                    .target_url
                    .as_deref()
                    .filter(|url| !url.is_empty())
                    .unwrap_or(&self.url);
                let url = validate_proxy_http_url(Some(&json!(js_trim(target))))
                    .map_err(|error| McpError::new(FailureKind::AddressNotAllowed, error))?;
                request.insert(
                    "http".into(),
                    json!({
                        "url": url,
                        "allowPrivateNetwork": self.config.allow_private_network != Some(false),
                    }),
                );
            }
            ProxyTransportMode::Stdio => {
                let Some(stdio) = &self.config.stdio else {
                    return Err(McpError::new(
                        FailureKind::Other,
                        "Stdio MCP proxy configuration is missing stdio settings.",
                    ));
                };
                request.insert("stdio".into(), stdio.clone());
            }
        }
        request.insert("params".into(), js_json::to_value(params));
        Ok((request_id, request))
    }

    /// `sendOperation`: one operation as a Runner job, waited for, its answer read.
    async fn send_operation(
        &self,
        operation: ProxyOperation,
        params: JsJson,
        timeout_ms: u64,
    ) -> Result<ProxyResponse, McpError> {
        let runner_id = self.assert_tenant_runner().await?;
        let (request_id, request) = self.build_request(operation, &params, timeout_ms)?;
        let timeout_ms = clamp_proxy_timeout_ms(timeout_ms as f64);
        let claim_timeout_ms = self.claim_timeout_ms();
        let job = self
            .enqueue(
                runner_id,
                &request_id,
                operation,
                request,
                timeout_ms,
                claim_timeout_ms,
            )
            .await?;
        let job = self
            .poll_until_terminal(job, claim_timeout_ms, timeout_ms)
            .await?;
        self.interpret_terminal_job(&job, &request_id)
    }

    /// `RunnerJobService.enqueueMcpProxyJob`: the Runner checked again, and the job saved for
    /// it to pick up.
    async fn enqueue(
        &self,
        runner_id: Uuid,
        request_id: &str,
        operation: ProxyOperation,
        payload: Map<String, Value>,
        timeout_ms: u64,
        claim_timeout_ms: u64,
    ) -> Result<Uuid, McpError> {
        let other = |message: String| McpError::new(FailureKind::Other, message);
        let runner = self
            .store
            .find_runner(runner_id)
            .await
            .map_err(other)?
            .ok_or_else(|| {
                other(
                    "The target Runner was not found or it does not belong to this project."
                        .to_string(),
                )
            })?;
        let McpProxyRunner {
            project_id,
            is_global_runner,
            name,
            host_info,
            can_run_runbooks,
        } = runner;
        if is_global_runner {
            return Err(other("Global Runners cannot proxy private-network or stdio MCP servers. Select one of your project's own Runners.".to_string()));
        }
        if project_id != Some(self.project_id) {
            return Err(other(
                "The target Runner does not belong to this project.".to_string(),
            ));
        }
        if is_kubernetes_agent_runner_row(name.as_deref(), host_info.as_ref()) {
            return Err(other(format!(
                "Runner \"{}\" is an in-cluster Kubernetes agent Runner and cannot proxy MCP requests. Select a standard project Runner.",
                name.unwrap_or_default()
            )));
        }
        if can_run_runbooks == Some(false) {
            return Err(other("The target Runner is disabled for job execution. Enable it or select another project Runner.".to_string()));
        }
        let id = Uuid::new_v4();
        let claim_seconds = (claim_timeout_ms as f64 / 1000.0).ceil() as i64;
        let job = McpProxyJob {
            id,
            project_id: self.project_id,
            runner_id,
            step_id: format!(
                "mcp-proxy-{}-{}",
                operation.as_str().to_lowercase(),
                js_slice(request_id, 32)
            ),
            payload: Value::Object(payload),
            timeout_in_ms: i32::try_from(timeout_ms).unwrap_or(i32::MAX),
            claim_deadline_at: Utc::now() + chrono::Duration::seconds(claim_seconds),
        };
        self.store.insert_mcp_proxy_job(&job).await.map_err(other)?;
        Ok(id)
    }

    /// `RunnerJobService.pollUntilTerminal`: the job once it has ended - or, when the Runner did
    /// not pick it up, stopped answering or did not finish in time, timed out with why.
    async fn poll_until_terminal(
        &self,
        job_id: Uuid,
        claim_timeout_ms: u64,
        execution_timeout_ms: u64,
    ) -> Result<RunnerJobState, McpError> {
        let other = |message: String| McpError::new(FailureKind::Other, message);
        let wait_seconds =
            ((claim_timeout_ms + execution_timeout_ms + 5_000) as f64 / 1000.0).ceil() as i64;
        let overall_deadline: DateTime<Utc> = Utc::now() + chrono::Duration::seconds(wait_seconds);
        loop {
            let job = self
                .store
                .read_runner_job(job_id)
                .await
                .map_err(other)?
                .ok_or_else(|| other(format!("RunnerJob {job_id} disappeared while waiting.")))?;
            if job.is_terminal() {
                return Ok(job);
            }
            let now = Utc::now();
            let pending = job.status == "Pending";
            let held = job.status == "Claimed" || job.status == "Running";
            let reason = if pending && job.claim_deadline_at.is_some_and(|at| now > at) {
                Some(self.unclaimed_reason(claim_timeout_ms))
            } else if held && job.lease_expires_at.is_some_and(|at| now > at) {
                Some("The project's Runner stopped responding while proxying this MCP request — it may have restarted or lost its connection.".to_string())
            } else if now > overall_deadline {
                Some(match pending {
                    // Never picked up: said as one not picked up.
                    true => self.unclaimed_reason(claim_timeout_ms),
                    false => format!(
                        "The project's Runner did not report a result for this MCP proxy request within {}.",
                        describe_seconds(execution_timeout_ms)
                    ),
                })
            } else {
                None
            };
            if let Some(reason) = reason {
                return self
                    .store
                    .time_out_runner_job(job_id, &reason)
                    .await
                    .map_err(other)?
                    .ok_or_else(|| {
                        other(format!("RunnerJob {job_id} not found while timing out."))
                    });
            }
            tokio::time::sleep(POLL_INTERVAL).outside().await;
        }
    }

    fn unclaimed_reason(&self, claim_timeout_ms: u64) -> String {
        format!(
            "The project's Runner did not pick up this MCP proxy request within {} — it may be offline, restarting or busy with other work.",
            describe_seconds(claim_timeout_ms)
        )
    }

    /// `interpretTerminalJob`.
    fn interpret_terminal_job(
        &self,
        job: &RunnerJobState,
        request_id: &str,
    ) -> Result<ProxyResponse, McpError> {
        let error_message = job
            .error_message
            .as_deref()
            .filter(|message| !message.is_empty());
        if job.status == "TimedOut" {
            return Err(McpError::new(
                FailureKind::TimedOut,
                self.redact(
                    error_message
                        .unwrap_or("The Runner did not finish the MCP proxy call in time."),
                    1000,
                ),
            ));
        }
        if job.status == "Cancelled" {
            return Err(McpError::new(
                FailureKind::Other,
                "The request was cancelled.",
            ));
        }
        let output = job.output.as_deref().unwrap_or_default();
        if js_trim(output).is_empty() {
            let kind = match job.status == "Failed" {
                true => FailureKind::Unreachable,
                false => FailureKind::Other,
            };
            return Err(McpError::new(
                kind,
                self.redact(
                    error_message.unwrap_or("The Runner returned no response for the MCP call."),
                    1000,
                ),
            ));
        }
        let response =
            parse_proxy_response(output, self.max_response_bytes()).map_err(|error| {
                let kind = match error.to_lowercase().contains("size limit") {
                    true => FailureKind::TooLarge,
                    false => FailureKind::NotAnMcpServer,
                };
                McpError::new(kind, self.redact(&error, 1000))
            })?;
        if response.request_id != request_id {
            return Err(McpError::new(
                FailureKind::Other,
                "The Runner returned an MCP proxy response with a mismatched requestId.",
            ));
        }
        if !response.ok || job.status != "Succeeded" {
            let mut failure = response
                .error
                .unwrap_or_else(|| McpError::new(FailureKind::Other, String::new()));
            let message = match failure.message.is_empty() {
                false => failure.message.clone(),
                true => error_message
                    .unwrap_or("The proxied MCP request failed on the Runner.")
                    .to_string(),
            };
            failure.message = self.redact(&message, 1000);
            return Err(failure);
        }
        Ok(response)
    }
}

impl RunnerJobState {
    /// Whether the job has ended (`isTerminalAgentJobStatus`).
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            "Succeeded" | "Failed" | "TimedOut" | "Cancelled"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proxy_config_is_checked_in_nodes_words() {
        let runner = "6f1f9c2e-3a4b-4c5d-8e9f-0a1b2c3d4e5f";
        let check = |raw: Value| validate_runner_proxy_config(&raw).err();
        assert_eq!(
            check(json!("x")).as_deref(),
            Some("Runner proxy configuration must be an object.")
        );
        assert_eq!(
            check(json!({"runnerId": "nope"})).as_deref(),
            Some("Runner proxy configuration requires a valid runnerId UUID.")
        );
        assert_eq!(
            check(json!({"runnerId": runner, "transportMode": "Ssh"})).as_deref(),
            Some("Runner proxy transportMode must be PrivateHttp or Stdio.")
        );
        assert_eq!(
            check(json!({"runnerId": runner, "transportMode": "PrivateHttp", "targetUrl": "http://169.254.169.254/"})).as_deref(),
            Some("Private HTTP MCP target URL points to a blocked cloud metadata host.")
        );
        assert_eq!(
            check(json!({"runnerId": runner, "transportMode": "PrivateHttp", "stdio": {}}))
                .as_deref(),
            Some("Stdio configuration is only allowed when transportMode is Stdio.")
        );
        assert_eq!(
            check(json!({"runnerId": runner, "transportMode": "Stdio", "stdio": {"command": "sh -c x"}})).as_deref(),
            Some("Stdio command cannot contain whitespace, quotes, or shell metacharacters.")
        );
        assert_eq!(
            check(json!({"runnerId": runner, "transportMode": "PrivateHttp", "claimTimeoutMs": 0}))
                .as_deref(),
            Some("Runner proxy claimTimeoutMs must be a positive number.")
        );
        let kept = validate_runner_proxy_config(&json!({
            "runnerId": format!(" {runner} "),
            "transportMode": "PrivateHttp",
            "claimTimeoutMs": 1,
            "targetUrl": " http://10.0.0.5:3000/mcp ",
        }));
        assert_eq!(
            kept.map(|config| config.to_value()),
            Ok(json!({
                "runnerId": runner,
                "transportMode": "PrivateHttp",
                "claimTimeoutMs": 5000,
                "targetUrl": "http://10.0.0.5:3000/mcp",
            }))
        );
    }

    #[test]
    fn a_kubernetes_agent_runner_is_known_by_its_name_or_its_posture() {
        assert!(is_kubernetes_agent_runner_row(
            Some(" Kubernetes-Agent/prod "),
            None
        ));
        assert!(is_kubernetes_agent_runner_row(
            Some("runner"),
            Some(&json!({"kubernetes": {"inCluster": true, "clusterIdentifier": "prod"}}))
        ));
        assert!(!is_kubernetes_agent_runner_row(
            Some("runner"),
            Some(&json!({"kubernetes": {"inCluster": true, "clusterIdentifier": "  "}}))
        ));
        assert!(!is_kubernetes_agent_runner_row(
            Some("runner"),
            Some(&json!({}))
        ));
    }

    #[test]
    fn a_runner_answer_is_read_as_node_reads_it() {
        let read = |raw: &str| parse_proxy_response(raw, 2 * 1024 * 1024).err();
        assert_eq!(
            read(" ").as_deref(),
            Some("Runner returned an empty MCP proxy response.")
        );
        assert_eq!(
            read("{").as_deref(),
            Some("Runner returned an invalid JSON MCP proxy response.")
        );
        assert_eq!(
            read("[]").as_deref(),
            Some("MCP proxy response must be a JSON object.")
        );
        assert_eq!(
            read(r#"{"version":2}"#).as_deref(),
            Some("Unsupported MCP proxy response version: 2.")
        );
        assert_eq!(
            read(r#"{}"#).as_deref(),
            Some("Unsupported MCP proxy response version: undefined.")
        );
        assert_eq!(
            read(r#"{"version":1,"requestId":"r","ok":true,"operation":"ListTools","transportMode":"PrivateHttp","result":null}"#).as_deref(),
            Some("MCP proxy response result must be a JSON object.")
        );
        assert_eq!(
            parse_proxy_response(&"x".repeat(2048), 1024)
                .err()
                .as_deref(),
            Some("MCP proxy response exceeded the 1 KB size limit.")
        );
    }

    #[test]
    fn seconds_are_described_as_node_describes_them() {
        assert_eq!(describe_seconds(30_000), "30s");
        assert_eq!(describe_seconds(200), "1s");
        assert_eq!(describe_seconds(1_500), "2s");
    }
}

#[cfg(test)]
#[path = "runner_proxy_tests.rs"]
mod runner_proxy_tests;
