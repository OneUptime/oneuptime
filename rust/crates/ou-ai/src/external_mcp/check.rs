//! Test connection (Node's `ExternalMcpServerCheck` and `ExternalMcpServerConnection`): the
//! server is connected to as an investigation would connect to it - directly, or through the
//! Runner its settings name - its tools are listed, and what the test found is told in Node's
//! words and kept on the server's row.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use ou_config::{ConfigWarning, EnvSource};
use ou_http_kit::ProxyConfig;
use serde::{Serialize, Serializer};
use serde_json::{json, Map, Value};

use super::client::{
    redact_with, ClientInfo, ClientSettings, DirectClient, McpServerHandshake, McpTransport,
};
use super::egress::McpEgress;
use super::error::{FailureKind, McpError};
use super::js_json::JsJson;
use super::limits::{McpTimeouts, MAX_EXTERNAL_MCP_RESPONSE_BYTES};
use super::runner_proxy::{
    extract_runner_proxy_config, ExtractedProxyConfig, ProxyClient, ProxyTransportMode,
    RunnerProxyConfig,
};
use super::settings::{js_trim, read_headers, ExternalMcpServerAuthType};
use super::sign_in::{token_cache_key, OAuthClient, SignIn, SignInSettings};
use super::store::{ExternalMcpServerStore, StoredMcpServer};
use super::tool::{count_read_only_tools, to_stored_tools, McpToolList};

/// The name OneUptime gives itself to a server (`MCP_CLIENT_NAME`).
pub const MCP_CLIENT_NAME: &str = "oneuptime-ai";
/// The product's name in the client's title (`ProductBrandingText.getProductName`).
const PRODUCT_NAME: &str = "OneUptime";
/// The client's version when the server's is unknown (`getClientVersion`).
const FALLBACK_CLIENT_VERSION: &str = "1.0.0";

/// The environment's names an outbound proxy is read from (`OutboundProxy`).
const PROXY_ENVIRONMENT: [&str; 18] = [
    "http_proxy",
    "HTTP_PROXY",
    "https_proxy",
    "HTTPS_PROXY",
    "all_proxy",
    "ALL_PROXY",
    "no_proxy",
    "NO_PROXY",
    "SERVER_APP_HOSTNAME",
    "SERVER_HOME_HOSTNAME",
    "DATABASE_HOST",
    "DATABASE_DIRECT_HOST",
    "DATABASE_READ_REPLICA_HOST",
    "CLICKHOUSE_HOST",
    "CLICKHOUSE_READ_HOST",
    "VALKEY_HOST",
    "REDIS_HOST",
    "KUBERNETES_CLUSTER_DOMAIN",
];

/// What a connection to a project's MCP server is made with: the deployment's timeouts, its
/// egress settings, and OneUptime's version.
#[derive(Debug, Clone, Default)]
pub struct ExternalMcpSettings {
    /// `EXTERNAL_MCP_CONNECT_TIMEOUT_MS` and the others.
    pub timeouts: McpTimeouts,
    /// Where requests may go.
    pub egress: McpEgress,
    /// `APP_VERSION`, as the environment gives it.
    pub app_version: Option<String>,
}

impl ExternalMcpSettings {
    /// The settings `env` gives: its timeouts, whether private addresses are refused
    /// (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, or OneUptime Cloud's `BILLING_ENABLED`), its
    /// outbound proxy, and its version. Host names are looked up with the system's resolver.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        let billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, warnings);
        let block_private = billing_enabled
            || env.parse_switch(
                "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
                false,
                false,
                warnings,
            );
        let proxy_environment: BTreeMap<String, String> = PROXY_ENVIRONMENT
            .iter()
            .filter_map(|name| {
                env.get(name)
                    .map(|value| (name.to_string(), value.to_string()))
            })
            .collect();
        Self {
            timeouts: McpTimeouts::from_env(env),
            egress: McpEgress {
                block_private,
                proxies: ProxyConfig::from_map(&proxy_environment),
                ..McpEgress::default()
            },
            app_version: env.get("APP_VERSION").map(str::to_string),
        }
    }

    /// `OutboundUserAgent.sanitizeVersion(AppVersion)`.
    fn sanitized_version(&self) -> String {
        sanitize_version(self.app_version.as_deref())
    }

    /// `OutboundUserAgent.get()`.
    pub fn user_agent(&self) -> String {
        match self.sanitized_version() {
            version if version.is_empty() => "OneUptime (+https://oneuptime.com)".to_string(),
            version => format!("OneUptime/{version} (+https://oneuptime.com)"),
        }
    }

    /// Who OneUptime says it is to a server.
    pub fn client_info(&self) -> ClientInfo {
        let version = match self.sanitized_version() {
            version if version.is_empty() => FALLBACK_CLIENT_VERSION.to_string(),
            version => version,
        };
        ClientInfo {
            name: MCP_CLIENT_NAME.to_string(),
            version,
            title: Some(format!("{PRODUCT_NAME} AI")),
        }
    }
}

