//! Node's `McpProxyExecutor` (Runner/Services/McpProxyExecutor.ts): an MCP
//! call OneUptime routes through this Runner, framed as Node frames it
//! (Common/Types/AI/ExternalMcpServer/McpRunnerProxy.ts). The request and
//! its credential are checked in Node's words, the server is reached over
//! Streamable HTTP ([`crate::mcp_http`]) or started from the Runner's
//! allowlist ([`crate::mcp_stdio`]), and the answer goes back as Node's
//! response envelope: its keys in Node's order, the sign-in values
//! redacted, and no larger than the request allows.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use ou_http_kit::{AllowlistEntry, TrustRoots};
use serde_json::{Map, Value};

use crate::governance::RunnerJobResult;
use crate::js_json::{self, js_slice, utf16_len, JsJson};
use crate::kubectl_policy::js_trim;

/// What a secret is replaced with in the envelope
/// (`MCP_PROXY_REDACTED_PLACEHOLDER`).
const REDACTED_PLACEHOLDER: &str = "[REDACTED]";
/// The only credential type a proxied call carries.
const CREDENTIAL_TYPE: &str = "McpProxyHeaders";
/// The setting naming the executables a stdio call may start.
pub(crate) const STDIO_ALLOWLIST_ENV_VAR: &str = "ONEUPTIME_RUNNER_MCP_STDIO_ALLOWLIST";
const MIN_TIMEOUT_MS: f64 = 1_000.0;
const MAX_TIMEOUT_MS: f64 = 3_600_000.0;
const MIN_RESPONSE_BYTES: f64 = 1_024.0;
/// Also the cap of an envelope whose request could not be read.
const MAX_RESPONSE_BYTES: f64 = 2_097_152.0;
const MAX_URL_CHARS: usize = 2_048;
const MAX_STDIO_COMMAND_CHARS: usize = 512;
const MAX_STDIO_ARGS: usize = 64;
const MAX_STDIO_ARG_CHARS: usize = 4_096;
const MAX_STDIO_WORKDIR_CHARS: usize = 1_024;
const MAX_STDIO_ENV_ENTRIES: usize = 32;
const MAX_STDIO_ENV_KEY_CHARS: usize = 128;
const MAX_STDIO_ENV_VALUE_CHARS: usize = 4_096;
const MAX_HEADER_NAME_CHARS: usize = 100;
const MAX_HEADER_VALUE_CHARS: usize = 4_096;
/// The shortest secret redacted from an envelope.
const MIN_REDACTED_CHARS: usize = 4;
/// The shortest of the Runner's own credentials that is redacted
/// (`MIN_REDACTED_RUNNER_CREDENTIAL_LENGTH`).
const MIN_REDACTED_RUNNER_CREDENTIAL_CHARS: usize = 8;

/// Environment names a stdio server may not be handed, and their prefixes.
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

/// Cloud metadata hosts a target URL may not name.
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

/// Characters a stdio command may not hold.
const SHELL_METACHARACTERS: &[char] = &[
    ';', '|', '&', '$', '`', '(', ')', '<', '>', '"', '\'', '\\', '*', '?', '[', ']', '{', '}',
    '~', '!', '#', '\n', '\r', '\t', ' ',
];

/// Headers OneUptime sets itself, which a credential may not
/// (`RESERVED_EXTERNAL_MCP_HEADER_NAMES`).
const RESERVED_HEADER_NAMES: &[&str] = &[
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

/// How the Runner reaches the MCP server (`McpProxyTransportMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transport {
    PrivateHttp,
    Stdio,
}

/// What the call asks of the server (`McpProxyOperation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operation {
    Initialize,
    ListTools,
    CallTool,
    Ping,
}

impl Operation {
    /// The operation `name` spells exactly, if any.
    fn named(name: &str) -> Option<Self> {
        [
            Self::Initialize,
            Self::ListTools,
            Self::CallTool,
            Self::Ping,
        ]
        .into_iter()
        .find(|operation| format!("{operation:?}") == name)
    }
}

/// Why a call failed (`ExternalMcpServerFailureKind`); the names are Node's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FailureKind {
    AddressNotAllowed,
    Unreachable,
    SignInRefused,
    TokenRequestFailed,
    NotAnMcpServer,
    TimedOut,
    TooLarge,
    ServerError,
    Other,
}

/// A failed call, as Node's `McpClientError` describes it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct McpError {
    pub kind: FailureKind,
    pub message: String,
    pub status: Option<u16>,
    pub rpc_code: Option<f64>,
}

impl McpError {
    pub(crate) fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            status: None,
            rpc_code: None,
        }
    }

    pub(crate) fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }
}

/// Who the Runner says it is to the server (`clientInfo`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClientInfo {
    pub name: String,
    pub version: String,
    pub title: Option<String>,
}

