//! The executor of the XCP-ng AI agent (Node's `XcpNgExecutor.ts`). There is no xo-cli binary in
//! the agent: an xo-cli command OneUptime AI composed -
//!
//! ```text
//! xo-cli rest get vms fields=name_label,power_state filter=power_state:Halted
//! xo-cli rest post vms/<uuid>/actions/start
//! ```
//!
//! is turned by the policy's [`parse_xcp_ng_command`] (the SAME analysis that tiered it, so
//! there is no second reading of the words) into ONE call to Xen Orchestra's REST API,
//! `https://XO_ADDRESS/rest/v0<path>`, whose path is built from validated segments alone.
//!
//! - Two tokens, sent as Xen Orchestra's `authenticationToken` cookie and nowhere else: every
//!   read uses `ONEUPTIME_AI_XO_READ_TOKEN`, a change `ONEUPTIME_AI_XO_WRITE_TOKEN`, for the
//!   change itself only. Without the second the agent changes nothing.
//! - The read token is checked before anything runs, and again every few minutes: an
//!   administrator's, or one whose roles allow any change, makes the agent refuse every
//!   command, so Xen Orchestra itself refuses whatever a read could change.
//! - One pool: a list of the pool's objects is narrowed to it (`$pool:<uuid>` added to the
//!   filter); one object, or what belongs to one, of another pool is not printed; a change to
//!   one is refused before it is sent.
//! - Before a change, the object is read: one already as the change would leave it is not
//!   changed again, and one the change cannot apply to is refused with what to do instead.
//!   After it, the task Xen Orchestra started is followed within the command's budget.
//! - TLS always verified, against the certificates the collector trusts (`transport`).
//!
//! A call that certainly never reached Xen Orchestra (a refusal, a bad setting, connection
//! refused, a TLS failure, a redirect, a check before a change) has no exit code and no output:
//! "never ran". Anything that may have reached it reads as "ran", so a change that may have
//! landed is never forgotten or repeated.

mod executor;
pub mod json;
pub mod transport;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod transport_tests;

use crate::cloud_ai::run::{system_now_ms, tokio_sleep, CloudSleep};
use crate::cloud_ai::USER_AGENT_PREFIX;
use crate::posture::RawProbe;
use crate::resource_ai::{
    redact_output, refusal_prefix, GuardedCommand, ResourceAiConfig,
    ResourceCommandExecutionResult, XO_READ_TOKEN_ENV, XO_WRITE_TOKEN_ENV,
};
use executor::{
    describe_ca_problem, describe_side_failure, describe_side_transport_failure, read_ca, Executor,
};
use json::{
    describe_changes, describe_xo_error, parse_xo_json, read_allowed_changes,
    read_missing_privileges, render_xo_data, shorten, XoJson,
};
use ou_config::EnvSource;
use ou_resource_policy::types::{AiResourceType, ResourceCommandTier};
use ou_resource_policy::xcp_ng::{
    parse_xcp_ng_command, XenOrchestraApiMethod, XenOrchestraApiRequest, XenOrchestraChange,
    XenOrchestraPoolScope, XenOrchestraStateCheck, XenOrchestraStateValue, XO_CLI_PROGRAM,
    XO_REST_API_BASE_PATH,
};
use parking_lot::Mutex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use transport::{
    xo_https_transport, XoHttpRequest, XoHttpResponse, XoTransport, XoTransportError,
    XoTransportFailureKind, CERTIFICATE_NAMES_NO_ADDRESS,
};

// ---- Settings (the collector's .env, plus the AI agent's own tokens) -------------------------

/// Xen Orchestra's scheme and host:port, as the XCP-ng Agent's install.sh writes them.
pub const XO_SCHEME_ENV: &str = "XO_SCHEME";
pub const XO_ADDRESS_ENV: &str = "XO_ADDRESS";
/// The name Xen Orchestra's certificate is checked against when `XO_ADDRESS` uses an address
/// the certificate does not list.
pub const XO_TLS_SERVER_NAME_ENV: &str = "XO_TLS_SERVER_NAME";
/// The certificates the agent trusts for Xen Orchestra, inside its container.
pub const AI_XO_CA_FILE_ENV: &str = "ONEUPTIME_AI_XO_CA_FILE";
pub const DEFAULT_XO_CA_FILE: &str = "/etc/oneuptime/xo-ca.pem";
/// The pool the agent serves, by its XAPI UUID.
pub const XCP_NG_POOL_ID_ENV: &str = "XCP_NG_POOL_ID";

pub const DEFAULT_XO_HTTPS_PORT: u16 = 443;

/// How much of Xen Orchestra's answer is read: an answer larger than this is not printed at all
/// (a cut JSON could end in the middle of a secret the redactor would then not recognise).
pub const MAX_XO_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// What one command's output may hold (`MAX_RESOURCE_AGENT_OUTPUT_BYTES`).
pub const MAX_XO_OUTPUT_BYTES: usize = 1024 * 1024;

/// How much of the answer is rendered (whole list entries or fields at a time) before it is
/// redacted and capped at the output limit.
pub const XO_RENDER_BUDGET_BYTES: usize = 4 * MAX_XO_OUTPUT_BYTES;