/// `OutboundUserAgent.sanitizeVersion`: the version trimmed, without characters a header
/// does not take, at most 64 long; nothing for an unknown one.
fn sanitize_version(version: Option<&str>) -> String {
    let trimmed = js_trim(version.unwrap_or(""));
    if trimmed.is_empty() || trimmed.to_lowercase() == "unknown" {
        return String::new();
    }
    trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
        .take(64)
        .collect()
}

/// What Test connection found (`ExternalMcpServerConnectionCheck`), in the shape the
/// Dashboard reads.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalMcpServerConnectionCheck {
    /// Whether the server answered as an MCP server and listed its tools.
    pub is_connected: bool,
    /// What happened, in a sentence.
    pub message: String,
    /// Why it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_kind: Option<FailureKind>,
    /// How the session reached the server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<McpTransport>,
    /// The server's title, or its name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    /// Its version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    /// The MCP revision it speaks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<String>,
    /// Its tools, as the row keeps them.
    pub tools: Vec<Value>,
    /// How many tools past the most OneUptime keeps were left out.
    pub tools_left_out: usize,
    /// How long the test took.
    pub duration_in_ms: u64,
}

impl Serialize for FailureKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl Serialize for McpTransport {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// `ExternalMcpServerCheck.describeConnected`.
pub fn describe_connected(handshake: &McpServerHandshake, tools: &[Value]) -> String {
    let server = handshake
        .server_name
        .as_ref()
        .map(|name| format!("\"{name}\""))
        .unwrap_or_else(|| "the server".to_string());
    let transport = match handshake.proxy_transport_mode {
        Some(ProxyTransportMode::Stdio) => "Runner stdio proxy",
        _ => handshake.transport.title(),
    };
    if tools.is_empty() {
        return format!("Connected to {server} over {transport}. It offers no tools.");
    }
    let read_only = count_read_only_tools(tools);
    format!(
        "Connected to {server} over {transport}. It offers {} {}, {read_only} of them only {}.",
        tools.len(),
        if tools.len() == 1 { "tool" } else { "tools" },
        if read_only == 1 { "reads" } else { "read" },
    )
}

/// The client of one connection: to the server itself, or through its Runner.
enum Client<'a> {
    Direct(Box<DirectClient<'a>>),
    Proxy(Box<ProxyClient<'a>>),
}

impl Client<'_> {
    async fn connect(&mut self) -> Result<McpServerHandshake, McpError> {
        match self {
            Self::Direct(client) => client.connect().await,
            Self::Proxy(client) => client.connect().await,
        }
    }

    async fn list_tools(&mut self) -> Result<McpToolList, McpError> {
        match self {
            Self::Direct(client) => client.list_tools().await,
            Self::Proxy(client) => client.list_tools().await,
        }
    }

    async fn call_tool(
        &mut self,
        name: &str,
        arguments: JsJson,
        timeout_ms: u64,
    ) -> Result<JsJson, McpError> {
        match self {
            Self::Direct(client) => {
                client
                    .call_tool(name, arguments, Duration::from_millis(timeout_ms))
                    .await
            }
            Self::Proxy(client) => client.call_tool(name, arguments, timeout_ms).await,
        }
    }

    async fn close(&mut self) {
        match self {
            Self::Direct(client) => client.close().await,
            Self::Proxy(client) => client.close(),
        }
    }
}

/// What every client of a connection is made from (`fromServer`'s `createClient`).
struct Parts<'a> {
    store: &'a dyn ExternalMcpServerStore,
    egress: &'a McpEgress,
    sign_in: &'a SignIn,
    server: &'a StoredMcpServer,
    proxy: Option<RunnerProxyConfig>,
    client_info: ClientInfo,
    user_agent: String,
    timeouts: McpTimeouts,
}

impl<'a> Parts<'a> {
    fn url(&self) -> String {
        js_trim(self.server.url.as_deref().unwrap_or("")).to_string()
    }

