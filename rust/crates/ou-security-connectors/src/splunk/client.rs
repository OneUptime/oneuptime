//! Splunk's REST API, as Splunk Enterprise Security's notable events are read through it
//! (`SplunkClient.ts`):
//!
//! - `GET /services/authentication/current-context` says who the credentials are: the cheapest
//!   answer that proves them.
//! - `POST /services/search/v2/jobs/export` streams what a search finds, one JSON object a line. A
//!   search head before 9.0 has the endpoint without `v2`, which later ones turned off.
//!
//! Splunk streams the newest event first, so a window is sorted by time before it is cut: the
//! oldest are kept, and a poll can go on from the last of them.

use crate::redaction::{redact_text, safe_body, scrub};
use crate::transport::{quoted, ConnectorTransport, HttpRequest, HttpResponse};
use crate::{ConnectorError, FetchWindow};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use http::Method;
use ou_http_kit::parse_retry_after;
use ou_security::log_parsers::helpers::{read_string, read_string_array, value_as_number};
use ou_security::log_parsers::json::{self, JsObject, JsValue};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

const PRODUCT: &str = "Splunk Enterprise Security";
/// The most rows one export gives: a search that matches everything must not stream for ever.
const MAX_ROWS: usize = 10_000;

/// How a connection signs its requests.
pub(super) enum Credentials {
    Token(String),
    User { name: String, password: String },
}

/// Who Splunk says the credentials are.
pub(super) struct Context {
    pub user: String,
    pub roles: Vec<String>,
    pub capabilities: Vec<String>,
}

/// What an export found.
pub(super) struct Export {
    pub rows: Vec<JsObject>,
    /// Whether there was more than was asked for: one more row is, so it is seen and not guessed.
    pub is_cut: bool,
}

pub(super) struct SplunkClient {
    url: String,
    credentials: Credentials,
    search: String,
    transport: Arc<dyn ConnectorTransport>,
    timeout: Duration,
    request_count: AtomicU64,
    /// Set by the first answer of a search head that has no `v2` export.
    is_old: AtomicBool,
}

impl fmt::Debug for SplunkClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SplunkClient")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

fn error(step: &str, what: &str) -> ConnectorError {
    ConnectorError::new(format!("{PRODUCT} {step} {what}"))
}

/// What a body that is not Splunk's API's most likely is.
fn of_web_page(body: &str) -> &'static str {
    let start = body.to_lowercase();
    if start.contains("<html") || start.contains("<!doctype") {
        " Splunk answered with HTML, which is what Splunk Web (port 8000) returns; the Splunk management URL must point at the management port, usually 8089."
    } else {
        ""
    }
}

/// What a refusal most likely means.
fn hint(response: &HttpResponse) -> String {
    match response.status {
        401 => "Splunk did not accept the credentials. The authentication token is wrong, expired or revoked, or the username and password are wrong. Token authentication must also be enabled on the search head (Settings > Tokens).".to_owned(),
        403 => "Splunk accepted the credentials but the user's role lacks what this needs: the search capability and access to the searched index (index=notable for Splunk Enterprise Security).".to_owned(),
        404 => "Splunk did not find the endpoint. The Splunk management URL must be the search head's management port (usually 8089) with no extra path; Splunk Web on port 8000 does not serve the REST API.".to_owned(),
        429 => {
            let asked = response
                .header("retry-after")
                .and_then(|after| parse_retry_after(after, Utc::now(), Duration::MAX))
                .map(|after| format!("; it asked to retry after {} seconds", after.as_secs()))
                .unwrap_or_default();
            format!("Splunk throttled the request{asked}. The next poll retries the same window.")
        }
        500.. => "Splunk reported a server-side error (a search head under load, or a search that hit a limit). The next poll retries the same window.".to_owned(),
        400 => "Splunk rejected the search. Check the Search setting for a syntax error; the connector only adds the time range, `| fields *`, `| sort 0 _time` and `| head`.".to_owned(),
        _ => String::new(),
    }
}

/// Why a search failed, when Splunk says so in its stream after answering 200.
fn failure_in(line: &JsObject) -> Option<String> {
    let Some(JsValue::Array(messages)) = line.get("messages") else {
        return None;
    };
    messages
        .iter()
        .filter_map(JsValue::as_object)
        .map(|message| (read_string(message, "type").to_uppercase(), message))
        .find(|(kind, _)| kind == "FATAL" || kind == "ERROR")
        .map(|(kind, message)| match read_string(message, "text") {
            none if none.is_empty() => kind,
            text => text,
        })
}

impl SplunkClient {
    /// A client of the search head at `url`, whose searches are of what `search` selects.
    pub(super) fn new(
        url: String,
        credentials: Credentials,
        search: String,
        transport: Arc<dyn ConnectorTransport>,
        timeout: Duration,
    ) -> Self {
        Self {
            url,
            credentials,
            search,
            transport,
            timeout,
            request_count: AtomicU64::new(0),
            is_old: AtomicBool::new(false),
        }
    }

