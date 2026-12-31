//! Shared MCP HTTP+SSE client (Node's `McpClient`, `GuardedMcpHttpTransport`, `McpSignIn`,
//! `McpSseParser`) used by both the server (`ou-ai`) and the Runner (`ou-runbook::mcp_proxy`).
//!
//! What differs on purpose stays outside [`McpHttpClient`]:
//! - The server keeps a session open across `connect`, `list_tools`, and `call_tool` calls with
//!   its own DNS resolver and `"MCP server"` egress label.
//! - The Runner executes one [`ProxyRequest`] per job with its environment's allowlist, proxy
//!   settings, trust roots, and `"Private MCP server"` egress label via [`run`].

pub mod client;
pub mod egress;
pub mod error;
pub mod oauth;
pub mod sse;
pub mod validation;

pub use client::{
    build_initialize_params, merge_headers, read_handshake, redact_with, McpClientInfo,
    McpHandshake, McpHttpClient, McpHttpClientSettings, McpSignIn, McpTransport,
};
pub use egress::{
    connection_failure, resolve_reqwest_proxy, Answer, McpDnsLookup, McpEgress, SystemMcpDnsLookup,
    RUNNER_TARGET_LABEL, SERVER_TARGET_LABEL,
};
pub use error::{kilobytes, FailureKind, McpError, JSON_RPC_METHOD_NOT_FOUND};
pub use oauth::{OAuthClient, OAuthTokenClient};
pub use sse::SseParser;
pub use validation::{
    has_control_characters, is_blocked_metadata_hostname, is_blocked_stdio_env_name,
    validate_stdio_command, MAX_STDIO_ARGS, MAX_STDIO_ARG_CHARS, MAX_STDIO_COMMAND_CHARS,
    MAX_STDIO_ENV_ENTRIES, MAX_STDIO_ENV_KEY_CHARS, MAX_STDIO_ENV_VALUE_CHARS,
    MAX_STDIO_WORKDIR_CHARS,
};

use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_config::settings_list::is_switch_on;
use ou_http_kit::ProxyConfig;
use parking_lot::Mutex;

use crate::js_json::{self, JsJson};
use crate::kubectl_policy::js_trim;
use crate::mcp_proxy::{self, Credentials, HttpTarget, Operation, ProxyContext, ProxyRequest};

/// The MCP revision OneUptime asks for (`MCP_CLIENT_PROTOCOL_VERSION`).
pub const CLIENT_PROTOCOL_VERSION: &str = "2025-11-25";
/// What the Runner says it is when the call names nothing.
const DEFAULT_USER_AGENT: &str = "OneUptime-Runner-MCP-Proxy/1.0";
/// What a request takes for an answer.
pub(super) const ACCEPT: &str = "application/json, text/event-stream";
/// How long ending a session, or answering a server's own request, may take before it is left
/// to the server.
pub(super) const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// How much of an error answer is read to say what the server said.
pub(super) const MAX_ERROR_EXCERPT_CHARS: usize = 300;
/// How much of an event stream OneUptime reads.
pub(super) const MAX_SSE_STREAM_BYTES: usize = 64 * 1024 * 1024;
/// How much of a closing or reply answer OneUptime reads.
pub(super) const MAX_SMALL_ANSWER_BYTES: usize = 1024;
/// What a secret is replaced with in a client's message.
pub(super) const CLIENT_REDACTED: &str = "[redacted]";
/// How deep a JSON-RPC message is parsed.
pub const MAX_ANSWER_DEPTH: usize = 1_000;

/// Builds the Runner's [`McpEgress`] from `target` and `context`.
fn runner_egress(target: &HttpTarget, context: &ProxyContext<'_>) -> McpEgress {
    let is_on = |name: &str| is_switch_on(name, context.base_env.get(name).map(String::as_str));
    let deployment_blocks_private =
        is_on("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES") || is_on("BILLING_ENABLED");
    McpEgress {
        target_label: RUNNER_TARGET_LABEL,
        block_private: !target.allow_private_network,
        include_detail: !deployment_blocks_private,
        allowlist: context.egress_allowlist.to_vec(),
        proxies: ProxyConfig::from_map(context.base_env),
        trust_roots: context.trust_roots.clone(),
        dns: Arc::new(SystemMcpDnsLookup),
    }
}

/// Sign-in adapter for a single Runner proxy call: sends static headers and, when OAuth client
/// credentials are configured, replaces any `Authorization` header (case-insensitively) with the
/// acquired Bearer token and records it for envelope redaction.
struct ProxySignIn {
    headers: Vec<(String, String)>,
    oauth: Option<OAuthTokenClient>,
    timeout: Duration,
    secrets: Mutex<Vec<String>>,
}

#[async_trait]
impl McpSignIn for ProxySignIn {
    fn asks_for_token(&self) -> bool {
        self.oauth.is_some()
    }