/// A Streamable HTTP server the call reaches.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HttpTarget {
    pub url: url::Url,
    pub allow_private_network: bool,
}

/// A stdio server the call starts.
#[derive(Clone, PartialEq)]
pub(crate) struct StdioSpec {
    pub command: String,
    pub args: Vec<String>,
    pub working_directory: Option<String>,
    pub env: Vec<(String, String)>,
}

impl std::fmt::Debug for StdioSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted_env: Vec<(&str, &str)> = self
            .env
            .iter()
            .map(|(k, _)| (k.as_str(), "[REDACTED]"))
            .collect();
        f.debug_struct("StdioSpec")
            .field("command", &self.command)
            .field("args", &self.args)
            .field("working_directory", &self.working_directory)
            .field("env", &redacted_env)
            .finish()
    }
}

/// Where the call goes: one of the two, as its transport says.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Target {
    Http(HttpTarget),
    Stdio(StdioSpec),
}

/// A proxied call, as `validateMcpProxyRequest` keeps it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ProxyRequest {
    pub request_id: String,
    pub server_id: String,
    pub transport: Transport,
    pub operation: Operation,
    pub timeout_ms: u64,
    pub max_response_bytes: usize,
    pub client_info: Option<ClientInfo>,
    pub user_agent: Option<String>,
    pub target: Target,
    pub params: Map<String, Value>,
}

impl ProxyRequest {
    /// The cursor a ListTools call names: the trimmed `params.cursor`, when
    /// it is text that is not blank.
    pub(crate) fn cursor(&self) -> Option<String> {
        let cursor = js_trim(self.params.get("cursor")?.as_str()?);
        (!cursor.is_empty()).then(|| cursor.to_string())
    }

    /// The `tools/call` params: the trimmed tool name and the arguments
    /// object, or `{}`.
    pub(crate) fn call_params(&self) -> JsJson {
        let name = js_trim(&js_json::js_text_or_empty(self.params.get("name"))).to_string();
        let arguments = match self.params.get("arguments") {
            Some(arguments @ Value::Object(_)) => js_json::from_value(arguments),
            _ => JsJson::Object(Vec::new()),
        };
        JsJson::Object(vec![
            ("name".to_string(), JsJson::String(name)),
            ("arguments".to_string(), arguments),
        ])
    }

    /// The `initialize` params the client sends (`buildInitializeParams`),
    /// naming the Runner as the request does, or as `oneuptime-ai` 1.0.0:
    /// over HTTP when the request names nothing, and for a stdio server
    /// each name or version the request leaves empty, as Node does.
    pub(crate) fn initialize_params(&self) -> JsJson {
        let default = |value: &str, fallback: &str| match self.transport {
            Transport::Stdio if value.is_empty() => fallback.to_string(),
            _ => value.to_string(),
        };
        let info = self.client_info.clone().unwrap_or_else(|| ClientInfo {
            name: "oneuptime-ai".to_string(),
            version: "1.0.0".to_string(),
            title: None,
        });
        let mut client_info = vec![
            (
                "name".to_string(),
                JsJson::String(default(&info.name, "oneuptime-ai")),
            ),
            (
                "version".to_string(),
                JsJson::String(default(&info.version, "1.0.0")),
            ),
        ];
        if let Some(title) = info.title.filter(|title| !title.is_empty()) {
            client_info.push(("title".to_string(), JsJson::String(title)));
        }
        JsJson::Object(vec![
            (
                "protocolVersion".to_string(),
                JsJson::String(crate::mcp_http::CLIENT_PROTOCOL_VERSION.to_string()),
            ),
            ("capabilities".to_string(), JsJson::Object(Vec::new())),
            ("clientInfo".to_string(), JsJson::Object(client_info)),
        ])
    }
}

/// The sign-in a proxied call carries (`ParsedProxyCredentials`).
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Credentials {
    pub headers: Vec<(String, String)>,
    pub oauth: Option<OAuthClient>,
    pub secret_values: Vec<String>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted_headers: Vec<(&str, &str)> = self
            .headers
            .iter()
            .map(|(k, _)| (k.as_str(), "[REDACTED]"))
            .collect();
        f.debug_struct("Credentials")
            .field("headers", &redacted_headers)
            .field("oauth", &self.oauth)
            .field("secret_values", &"[REDACTED]")
            .finish()
    }
}

/// OAuth client credentials the Runner trades for an access token.
#[derive(Clone, PartialEq)]
pub(crate) struct OAuthClient {
    pub token_url: url::Url,
    pub client_id: String,
    pub client_secret: String,
    pub scope: Option<String>,
    pub audience: Option<String>,
}

impl std::fmt::Debug for OAuthClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthClient")
            .field("token_url", &self.token_url)
            .field("client_id", &self.client_id)
            .field("client_secret", &"[REDACTED]")
            .field("scope", &self.scope)
            .field("audience", &self.audience)
            .finish()
    }
}

