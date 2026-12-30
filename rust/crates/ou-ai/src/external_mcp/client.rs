//! OneUptime's server-side client of a project's MCP server (Node's `McpClient`), built on the
//! shared [`ou_runbook::mcp_http::McpHttpClient`].
//!
//! What differs on purpose from the Runner stays here: a long-lived session held across
//! `connect`, paginated `list_tools` (`MAX_EXTERNAL_MCP_SERVER_TOOLS` /
//! `MAX_EXTERNAL_MCP_SERVER_TOOL_PAGES`), `call_tool`, and `close`, plus
//! [`ProxyTransportMode`] on [`McpServerHandshake`].

use std::time::Duration;

pub(crate) use ou_runbook::mcp_http::{
    build_initialize_params, redact_with, McpHandshake, McpHttpClient, McpHttpClientSettings,
    CLIENT_PROTOCOL_VERSION, MAX_ANSWER_DEPTH,
};
#[cfg(test)]
pub(crate) use ou_runbook::mcp_http::{merge_headers, read_handshake};
pub use ou_runbook::mcp_http::{McpClientInfo as ClientInfo, McpTransport};

use super::egress::McpEgress;
use super::error::{McpError, JSON_RPC_METHOD_NOT_FOUND};
use super::js_json::{field, JsJson};
use super::limits::{MAX_EXTERNAL_MCP_SERVER_TOOLS, MAX_EXTERNAL_MCP_SERVER_TOOL_PAGES};
use super::runner_proxy::ProxyTransportMode;
use super::sign_in::SignIn;
use super::tool::{read_mcp_tool_description, read_text, McpToolList};

/// What the server said it is (`McpServerHandshake`).
#[derive(Debug, Clone, PartialEq)]
pub struct McpServerHandshake {
    /// How the session reaches it.
    pub transport: McpTransport,
    /// How its Runner reaches it, when it is reached through one.
    pub proxy_transport_mode: Option<ProxyTransportMode>,
    /// The MCP revision it speaks.
    pub protocol_version: String,
    /// Whether it offers tools.
    pub offers_tools: bool,
    /// Its name.
    pub server_name: Option<String>,
    /// Its title.
    pub server_title: Option<String>,
    /// Its version.
    pub server_version: Option<String>,
    /// What it says of itself.
    pub instructions: Option<String>,
}

impl From<McpHandshake> for McpServerHandshake {
    fn from(handshake: McpHandshake) -> Self {
        Self {
            transport: handshake.transport,
            proxy_transport_mode: None,
            protocol_version: handshake.protocol_version,
            offers_tools: handshake.offers_tools,
            server_name: handshake.server_name,
            server_title: handshake.server_title,
            server_version: handshake.server_version,
            instructions: handshake.instructions,
        }
    }
}

/// What a [`DirectClient`] is made with.
pub(crate) struct ClientSettings<'a> {
    pub(crate) url: String,
    pub(crate) egress: &'a McpEgress,
    pub(crate) sign_in: &'a SignIn,
    pub(crate) user_agent: String,
    pub(crate) client_info: ClientInfo,
    pub(crate) connect_timeout: Duration,
    pub(crate) list_timeout: Duration,
    pub(crate) max_bytes: usize,
}

/// Node's `McpClient` of one server reached directly from the server process.
pub(crate) struct DirectClient<'a> {
    inner: McpHttpClient<'a>,
    list_timeout: Duration,
}

impl<'a> DirectClient<'a> {
    pub(crate) fn new(settings: ClientSettings<'a>) -> Self {
        let ClientSettings {
            url,
            egress,
            sign_in,
            user_agent,
            client_info,
            connect_timeout,
            list_timeout,
            max_bytes,
        } = settings;
        let inner = McpHttpClient::new(McpHttpClientSettings {
            url,
            egress: egress.to_shared(),
            sign_in,
            user_agent,
            initialize_params: build_initialize_params(&client_info),
            connect_timeout,
            max_bytes,
        });
        Self {
            inner,
            list_timeout,
        }
    }

    /// Node's `connect`: the session's handshake, a session started for it when there is none.
    pub(crate) async fn connect(&mut self) -> Result<McpServerHandshake, McpError> {
        self.inner.connect().await.map(McpServerHandshake::from)
    }

    /// Node's `listTools`: the server's tools, page by page.
    pub(crate) async fn list_tools(&mut self) -> Result<McpToolList, McpError> {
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

    /// Node's `readToolPages`.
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
            let result = self
                .inner
                .request("tools/list", JsJson::Object(params), self.list_timeout)
                .await?;
            pages += 1;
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

    /// Node's `callTool`: one tool called, and what the server answered.
    pub(crate) async fn call_tool(
        &mut self,
        name: &str,
        arguments: JsJson,
        timeout: Duration,
    ) -> Result<JsJson, McpError> {
        let params = JsJson::Object(vec![
            ("name".to_string(), JsJson::String(name.to_string())),
            ("arguments".to_string(), arguments),
        ]);
        self.inner.request("tools/call", params, timeout).await
    }

    /// Node's `close`: closes any open SSE stream and ends a Streamable HTTP session.
    pub(crate) async fn close(&mut self) {
        self.inner.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::external_mcp::error::FailureKind;
    use crate::external_mcp::js_json;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn headers_are_sent_as_nodes_http_sends_the_object_it_is_given() {
        // The request's own headers come last, and replace one of the same name in place.
        assert_eq!(
            merge_headers(
                pairs(&[("Authorization", "Bearer a"), ("X-Key", "k")]),
                "OneUptime/1.0 (+https://oneuptime.com)",
                pairs(&[("Accept", "text/event-stream")]),
            ),
            pairs(&[
                ("Authorization", "Bearer a"),
                ("X-Key", "k"),
                ("User-Agent", "OneUptime/1.0 (+https://oneuptime.com)"),
                ("Accept", "text/event-stream"),
            ])
        );
        // Of names that differ only in case, the last set is the one sent.
        assert_eq!(
            merge_headers(pairs(&[("user-agent", "theirs")]), "ours", Vec::new()),
            pairs(&[("User-Agent", "ours")])
        );
    }

    #[test]
    fn a_handshake_is_read_as_node_reads_it() {
        let result = js_json::parse(
            r#"{"protocolVersion":"2025-06-18","serverInfo":{"name":" files ","version":"1.2"},"capabilities":{"resources":{}}}"#,
            8,
        );
        let handshake = read_handshake(result, McpTransport::StreamableHttp);
        assert_eq!(
            handshake
                .as_ref()
                .map(|h| (h.server_name.clone(), h.offers_tools)),
            Ok((Some("files".to_string()), false))
        );
        let refused = read_handshake(js_json::parse("{}", 8), McpTransport::Sse);
        assert_eq!(
            refused.map_err(|error| error.kind),
            Err(FailureKind::NotAnMcpServer)
        );
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod client_tests;
