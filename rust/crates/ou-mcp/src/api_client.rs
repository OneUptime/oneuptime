//! The OneUptime API as the MCP server's tools call it (Node's `OneUptimeApiService` and the
//! public status page tools' `makeStatusPageApiRequest`): a request to one of the server's own
//! routes, answered as that route answers it. The app hands the MCP server a client that runs the
//! request through its own router, in the same process, so a tool reads what the dashboard and the
//! status page read, with their permissions and their checks (#14465).

use async_trait::async_trait;
use serde_json::Value;

/// What a route answered: its status code and its JSON body (`null` when it had none).
#[derive(Debug, Clone, PartialEq)]
pub struct McpApiResponse {
    /// The HTTP status code.
    pub status: u16,
    /// The JSON body.
    pub body: Value,
}

impl McpApiResponse {
    /// Whether the route answered with a success (`2xx`).
    pub const fn is_success(&self) -> bool {
        self.status >= 200 && self.status < 300
    }

    /// The message of an error answer, as the API words it (`{"message": ...}` or
    /// `{"error": ...}`), else the status code.
    pub fn error_message(&self) -> String {
        self.body
            .get("message")
            .or_else(|| self.body.get("error"))
            .and_then(Value::as_str)
            .map_or_else(|| format!("status {}", self.status), str::to_owned)
    }
}

/// Calls the OneUptime API.
#[async_trait]
pub trait McpApiClient: Send + Sync + std::fmt::Debug {
    /// `POST`s `body` as JSON to `path` (such as `/api/status-page/overview/{id}`), with
    /// `headers`, and answers with what the route answered. An `Err` is a request that could not
    /// be made at all.
    async fn post_json(
        &self,
        path: &str,
        body: Value,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String>;

    /// `GET`s `path`, query string included (such as `/api/setup-health?refresh=true`), with
    /// `headers`, and answers with what the route answered. A client that cannot send a `GET`
    /// fails the request, so a tool that needs one does nothing and says so.
    async fn get_json(
        &self,
        path: &str,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        let _ = headers;
        Err(format!(
            "This server's API client cannot send GET {path}, so nothing was read."
        ))
    }
}