/// What a proxied call is run with, from the Runner.
pub(crate) struct ProxyContext<'a> {
    /// The Runner's own environment.
    pub base_env: &'a BTreeMap<String, String>,
    /// The Runner's own credentials, as they are found (Node's
    /// `getRunnerOwnCredentialValues` trims and keeps the long ones).
    pub own_credentials: &'a [String],
    /// The executables a stdio call may start.
    pub stdio_allowlist: &'a [String],
    /// Where a stdio server's private home directory is made.
    pub temp_dir: &'a Path,
    /// Addresses let through the egress check whatever it says (a test's
    /// own server; none in production).
    pub egress_allowlist: &'a [AllowlistEntry],
    /// The certificates an HTTPS server's must chain to: the Runner's.
    pub trust_roots: &'a TrustRoots,
}

/// Runs the proxied call `payload` with `credential`, within the job's
/// `job_timeout_ms`, and reports it as Node's `McpProxyExecutor.execute`
/// does: the envelope is the output, and a failure's message the error.
pub(crate) async fn execute(
    payload: &Value,
    credential: Option<&Value>,
    job_timeout_ms: u64,
    context: &ProxyContext<'_>,
) -> RunnerJobResult {
    let started = Instant::now();
    let request = match validate_request(payload) {
        Ok(request) => request,
        Err(message) => {
            let (request_id, operation, transport) = fallback_framing(payload);
            let failure = Envelope {
                request_id: &request_id,
                operation,
                transport,
                max_response_bytes: MAX_RESPONSE_BYTES as usize,
                started,
            };
            return failure.failed(McpError::new(FailureKind::Other, message), &[], context);
        }
    };
    let envelope = Envelope {
        request_id: &request.request_id,
        operation: request.operation,
        transport: request.transport,
        max_response_bytes: request.max_response_bytes,
        started,
    };
    let job_timeout_ms = match job_timeout_ms {
        0 => request.timeout_ms,
        job => job.clamp(MIN_TIMEOUT_MS as u64, MAX_TIMEOUT_MS as u64),
    };
    let timeout_ms = request.timeout_ms.min(job_timeout_ms);
    let credentials = match extract_credentials(credential) {
        Ok(credentials) => credentials,
        Err(message) => {
            return envelope.failed(
                McpError::new(FailureKind::SignInRefused, message),
                &[],
                context,
            )
        }
    };
    let mut secrets = credentials.secret_values.clone();
    let outcome = match &request.target {
        Target::Http(target) => crate::mcp_http::run(
            &request,
            target,
            &credentials,
            &mut secrets,
            timeout_ms,
            context,
        )
        .await
        .map(|(result, transport)| (result, Some(transport))),
        Target::Stdio(spec) => {
            secrets.extend(
                spec.env
                    .iter()
                    .filter(|(_, value)| utf16_len(value) >= MIN_REDACTED_CHARS)
                    .map(|(_, value)| value.clone()),
            );
            crate::mcp_stdio::run(&request, spec, timeout_ms, context)
                .await
                .map(|result| (result, None))
        }
    };
    match outcome {
        Ok((result, resolved_http)) => envelope.succeeded(result, resolved_http, &secrets, context),
        Err(error) => envelope.failed(error, &secrets, context),
    }
}

/// What an envelope names a request it could not read by: its `requestId`
/// (trimmed, at most 128 characters, else "unknown"), its operation (else
/// Initialize) and its transport (Stdio, else PrivateHttp).
fn fallback_framing(payload: &Value) -> (String, Operation, Transport) {
    let request_id = payload
        .get("requestId")
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|id| !id.is_empty())
        .map_or_else(|| "unknown".to_string(), |id| js_slice(id, 128).to_string());
    let operation = payload
        .get("operation")
        .and_then(Value::as_str)
        .and_then(Operation::named)
        .unwrap_or(Operation::Initialize);
    let transport = match payload.get("transportMode").and_then(Value::as_str) {
        Some("Stdio") => Transport::Stdio,
        _ => Transport::PrivateHttp,
    };
    (request_id, operation, transport)
}

/// The frame of the envelope a call is answered in.
struct Envelope<'a> {
    request_id: &'a str,
    operation: Operation,
    transport: Transport,
    max_response_bytes: usize,
    started: Instant,
}

