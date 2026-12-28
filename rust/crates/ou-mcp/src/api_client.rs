//! The OneUptime API as the MCP server's tools call it (Node's `OneUptimeApiService` and the
//! public status page tools' `makeStatusPageApiRequest`): a request to one of the server's own
//! routes, answered as that route answers it. The app hands the MCP server a client that runs the
//! request through its own router, in the same process, so a tool reads what the dashboard and the
//! status page read, with their permissions and their checks (#14465).

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Method, Request};
use axum::Router;
use ou_config::TextRoom;
use ou_runtime::answer_memory;
use ou_wire::{HEADER_FIELDS_LEFT_OUT, HEADER_WRITE_WARNING};
use serde_json::{json, Value};
use tower::ServiceExt as _;

/// The biggest answer a call to a route of this process reads.
const ANSWER_LIMIT_BYTES: usize = 64 * 1024 * 1024;

/// What the values of such an answer may take in memory, in MB.
const MAX_VALUES_MB: usize = 512;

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

/// What a route answered to a record that was made or changed, with what it says beside the record.
#[derive(Debug, Clone, PartialEq)]
pub struct McpRecordWritten {
    /// What the route answered.
    pub answer: McpApiResponse,
    /// The names of the fields it left out of the record because only OneUptime writes them
    /// (`X-OneUptime-Fields-Left-Out`).
    pub left_out: Vec<String>,
    /// What the save did not do beside the record, or what it takes from others
    /// (`X-OneUptime-Write-Warning`).
    pub warning: Option<String>,
}

impl McpRecordWritten {
    /// `answer`, with what its `headers` say.
    fn read(answer: McpApiResponse, headers: &HeaderMap) -> Self {
        let said = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
        let left_out = said(HEADER_FIELDS_LEFT_OUT).unwrap_or_default();
        let left_out = left_out.split(',').map(str::trim);
        let warning = said(HEADER_WRITE_WARNING).map(str::trim);
        Self {
            answer,
            left_out: left_out
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect(),
            warning: warning.filter(|said| !said.is_empty()).map(str::to_owned),
        }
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

    /// [`Self::post_json`] of a list to read, whose `sort` names its columns in the order of
    /// `sort_order`: the API sorts by the column it reads first. A client that hands `body` on as
    /// a [`Value`], which has no such order, reads the list as `post_json` does.
    async fn post_list(
        &self,
        path: &str,
        body: Value,
        sort_order: &[String],
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        let _ = sort_order;
        self.post_json(path, body, headers).await
    }

    /// `GET`s `path`, query string included (such as `/api/setup-health?refresh=true`), with
    /// `headers`, and answers with what the route answered. A client that cannot send a `GET`
    /// fails the request, so a tool that needs one does nothing and says so.
    async fn get_json(
        &self,
        path: &str,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        let _ = headers;
        Err(cannot_send("GET", path, "read"))
    }

    /// [`Self::post_json`] of a record to make, with what the route says beside it. A client that
    /// reads no headers has none of that.
    async fn post_record(
        &self,
        path: &str,
        body: Value,
        headers: &[(String, String)],
    ) -> Result<McpRecordWritten, String> {
        let answer = self.post_json(path, body, headers).await?;
        Ok(McpRecordWritten::read(answer, &HeaderMap::new()))
    }

    /// [`Self::put_json`] of a record to change, with what the route says beside it. A client that
    /// reads no headers has none of that.
    async fn put_record(
        &self,
        path: &str,
        body: Value,
        headers: &[(String, String)],
    ) -> Result<McpRecordWritten, String> {
        let answer = self.put_json(path, body, headers).await?;
        Ok(McpRecordWritten::read(answer, &HeaderMap::new()))
    }

    /// `PUT`s `body` as JSON to `path`, with `headers`, and answers with what the route
    /// answered. A client that cannot send a `PUT` fails the request.
    async fn put_json(
        &self,
        path: &str,
        body: Value,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        let _ = (body, headers);
        Err(cannot_send("PUT", path, "changed"))
    }

    /// Sends a `DELETE` to `path`, with `headers`, and answers with what the route answered. A
    /// client that cannot send a `DELETE` fails the request.
    async fn delete_json(
        &self,
        path: &str,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        let _ = headers;
        Err(cannot_send("DELETE", path, "deleted"))
    }
}

/// `body` as JSON, the columns of its `sort` in the order `sort_order` names them.
fn list_body(body: &Value, sort_order: &[String]) -> String {
    let (Some(fields), Some(sort)) = (body.as_object(), body["sort"].as_object()) else {
        return body.to_string();
    };
    // A column that is named twice stands where it was named first, as in JavaScript.
    let mut others: BTreeMap<&String, &Value> = sort.iter().collect();
    let named: Vec<(&String, &Value)> = sort_order
        .iter()
        .filter_map(|column| others.remove_entry(column))
        .collect();
    let columns = named.into_iter().chain(others);
    let sort = object_text(columns.map(|(column, by)| (column, by.to_string())));
    object_text(fields.iter().map(|(name, value)| match name.as_str() {
        "sort" => (name, sort.clone()),
        _ => (name, value.to_string()),
    }))
}

/// The JSON object with these fields, in this order, each with its value as JSON.
fn object_text<'a>(fields: impl Iterator<Item = (&'a String, String)>) -> String {
    let fields: Vec<String> = fields
        .map(|(name, value)| format!("{}:{value}", json!(name)))
        .collect();
    format!("{{{}}}", fields.join(","))
}