    async fn headers(&self, egress: &McpEgress) -> Result<Vec<(String, String)>, McpError> {
        let mut headers = self.headers.clone();
        if let Some(oauth) = &self.oauth {
            let token = oauth.access_token(egress, self.timeout).await?;
            {
                let mut secrets = self.secrets.lock();
                if !secrets.contains(&token) {
                    secrets.push(token.clone());
                }
            }
            headers.push(("Authorization".to_string(), format!("Bearer {token}")));
        }
        Ok(headers)
    }

    fn secret_values(&self) -> Vec<String> {
        self.secrets.lock().clone()
    }
}

fn oauth_cache_key(server_id: &str, oauth: &mcp_proxy::OAuthClient) -> String {
    let mut hasher = Sha256::new();
    for field in [
        server_id,
        oauth.token_url.as_str(),
        oauth.client_id.as_str(),
        oauth.client_secret.as_str(),
        oauth.scope.as_deref().unwrap_or(""),
        oauth.audience.as_deref().unwrap_or(""),
    ] {
        hasher.update((field.len() as u64).to_be_bytes());
        hasher.update(field.as_bytes());
    }
    format!("runner-mcp-proxy:{:x}", hasher.finalize())
}

/// Runs one proxied `request` against the HTTP MCP server `target` (Streamable HTTP with
/// fallback to legacy HTTP+SSE), signing in with `credentials`, within `timeout_ms`. Any access
/// token acquired via OAuth is appended to `secrets` for envelope redaction.
pub(crate) async fn run(
    request: &ProxyRequest,
    target: &HttpTarget,
    credentials: &Credentials,
    secrets: &mut Vec<String>,
    timeout_ms: u64,
    context: &ProxyContext<'_>,
) -> Result<(JsJson, &'static str), McpError> {
    let timeout = Duration::from_millis(timeout_ms);
    let egress = runner_egress(target, context);
    let sign_in = ProxySignIn {
        headers: credentials.headers.clone(),
        oauth: credentials.oauth.as_ref().map(|oauth| {
            OAuthTokenClient::new(
                OAuthClient {
                    token_url: oauth.token_url.to_string(),
                    client_id: oauth.client_id.clone(),
                    client_secret: oauth.client_secret.clone(),
                    scope: oauth.scope.clone(),
                    audience: oauth.audience.clone(),
                },
                oauth_cache_key(&request.server_id, oauth),
            )
        }),
        timeout,
        secrets: Mutex::new(secrets.clone()),
    };
    let mut client = McpHttpClient::new(McpHttpClientSettings {
        url: target.url.to_string(),
        egress,
        sign_in: &sign_in,
        user_agent: request
            .user_agent
            .clone()
            .unwrap_or_else(|| DEFAULT_USER_AGENT.to_string()),
        initialize_params: request.initialize_params(),
        connect_timeout: timeout,
        max_bytes: request.max_response_bytes,
    });
    let outcome = operate(&mut client, request, timeout).await;
    client.close().await;
    for secret in sign_in.secrets.into_inner() {
        if !secrets.contains(&secret) {
            secrets.push(secret);
        }
    }
    outcome
}

async fn operate(
    client: &mut McpHttpClient<'_>,
    request: &ProxyRequest,
    timeout: Duration,
) -> Result<(JsJson, &'static str), McpError> {
    let handshake = client.connect().await?;
    let transport = handshake.transport.as_str();
    let value = match request.operation {
        Operation::Initialize => Ok(handshake.to_json()),
        Operation::Ping => {
            client
                .request("ping", JsJson::Object(Vec::new()), timeout)
                .await?;
            Ok(JsJson::Object(Vec::new()))
        }
        Operation::ListTools => {
            let empty = || JsJson::Object(vec![("tools".to_string(), JsJson::Array(Vec::new()))]);
            if !handshake.offers_tools {
                return Ok((empty(), transport));
            }
            let params = request
                .cursor()
                .map(|cursor| vec![("cursor".to_string(), JsJson::String(cursor))])
                .unwrap_or_default();
            let result = client
                .request("tools/list", JsJson::Object(params), timeout)
                .await?;
            let tools = match field(&result, "tools") {
                Some(JsJson::Array(tools)) => tools
                    .iter()
                    .filter(|tool| matches!(tool, JsJson::Object(_)))
                    .cloned()
                    .collect(),
                _ => Vec::new(),
            };
            let mut page = vec![("tools".to_string(), JsJson::Array(tools))];
            if let Some(cursor) = read_text(field(&result, "nextCursor")) {
                page.push(("nextCursor".to_string(), JsJson::String(cursor)));
            }
            mcp_proxy::kept_answer(JsJson::Object(page))
        }
        Operation::CallTool => {
            let result = client
                .request("tools/call", request.call_params(), timeout)
                .await?;
            match result {
                JsJson::Object(_) => mcp_proxy::kept_answer(result),
                _ => Ok(JsJson::Object(Vec::new())),
            }
        }
    }?;
    let final_transport = client
        .handshake()
        .map(|h| h.transport.as_str())
        .unwrap_or(transport);
    Ok((value, final_transport))
}