impl Envelope<'_> {
    /// Node's `toFailureEnvelope`: the message with the call's secrets, then
    /// the Runner's own credentials, redacted.
    fn failed(
        &self,
        error: McpError,
        secrets: &[String],
        context: &ProxyContext<'_>,
    ) -> RunnerJobResult {
        let message = crate::governance::redact_runner_own_credentials(
            &redact_secret_values_in_string(&error.message, secrets),
            context.own_credentials,
        );
        let mut details = vec![
            ("kind".to_string(), text(&format!("{:?}", error.kind))),
            ("message".to_string(), text(&message)),
        ];
        if let Some(status) = error.status {
            details.push(("status".to_string(), JsJson::Number(f64::from(status))));
        }
        if let Some(code) = error.rpc_code {
            details.push(("rpcCode".to_string(), JsJson::Number(code)));
        }
        let output = self.serialize(false, None, ("error", JsJson::Object(details)));
        RunnerJobResult {
            success: false,
            output: output.text,
            structured_output: None,
            exit_code: None,
            error_message: Some(message),
        }
    }

    /// Node's `toSuccessEnvelope`: the result with every secret redacted
    /// from its text, and a failure if it is too large to send.
    fn succeeded(
        &self,
        result: JsJson,
        resolved_http: Option<&str>,
        secrets: &[String],
        context: &ProxyContext<'_>,
    ) -> RunnerJobResult {
        let mut all_secrets = secrets.to_vec();
        all_secrets.extend(own_credential_values(context.own_credentials));
        let result = redact_json(result, &all_secrets);
        let output = self.serialize(true, resolved_http, ("result", result));
        match output.too_large {
            Some(message) => RunnerJobResult {
                success: false,
                output: output.text,
                structured_output: None,
                exit_code: None,
                error_message: Some(message),
            },
            None => RunnerJobResult {
                success: true,
                output: output.text,
                structured_output: None,
                exit_code: Some(0),
                error_message: None,
            },
        }
    }

    /// Node's `serializeMcpProxyResponse`: the envelope, or one saying the
    /// answer is too large when it is longer than the request allows.
    fn serialize(&self, ok: bool, resolved_http: Option<&str>, body: (&str, JsJson)) -> Serialized {
        let duration_ms = JsJson::Number(self.started.elapsed().as_millis() as f64);
        let mut entries = vec![
            ("version".to_string(), JsJson::Number(1.0)),
            ("requestId".to_string(), text(self.request_id)),
            ("ok".to_string(), JsJson::Bool(ok)),
            (
                "operation".to_string(),
                text(&format!("{:?}", self.operation)),
            ),
            (
                "transportMode".to_string(),
                text(&format!("{:?}", self.transport)),
            ),
        ];
        let frame = entries.clone();
        if let Some(resolved) = resolved_http {
            entries.push(("resolvedHttpTransport".to_string(), text(resolved)));
        }
        entries.push((body.0.to_string(), body.1));
        entries.push(("durationMs".to_string(), duration_ms.clone()));
        let serialized = js_json::json_stringify(&JsJson::Object(entries));
        if serialized.len() <= self.max_response_bytes {
            return Serialized {
                text: serialized,
                too_large: None,
            };
        }
        let message = format!(
            "The MCP server sent more than {} KB in one answer, more than OneUptime reads.",
            kilobytes(self.max_response_bytes)
        );
        let mut entries = frame;
        entries[2].1 = JsJson::Bool(false);
        entries.push((
            "error".to_string(),
            JsJson::Object(vec![
                ("kind".to_string(), text("TooLarge")),
                ("message".to_string(), text(&message)),
            ]),
        ));
        entries.push(("durationMs".to_string(), duration_ms));
        Serialized {
            text: js_json::json_stringify(&JsJson::Object(entries)),
            too_large: Some(message),
        }
    }
}

/// A serialized envelope, and the message it carries when the answer was
/// too large to send.
struct Serialized {
    text: String,
    too_large: Option<String>,
}

fn text(value: &str) -> JsJson {
    JsJson::String(value.to_string())
}

/// How deep an answer may nest before the Runner stops reading it.
pub(crate) const MAX_ANSWER_DEPTH: usize = 1_000;

/// `result`, unless it nests deeper than the Runner reads: Node reads any
/// depth its stack allows; this Runner stops at [`MAX_ANSWER_DEPTH`].
pub(crate) fn kept_answer(result: JsJson) -> Result<JsJson, McpError> {
    if nests_too_deep(&result) {
        return Err(McpError::new(
            FailureKind::TooLarge,
            format!("The MCP server's answer nests more than {MAX_ANSWER_DEPTH} levels deep, more than OneUptime reads."),
        ));
    }
    Ok(result)
}

fn nests_too_deep(value: &JsJson) -> bool {
    match value {
        JsJson::Deep => true,
        JsJson::Array(items) => items.iter().any(nests_too_deep),
        JsJson::Object(entries) => entries.iter().any(|(_, item)| nests_too_deep(item)),
        _ => false,
    }
}

/// `Math.round(bytes / 1024)`: a cap in kilobytes, as Node words it.
pub(crate) fn kilobytes(bytes: usize) -> u64 {
    (bytes as f64 / 1024.0).round() as u64
}