    /// `createClient`.
    fn create_client(&self) -> Result<Client<'a>, McpError> {
        let Some(config) = &self.proxy else {
            return Ok(Client::Direct(Box::new(DirectClient::new(
                ClientSettings {
                    url: self.url(),
                    egress: self.egress,
                    sign_in: self.sign_in,
                    user_agent: self.user_agent.clone(),
                    client_info: self.client_info.clone(),
                    connect_timeout: self.timeouts.connect(),
                    list_timeout: self.timeouts.list(),
                    max_bytes: MAX_EXTERNAL_MCP_RESPONSE_BYTES,
                },
            ))));
        };
        let Some(project_id) = self.server.project_id else {
            return Err(McpError::new(
                FailureKind::Other,
                "An MCP server configured with a Runner proxy must belong to a project.",
            ));
        };
        Ok(Client::Proxy(Box::new(ProxyClient {
            store: self.store,
            project_id,
            server_id: self.server.id.to_string(),
            server_is_enabled: self.server.is_enabled,
            url: self.url(),
            config: config.clone(),
            client_info: self.client_info.clone(),
            user_agent: self.user_agent.clone(),
            secrets: self.sign_in.secret_values(),
            connect_timeout_ms: self.timeouts.connect_ms,
            list_timeout_ms: self.timeouts.list_ms,
            handshake: None,
            is_closed: false,
        })))
    }
}

/// Node's `ExternalMcpServerConnection`: a client of the server, made again once with a new
/// token when the server refuses the sign-in of OAuth client credentials.
struct Connection<'a> {
    parts: Parts<'a>,
    client: Client<'a>,
}

impl Connection<'_> {
    /// Whether a failure is the refusal of an OAuth token, which a new token may cure.
    fn asks_for_new_token(&self, error: &McpError) -> bool {
        self.parts.sign_in.asks_for_token() && error.kind == FailureKind::SignInRefused
    }

    /// The held token forgotten and a new client made (`withFreshTokenOnRefusal`).
    async fn start_again(&mut self) -> Result<(), McpError> {
        self.parts.sign_in.forget_access_token();
        self.client.close().await;
        self.client = self.parts.create_client()?;
        Ok(())
    }

    async fn connect(&mut self) -> Result<McpServerHandshake, McpError> {
        match self.client.connect().await {
            Err(error) if self.asks_for_new_token(&error) => {
                self.start_again().await?;
                self.client.connect().await
            }
            outcome => outcome,
        }
    }

    async fn list_tools(&mut self) -> Result<McpToolList, McpError> {
        match self.client.list_tools().await {
            Err(error) if self.asks_for_new_token(&error) => {
                self.start_again().await?;
                self.client.list_tools().await
            }
            outcome => outcome,
        }
    }

    async fn call_tool(
        &mut self,
        name: &str,
        arguments: &JsJson,
        timeout_ms: u64,
    ) -> Result<JsJson, McpError> {
        match self
            .client
            .call_tool(name, arguments.clone(), timeout_ms)
            .await
        {
            Err(error) if self.asks_for_new_token(&error) => {
                self.start_again().await?;
                self.client
                    .call_tool(name, arguments.clone(), timeout_ms)
                    .await
            }
            outcome => outcome,
        }
    }

    /// `redact`, of at most `max_chars`.
    fn redact(&self, text: &str, max_chars: usize) -> String {
        match &self.client {
            Client::Direct(_) => redact_with(text, &self.parts.sign_in.secret_values(), max_chars),
            Client::Proxy(client) => client.redact(text, max_chars),
        }
    }
}

/// How much of a failure's words are kept.
const MAX_FAILURE_CHARS: usize = 1_000;

/// What a session is opened for.
enum Work<'w> {
    Tools,
    Call {
        name: &'w str,
        arguments: &'w JsJson,
        timeout_ms: u64,
    },
}

/// What a session came to.
enum Outcome {
    Tools(McpToolList),
    Called {
        result: JsJson,
        secrets: Vec<String>,
    },
}