/// How often the task a change started is polled until it ends.
pub const DEFAULT_TASK_POLL_INTERVAL_MS: i64 = 1_000;

/// Following a task stops this long before the command's budget runs out.
pub const TASK_WAIT_HEADROOM_MS: i64 = 1_500;

/// Each request of the read token's check and of the checks before a change gives up after
/// this long.
pub const XO_SIDE_REQUEST_TIMEOUT_MS: i64 = 6_000;

/// How long a verified read token stays verified before it is checked again.
pub const READ_TOKEN_CHECK_TTL_MS: i64 = 5 * 60_000;

const WHERE_TO_SET: &str = "in the .env file the AI agent shares with the XCP-ng Agent (or the agent container's environment)";

/// An authentication token: printable ASCII with no space, ";" or "," (`TOKEN_PATTERN`).
fn is_token(text: &str) -> bool {
    (8..=512).contains(&text.len())
        && text
            .bytes()
            .all(|byte| (0x21..=0x7e).contains(&byte) && byte != b',' && byte != b';')
}

/// `^[A-Za-z0-9_](?:[A-Za-z0-9_.-]{0,251}[A-Za-z0-9_])?$`.
fn is_host_name(text: &str) -> bool {
    let edge = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let bytes = text.as_bytes();
    match bytes {
        [] => false,
        [only] => edge(*only),
        [first, middle @ .., last] => {
            middle.len() <= 251
                && edge(*first)
                && edge(*last)
                && middle
                    .iter()
                    .all(|byte| edge(*byte) || *byte == b'.' || *byte == b'-')
        }
    }
}

fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8usize, 4, 4, 4, 12])
            .all(|(group, length)| {
                group.len() == length
                    && group
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
}

/// A task id as Xen Orchestra answers an action with (`TASK_ID_PATTERN`).
fn is_task_id(text: &str) -> bool {
    (6..=24).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase())
}

/// A Xen Orchestra user's id (`USER_ID_PATTERN`).
fn is_user_id(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Where `/users/me` sends its 307, and nowhere else (`OWN_USER_LOCATION_PATTERN`).
fn is_own_user_location(location: &str) -> bool {
    location
        .strip_prefix("/rest/v0/users/")
        .is_some_and(is_user_id)
}

fn is_ipv6(text: &str) -> bool {
    text.parse::<std::net::Ipv6Addr>().is_ok()
}

/// Everything the agent needs to reach Xen Orchestra (`XenOrchestraConnection`).
#[derive(Clone, PartialEq, Eq)]
pub struct XoConnection {
    /// A host name or an IP address (IPv6 without brackets).
    pub host: String,
    pub port: u16,
    /// "https://host:port", for messages (IPv6 in brackets).
    pub endpoint: String,
    /// The name the certificate is checked against.
    pub tls_server_name: String,
    /// `XO_TLS_SERVER_NAME` was set.
    pub tls_server_name_configured: bool,
    /// The certificates trusted for Xen Orchestra (a file inside the container).
    pub ca_file: String,
    /// Sent in the cookie only.
    pub read_token: String,
    /// Sent in the cookie of a change only; `None` without one.
    pub write_token: Option<String>,
}

// Tokens are never printed.
impl fmt::Debug for XoConnection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("XoConnection")
            .field("endpoint", &self.endpoint)
            .field("tls_server_name", &self.tls_server_name)
            .field("ca_file", &self.ca_file)
            .field("write_token", &self.write_token.is_some())
            .finish_non_exhaustive()
    }
}

fn read_trimmed(env: &EnvSource, name: &str) -> String {
    env.get(name)
        .map(|value| value.trim().to_string())
        .unwrap_or_default()
}

fn format_endpoint(host: &str, port: u16) -> String {
    let shown = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    if port == DEFAULT_XO_HTTPS_PORT {
        format!("https://{shown}")
    } else {
        format!("https://{shown}:{port}")
    }
}