/// Node's `getRunnerOwnCredentialValues`: each credential trimmed, the
/// ones of at least eight characters, once each.
fn own_credential_values(credentials: &[String]) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    for credential in credentials {
        let trimmed = js_trim(credential);
        if utf16_len(trimmed) >= MIN_REDACTED_RUNNER_CREDENTIAL_CHARS
            && !values.iter().any(|value| value == trimmed)
        {
            values.push(trimmed.to_string());
        }
    }
    values
}

/// Node's `redactSecretValuesInString`: each secret of at least four
/// characters replaced by `[REDACTED]`, the longest first.
pub(crate) fn redact_secret_values_in_string(text: &str, secrets: &[String]) -> String {
    let mut ordered: Vec<&String> = Vec::new();
    for secret in secrets {
        if utf16_len(secret) >= MIN_REDACTED_CHARS && !ordered.contains(&secret) {
            ordered.push(secret);
        }
    }
    ordered.sort_by_key(|secret| std::cmp::Reverse(utf16_len(secret)));
    ordered.iter().fold(text.to_string(), |redacted, secret| {
        redacted.replace(secret.as_str(), REDACTED_PLACEHOLDER)
    })
}

/// Node's `redactJsonValueRecursively`: every string in `value` redacted;
/// keys are kept. Node leaves strings nested deeper than 64 levels as they
/// are; this redacts them too.
fn redact_json(value: JsJson, secrets: &[String]) -> JsJson {
    match value {
        JsJson::String(text) => JsJson::String(redact_secret_values_in_string(&text, secrets)),
        JsJson::Array(items) => JsJson::Array(
            items
                .into_iter()
                .map(|item| redact_json(item, secrets))
                .collect(),
        ),
        JsJson::Object(entries) => JsJson::Object(
            entries
                .into_iter()
                .map(|(key, item)| (key, redact_json(item, secrets)))
                .collect(),
        ),
        other => other,
    }
}

/// `text` has a character below 32, or DEL.
fn has_control_characters(text: &str) -> bool {
    text.chars().any(|c| u32::from(c) < 32 || c == '\u{7f}')
}

/// Node's `isBlockedMetadataHostname`.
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

/// Node's `isBlockedMcpStdioEnvName`.
fn is_blocked_stdio_env_name(name: &str) -> bool {
    let upper = js_trim(name).to_uppercase();
    upper.is_empty()
        || BLOCKED_STDIO_ENV_NAMES.contains(&upper.as_str())
        || BLOCKED_STDIO_ENV_PREFIXES
            .iter()
            .any(|prefix| upper.starts_with(prefix))
}

/// Node's `validateMcpStdioCommand`.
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

/// Node's `parseMcpStdioAllowlist`: the commands `raw` lists, split at
/// commas, semicolons and line ends, each one a valid command, once each.
pub(crate) fn parse_stdio_allowlist(raw: Option<&str>) -> Vec<String> {
    let mut allowed: Vec<String> = Vec::new();
    for part in raw.unwrap_or_default().split([',', ';', '\r', '\n']) {
        let entry = Value::String(part.to_string());
        if let Ok(command) = validate_stdio_command(Some(&entry)) {
            if !allowed.contains(&command) {
                allowed.push(command);
            }
        }
    }
    allowed
}

/// Node's `isMcpStdioCommandAllowed`, of a command already validated.
pub(crate) fn is_stdio_command_allowed(command: &str, allowlist: &[String]) -> bool {
    allowlist.iter().any(|allowed| allowed == command)
}

/// Node's `validateMcpStdioSpec`.
fn validate_stdio_spec(raw: Option<&Value>) -> Result<StdioSpec, String> {
    let Some(Value::Object(raw)) = raw else {
        return Err("Stdio configuration must be an object.".to_string());
    };
    let command = validate_stdio_command(raw.get("command"))?;
    let args = match raw.get("args") {
        None => Vec::new(),
        Some(Value::Array(items)) => validate_stdio_args(items)?,
        Some(_) => return Err("Stdio args must be an array of strings.".to_string()),
    };
    let working_directory = match raw.get("workingDirectory") {
        None => None,
        Some(Value::String(dir)) if dir.is_empty() => None,
        Some(Value::String(dir)) => Some(validate_working_directory(dir)?),
        Some(_) => {
            return Err("Stdio workingDirectory must be an absolute path string.".to_string())
        }
    };
    let env = match raw.get("env") {
        None => Vec::new(),
        Some(Value::Object(entries)) => validate_stdio_env(entries)?,
        Some(_) => {
            return Err("Stdio env must be an object of string names and values.".to_string())
        }
    };
    Ok(StdioSpec {
        command,
        args,
        working_directory,
        env,
    })
}