/// Calls the routes of a router in this process: the app's own for its MCP server, which are all
/// mounted only after the MCP server is made (Node's called the API over HTTP). A call before
/// [`Self::serve`] is refused.
#[derive(Debug, Clone, Default)]
pub struct RouterApiClient {
    router: Arc<OnceLock<Router>>,
}

impl RouterApiClient {
    /// A client that calls `router`, for tests.
    #[cfg(any(test, feature = "testkit"))]
    pub fn over(router: Router) -> Self {
        let client = Self::default();
        client.serve(router);
        client
    }

    /// Calls `router` from now on. A client that has a router keeps it.
    pub fn serve(&self, router: Router) {
        let _ = self.router.set(router);
    }

    /// Sends `method` to `path`, with `body`, which is JSON, when there is one, and answers with
    /// what the route answered, and with its headers.
    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<String>,
        headers: &[(String, String)],
    ) -> Result<(McpApiResponse, HeaderMap), String> {
        let router = self.router.get().cloned();
        let router = router.ok_or_else(|| "the server is still starting".to_owned())?;
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::ACCEPT, "application/json");
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let body = body.map_or_else(Body::empty, Body::from);
        let request = request.body(body).map_err(|error| error.to_string())?;
        let response = match router.oneshot(request).await {
            Ok(response) => response,
            Err(never) => match never {},
        };
        let (answered, body) = response.into_parts();
        let bytes = to_bytes(body, ANSWER_LIMIT_BYTES).await;
        let bytes = bytes.map_err(|error| error.to_string())?;
        let room = TextRoom::of_megabytes(MAX_VALUES_MB);
        room.take_value_of(&bytes).map_err(|_| {
            format!("The answer takes more than {MAX_VALUES_MB} MB of memory. Ask for fewer records at a time.")
        })?;
        // The text of the tool's answer stands beside the values.
        answer_memory::hold(2 * bytes.len() + room.taken()).map_err(|_| {
            "OneUptime is answering many large requests right now. Try again in a moment, or ask for fewer records at a time."
        })?;
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        let status = answered.status.as_u16();
        Ok((McpApiResponse { status, body }, answered.headers))
    }
}

#[async_trait]
impl McpApiClient for RouterApiClient {
    async fn post_json(
        &self,
        path: &str,
        body: Value,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        let sent = self.send(Method::POST, path, Some(body.to_string()), headers);
        Ok(sent.await?.0)
    }

    async fn post_list(
        &self,
        path: &str,
        body: Value,
        sort_order: &[String],
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        let body = list_body(&body, sort_order);
        Ok(self.send(Method::POST, path, Some(body), headers).await?.0)
    }

    async fn get_json(
        &self,
        path: &str,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        Ok(self.send(Method::GET, path, None, headers).await?.0)
    }

    async fn post_record(
        &self,
        path: &str,
        body: Value,
        headers: &[(String, String)],
    ) -> Result<McpRecordWritten, String> {
        let sent = self.send(Method::POST, path, Some(body.to_string()), headers);
        let (answer, answered) = sent.await?;
        Ok(McpRecordWritten::read(answer, &answered))
    }

    async fn put_record(
        &self,
        path: &str,
        body: Value,
        headers: &[(String, String)],
    ) -> Result<McpRecordWritten, String> {
        let sent = self.send(Method::PUT, path, Some(body.to_string()), headers);
        let (answer, answered) = sent.await?;
        Ok(McpRecordWritten::read(answer, &answered))
    }

    async fn put_json(
        &self,
        path: &str,
        body: Value,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        let sent = self.send(Method::PUT, path, Some(body.to_string()), headers);
        Ok(sent.await?.0)
    }

    async fn delete_json(
        &self,
        path: &str,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        Ok(self.send(Method::DELETE, path, None, headers).await?.0)
    }
}

fn cannot_send(method: &str, path: &str, done: &str) -> String {
    format!("This server's API client cannot send {method} {path}, so nothing was {done}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_asked_for_with_the_columns_of_its_sort_in_their_order() {
        let by = json!({ "a": "ASC", "b": { "direction": "DESC" }, "c": "ASC" });
        let body = json!({ "limit": 5, "query": { "na\"me": "x" }, "sort": by });
        let order = ["b", "a", "gone", "b"].map(str::to_owned);
        assert_eq!(
            list_body(&body, &order),
            r#"{"limit":5,"query":{"na\"me":"x"},"sort":{"b":{"direction":"DESC"},"a":"ASC","c":"ASC"}}"#
        );
        assert_eq!(list_body(&body, &[]), body.to_string());
        let unsorted = json!({ "limit": 5 });
        assert_eq!(list_body(&unsorted, &order), unsorted.to_string());
    }
}