/// `XO_ADDRESS` as the XCP-ng Agent's install.sh writes it - host:port, or [IPv6]:port - and the
/// spellings people paste: with https://, without a port, with a trailing "/" (`parseXoAddress`).
pub fn parse_xo_address(raw: &str) -> Result<(String, u16), String> {
    let shown = raw.trim();
    let mut value = shown.to_string();
    if value.is_empty() {
        return Err(format!("{XO_ADDRESS_ENV} is not set. Set it {WHERE_TO_SET} to Xen Orchestra's address (e.g. xo.example.com:443), the same value the XCP-ng Agent reads."));
    }
    // Never echoed: what comes before an "@" may be a token.
    if value.contains('@') {
        return Err(format!("{XO_ADDRESS_ENV} holds an \"@\", as if it carried a token or a password. Set it to Xen Orchestra's address only (e.g. xo.example.com:443): the agent signs in with its own token."));
    }
    // ^([A-Za-z][A-Za-z0-9+.-]*)://
    if let Some(at) = value.find("://") {
        let scheme = value.get(..at).unwrap_or_default();
        let is_scheme = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
        if is_scheme {
            let lower = scheme.to_ascii_lowercase();
            if lower != "https" {
                return Err(format!("{XO_ADDRESS_ENV}=\"{shown}\" is a {lower}:// address, but the AI agent talks to Xen Orchestra over HTTPS only: its tokens never cross the network in clear."));
            }
            value = value.get(at + 3..).unwrap_or_default().to_string();
        }
    }
    let value = value.trim_end_matches('/').to_string();
    if value.contains(['/', '?', '#']) {
        return Err(format!("{XO_ADDRESS_ENV}=\"{shown}\" is not a host and port. Set it to Xen Orchestra's address alone (e.g. xo.example.com:443); the agent adds {XO_REST_API_BASE_PATH} itself."));
    }
    let (host, port_text): (String, Option<String>) = if let Some(inner) = value
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .filter(|(inside, after)| {
            !inside.is_empty()
                && !inside.contains(']')
                && (after.is_empty() || (after.starts_with(':') && !after[1..].contains(':')))
        }) {
        let (inside, after) = inner;
        if !is_ipv6(inside) {
            return Err(format!(
                "{XO_ADDRESS_ENV}=\"{shown}\" has brackets but no IPv6 address inside them."
            ));
        }
        (
            inside.to_string(),
            after.strip_prefix(':').map(str::to_string),
        )
    } else if is_ipv6(&value) {
        (value.clone(), None)
    } else {
        let (host, port_text) = match value.rfind(':') {
            Some(colon) => (
                value.get(..colon).unwrap_or_default().to_string(),
                Some(value.get(colon + 1..).unwrap_or_default().to_string()),
            ),
            None => (value.clone(), None),
        };
        if !is_host_name(&host) {
            return Err(format!("{XO_ADDRESS_ENV}=\"{shown}\" is not a host name or address. Set it to Xen Orchestra's address (e.g. xo.example.com:443)."));
        }
        (host, port_text)
    };
    let Some(port_text) = port_text else {
        return Ok((host.to_lowercase(), DEFAULT_XO_HTTPS_PORT));
    };
    let port = (!port_text.is_empty()
        && port_text.len() <= 5
        && port_text.bytes().all(|byte| byte.is_ascii_digit()))
    .then(|| port_text.parse::<u32>().ok())
    .flatten()
    .filter(|port| (1..=65_535).contains(port))
    .and_then(|port| u16::try_from(port).ok());
    match port {
        Some(port) => Ok((host.to_lowercase(), port)),
        None => Err(format!(
            "{XO_ADDRESS_ENV}=\"{shown}\" names a port that is not a number from 1 to 65535."
        )),
    }
}

/// Everything the agent needs to reach Xen Orchestra, from its own environment, or the first
/// problem in words an operator can act on (`resolveXenOrchestraConnection`).
pub fn resolve_xen_orchestra_connection(env: &EnvSource) -> Result<XoConnection, String> {
    let scheme = read_trimmed(env, XO_SCHEME_ENV).to_lowercase();
    if !scheme.is_empty() && scheme != "https" {
        return Err(format!("{XO_SCHEME_ENV}={scheme}: the AI agent talks to Xen Orchestra over HTTPS only, because its tokens can read every pool and make changes, and must never cross the network in clear. Give Xen Orchestra HTTPS (the XCP-ng Agent's README says how) and set {XO_SCHEME_ENV}=https."));
    }
    let (host, port) = parse_xo_address(&read_trimmed(env, XO_ADDRESS_ENV))?;
    let read_token = read_trimmed(env, XO_READ_TOKEN_ENV);
    if read_token.is_empty() {
        return Err(format!("{XO_READ_TOKEN_ENV} is not set. Set it {WHERE_TO_SET} to a token of a Xen Orchestra user holding a copy of the built-in Read only role and nothing else, which every read uses. The XCP-ng Agent's README says how to create one."));
    }
    if !is_token(&read_token) {
        return Err(format!("{XO_READ_TOKEN_ENV} is not a Xen Orchestra token. Paste the token exactly as Xen Orchestra (or xo-cli create-token) printed it, with no spaces or quotes and without the cookie's name."));
    }
    let write_token = read_trimmed(env, XO_WRITE_TOKEN_ENV);
    if !write_token.is_empty() && !is_token(&write_token) {
        return Err(format!("{XO_WRITE_TOKEN_ENV} is not a Xen Orchestra token. Paste the token exactly as Xen Orchestra printed it, with no spaces or quotes and without the cookie's name."));
    }
    let server_name = read_trimmed(env, XO_TLS_SERVER_NAME_ENV).to_lowercase();
    if !server_name.is_empty() && !is_host_name(&server_name) {
        return Err(format!("{XO_TLS_SERVER_NAME_ENV}=\"{server_name}\" is not a host name: set it to the name Xen Orchestra's certificate lists (its subjectAltName), or leave it empty."));
    }
    let ca_file = read_trimmed(env, AI_XO_CA_FILE_ENV);
    Ok(XoConnection {
        endpoint: format_endpoint(&host, port),
        tls_server_name: if server_name.is_empty() {
            host.clone()
        } else {
            server_name.clone()
        },
        tls_server_name_configured: !server_name.is_empty(),
        ca_file: if ca_file.is_empty() {
            DEFAULT_XO_CA_FILE.to_string()
        } else {
            ca_file
        },
        read_token,
        write_token: (!write_token.is_empty()).then_some(write_token),
        host,
        port,
    })
}