fn validate_stdio_args(items: &[Value]) -> Result<Vec<String>, String> {
    if items.len() > MAX_STDIO_ARGS {
        return Err(format!(
            "Stdio args can have at most {MAX_STDIO_ARGS} entries."
        ));
    }
    items
        .iter()
        .map(|item| match item {
            Value::String(arg) if utf16_len(arg) > MAX_STDIO_ARG_CHARS => Err(format!(
                "Each stdio argument can be at most {MAX_STDIO_ARG_CHARS} characters long."
            )),
            Value::String(arg) if arg.contains('\0') => {
                Err("Stdio arguments cannot contain null bytes.".to_string())
            }
            Value::String(arg) => Ok(arg.clone()),
            _ => Err("Each stdio argument must be a string.".to_string()),
        })
        .collect()
}

fn validate_working_directory(raw: &str) -> Result<String, String> {
    let dir = js_trim(raw);
    if utf16_len(dir) > MAX_STDIO_WORKDIR_CHARS {
        return Err(format!(
            "Stdio workingDirectory can be at most {MAX_STDIO_WORKDIR_CHARS} characters long."
        ));
    }
    if has_control_characters(dir) {
        return Err(
            "Stdio workingDirectory cannot contain control characters or null bytes.".to_string(),
        );
    }
    if !dir.starts_with('/') {
        return Err("Stdio workingDirectory must be an absolute path.".to_string());
    }
    if dir.split('/').any(|segment| segment == "..") {
        return Err("Stdio workingDirectory cannot contain '..' traversal segments.".to_string());
    }
    Ok(dir.to_string())
}

fn validate_stdio_env(entries: &Map<String, Value>) -> Result<Vec<(String, String)>, String> {
    if entries.len() > MAX_STDIO_ENV_ENTRIES {
        return Err(format!(
            "Stdio env can have at most {MAX_STDIO_ENV_ENTRIES} entries."
        ));
    }
    let mut env: Vec<(String, String)> = Vec::new();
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
        match env.iter_mut().find(|(name, _)| name == key) {
            Some(entry) => entry.1 = value.clone(),
            None => env.push((key.to_string(), value.clone())),
        }
    }
    Ok(env)
}

/// Node's `validateMcpProxyHttpUrl`: the trimmed URL, when it is one the
/// Runner may reach.
pub(crate) fn validate_http_url(value: Option<&Value>) -> Result<url::Url, String> {
    let trimmed = value
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or_default();
    if trimmed.is_empty() {
        return Err("Private HTTP MCP target URL is required.".to_string());
    }
    if utf16_len(trimmed) > MAX_URL_CHARS {
        return Err(format!(
            "Private HTTP MCP target URL can be at most {MAX_URL_CHARS} characters long."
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
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Private HTTP MCP target URL cannot contain embedded credentials. Configure Authentication instead.".to_string());
    }
    // An http(s) URL that parsed has a host.
    if is_blocked_metadata_hostname(parsed.host_str().unwrap_or_default()) {
        return Err(
            "Private HTTP MCP target URL points to a blocked cloud metadata host.".to_string(),
        );
    }
    Ok(parsed)
}

/// A number in `[min, max]`, rounded as `Math.round` rounds, or `None`.
fn number_within(value: Option<&Value>, min: f64, max: f64) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| (min..=max).contains(number))
        .map(|number| (number + 0.5).floor())
}

/// A trimmed identifier of at most 128 characters, if `value` is one.
fn identifier(value: Option<&Value>) -> Option<String> {
    let trimmed = js_trim(value?.as_str()?);
    (!trimmed.is_empty() && utf16_len(trimmed) <= 128).then(|| trimmed.to_string())
}