    pub(super) fn request_count(&self) -> u64 {
        self.request_count.load(Ordering::Relaxed)
    }

    /// Whether the search head is of before 9.0.
    pub(super) fn is_old(&self) -> bool {
        self.is_old.load(Ordering::Relaxed)
    }

    fn without_secrets(&self, text: &str) -> String {
        match &self.credentials {
            Credentials::Token(token) => scrub(text, &[token]),
            Credentials::User { password, .. } => {
                scrub(text, &[password, &self.authorization()[6..]])
            }
        }
    }

    fn authorization(&self) -> String {
        match &self.credentials {
            Credentials::Token(token) => format!("Bearer {token}"),
            Credentials::User { name, password } => {
                format!("Basic {}", STANDARD.encode(format!("{name}:{password}")))
            }
        }
    }

    async fn send(&self, step: &str, request: HttpRequest) -> Result<HttpResponse, ConnectorError> {
        self.request_count.fetch_add(1, Ordering::Relaxed);
        let request = request
            .header("Authorization", self.authorization())
            .header("Accept", "application/json");
        self.transport.send(request).await.map_err(|failed| {
            let why = self.without_secrets(&redact_text(&failed.to_string()));
            error(step, &format!("did not complete: {why}"))
        })
    }

    fn refused(&self, step: &str, response: &HttpResponse) -> ConnectorError {
        let said = self.without_secrets(&safe_body(response, &[]));
        let hint = match hint(response) {
            none if none.is_empty() => none,
            hint => format!(" — {hint}"),
        };
        error(
            step,
            &format!("failed (HTTP {}): {}{hint}", response.status, quoted(&said)),
        )
        .with_status(response.status)
    }

    /// Who the credentials are.
    ///
    /// # Errors
    ///
    /// When Splunk refuses them, or cannot be asked.
    pub(super) async fn context(&self) -> Result<Context, ConnectorError> {
        let step = "authentication request";
        let url = format!(
            "{}/services/authentication/current-context?output_mode=json",
            self.url
        );
        let request = HttpRequest::new(Method::GET, url, self.timeout);
        let response = self.send(step, request).await?;
        if !response.is_success() {
            return Err(self.refused(step, &response));
        }
        let Some(body) = response.json_object() else {
            let of = of_web_page(&response.body_text);
            return Err(error(step, &format!("returned a non-JSON body.{of}")));
        };
        let content = match body.get("entry") {
            Some(JsValue::Array(entries)) => entries
                .first()
                .and_then(JsValue::as_object)
                .and_then(|entry| entry.get("content"))
                .and_then(JsValue::as_object),
            _ => None,
        }
        .ok_or_else(|| error(step, "returned an unrecognized response shape."))?;
        Ok(Context {
            user: read_string(content, "username"),
            roles: read_string_array(content, "roles"),
            capabilities: read_string_array(content, "capabilities"),
        })
    }

    /// At most `most` of what the search finds in `window`: the oldest, when `is_ordered`. Only a
    /// probe any row will do for leaves the order out, to spare the search head the sort.
    ///
    /// # Errors
    ///
    /// When Splunk refuses the search, or cannot be asked.
    pub(super) async fn export(
        &self,
        window: FetchWindow,
        most: usize,
        is_ordered: bool,
    ) -> Result<Export, ConnectorError> {
        let most = most.clamp(1, MAX_ROWS);
        // Without a count, `sort` stops at 10,000 itself.
        let order = if is_ordered { " | sort 0 _time" } else { "" };
        let search = format!(
            "search {} | fields *{order} | head {}",
            self.search,
            most + 1
        );
        let mut rows = self.run("search export", &search, window).await?;
        let is_cut = rows.len() > most;
        rows.truncate(most);
        Ok(Export { rows, is_cut })
    }

    /// How many rows the search finds in `window`: Splunk counts them.
    ///
    /// # Errors
    ///
    /// When Splunk refuses the search, or cannot be asked.
    pub(super) async fn count(&self, window: FetchWindow) -> Result<u64, ConnectorError> {
        let step = "count search";
        let search = format!("search {} | stats count", self.search);
        let rows = self.run(step, &search, window).await?;
        match rows.first() {
            None => Ok(0),
            Some(row) => value_as_number(row.get("count"))
                .filter(|count| *count >= 0.0)
                .map(|count| count as u64)
                .ok_or_else(|| error(step, "returned an unrecognized response shape.")),
        }
    }

    async fn run(
        &self,
        step: &str,
        search: &str,
        window: FetchWindow,
    ) -> Result<Vec<JsObject>, ConnectorError> {
        // Whole seconds, outwards: a row on the edge is read twice and stored once, never missed.
        let earliest = window.start.timestamp();
        let latest = whole_seconds_up(window.end);
        let ask = |is_old: bool| {
            let version = if is_old { "" } else { "v2/" };
            let url = format!("{}/services/search/{version}jobs/export", self.url);
            HttpRequest::new(Method::POST, url, self.timeout).form(&[
                ("search", search),
                ("earliest_time", &earliest.to_string()),
                ("latest_time", &latest.to_string()),
                ("output_mode", "json"),
            ])
        };
        let mut response = self.send(step, ask(self.is_old())).await?;
        if response.status == 404 && !self.is_old() {
            self.is_old.store(true, Ordering::Relaxed);
            response = self.send(step, ask(true)).await?;
        }
        if !response.is_success() {
            return Err(self.refused(step, &response));
        }
        self.rows_of(step, &response.body_text)
    }