// ---- Requests ----------------------------------------------------------------------------

/// A filter narrowed to one pool: the command's own, all of it required, and the pool's
/// (`scopeFilterToPool`).
pub fn scope_filter_to_pool(filter: Option<&str>, pool_id: &str) -> String {
    let own = ou_resource_policy::core::js_trim(filter.unwrap_or(""));
    if own.is_empty() {
        format!("$pool:{pool_id}")
    } else {
        format!("({own}) $pool:{pool_id}")
    }
}

/// `/rest/v0` + the path (whose segments need no encoding: the policy lets only letters,
/// digits, "-", "_" and "." through), and a GET's parameters as the query string, in the
/// command's order, as `URLSearchParams` writes them (`buildXoRequestPath`).
pub fn build_xo_request_path(path: &str, query: &[(String, String)]) -> String {
    let search = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(
            query
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str())),
        )
        .finish();
    if search.is_empty() {
        format!("{XO_REST_API_BASE_PATH}{path}")
    } else {
        format!("{XO_REST_API_BASE_PATH}{path}?{search}")
    }
}

// ---- What a run needs ----------------------------------------------------------------------

/// The seams of a run: how it calls Xen Orchestra, what time it is, how it waits between task
/// polls (`XcpNgExecutorInternals`).
pub struct XoRuntime {
    pub transport: XoTransport,
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub sleep: CloudSleep,
    pub poll_interval_ms: i64,
    pub user_agent: String,
}

impl fmt::Debug for XoRuntime {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("XoRuntime")
            .field("poll_interval_ms", &self.poll_interval_ms)
            .field("user_agent", &self.user_agent)
            .finish_non_exhaustive()
    }
}

impl XoRuntime {
    fn now_ms(&self) -> i64 {
        (self.now_ms)()
    }
}

fn user_agent_of(config: &ResourceAiConfig) -> String {
    let version = config.agent_version.trim();
    format!(
        "{USER_AGENT_PREFIX}{}",
        if version.is_empty() { "dev" } else { version }
    )
}

/// The real seams.
pub fn real_runtime(config: &ResourceAiConfig) -> XoRuntime {
    XoRuntime {
        transport: xo_https_transport(),
        now_ms: Arc::new(system_now_ms),
        sleep: tokio_sleep(),
        poll_interval_ms: DEFAULT_TASK_POLL_INTERVAL_MS,
        user_agent: user_agent_of(config),
    }
}

/// A command every check allowed, with what the run sends (`XoCall`).
#[derive(Debug)]
struct XoCall {
    resource_type: AiResourceType,
    display_command: String,
    request: XenOrchestraApiRequest,
    connection: XoConnection,
    timeout_in_ms: i64,
    /// The pool the agent serves, by its XAPI UUID in lower case.
    pool_id: String,
}

/// An answer, and its body as JSON when it is (`XoSent`).
#[derive(Debug, Clone)]
struct XoSent {
    response: XoHttpResponse,
    json: Option<XoJson>,
}

/// One request as a run sends it.
struct XoSend<'a> {
    connection: &'a XoConnection,
    ca: &'a str,
    token: &'a str,
    method: XenOrchestraApiMethod,
    /// Already `/rest/v0...`, query string included.
    path: String,
    body: Option<String>,
    timeout_in_ms: i64,
}

/// What following a change's task found (`TaskOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskState {
    Success,
    Failure,
    Pending,
    Unknown,
}

#[derive(Debug, Clone)]
struct TaskOutcome {
    state: TaskState,
    summary: String,
    /// What Xen Orchestra's task said went wrong.
    failure: Option<String>,
}

/// What a token's user may do, as Xen Orchestra's privileges say (`XoTokenRole`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XoTokenRole {
    pub user_name: Option<String>,
    pub is_administrator: bool,
    /// The allowed actions that are not reads ("vm:start", "*:*"), each once.
    pub changes: Vec<String>,
}

/// Why a token's user and role could not be read, and whether Xen Orchestra answered at all
/// (`XoTokenRoleProblem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XoTokenRoleProblem {
    pub problem: String,
    pub answered: bool,
}

/// The read token's standing, as the last check found it (`ReadTokenCheck`).
#[derive(Debug, Clone)]
struct ReadTokenCheck {
    checked_at_ms: i64,
    /// `None` when the token may only read; else why every command is refused.
    problem: Option<String>,
    /// Who the token belongs to and what its user may do, when Xen Orchestra said.
    role: Option<XoTokenRole>,
}

/// The last check of each read token (by Xen Orchestra and the token's digest): Node's
/// executor kept it for its life, which is the agent's.
static READ_TOKEN_CHECKS: LazyLock<Mutex<HashMap<String, ReadTokenCheck>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn read_token_key(connection: &XoConnection) -> String {
    let digest = Sha256::digest(connection.read_token.as_bytes());
    format!("{} {}", connection.endpoint, hex::encode(digest))
}