/// One session with `server`, for one piece of work, closed whatever came of it; a failure in
/// words without the server's secrets.
async fn session(
    store: &dyn ExternalMcpServerStore,
    server: &StoredMcpServer,
    settings: &ExternalMcpSettings,
    work: Work<'_>,
) -> Result<Outcome, String> {
    let proxy = match extract_runner_proxy_config(server.headers.as_ref()) {
        ExtractedProxyConfig::None => None,
        ExtractedProxyConfig::Valid(config) => Some(config),
        ExtractedProxyConfig::Invalid(error) => {
            return Err(format!(
                "Invalid Runner proxy configuration on MCP server: {error}"
            ))
        }
    };
    let sign_in_settings = sign_in_settings(server);
    let cache_key = token_cache_key(&server.id.to_string(), sign_in_settings.oauth.as_ref());
    let sign_in = SignIn::new(sign_in_settings, cache_key, settings.timeouts.connect());
    let parts = Parts {
        store,
        egress: &settings.egress,
        sign_in: &sign_in,
        server,
        proxy,
        client_info: settings.client_info(),
        user_agent: settings.user_agent(),
        timeouts: settings.timeouts,
    };
    let client = parts.create_client().map_err(|error| error.message)?;
    let mut connection = Connection { parts, client };
    let outcome = match work {
        Work::Tools => connection.list_tools().await.map(Outcome::Tools),
        Work::Call {
            name,
            arguments,
            timeout_ms,
        } => connection
            .call_tool(name, arguments, timeout_ms)
            .await
            .map(|result| Outcome::Called {
                result,
                secrets: sign_in.secret_values(),
            }),
    };
    let outcome = outcome.map_err(|failure| connection.redact(&failure.message, MAX_FAILURE_CHARS));
    connection.client.close().await;
    outcome
}

/// The tools `server` offers now.
pub(crate) async fn read_tools(
    store: &dyn ExternalMcpServerStore,
    server: &StoredMcpServer,
    settings: &ExternalMcpSettings,
) -> Result<McpToolList, String> {
    match session(store, server, settings, Work::Tools).await? {
        Outcome::Tools(tools) => Ok(tools),
        Outcome::Called { .. } => Err("The server was asked for its tools.".to_string()),
    }
}

/// What `server` answers to a call of its tool `name`, and the values of its sign-in that are
/// to be kept out of it.
pub(crate) async fn call_tool(
    store: &dyn ExternalMcpServerStore,
    server: &StoredMcpServer,
    settings: &ExternalMcpSettings,
    name: &str,
    arguments: &JsJson,
    timeout_ms: u64,
) -> Result<(JsJson, Vec<String>), String> {
    let work = Work::Call {
        name,
        arguments,
        timeout_ms,
    };
    match session(store, server, settings, work).await? {
        Outcome::Called { result, secrets } => Ok((result, secrets)),
        Outcome::Tools(_) => Err("The server was asked to run a tool.".to_string()),
    }
}

/// The sign-in a server's settings describe (`fromServer`'s `McpSignInSettings`).
fn sign_in_settings(server: &StoredMcpServer) -> SignInSettings {
    let auth_type = ExternalMcpServerAuthType::read(server.auth_type.as_ref());
    let text = |value: &Option<String>| value.clone().unwrap_or_default();
    let present = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
    SignInSettings {
        auth_type,
        bearer_token: present(&server.bearer_token),
        headers: read_headers(server.headers.as_ref()),
        oauth: (auth_type == ExternalMcpServerAuthType::OAuthClientCredentials).then(|| {
            OAuthClient {
                token_url: text(&server.oauth_token_url),
                client_id: text(&server.oauth_client_id),
                client_secret: text(&server.oauth_client_secret),
                scope: present(&server.oauth_scope),
                audience: present(&server.oauth_audience),
            }
        }),
    }
}