    /// The rows of an export's lines. None is no row; a line that is not JSON is no export, and
    /// read as an empty window it would move the cursor past what it held.
    fn rows_of(&self, step: &str, body: &str) -> Result<Vec<JsObject>, ConnectorError> {
        let mut rows = Vec::new();
        for line in body.lines().map(str::trim).filter(|line| !line.is_empty()) {
            let Some(line) = json::parse(line) else {
                let of = of_web_page(body);
                return Err(error(
                    step,
                    &format!("returned a body that is not newline-delimited JSON.{of}"),
                ));
            };
            let JsValue::Object(line) = line else {
                continue;
            };
            if let Some(why) = failure_in(&line) {
                let why = self.without_secrets(&redact_text(&why));
                return Err(error(
                    step,
                    &format!("was rejected by Splunk on an HTTP 200: {why}"),
                ));
            }
            // What a search found so far, which its last rows say again.
            if line.get("preview") == Some(&JsValue::Bool(true)) {
                continue;
            }
            if let Some(JsValue::Object(row)) = line.get("result") {
                rows.push(row.clone());
            }
        }
        Ok(rows)
    }
}

fn whole_seconds_up(at: DateTime<Utc>) -> i64 {
    at.timestamp() + i64::from(at.timestamp_subsec_nanos() > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{answer, FakeApi};
    use serde_json::json;
    use std::collections::BTreeMap;

    fn form_contains(req: &HttpRequest, needle: &str) -> bool {
        match &req.body {
            Some(crate::transport::HttpBody::Form(fields)) => {
                fields.iter().any(|(_, v)| v.contains(needle))
            }
            Some(crate::transport::HttpBody::Text(text)) => text.contains(needle),
            None => false,
        }
    }

    #[tokio::test]
    async fn splunk_client_covers_errors_non_json_preview_and_rejected_lines() {
        let api = FakeApi::new(|req, _| {
            if req.url.contains("/authentication/current-context") {
                if req
                    .headers
                    .iter()
                    .any(|(k, v)| k.eq_ignore_ascii_case("authorization") && v.contains("Basic"))
                {
                    return Ok(HttpResponse::new(
                        200,
                        "<html>login</html>".to_owned(),
                        BTreeMap::new(),
                    ));
                }
                return Ok(answer(200, &json!({ "entry": [] })));
            }
            if req.url.contains("/search/v2/jobs/export") {
                return Ok(answer(404, &json!({})));
            }
            if req.url.contains("/search/jobs/export") {
                if form_contains(req, "bad_ndjson") {
                    return Ok(HttpResponse::new(
                        200,
                        "not-json".to_owned(),
                        BTreeMap::new(),
                    ));
                }
                if form_contains(req, "reject_200") {
                    return Ok(HttpResponse::new(
                        200,
                        r#"{"messages":[{"type":"FATAL","text":"bad SPL"}]}"#.to_owned(),
                        BTreeMap::new(),
                    ));
                }
                return Ok(HttpResponse::new(
                    200,
                    "42\n{\"preview\":true,\"result\":{\"count\":\"9\"}}\n{\"result\":{\"count\":\"not-num\"}}\n"
                        .to_owned(),
                    BTreeMap::new(),
                ));
            }
            Ok(answer(500, &json!({ "messages": [{ "text": "err" }] })))
        });

        let basic_client = SplunkClient::new(
            "https://splunk.example.com:8089".to_owned(),
            Credentials::User {
                name: "admin".to_owned(),
                password: "secret".to_owned(),
            },
            "bad_ndjson".to_owned(),
            api.clone(),
            Duration::from_secs(5),
        );
        assert!(format!("{basic_client:?}").contains("SplunkClient"));
        assert!(basic_client.context().await.is_err());

        let now = Utc::now();
        let window = FetchWindow {
            start: now - chrono::Duration::minutes(5),
            end: now,
        };
        assert!(basic_client.export(window, 10, true).await.is_err());
        assert!(basic_client.is_old());

        let rej_client = SplunkClient::new(
            "https://splunk.example.com:8089".to_owned(),
            Credentials::Token("tok".to_owned()),
            "reject_200".to_owned(),
            api.clone(),
            Duration::from_secs(5),
        );
        assert!(rej_client.context().await.is_err());
        assert!(rej_client.export(window, 10, false).await.is_err());

        let bad_count = SplunkClient::new(
            "https://splunk.example.com:8089".to_owned(),
            Credentials::Token("tok".to_owned()),
            "index=notable".to_owned(),
            api,
            Duration::from_secs(5),
        );
        assert!(bad_count.count(window).await.is_err());
    }
}