const COLLECTION_NOUNS: &[(&str, &str)] = &[
    ("pools", "pool"),
    ("hosts", "host"),
    ("vms", "VM"),
    ("vm-controllers", "control domain"),
    ("vm-snapshots", "VM snapshot"),
    ("vm-templates", "VM template"),
    ("srs", "storage repository"),
    ("pbds", "PBD"),
    ("vdis", "virtual disk"),
    ("vdi-snapshots", "virtual disk snapshot"),
    ("vbds", "VBD"),
    ("vifs", "VIF"),
    ("pifs", "PIF"),
    ("networks", "network"),
    ("alarms", "alarm"),
    ("messages", "message"),
    ("schedules", "backup schedule"),
];

fn noun_of(collection: &str) -> String {
    COLLECTION_NOUNS
        .iter()
        .find(|(known, _)| *known == collection)
        .map_or_else(|| collection.to_string(), |(_, noun)| (*noun).to_string())
}

/// The pool an object belongs to, as Xen Orchestra stamps it (`poolOf`).
fn pool_of(object: &XoJson) -> Option<String> {
    ["$poolId", "$pool"]
        .iter()
        .find_map(|key| object.str_of(key).filter(|value| !value.is_empty()))
        .map(str::to_lowercase)
}

fn describe_state(object: &XoJson, property: &str) -> String {
    match object.get(property) {
        Some(XoJson::String(text)) => text.clone(),
        Some(XoJson::Bool(flag)) => flag.to_string(),
        _ => "unknown".to_string(),
    }
}

fn state_matches(object: &XoJson, check: &XenOrchestraStateCheck) -> bool {
    let value = object.get(check.property);
    check.values.iter().any(|expected| match (expected, value) {
        (XenOrchestraStateValue::Text(text), Some(XoJson::String(actual))) => actual == text,
        (XenOrchestraStateValue::Flag(flag), Some(XoJson::Bool(actual))) => actual == flag,
        _ => false,
    })
}

fn show_state_value(value: &XenOrchestraStateValue) -> String {
    match value {
        XenOrchestraStateValue::Text(text) => (*text).to_string(),
        XenOrchestraStateValue::Flag(flag) => flag.to_string(),
    }
}

/// What to do instead when a VM is not in the state a change needs (`suggestInstead`).
fn suggest_instead(action: &str, power_state: &str) -> &'static str {
    match (action, power_state) {
        ("start", "Paused") => "; unpause it instead (vms/<uuid>/actions/unpause)",
        ("start", "Suspended") => "; resume it instead (vms/<uuid>/actions/resume)",
        ("resume" | "unpause", "Halted") => "; start it instead (vms/<uuid>/actions/start)",
        _ => "",
    }
}

fn is_loopback_host(host: &str) -> bool {
    ["localhost", "::1"].contains(&host.to_lowercase().as_str())
        || host.starts_with("127.")
        || host == "0.0.0.0"
}

/// Text, redacted on its own before a message quotes it.
fn redact_text(text: &str) -> String {
    redact_output(AiResourceType::XcpNgPool, XO_CLI_PROGRAM, text)
}

/// A refusal before anything was sent: no exit code, no output.
fn never_ran(message: &str) -> ResourceCommandExecutionResult {
    ResourceCommandExecutionResult {
        success: false,
        exit_code: -1,
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        error: Some(redact_text(message)),
    }
}

/// A failure after something may have been sent: no exit code, the message as its output.
fn ran_without_answer(message: &str) -> ResourceCommandExecutionResult {
    let redacted = redact_text(message);
    ResourceCommandExecutionResult {
        success: false,
        exit_code: -1,
        stdout: String::new(),
        stderr: redacted.clone(),
        truncated: false,
        error: Some(redacted),
    }
}

/// The job result: stdout and stderr each redacted, the error message redacted too (it quotes
/// Xen Orchestra) (`finish`).
fn finish(
    call: &XoCall,
    success: bool,
    exit_code: i32,
    stdout: &str,
    stderr: &str,
    error_message: Option<String>,
) -> ResourceCommandExecutionResult {
    let redact = |text: &str| redact_output(call.resource_type, XO_CLI_PROGRAM, text);
    ResourceCommandExecutionResult {
        success,
        exit_code,
        stdout: redact(stdout),
        stderr: redact(stderr),
        truncated: false,
        error: error_message
            .filter(|message| !message.is_empty())
            .map(|message| redact(&message)),
    }
}

/// The output OneUptime stores for an XCP-ng command: Node's `formatResourceOutput`, capped at
/// the agent's output limit.
pub fn format_xcp_ng_output(result: &ResourceCommandExecutionResult) -> String {
    crate::k8s_ai::format_kubectl_output(&result.stdout, &result.stderr, MAX_XO_OUTPUT_BYTES)
}

fn render(data: &XoJson) -> String {
    let (text, omitted) = render_xo_data(data, XO_RENDER_BUDGET_BYTES);
    if omitted > 0 {
        format!(
            "{text}\n... [{omitted} more {} not shown: the answer is longer than the agent prints. Ask for less: name the fields you need, filter, and limit=N.]",
            if matches!(data, XoJson::Array(_)) {
                "entries"
            } else {
                "fields"
            }
        )
    } else {
        text
    }
}