/// `ExternalMcpServerCheck.run`: `server` connected to and its tools listed, as a test - a
/// failure is told in the check, never as an error. Only settings OneUptime cannot read at all
/// (a Runner proxy configured wrong) fail before anything is tried, as an error.
pub async fn run_connection_check(
    store: &dyn ExternalMcpServerStore,
    server: &StoredMcpServer,
    settings: &ExternalMcpSettings,
) -> Result<ExternalMcpServerConnectionCheck, McpError> {
    let started = Instant::now();
    let proxy = match extract_runner_proxy_config(server.headers.as_ref()) {
        ExtractedProxyConfig::None => None,
        ExtractedProxyConfig::Valid(config) => Some(config),
        ExtractedProxyConfig::Invalid(error) => {
            return Err(McpError::new(
                FailureKind::Other,
                format!("Invalid Runner proxy configuration on MCP server: {error}"),
            ))
        }
    };
    let sign_in_settings = sign_in_settings(server);
    let cache_key = token_cache_key(&server.id.to_string(), sign_in_settings.oauth.as_ref());
    let sign_in = SignIn::new(sign_in_settings, cache_key, settings.timeouts.connect());
    let parts = Parts {
        store,
        egress: &settings.egress,
        sign_in: &sign_in,
        server,
        proxy,
        client_info: settings.client_info(),
        user_agent: settings.user_agent(),
        timeouts: settings.timeouts,
    };
    let client = parts.create_client()?;
    let mut connection = Connection { parts, client };
    let outcome = async {
        let handshake = connection.connect().await?;
        let list = connection.list_tools().await?;
        Ok::<_, McpError>((handshake, list))
    }
    .await;
    let duration_in_ms =
        |started: Instant| u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let check = match outcome {
        Ok((handshake, list)) => {
            let tools = to_stored_tools(&list.tools);
            ExternalMcpServerConnectionCheck {
                is_connected: true,
                message: describe_connected(&handshake, &tools),
                failure_kind: None,
                transport: Some(handshake.transport),
                server_name: handshake.server_title.or(handshake.server_name),
                server_version: handshake.server_version,
                protocol_version: Some(handshake.protocol_version),
                tools,
                tools_left_out: list.left_out,
                duration_in_ms: duration_in_ms(started),
            }
        }
        Err(failure) => ExternalMcpServerConnectionCheck {
            is_connected: false,
            message: connection.redact(&failure.message, MAX_FAILURE_CHARS),
            failure_kind: Some(failure.kind),
            transport: None,
            server_name: None,
            server_version: None,
            protocol_version: None,
            tools: Vec::new(),
            tools_left_out: 0,
            duration_in_ms: duration_in_ms(started),
        },
    };
    connection.client.close().await;
    Ok(check)
}

/// `ExternalMcpServerCheck.recordConnection`'s data: when it was checked, and what was found -
/// on success the server's transport, name, version, revision and tools, and no error; on
/// failure the error alone.
pub fn recorded_connection(check: &ExternalMcpServerConnectionCheck) -> Map<String, Value> {
    let now = Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true));
    let text = |value: &Option<String>| match value.as_deref() {
        Some(text) if !text.is_empty() => Value::String(text.to_string()),
        _ => Value::Null,
    };
    let mut data = Map::new();
    data.insert("lastCheckedAt".to_string(), now.clone());
    if !check.is_connected {
        data.insert("lastError".to_string(), json!(check.message));
        return data;
    }
    data.insert("lastConnectedAt".to_string(), now);
    data.insert("lastError".to_string(), Value::Null);
    data.insert(
        "transport".to_string(),
        check
            .transport
            .map(|transport| json!(transport.as_str()))
            .unwrap_or(Value::Null),
    );
    data.insert("serverName".to_string(), text(&check.server_name));
    data.insert("serverVersion".to_string(), text(&check.server_version));
    data.insert("protocolVersion".to_string(), text(&check.protocol_version));
    data.insert("tools".to_string(), Value::Array(check.tools.clone()));
    data
}

/// `ExternalMcpServerCheck.recordConnection`: what the test found kept on the server's row, as
/// OneUptime; a failure to keep it is logged, not told.
pub async fn record_connection(
    store: &dyn ExternalMcpServerStore,
    server: &StoredMcpServer,
    check: &ExternalMcpServerConnectionCheck,
) {
    if let Err(error) = store
        .record_connection(server.id, recorded_connection(check))
        .await
    {
        tracing::error!(
            "External MCP server {}: could not record its connection check: {error}",
            server.id
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_is_sanitized_as_outbound_user_agent_does() {
        assert_eq!(sanitize_version(Some(" 18.8.0 ")), "18.8.0");
        assert_eq!(sanitize_version(Some("Unknown")), "");
        assert_eq!(sanitize_version(None), "");
        assert_eq!(sanitize_version(Some("1.0 (beta)/x")), "1.0betax");
        let settings = ExternalMcpSettings::default();
        assert_eq!(settings.user_agent(), "OneUptime (+https://oneuptime.com)");
        assert_eq!(settings.client_info().version, "1.0.0");
    }

    #[test]
    fn secrets_are_redacted_in_order_then_the_text_is_cut() {
        let secrets = vec!["abc".to_string(), "secret-token".to_string()];
        assert_eq!(
            redact_with("abc secret-token", &secrets, 1000),
            "abc [redacted]"
        );
        assert_eq!(redact_with("abcdef", &[], 4), "abc…");
    }
}

#[cfg(test)]
#[path = "check_tests.rs"]
mod coverage_tests;