/// A field of a JSON object.
pub(super) fn field<'v>(value: &'v JsJson, name: &str) -> Option<&'v JsJson> {
    match value {
        JsJson::Object(entries) => entries
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, item)| item),
        _ => None,
    }
}

/// `readText`: a field's trimmed text, when it is text that is not blank.
pub(super) fn read_text(value: Option<&JsJson>) -> Option<String> {
    match value {
        Some(JsJson::String(text)) if !js_trim(text).is_empty() => Some(js_trim(text).to_string()),
        _ => None,
    }
}

/// Node's `readMessages`: the JSON-RPC messages `text` holds.
pub(super) fn read_messages(text: &str) -> Result<Vec<JsJson>, McpError> {
    let parsed = js_json::parse(text, MAX_ANSWER_DEPTH).ok_or_else(|| {
        McpError::new(
            FailureKind::NotAnMcpServer,
            "The server sent a message that is not JSON.",
        )
    })?;
    let messages = match parsed {
        JsJson::Array(items) => items,
        other => vec![other],
    };
    Ok(messages
        .into_iter()
        .filter(|message| matches!(message, JsJson::Object(_)))
        .collect())
}

/// The failure of a request the server did not answer in time.
pub(super) fn timed_out() -> McpError {
    McpError::new(FailureKind::TimedOut, "The server did not answer in time.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use axum::Router;
    use ou_http_kit::{AllowlistEntry, TrustRoots};
    use std::collections::BTreeMap;
    use std::path::Path;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn oauth_bearer_header_replaces_authorization_headers_case_insensitively(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new().route(
            "/token",
            post(|| async { r#"{"access_token":"oauth-token-direct-123","expires_in":300}"# }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base_env = BTreeMap::new();
        let allowlist: Vec<AllowlistEntry> = ["127.0.0.1"]
            .into_iter()
            .filter_map(AllowlistEntry::parse)
            .collect();
        let trust_roots = TrustRoots::of_process();
        let context = ProxyContext {
            base_env: &base_env,
            own_credentials: &[],
            stdio_allowlist: &[],
            temp_dir: Path::new("/tmp"),
            egress_allowlist: &allowlist,
            trust_roots: &trust_roots,
        };
        let target_url = url::Url::parse(&format!("http://127.0.0.1:{port}/mcp"))?;
        let target = HttpTarget {
            url: target_url.clone(),
            allow_private_network: true,
        };
        let egress = runner_egress(&target, &context);
        let sign_in = ProxySignIn {
            headers: vec![
                ("authorization".to_string(), "Bearer old-lower".to_string()),
                ("AuThOrIzAtIoN".to_string(), "Bearer old-mixed".to_string()),
                ("AUTHORIZATION".to_string(), "Bearer old-upper".to_string()),
                ("X-Trace-Id".to_string(), "trace-42".to_string()),
            ],
            oauth: Some(OAuthTokenClient::new(
                OAuthClient {
                    token_url: format!("http://127.0.0.1:{port}/token"),
                    client_id: "cid".to_string(),
                    client_secret: "csecret".to_string(),
                    scope: None,
                    audience: None,
                },
                format!("client-headers-test-{}", uuid::Uuid::new_v4()),
            )),
            timeout: Duration::from_secs(5),
            secrets: Mutex::new(Vec::new()),
        };
        let client = McpHttpClient::new(McpHttpClientSettings {
            url: target_url.to_string(),
            egress,
            sign_in: &sign_in,
            user_agent: "Test-UA/1.0".to_string(),
            initialize_params: JsJson::Object(Vec::new()),
            connect_timeout: Duration::from_secs(5),
            max_bytes: 64 * 1024,
        });

        let built = client
            .headers(vec![("Accept", "application/json".to_string())])
            .await
            .map_err(|err| err.message)?;
        drop(client);
        server.abort();

        let auth_headers: Vec<&(String, String)> = built
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .collect();
        assert_eq!(
            auth_headers,
            vec![&(
                "Authorization".to_string(),
                "Bearer oauth-token-direct-123".to_string()
            )]
        );
        assert!(built
            .iter()
            .any(|(name, value)| name == "X-Trace-Id" && value == "trace-42"));
        assert!(built
            .iter()
            .any(|(name, value)| name == "User-Agent" && value == "Test-UA/1.0"));
        assert!(built
            .iter()
            .any(|(name, value)| name == "Accept" && value == "application/json"));
        assert!(sign_in
            .secret_values()
            .iter()
            .any(|s| s == "oauth-token-direct-123"));
        Ok(())
    }
}