/// A body that is not Xen Orchestra's JSON, cut at a line before redaction (`limitRawText`).
fn limit_raw_text(text: &str) -> String {
    if text.len() <= XO_RENDER_BUDGET_BYTES {
        return text.to_string();
    }
    let head = String::from_utf8_lossy(
        text.as_bytes()
            .get(..XO_RENDER_BUDGET_BYTES)
            .unwrap_or_default(),
    )
    .into_owned();
    let kept = match head.rfind('\n') {
        Some(newline) if newline > 0 => head.get(..newline).unwrap_or_default().to_string(),
        _ => String::new(),
    };
    format!("{kept}\n... [the rest of the answer is not shown]")
}

// ---- Prepare ---------------------------------------------------------------------------------

/// The call a guarded command becomes, or why the executor refuses it before anything is sent
/// (`prepare`).
fn prepare(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
) -> Result<XoCall, String> {
    let refused = refusal_prefix(Some(guarded.resource_type));
    let display = &guarded.display_command;
    // The REST request, from the same analysis that tiered the command: the guard already asked
    // the policy, so a refusal here means the two disagree.
    let request = parse_xcp_ng_command(&guarded.argv).map_err(|reason| {
        format!("{refused}: its xo-cli translation refuses \"{display}\": {reason}.")
    })?;
    let is_read = guarded.tier == ResourceCommandTier::Read;
    if (request.method == XenOrchestraApiMethod::Get) != is_read {
        return Err(format!(
            "{refused}: its command policy reads \"{display}\" as {} but it would be an HTTP {}, so it does not run. Run the agent image version that matches your OneUptime server.",
            guarded.tier.as_str(),
            method_name(request.method)
        ));
    }
    let connection =
        resolve_xen_orchestra_connection(env).map_err(|problem| format!("{refused}: {problem}"))?;
    if !is_read && connection.write_token.is_none() {
        return Err(format!("{refused}: \"{display}\" changes the XCP-ng pool, and changes use a Xen Orchestra token of their own, so set {XO_WRITE_TOKEN_ENV} and restart the agent."));
    }
    Ok(XoCall {
        resource_type: guarded.resource_type,
        display_command: display.clone(),
        request,
        connection,
        timeout_in_ms: i64::try_from(guarded.timeout_in_ms).unwrap_or(i64::MAX),
        pool_id: config.resource_identifier.trim().to_lowercase(),
    })
}

fn method_name(method: XenOrchestraApiMethod) -> &'static str {
    match method {
        XenOrchestraApiMethod::Get => "GET",
        XenOrchestraApiMethod::Post => "POST",
    }
}

/// Why the executor refuses a command every guard check allowed, before anything is sent.
pub fn prepare_refusal(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
) -> Option<String> {
    prepare(config, env, guarded).err()
}

/// Runs one guarded xo-cli command on Xen Orchestra.
pub async fn execute(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
) -> ResourceCommandExecutionResult {
    execute_with(config, env, guarded, &real_runtime(config)).await
}

/// [`execute`] with the given seams.
pub async fn execute_with(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
    runtime: &XoRuntime,
) -> ResourceCommandExecutionResult {
    match prepare(config, env, guarded) {
        Ok(call) => Executor { runtime }.run_call(&call).await,
        Err(refusal) => never_ran(&refusal),
    }
}

/// The pool this agent serves when `XCP_NG_POOL_ID` names none: the one pool Xen Orchestra
/// shows the read token, or why there is not exactly one (`resolveResourceIdentifier`).
pub async fn resolve_pool_id(config: &ResourceAiConfig, env: &EnvSource) -> Result<String, String> {
    resolve_pool_id_with(env, &real_runtime(config)).await
}

/// [`resolve_pool_id`] with the given seams.
pub async fn resolve_pool_id_with(env: &EnvSource, runtime: &XoRuntime) -> Result<String, String> {
    let connection = resolve_xen_orchestra_connection(env)?;
    let executor = Executor { runtime };
    let ca = read_ca(&connection).map_err(|err| describe_ca_problem(&connection, &err))?;
    let sent = executor
        .send(XoSend {
            connection: &connection,
            ca: &ca,
            token: &connection.read_token,
            method: XenOrchestraApiMethod::Get,
            path: build_xo_request_path(
                "/pools",
                &[("fields".to_string(), "uuid,name_label".to_string())],
            ),
            body: None,
            timeout_in_ms: XO_SIDE_REQUEST_TIMEOUT_MS,
        })
        .await
        .map_err(|err| describe_side_transport_failure(&connection, &err))?;
    let Some(XoJson::Array(entries)) = sent
        .json
        .as_ref()
        .filter(|_| sent.response.status_code == 200)
    else {
        return Err(describe_side_failure(
            &connection,
            &sent,
            "list its pools",
            false,
        ));
    };
    let pools: Vec<(String, String)> = entries
        .iter()
        .filter_map(|entry| {
            let uuid = entry.str_of("uuid")?;
            Some((
                uuid.to_lowercase(),
                entry.str_of("name_label").unwrap_or("").to_string(),
            ))
        })
        .collect();
    if let [(uuid, _)] = pools.as_slice() {
        if is_uuid(uuid) {
            return Ok(uuid.clone());
        }
    }
    if pools.is_empty() {
        return Err(format!("Xen Orchestra at {} shows {XO_READ_TOKEN_ENV} no pool: give its user Xen Orchestra's Read only role, or set {XCP_NG_POOL_ID_ENV} to the pool's UUID.", connection.endpoint));
    }
    let listed: Vec<String> = pools
        .iter()
        .take(8)
        .map(|(uuid, name)| {
            if name.is_empty() {
                uuid.clone()
            } else {
                format!("\"{}\" {uuid}", shorten(name))
            }
        })
        .collect();
    Err(format!(
        "Xen Orchestra at {} manages {} pools ({}): set {XCP_NG_POOL_ID_ENV} to the UUID of the one this agent serves, and run one AI agent per pool.",
        connection.endpoint,
        pools.len(),
        listed.join(", ")
    ))
}