/// Node's `validateMcpProxyRequest`: the request `raw` frames, or why it
/// is not one.
pub(crate) fn validate_request(raw: &Value) -> Result<ProxyRequest, String> {
    let Value::Object(raw) = raw else {
        return Err("MCP proxy request payload must be an object.".to_string());
    };
    if raw.get("version").and_then(Value::as_f64) != Some(1.0) {
        return Err(format!(
            "Unsupported MCP proxy protocol version: {}.",
            js_json::js_value_string(raw.get("version"))
        ));
    }
    let request_id = identifier(raw.get("requestId"))
        .ok_or_else(|| "MCP proxy request requires a requestId.".to_string())?;
    let server_id = identifier(raw.get("serverId"))
        .ok_or_else(|| "MCP proxy request requires a serverId.".to_string())?;
    let transport = match raw.get("transportMode").and_then(Value::as_str) {
        Some("PrivateHttp") => Transport::PrivateHttp,
        Some("Stdio") => Transport::Stdio,
        _ => {
            return Err("MCP proxy request transportMode must be PrivateHttp or Stdio.".to_string())
        }
    };
    let operation = raw
        .get("operation")
        .and_then(Value::as_str)
        .and_then(Operation::named)
        .ok_or_else(|| {
            "MCP proxy request operation must be Initialize, ListTools, CallTool, or Ping."
                .to_string()
        })?;
    let timeout_ms = number_within(raw.get("timeoutMs"), MIN_TIMEOUT_MS, MAX_TIMEOUT_MS)
        .ok_or_else(|| {
            format!(
                "MCP proxy request timeoutMs must be between {MIN_TIMEOUT_MS} and {MAX_TIMEOUT_MS}."
            )
        })?;
    let max_response_bytes =
        number_within(raw.get("maxResponseBytes"), MIN_RESPONSE_BYTES, MAX_RESPONSE_BYTES)
            .ok_or_else(|| {
                format!(
                    "MCP proxy request maxResponseBytes must be between {MIN_RESPONSE_BYTES} and {MAX_RESPONSE_BYTES}."
                )
            })?;
    let target = match transport {
        Transport::PrivateHttp => {
            if raw.contains_key("stdio") {
                return Err(
                    "PrivateHttp MCP proxy request cannot include stdio config.".to_string()
                );
            }
            let Some(Value::Object(http)) = raw.get("http") else {
                return Err(
                    "PrivateHttp MCP proxy request requires an http target object.".to_string(),
                );
            };
            Target::Http(HttpTarget {
                url: validate_http_url(http.get("url"))?,
                allow_private_network: http.get("allowPrivateNetwork") == Some(&Value::Bool(true)),
            })
        }
        Transport::Stdio => {
            if raw.contains_key("http") {
                return Err("Stdio MCP proxy request cannot include http config.".to_string());
            }
            Target::Stdio(validate_stdio_spec(raw.get("stdio"))?)
        }
    };
    let params = match raw.get("params") {
        None => Map::new(),
        Some(Value::Object(params)) => params.clone(),
        Some(_) => return Err("MCP proxy request params must be a JSON object.".to_string()),
    };
    if operation == Operation::CallTool {
        let named = params
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| !js_trim(name).is_empty());
        if !named {
            return Err("CallTool MCP proxy request requires params.name.".to_string());
        }
        if params
            .get("arguments")
            .is_some_and(|arguments| !arguments.is_object())
        {
            return Err(
                "CallTool MCP proxy request params.arguments must be an object.".to_string(),
            );
        }
    }
    let client_info = match raw.get("clientInfo") {
        None => None,
        Some(info) => {
            let field = |name: &str| info.get(name).and_then(Value::as_str);
            let (Some(name), Some(version)) = (field("name"), field("version")) else {
                return Err("MCP proxy request clientInfo must have name and version.".to_string());
            };
            Some(ClientInfo {
                name: js_slice(name, 128).to_string(),
                version: js_slice(version, 64).to_string(),
                title: field("title").map(|title| js_slice(title, 128).to_string()),
            })
        }
    };
    let user_agent = raw
        .get("userAgent")
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|agent| !agent.is_empty())
        .map(|agent| js_slice(agent, 256).to_string());
    Ok(ProxyRequest {
        request_id,
        server_id,
        transport,
        operation,
        timeout_ms: timeout_ms as u64,
        max_response_bytes: max_response_bytes as usize,
        client_info,
        user_agent,
        target,
        params,
    })
}

/// `extractTokenSubstrings`: a header value, and the token of a Bearer or
/// Basic one when it is at least four characters.
fn token_substrings(value: &str) -> Vec<String> {
    let mut tokens = vec![value.to_string()];
    let trimmed = js_trim(value);
    let lowered = trimmed.to_lowercase();
    let scheme = ["bearer ", "basic "]
        .into_iter()
        .find(|scheme| lowered.starts_with(scheme));
    if let Some(scheme) = scheme {
        // The scheme matched, so the value starts with its ASCII letters.
        let token = js_trim(trimmed.get(scheme.len()..).unwrap_or_default());
        if utf16_len(token) >= MIN_REDACTED_CHARS {
            tokens.push(token.to_string());
        }
    }
    tokens
}

/// `isValidExternalMcpHeaderName`: an RFC 9110 token of at most 100
/// characters.
fn is_valid_header_name(name: &str) -> bool {
    name.len() <= MAX_HEADER_NAME_CHARS
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c))
}

/// `isValidExternalMcpHeaderValue`: at most 4096 characters, no control
/// character but tab.
fn is_valid_header_value(value: &str) -> bool {
    utf16_len(value) <= MAX_HEADER_VALUE_CHARS
        && !value
            .chars()
            .any(|c| (u32::from(c) < 32 && c != '\t') || c == '\u{7f}')
}