/// How long the agent waits before asking Xen Orchestra again which pool it serves: doubling
/// from the first wait to the last, for as long as it runs (`IDENTITY_RETRY_*_MS`).
pub const IDENTITY_RETRY_INITIAL: Duration = Duration::from_secs(5);
pub const IDENTITY_RETRY_MAX: Duration = Duration::from_secs(300);

// ---- Posture -------------------------------------------------------------------------------

/// What the agent's posture says of Xen Orchestra (`probePosture`): where it is and how the
/// agent trusts it, the pools the read token sees and whether that token may only read, the
/// pool's name, HA and master (whose XCP-ng version is the tool version), and what the write
/// token may do - checked at every look, while a person can still replace it, not on the night a
/// fix needs it.
pub async fn probe_posture(config: &ResourceAiConfig, env: &EnvSource) -> RawProbe {
    probe_posture_with(config, env, &real_runtime(config)).await
}

/// [`probe_posture`] with the given seams.
pub async fn probe_posture_with(
    config: &ResourceAiConfig,
    env: &EnvSource,
    runtime: &XoRuntime,
) -> RawProbe {
    let connection = match resolve_xen_orchestra_connection(env) {
        Ok(connection) => connection,
        Err(problem) => {
            return RawProbe {
                reachable: false,
                reach_error: Some(problem),
                ..RawProbe::default()
            }
        }
    };
    let mut details: Vec<(String, Value)> = vec![
        detail("xenOrchestra", connection.endpoint.as_str()),
        detail("tlsTrust", connection.ca_file.as_str()),
        detail("tlsVerified", true),
        detail("writeTokenConfigured", connection.write_token.is_some()),
    ];
    if connection.tls_server_name_configured {
        details.push(detail("tlsServerName", connection.tls_server_name.as_str()));
    }
    let unreachable = |reason: &str, details: Vec<(String, Value)>| RawProbe {
        tool_version: None,
        reachable: false,
        reach_error: Some(redact_text(reason)),
        details,
        protected_targets: Vec::new(),
    };
    let ca = match read_ca(&connection) {
        Ok(ca) => ca,
        Err(problem) => return unreachable(&describe_ca_problem(&connection, &problem), details),
    };
    let executor = Executor { runtime };
    let read = |path: String| {
        executor.send(XoSend {
            connection: &connection,
            ca: &ca,
            token: &connection.read_token,
            method: XenOrchestraApiMethod::Get,
            path,
            body: None,
            timeout_in_ms: XO_SIDE_REQUEST_TIMEOUT_MS,
        })
    };
    let pools = match read(build_xo_request_path(
        "/pools",
        &[(
            "fields".to_string(),
            "uuid,name_label,master,HA_enabled".to_string(),
        )],
    ))
    .await
    {
        Ok(pools) => pools,
        Err(err) => {
            return unreachable(&describe_side_transport_failure(&connection, &err), details)
        }
    };
    let entries: Vec<XoJson> = match (&pools.json, pools.response.status_code) {
        (Some(XoJson::Array(entries)), 200) => entries
            .iter()
            .filter(|entry| entry.is_object())
            .cloned()
            .collect(),
        _ => {
            return unreachable(
                &describe_side_failure(&connection, &pools, "list its pools", false),
                details,
            )
        }
    };
    details.push(detail("poolsVisible", entries.len()));
    // Remembered as the check before a command is: a command right after the look need not ask.
    let check = executor.check_read_token(&connection, &ca).await;
    READ_TOKEN_CHECKS
        .lock()
        .insert(read_token_key(&connection), check.clone());
    if let Some(user) = check
        .role
        .as_ref()
        .and_then(|role| role.user_name.as_deref())
    {
        details.push(detail("readTokenUser", user));
    }
    details.push(detail("readTokenReadOnly", check.problem.is_none()));
    if let Some(problem) = &check.problem {
        return unreachable(problem, details);
    }
    let pool_id = config.resource_identifier.trim().to_lowercase();
    let pool = entries.iter().find(|entry| {
        entry
            .str_of("uuid")
            .is_some_and(|uuid| uuid.to_lowercase() == pool_id)
    });
    if !pool_id.is_empty() && pool.is_none() {
        return unreachable(
            &format!(
                "Xen Orchestra at {} shows {XO_READ_TOKEN_ENV} no pool {pool_id}: check {XCP_NG_POOL_ID_ENV} (the pool's UUID, on its Settings in OneUptime) and that the token's user may read that pool.",
                connection.endpoint
            ),
            details,
        );
    }
    let mut tool_version: Option<String> = None;
    if let Some(pool) = pool {
        details.push(detail("poolId", pool_id.as_str()));
        if let Some(name) = pool.str_of("name_label") {
            details.push(detail("poolName", name));
        }
        if let Some(XoJson::Bool(enabled)) = pool.get("HA_enabled") {
            details.push(detail("haEnabled", *enabled));
        }
        if let Some(master) = pool.str_of("master").filter(|master| is_uuid(master)) {
            // The version is a courtesy: the pool answered.
            if let Ok(host) = read(build_xo_request_path(&format!("/hosts/{master}"), &[])).await {
                if let Some(json) = host
                    .json
                    .as_ref()
                    .filter(|json| host.response.status_code == 200 && json.is_object())
                {
                    if let Some(version) =
                        json.str_of("version").filter(|version| !version.is_empty())
                    {
                        let brand = json
                            .str_of("productBrand")
                            .filter(|brand| !brand.is_empty())
                            .unwrap_or("XCP-ng");
                        tool_version = Some(format!("{brand} {version}"));
                    }
                    if let Some(name) = json.str_of("name_label") {
                        details.push(detail("poolMaster", name));
                    }
                }
            }
        }
    }
    // The token for changes: writeCredentialWorks is false only when Xen Orchestra answered and
    // the token cannot make a change, and writeCredentialProblem says why (the AI agent page
    // shows it). A read token in its place is the agent's own refusal to write already.
    if let Some(write_token) = &connection.write_token {
        if *write_token == connection.read_token {
            details.push(detail(
                "writeTokenRole",
                "the read token, so Xen Orchestra refuses every change made with it",
            ));
        } else {
            match executor
                .read_token_role(&connection, &ca, write_token, XO_WRITE_TOKEN_ENV)
                .await
            {
                Err(problem) => {
                    let said = redact_text(&problem.problem);
                    let said = ou_resource_policy::core::utf16_prefix(&said, 500);
                    details.push(detail(
                        "writeTokenRole",
                        ou_resource_policy::core::utf16_prefix(said, 200),
                    ));
                    if problem.answered {
                        details.push(detail("writeCredentialWorks", false));
                        details.push(detail("writeCredentialProblem", said));
                    }
                }
                Ok(role) => {
                    if let Some(user) = &role.user_name {
                        details.push(detail("writeTokenUser", user.as_str()));
                    }
                    let shown = if role.is_administrator {
                        "administrator, so Xen Orchestra would not refuse a change outside what fixes need".to_string()
                    } else if !role.changes.is_empty() {
                        format!("may {}", describe_changes(&role.changes))
                    } else {
                        "read only, so Xen Orchestra refuses every change made with it".to_string()
                    };
                    details.push(detail("writeTokenRole", shown));
                    details.push(detail(
                        "writeCredentialWorks",
                        role.is_administrator || !role.changes.is_empty(),
                    ));
                    if !role.is_administrator && role.changes.is_empty() {
                        details.push(detail(
                            "writeCredentialProblem",
                            format!(
                                "{XO_WRITE_TOKEN_ENV} belongs to a user{} whose roles allow no change, so Xen Orchestra refuses every fix made with it. Give that user a role with the privileges fixes use (the XCP-ng Agent's README lists them), or set {XO_WRITE_TOKEN_ENV} to a token of a user who has one.",
                                role.user_name
                                    .as_deref()
                                    .map_or_else(String::new, |name| format!(" ({name})"))
                            ),
                        ));
                    }
                    if role.is_administrator {
                        tracing::warn!(
                            "{XO_WRITE_TOKEN_ENV} belongs to a Xen Orchestra administrator, so Xen Orchestra would not refuse a change outside what fixes need. Give it a user holding a role with only the privileges fixes use (the XCP-ng Agent's README lists them)."
                        );
                    }
                }
            }
        }
    }
    RawProbe {
        tool_version,
        reachable: true,
        reach_error: None,
        details,
        protected_targets: Vec::new(),
    }
}