/// Node's `extractMcpProxyCredentials`: the headers and OAuth client a call
/// signs in with, and the values to keep out of its answer.
pub(crate) fn extract_credentials(credential: Option<&Value>) -> Result<Credentials, String> {
    let credential = match credential {
        None | Some(Value::Null) => return Ok(Credentials::default()),
        Some(Value::Object(credential)) => credential,
        Some(_) => return Err("MCP proxy credential must be an object.".to_string()),
    };
    if credential.get("credentialType").and_then(Value::as_str) != Some(CREDENTIAL_TYPE) {
        return Err("MCP proxy received an unrecognized credential type.".to_string());
    }
    let mut credentials = Credentials::default();
    match credential.get("headers") {
        None => {}
        Some(Value::Object(headers)) => {
            for (raw_name, raw_value) in headers {
                let Value::String(raw_value) = raw_value else {
                    continue;
                };
                let (name, value) = (js_trim(raw_name), js_trim(raw_value));
                if name.is_empty() || value.is_empty() {
                    continue;
                }
                if !is_valid_header_name(name)
                    || RESERVED_HEADER_NAMES.contains(&name.to_lowercase().as_str())
                    || !is_valid_header_value(value)
                {
                    return Err(format!(
                        "MCP proxy credential contained a disallowed or invalid header \"{}\".",
                        js_slice(name, 40)
                    ));
                }
                match credentials
                    .headers
                    .iter_mut()
                    .find(|(known, _)| known.eq_ignore_ascii_case(name))
                {
                    Some(header) => header.1 = value.to_string(),
                    None => credentials
                        .headers
                        .push((name.to_string(), value.to_string())),
                }
                credentials.secret_values.extend(token_substrings(value));
            }
        }
        Some(_) => return Err("MCP proxy credential headers must be an object.".to_string()),
    }
    match credential.get("oauth") {
        None => {}
        Some(Value::Object(oauth)) => {
            let token_url = validate_http_url(oauth.get("tokenUrl"))
                .map_err(|error| format!("MCP proxy OAuth tokenUrl is invalid: {error}"))?;
            let field = |name: &str| {
                oauth
                    .get(name)
                    .and_then(Value::as_str)
                    .map(js_trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
            };
            let (Some(client_id), Some(client_secret)) = (field("clientId"), field("clientSecret"))
            else {
                return Err(
                    "MCP proxy OAuth credential requires clientId and clientSecret.".to_string(),
                );
            };
            credentials.secret_values.push(client_secret.clone());
            credentials.oauth = Some(OAuthClient {
                token_url,
                client_id,
                client_secret,
                scope: field("scope"),
                audience: field("audience"),
            });
        }
        Some(_) => return Err("MCP proxy OAuth credential must be an object.".to_string()),
    }
    Ok(credentials)
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::*;

    #[test]
    fn mcp_proxy_credentials_and_oauth_redact_secrets_in_debug(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let oauth = OAuthClient {
            token_url: url::Url::parse("https://auth.example/token")?,
            client_id: "cid".into(),
            client_secret: "mcp-proxy-oauth-secret-999".into(),
            scope: Some("read".into()),
            audience: None,
        };
        let creds = Credentials {
            headers: vec![("Authorization".into(), "Bearer header-secret-777".into())],
            oauth: Some(oauth),
            secret_values: vec!["extra-secret-value-555".into()],
        };
        let printed = format!("{creds:?}");
        assert!(printed.contains("[REDACTED]"));
        for secret in [
            "mcp-proxy-oauth-secret-999",
            "header-secret-777",
            "extra-secret-value-555",
        ] {
            assert!(!printed.contains(secret), "leaked {secret}: {printed}");
        }

        let stdio = StdioSpec {
            command: "npx".into(),
            args: vec!["server".into()],
            working_directory: Some("/app".into()),
            env: vec![("API_TOKEN".into(), "stdio-env-secret-888".into())],
        };
        let stdio_printed = format!("{stdio:?}");
        assert!(stdio_printed.contains("[REDACTED]"));
        assert!(!stdio_printed.contains("stdio-env-secret-888"));
        Ok(())
    }

    #[test]
    fn extract_credentials_deduplicates_custom_headers_case_insensitively(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let raw = serde_json::json!({
            "credentialType": CREDENTIAL_TYPE,
            "headers": {
                "X-Api-Key": "first-api-secret-1111",
                "x-api-key": "second-api-secret-2222",
                "Authorization": "Bearer first-bearer-token",
                " authorization ": "Bearer second-bearer-token",
                "X-Tenant": "acme-corp",
            }
        });
        let creds = extract_credentials(Some(&raw))?;
        assert_eq!(creds.headers.len(), 3, "headers: {:?}", creds.headers);
        let find = |target: &str| -> Vec<&str> {
            creds
                .headers
                .iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case(target))
                .map(|(_, value)| value.as_str())
                .collect()
        };
        assert_eq!(find("x-api-key"), vec!["second-api-secret-2222"]);
        // BTreeMap orders " authorization " (leading space) before "Authorization".
        assert_eq!(find("authorization"), vec!["Bearer first-bearer-token"]);
        assert_eq!(find("x-tenant"), vec!["acme-corp"]);
        for secret in [
            "first-api-secret-1111",
            "second-api-secret-2222",
            "first-bearer-token",
            "second-bearer-token",
        ] {
            assert!(
                creds.secret_values.iter().any(|value| value == secret),
                "expected secret {secret} to be tracked for redaction"
            );
        }
        Ok(())
    }
}