/// One of the posture's facts.
fn detail(key: &str, value: impl Into<Value>) -> (String, Value) {
    (key.to_string(), value.into())
}

/// The pool this agent serves, asked of Xen Orchestra until it answers (Node's agent asked again,
/// less and less often): `None` when the agent shuts down first.
pub async fn await_pool_id(
    config: &ResourceAiConfig,
    env: &EnvSource,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
) -> Option<String> {
    let mut wait = IDENTITY_RETRY_INITIAL;
    let mut attempts: u32 = 1;
    loop {
        match resolve_pool_id(config, env).await {
            Ok(pool) => {
                tracing::info!(
                    "{XCP_NG_POOL_ID_ENV} is not set; serving the XCP-ng pool \"{pool}\", the one Xen Orchestra shows {XO_READ_TOKEN_ENV} (after {attempts} attempts)."
                );
                return Some(pool);
            }
            Err(problem) => {
                tracing::warn!(
                    error = %problem,
                    "{XCP_NG_POOL_ID_ENV} is not set, and the agent could not ask Xen Orchestra which pool it serves. It asks again, less and less often, until it can."
                );
            }
        }
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    return None;
                }
            }
        }
        if *shutdown.borrow() {
            return None;
        }
        attempts += 1;
        wait = (wait * 2).min(IDENTITY_RETRY_MAX);
    }
}
