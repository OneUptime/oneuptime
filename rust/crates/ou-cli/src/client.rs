//! HTTP API client with strict same-server redirect enforcement matching
//! `packages/CLI/Core/ApiClient.ts` (`#13728`).

use crate::error::CliError;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, CONTENT_TYPE};
use reqwest::redirect::Policy;
use serde_json::{json, Value};
use std::time::Duration;
use url::Url;

/// Response returned by an API call along with selected metadata headers.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiResponse {
    /// Parsed JSON body (or string value for text/csv responses).
    pub body: Value,
    /// HTTP status code.
    pub status: u16,
    /// Optional `X-OneUptime-Fields-Left-Out` server header.
    pub fields_left_out: Option<String>,
    /// Optional `Retry-After` header (raw string).
    pub retry_after: Option<String>,
    /// Optional `Date` response header (for server clock in `logs --follow`).
    pub server_date: Option<String>,
}

/// Outcome of `GET /api/admin/health/doctor?live=true`.
#[derive(Debug, Clone, PartialEq)]
pub enum AdminDoctorHealthResponse {
    /// Admin endpoint returned 200 with a JSON report.
    Ok(Value),
    /// Key is not a master admin / endpoint returned 401/403/404/422.
    Skipped(u16),
    /// Unexpected HTTP error status.
    Error {
        /// HTTP status code.
        status: u16,
        /// Error detail.
        message: String,
    },
}

/// Validates whether redirecting from `origin` to `next` stays strictly on the same server
/// (same scheme+host+effective-port OR `http:80 -> https:443`, with no userinfo).
pub fn is_same_server_redirect(origin: &Url, next: &Url) -> bool {
    let next_scheme = next.scheme();
    if next_scheme != "http" && next_scheme != "https" {
        return false;
    }
    if !next.username().is_empty() || next.password().is_some() {
        return false;
    }
    let (Some(h1), Some(h2)) = (origin.host_str(), next.host_str()) else {
        return false;
    };
    if !h1.eq_ignore_ascii_case(h2) {
        return false;
    }
    let p1 = origin.port_or_known_default();
    let p2 = next.port_or_known_default();
    if origin.scheme() == next_scheme && p1 == p2 {
        return true;
    }
    origin.scheme() == "http" && p1 == Some(80) && next_scheme == "https" && p2 == Some(443)
}

/// How long the CLI waits to connect to the server before it gives up.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the CLI waits for the server's answer to an API call, and then between two
/// parts of it, before it gives up. Uploads (`post_ingest`) have no such limit: a large dSYM
/// batch on a slow uplink takes as long as it takes, as with Node's CLI, which set none.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(300);

/// What the CLI's connections trust and how long they wait, as the environment says. Node's
/// runtime trusted the certificates of the file `NODE_EXTRA_CA_CERTS` names beside its own
/// roots, and took any certificate with `NODE_TLS_REJECT_UNAUTHORIZED=0`; so does the CLI.
#[derive(Clone, Default)]
pub struct ConnectionSettings {
    /// The certificates of `NODE_EXTRA_CA_CERTS`'s file.
    extra_roots: Vec<reqwest::Certificate>,
    /// `NODE_TLS_REJECT_UNAUTHORIZED=0`: no certificate is checked.
    accept_invalid_certs: bool,
}

impl std::fmt::Debug for ConnectionSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionSettings")
            .field("extra_roots", &self.extra_roots.len())
            .field("accept_invalid_certs", &self.accept_invalid_certs)
            .finish()
    }
}

impl ConnectionSettings {
    /// The settings `env` gives, and the warnings Node printed for them: a file of extra
    /// certificates that could not be read, and certificate checks turned off.
    pub fn from_env(env: &ou_config::EnvSource) -> (Self, Vec<String>) {
        let mut warnings = Vec::new();
        let mut extra_roots = Vec::new();
        if let Some(path) = env.get_non_empty("NODE_EXTRA_CA_CERTS") {
            match std::fs::read(&path) {
                Ok(pem) => match reqwest::Certificate::from_pem_bundle(&pem) {
                    Ok(certificates) if !certificates.is_empty() => extra_roots = certificates,
                    Ok(_) => warnings.push(format!(
                        "Warning: Ignoring extra certs from `{path}`, load failed: the file holds no PEM certificate."
                    )),
                    Err(error) => warnings.push(format!(
                        "Warning: Ignoring extra certs from `{path}`, load failed: {error}"
                    )),
                },
                Err(error) => warnings.push(format!(
                    "Warning: Ignoring extra certs from `{path}`, load failed: {error}"
                )),
            }
        }
        let accept_invalid_certs = env.get("NODE_TLS_REJECT_UNAUTHORIZED") == Some("0");
        if accept_invalid_certs {
            warnings.push("Warning: Setting the NODE_TLS_REJECT_UNAUTHORIZED environment variable to '0' makes TLS connections and HTTPS requests insecure by disabling certificate verification.".to_string());
        }
        (
            Self {
                extra_roots,
                accept_invalid_certs,
            },
            warnings,
        )
    }

    /// The settings of this process's own environment.
    pub fn from_process() -> Self {
        Self::from_env(&crate::config::process_env()).0
    }
}

/// Builds a `reqwest::Client` enforcing `sameServerRedirectsOnly` (max 10 hops), trusting
/// what `settings` names, that gives up on a connection after [`CONNECT_TIMEOUT`] and, when
/// `answer_timeout` is given, on an answer that does not come.
pub fn build_same_server_client(
    settings: &ConnectionSettings,
    answer_timeout: Option<Duration>,
) -> Result<reqwest::Client, CliError> {
    let policy = Policy::custom(|attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.error("Too many redirects");
        }
        // reqwest lists the original request URL first, so every hop is checked against it.
        let same_server = attempt
            .previous()
            .first()
            .is_some_and(|first| is_same_server_redirect(first, attempt.url()));
        if same_server {
            attempt.follow()
        } else {
            let host = attempt.url().host_str().unwrap_or("<unknown>").to_string();
            attempt.error(format!("Refused redirect to different server: {host}"))
        }
    });

    let mut builder = reqwest::Client::builder()
        .redirect(policy)
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_keepalive(Duration::from_secs(60))
        .danger_accept_invalid_certs(settings.accept_invalid_certs);
    if let Some(timeout) = answer_timeout {
        builder = builder.read_timeout(timeout);
    }
    settings
        .extra_roots
        .iter()
        .cloned()
        .fold(builder, reqwest::ClientBuilder::add_root_certificate)
        .build()
        .map_err(transport_error("Failed to initialize HTTP client"))
}

/// Turns a `reqwest` failure into a [`CliError`] that says what the CLI was doing.
fn transport_error(context: &'static str) -> impl Fn(reqwest::Error) -> CliError {
    move |e| CliError::new(format!("{context}: {}", describe_transport_error(&e)))
}

/// A request that failed before the server answered, in words that say why, as Node's
/// `Request failed to <url>. <reason>`: a host that could not be looked up, the connection
/// refused or timed out, the server's certificate refused, and after it the cause the system
/// gave. The words leave out "not found": the CLI exits 3 for a message that holds them, as
/// for a record that does not exist.
fn request_failed(error: &reqwest::Error) -> CliError {
    let url = error.url().map(Url::as_str).unwrap_or_default();
    CliError::new(format!(
        "Request failed to {url}. {}",
        describe_transport_error(error)
    ))
}

/// Why a request failed: what kind of failure it was, then the deepest cause in the chain
/// of errors behind it, which says what the system saw (`failed to lookup address
/// information`, `Connection refused`, `invalid peer certificate: UnknownIssuer`).
pub fn describe_transport_error(error: &reqwest::Error) -> String {
    let mut causes: Vec<String> = Vec::new();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        let text = cause.to_string();
        if !text.is_empty() && !causes.contains(&text) {
            causes.push(text);
        }
        source = cause.source();
    }
    let chain = causes.join(": ").to_lowercase();
    let kind = if error.is_timeout() {
        if error.is_connect() {
            "Connection timed out"
        } else {
            "The server did not answer in time"
        }
    } else if chain.contains("certificate") || chain.contains("tls") || chain.contains("handshake")
    {
        "The server's certificate was not accepted"
    } else if chain.contains("dns error") || chain.contains("lookup address") {
        "Unknown host"
    } else if chain.contains("connection refused") {
        "Connection refused"
    } else if chain.contains("connection reset") {
        "Connection reset"
    } else if error.is_connect() {
        "Could not connect"
    } else if error.is_redirect() {
        "Redirect refused"
    } else if error.is_body() || error.is_decode() {
        "The answer could not be read"
    } else {
        "Request failed"
    };
    match causes.last() {
        // The system's own words, when they say the same: `Connection refused (os error 111)`.
        Some(deepest) if deepest.to_lowercase().starts_with(&kind.to_lowercase()) => {
            deepest.clone()
        }
        Some(deepest) => format!("{kind}: {deepest}"),
        None => kind.to_string(),
    }
}

/// Wire-compatible OneUptime CLI HTTP client.
#[derive(Clone)]
pub struct ApiClient {
    base_url: String,
    api_key: String,
    http: reqwest::Client,
    /// The client of uploads, which wait for their answer however long it takes.
    uploads: reqwest::Client,
}

impl std::fmt::Debug for ApiClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiClient")
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

/// Where requests to an instance go, as `ApiClient.ts` addresses them: the protocol and
/// hostname `URL.fromString` reads from the instance URL, then each request's route. The
/// scheme is matched in any case, `https://` when the URL names none; the hostname is
/// everything up to the first `/`, `?` or `#`. A path, query or fragment the instance URL
/// holds is no part of any request.
pub fn instance_origin(instance_url: &str) -> String {
    let (scheme, rest) = ["https://", "http://", "wss://", "ws://"]
        .into_iter()
        .find_map(|scheme| {
            let head = instance_url.get(..scheme.len())?;
            head.eq_ignore_ascii_case(scheme)
                .then(|| (scheme, &instance_url[scheme.len()..]))
        })
        .unwrap_or(("https://", instance_url));
    let hostname = rest.split(['/', '?', '#']).next().unwrap_or_default();
    format!("{scheme}{hostname}")
}

impl ApiClient {
    /// Creates a new API client for the instance at `base_url` with `api_key`: its requests
    /// go to the instance's `instance_origin`.
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Result<Self, CliError> {
        Self::with_settings(base_url, api_key, &ConnectionSettings::from_process())
    }

    /// [`ApiClient::new`], with the connection `settings` given.
    pub fn with_settings(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        settings: &ConnectionSettings,
    ) -> Result<Self, CliError> {
        Ok(Self {
            base_url: instance_origin(&base_url.into()),
            api_key: api_key.into(),
            http: build_same_server_client(settings, Some(ANSWER_TIMEOUT))?,
            uploads: build_same_server_client(settings, None)?,
        })
    }

    /// Returns the origin requests go to.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn api_headers(&self, accept: &'static str) -> Result<HeaderMap, CliError> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(ACCEPT, HeaderValue::from_static(accept));
        if !self.api_key.is_empty() {
            let val = HeaderValue::from_str(&self.api_key)
                .map_err(|e| CliError::new(format!("Invalid APIKey header: {e}")))?;
            headers.insert("APIKey", val);
        }
        Ok(headers)
    }

    async fn send_json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        extra_headers: HeaderMap,
        expect_text: bool,
    ) -> Result<ApiResponse, CliError> {
        self.send_json_with(&self.http, method, path, body, extra_headers, expect_text)
            .await
    }

    async fn send_json_with(
        &self,
        http: &reqwest::Client,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        extra_headers: HeaderMap,
        expect_text: bool,
    ) -> Result<ApiResponse, CliError> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = http.request(method, &url).headers(extra_headers);
        if let Some(payload) = body {
            req = req.json(&payload);
        }
        let resp = req.send().await.map_err(|e| request_failed(&e))?;
        let status = resp.status().as_u16();
        let fields_left_out = header_string(resp.headers(), "x-oneuptime-fields-left-out");
        let retry_after = header_string(resp.headers(), "retry-after");
        let server_date = header_string(resp.headers(), "date");
        let raw_text = resp
            .text()
            .await
            .map_err(transport_error("Failed reading response body"))?;

        if !(200..300).contains(&status) {
            let detail = extract_error_message(&raw_text);
            return Err(CliError {
                retry_after: retry_after.map(String::into_boxed_str),
                ..CliError::api(status, detail)
            });
        }

        let parsed = if expect_text {
            Value::String(raw_text)
        } else if raw_text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str::<Value>(&raw_text).unwrap_or(Value::String(raw_text))
        };

        Ok(ApiResponse {
            body: parsed,
            status,
            fields_left_out,
            retry_after,
            server_date,
        })
    }

    /// `POST /api<api_path>` — create a resource.
    pub async fn create(
        &self,
        api_path: &str,
        data: Value,
        misc_data_props: Option<Value>,
    ) -> Result<ApiResponse, CliError> {
        let mut payload = serde_json::Map::new();
        payload.insert("data".to_string(), data);
        if let Some(misc) = misc_data_props {
            if misc.as_object().is_some_and(|m| !m.is_empty()) {
                payload.insert("miscDataProps".to_string(), misc);
            }
        }
        self.send_json(
            reqwest::Method::POST,
            &format!("/api{api_path}"),
            Some(Value::Object(payload)),
            self.api_headers("application/json")?,
            false,
        )
        .await
    }

    /// `POST /api<api_path>/<id>/get-item` — fetch a single resource.
    pub async fn read(
        &self,
        api_path: &str,
        id: &str,
        select: Value,
    ) -> Result<ApiResponse, CliError> {
        let path = if id.is_empty() {
            format!("/api{api_path}")
        } else {
            format!("/api{api_path}/{id}/get-item")
        };
        self.send_json(
            reqwest::Method::POST,
            &path,
            Some(json!({ "select": select })),
            self.api_headers("application/json")?,
            false,
        )
        .await
    }

    /// `POST /api<api_path>/get-list` — list resources.
    pub async fn list(
        &self,
        api_path: &str,
        query: Value,
        select: Value,
        skip: impl Into<Value>,
        limit: impl Into<Value>,
        sort: Value,
    ) -> Result<ApiResponse, CliError> {
        self.send_json(
            reqwest::Method::POST,
            &format!("/api{api_path}/get-list"),
            Some(json!({
                "query": query,
                "select": select,
                "skip": skip.into(),
                "limit": limit.into(),
                "sort": sort,
            })),
            self.api_headers("application/json")?,
            false,
        )
        .await
    }

    /// `POST /api<api_path>/count` — count resources matching a query.
    pub async fn count(&self, api_path: &str, query: Value) -> Result<ApiResponse, CliError> {
        self.send_json(
            reqwest::Method::POST,
            &format!("/api{api_path}/count"),
            Some(json!({
                "query": query,
                "select": {},
                "skip": 0,
                "limit": 10,
                "sort": {},
            })),
            self.api_headers("application/json")?,
            false,
        )
        .await
    }

    /// `POST /api<api_path>/count-by-group` — grouped resource counts.
    pub async fn count_by_group(
        &self,
        api_path: &str,
        query: Value,
        group_by: Value,
    ) -> Result<ApiResponse, CliError> {
        self.send_json(
            reqwest::Method::POST,
            &format!("/api{api_path}/count-by-group"),
            Some(json!({
                "query": query,
                "groupBy": group_by,
            })),
            self.api_headers("application/json")?,
            false,
        )
        .await
    }

    /// `PUT /api<api_path>/<id>/` — update a resource.
    pub async fn update(
        &self,
        api_path: &str,
        id: &str,
        data: Value,
    ) -> Result<ApiResponse, CliError> {
        let path = if id.is_empty() {
            format!("/api{api_path}")
        } else {
            format!("/api{api_path}/{id}/")
        };
        self.send_json(
            reqwest::Method::PUT,
            &path,
            Some(json!({ "data": data })),
            self.api_headers("application/json")?,
            false,
        )
        .await
    }

    /// `DELETE /api<api_path>/<id>/` — delete a resource (omitting body when `misc_data_props` empty).
    pub async fn delete(
        &self,
        api_path: &str,
        id: &str,
        misc_data_props: Option<Value>,
    ) -> Result<ApiResponse, CliError> {
        let path = if id.is_empty() {
            format!("/api{api_path}")
        } else {
            format!("/api{api_path}/{id}/")
        };
        let body = misc_data_props.and_then(|misc| {
            if misc.as_object().is_some_and(|m| !m.is_empty()) {
                Some(json!({ "miscDataProps": misc }))
            } else {
                None
            }
        });
        self.send_json(
            reqwest::Method::DELETE,
            &path,
            body,
            self.api_headers("application/json")?,
            false,
        )
        .await
    }

    /// Unauthenticated `GET /api/version` check.
    pub async fn get_server_version(&self) -> Result<Option<String>, CliError> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        let resp = match self
            .send_json(reqwest::Method::GET, "/api/version", None, headers, false)
            .await
        {
            Ok(resp) => resp,
            // A server that answered, if with an error, did not say its version: only a request
            // that got no answer fails, as `getServerVersion` reads `HTTPErrorResponse`.
            Err(err) if err.status_code.is_some() => return Ok(None),
            Err(err) => return Err(err),
        };
        let ver = resp
            .body
            .get("version")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| is_semver_triplet(v))
            .map(ToOwned::to_owned);
        Ok(ver)
    }

    /// Verifies API key via `POST /api/project/get-list` (`limit: 1`).
    /// HTTP 422 counts as verified with `project: None` (limited-scope key).
    pub async fn read_key_project(&self) -> Result<Option<Value>, CliError> {
        match self
            .list(
                "/project",
                json!({}),
                json!({ "_id": true, "name": true }),
                0,
                1,
                json!({}),
            )
            .await
        {
            Ok(resp) => {
                let first = resp
                    .body
                    .get("data")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .cloned();
                Ok(first)
            }
            Err(err) if err.resolved_status() == Some(422) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// `GET /api/admin/health/doctor?live=true` for master-admin health diagnostics.
    pub async fn get_admin_doctor_health(&self) -> Result<AdminDoctorHealthResponse, CliError> {
        let url = format!("{}/api/admin/health/doctor?live=true", self.base_url);
        let resp = self
            .http
            .get(&url)
            .headers(self.api_headers("application/json")?)
            .send()
            .await
            .map_err(|e| request_failed(&e))?;
        let status = resp.status().as_u16();
        let raw = resp
            .text()
            .await
            .map_err(transport_error("Failed reading doctor health body"))?;
        if (200..300).contains(&status) {
            let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
            return Ok(AdminDoctorHealthResponse::Ok(parsed));
        }
        if matches!(status, 401 | 403 | 404 | 422) {
            return Ok(AdminDoctorHealthResponse::Skipped(status));
        }
        // `response.message || \`HTTP ${statusCode}\``.
        let message = match stated_message(&raw) {
            message if message.is_empty() => format!("HTTP {status}"),
            message => message,
        };
        Ok(AdminDoctorHealthResponse::Error { status, message })
    }

    /// Posts to an `APIKey`-authenticated custom JSON or CSV endpoint under `/api/...`.
    pub async fn post_api(
        &self,
        path: &str,
        body: Value,
        accept_csv: bool,
    ) -> Result<ApiResponse, CliError> {
        let accept = if accept_csv {
            "text/csv"
        } else {
            "application/json"
        };
        self.send_json(
            reqwest::Method::POST,
            path,
            Some(body),
            self.api_headers(accept)?,
            accept_csv,
        )
        .await
    }

    /// Posts to a telemetry-ingestion endpoint of this client's instance, authenticated via
    /// `x-oneuptime-token`: an upload, which waits for its answer however long it takes.
    pub async fn post_ingest(
        &self,
        ingestion_key: &str,
        path: &str,
        body: Value,
    ) -> Result<ApiResponse, CliError> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        let val = HeaderValue::from_str(ingestion_key)
            .map_err(|e| CliError::new(format!("Invalid ingestion key header: {e}")))?;
        headers.insert("x-oneuptime-token", val);
        self.send_json_with(
            &self.uploads,
            reqwest::Method::POST,
            path,
            Some(body),
            headers,
            false,
        )
        .await
    }
}

/// Checks `^\d+\.\d+\.\d+$` for server version validation.
pub fn is_semver_triplet(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|x| x.is_ascii_digit()))
}

fn header_string(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned)
}

fn extract_error_message(raw: &str) -> String {
    let message = stated_message(raw);
    if message.is_empty() {
        "Unknown error".to_string()
    } else {
        message
    }
}

/// `HTTPErrorResponse.message` (`Common/Types/API/HTTPErrorResponse.ts`) for an answer's body,
/// as Node's API util reads it: JSON when it parses, else the text as it came. Of an object,
/// the first of `data`, `message` and `error` that says something; a JSON text is itself;
/// anything else says nothing.
fn stated_message(raw: &str) -> String {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(body)) => ["data", "message", "error"]
            .into_iter()
            .map(|key| coerce_to_message(body.get(key)))
            .find(|message| !message.is_empty())
            .unwrap_or_default(),
        Ok(Value::String(text)) => text,
        Ok(_) => String::new(),
        Err(_) => raw.to_string(),
    }
}

/// `HTTPErrorResponse.coerceToMessage`: text as it is; of an object or an array, the text of
/// its `message` (else `error`) when there is some, else its JSON; a number or a boolean as
/// `String` writes it.
fn coerce_to_message(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(nested @ (Value::Object(_) | Value::Array(_))) => {
            // `value.message ?? value.error`
            let inner = match nested.get("message") {
                None | Some(Value::Null) => nested.get("error"),
                message => message,
            };
            match inner {
                Some(Value::String(text)) if !text.is_empty() => text.clone(),
                _ => nested.to_string(),
            }
        }
        Some(other) => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CliExitCode;
    use axum::{
        body::Bytes,
        extract::Path,
        http::{HeaderMap as AxumHeaders, Method, StatusCode, Uri},
        routing::{delete, get, post, put},
        Json, Router,
    };
    use std::future::IntoFuture;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    type Server = JoinHandle<std::io::Result<()>>;

    /// Serves `app` on an ephemeral loopback port; returns its base URL and server task.
    async fn serve(app: Router) -> Result<(String, Server), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        Ok((base, tokio::spawn(axum::serve(listener, app).into_future())))
    }

    /// Echoes the method, path, `APIKey` header and raw body of every request back as JSON.
    async fn spawn_echo_server() -> Result<(String, Server), Box<dyn std::error::Error>> {
        let echo = |method: Method, uri: Uri, headers: AxumHeaders, body: Bytes| async move {
            Json(json!({
                "method": method.as_str(),
                "path": uri.path(),
                "apiKey": headers.get("APIKey").and_then(|v| v.to_str().ok()),
                "body": String::from_utf8_lossy(&body),
            }))
        };
        serve(Router::new().fallback(echo)).await
    }

    /// Answers one GET with headers promising 100 body bytes, then hangs up after 11 of them.
    async fn spawn_truncated_body_server() -> Result<(String, Server), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await?;
            let mut reader = BufReader::new(socket);
            let mut line = String::new();
            // A GET has no body: the request ends at the blank line after its headers.
            while reader.read_line(&mut line).await? > 2 {
                line.clear();
            }
            reader
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{\"partial\":")
                .await
        });
        Ok((base, server))
    }

    /// A loopback URL that refuses connections: its port stays bound to the returned socket,
    /// which never listens, so no other test can start a server there while it is held.
    fn refusing_url() -> Result<(String, tokio::net::TcpSocket), Box<dyn std::error::Error>> {
        let socket = tokio::net::TcpSocket::new_v4()?;
        socket.bind("127.0.0.1:0".parse()?)?;
        Ok((format!("http://{}", socket.local_addr()?), socket))
    }

    /// The address `URL.fromString(apiUrl)` gives `ApiClient.ts`: protocol and hostname.
    /// `API error (…)`'s message, as `HTTPErrorResponse.message` reads each body.
    #[test]
    fn error_messages_are_read_as_http_error_response_reads_them() {
        let cases = [
            (r#"{"error":"E","message":"M"}"#, "M"),
            (r#"{"data":"D","message":"M","error":"E"}"#, "D"),
            (r#"{"message":"","error":"E"}"#, "E"),
            (r#"{"message":null,"error":{"message":"nested"}}"#, "nested"),
            (r#"{"error":{"message":null,"error":"inner"}}"#, "inner"),
            (r#"{"error":{"code":42}}"#, r#"{"code":42}"#),
            (r#"{"error":{"message":""}}"#, r#"{"message":""}"#),
            (r#"{"error":[]}"#, "[]"),
            (r#"{"message":42}"#, "42"),
            (r#"{"message":false}"#, "false"),
            (r#"{"message":" "}"#, " "),
            (r#"{"other":"x"}"#, "Unknown error"),
            (r#""quoted""#, "quoted"),
            ("[1]", "Unknown error"),
            ("null", "Unknown error"),
            ("", "Unknown error"),
            ("<html>Bad Gateway</html>\n", "<html>Bad Gateway</html>\n"),
        ];
        for (body, message) in cases {
            assert_eq!(extract_error_message(body), message, "{body}");
        }
    }

    #[test]
    fn requests_go_to_the_instance_urls_protocol_and_hostname() {
        let cases = [
            ("https://oneuptime.com", "https://oneuptime.com"),
            ("https://oneuptime.com/", "https://oneuptime.com"),
            (
                "https://example.com:8443/oneuptime/",
                "https://example.com:8443",
            ),
            ("http://localhost/a/b?c=d#e", "http://localhost"),
            ("HTTPS://Example.com/x", "https://Example.com"),
            ("Http://host?next=/a/b", "http://host"),
            ("http://host#frag/x", "http://host"),
            ("oneuptime.example/sub", "https://oneuptime.example"),
            ("wss://socket.example/x", "wss://socket.example"),
            ("ws://socket.example", "ws://socket.example"),
            ("htt", "https://htt"),
        ];
        for (instance_url, origin) in cases {
            assert_eq!(instance_origin(instance_url), origin, "{instance_url}");
        }
    }

    #[test]
    fn redirect_from_an_origin_without_host_is_refused() -> TestResult {
        assert!(!is_same_server_redirect(
            &Url::parse("file:///tmp/oneuptime")?,
            &Url::parse("http://oneuptime.local/api/version")?
        ));
        Ok(())
    }

    #[test]
    fn semver_triplet_needs_exactly_three_numeric_parts() {
        assert!(is_semver_triplet("0.0.0"));
        assert!(!is_semver_triplet("18"));
        assert!(!is_semver_triplet("18..0"));
        assert!(!is_semver_triplet("18.7.x"));
        assert!(!is_semver_triplet("1.2.3.4"));
        assert!(!is_semver_triplet(""));
    }

    #[tokio::test]
    async fn redirect_loops_are_cut_off_after_ten_requests() -> TestResult {
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        let app = Router::new().route(
            "/api/loop",
            get(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                async { (StatusCode::FOUND, [("location", "/api/loop")]) }
            }),
        );
        let (base, server) = serve(app).await?;
        let client = ApiClient::new(&base, "")?;
        let err = client
            .http
            .get(format!("{base}/api/loop"))
            .send()
            .await
            .err()
            .ok_or("a redirect loop must fail")?;
        assert!(err.is_redirect());
        let cause = std::error::Error::source(&err).map(ToString::to_string);
        assert_eq!(cause.as_deref(), Some("Too many redirects"));
        assert_eq!(hits.load(Ordering::SeqCst), 10);
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn redirect_to_another_server_names_the_refused_host() -> TestResult {
        let app = Router::new().route(
            "/api/away",
            get(|| async { (StatusCode::FOUND, [("location", "https://evil.example/x")]) }),
        );
        let (base, server) = serve(app).await?;
        let client = ApiClient::new(&base, "")?;
        let err = client
            .http
            .get(format!("{base}/api/away"))
            .send()
            .await
            .err()
            .ok_or("a cross-server redirect must fail")?;
        let cause = std::error::Error::source(&err).map(ToString::to_string);
        assert_eq!(
            cause.as_deref(),
            Some("Refused redirect to different server: evil.example")
        );
        server.abort();
        Ok(())
    }

    /// An API call waits [`ANSWER_TIMEOUT`] for an answer that does not come, and says so;
    /// an upload's client waits however long the answer takes (#14472, finding 9).
    #[tokio::test]
    async fn an_answer_that_does_not_come_is_waited_for_only_by_uploads() -> TestResult {
        let slow = Router::new().route(
            "/api/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(600)).await;
                "late"
            }),
        );
        let (base, _server) = serve(slow).await?;
        let url = format!("{base}/api/slow");
        let settings = ConnectionSettings::default();

        let impatient = build_same_server_client(&settings, Some(Duration::from_millis(100)))?;
        let err = impatient
            .get(&url)
            .send()
            .await
            .err()
            .ok_or("the answer came in time")?;
        assert_eq!(
            request_failed(&err).message,
            format!(
                "Request failed to {url}. The server did not answer in time: operation timed out"
            )
        );

        let uploads = build_same_server_client(&settings, None)?;
        let answer = uploads.get(&url).send().await?.text().await?;
        assert_eq!(answer, "late");
        Ok(())
    }

    #[tokio::test]
    async fn unreachable_server_fails_with_request_failed() -> TestResult {
        let (url, _bound) = refusing_url()?;
        let client = ApiClient::new(url, "valid-key")?;
        let err = client
            .count("/incident", json!({}))
            .await
            .err()
            .ok_or("nothing listens on the port")?;
        assert!(
            err.message
                .starts_with("Request failed to http://127.0.0.1:")
                && err.message.contains(". Connection refused"),
            "{}",
            err.message
        );
        // Each check says what the error was: its port is the one the OS picked.
        assert_eq!(err.status_code, None, "{}", err.message);
        assert_eq!(
            err.exit_code(),
            CliExitCode::GeneralError,
            "{}",
            err.message
        );
        assert!(
            err.hint().unwrap_or_default().contains("oneuptime whoami"),
            "{}",
            err.message
        );
        Ok(())
    }

    #[tokio::test]
    async fn admin_doctor_health_on_unreachable_server_fails_with_request_failed() -> TestResult {
        let (url, _bound) = refusing_url()?;
        let client = ApiClient::new(url, "valid-key")?;
        let err = client
            .get_admin_doctor_health()
            .await
            .err()
            .ok_or("nothing listens on the port")?;
        assert!(
            err.message
                .starts_with("Request failed to http://127.0.0.1:")
                && err.message.contains(". Connection refused"),
            "{}",
            err.message
        );
        Ok(())
    }

    #[tokio::test]
    async fn response_body_cut_short_is_reported() -> TestResult {
        let (base, server) = spawn_truncated_body_server().await?;
        let err = ApiClient::new(&base, "")?
            .get_server_version()
            .await
            .err()
            .ok_or("a truncated body must fail")?;
        assert!(
            err.message.starts_with("Failed reading response body: "),
            "{}",
            err.message
        );
        tokio::time::timeout(std::time::Duration::from_secs(10), server).await???;
        Ok(())
    }

    #[tokio::test]
    async fn admin_doctor_health_body_cut_short_is_reported() -> TestResult {
        let (base, server) = spawn_truncated_body_server().await?;
        let err = ApiClient::new(&base, "valid-key")?
            .get_admin_doctor_health()
            .await
            .err()
            .ok_or("a truncated body must fail")?;
        assert!(
            err.message
                .starts_with("Failed reading doctor health body: "),
            "{}",
            err.message
        );
        tokio::time::timeout(std::time::Duration::from_secs(10), server).await???;
        Ok(())
    }

    #[tokio::test]
    async fn api_key_that_cannot_be_a_header_is_refused_before_sending() -> TestResult {
        // Nothing listens: a request that went out would fail with "Request failed" instead.
        let (url, _bound) = refusing_url()?;
        let client = ApiClient::new(url, "key-with\nnewline")?;
        let err = client
            .count("/incident", json!({}))
            .await
            .err()
            .ok_or("a newline cannot travel in a header")?;
        assert!(
            err.message.starts_with("Invalid APIKey header: "),
            "{}",
            err.message
        );
        Ok(())
    }

    #[tokio::test]
    async fn ingestion_key_that_cannot_be_a_header_is_refused_before_sending() -> TestResult {
        let (url, _bound) = refusing_url()?;
        let err = ApiClient::new(&url, "")?
            .post_ingest("ing\n123", "/telemetry/change-events/v1/ingest", json!({}))
            .await
            .err()
            .ok_or("a newline cannot travel in a header")?;
        assert!(
            err.message.starts_with("Invalid ingestion key header: "),
            "{}",
            err.message
        );
        Ok(())
    }

    #[tokio::test]
    async fn read_without_id_posts_to_the_collection_path() -> TestResult {
        let (base, server) = spawn_echo_server().await?;
        let resp = ApiClient::new(&base, "k")?
            .read("/incident", "", json!({ "title": true }))
            .await?;
        assert_eq!(resp.body["method"], "POST");
        assert_eq!(resp.body["path"], "/api/incident");
        assert_eq!(resp.body["apiKey"], "k");
        assert_eq!(resp.body["body"], r#"{"select":{"title":true}}"#);
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn update_without_id_puts_to_the_collection_path() -> TestResult {
        let (base, server) = spawn_echo_server().await?;
        let resp = ApiClient::new(&base, "k")?
            .update("/incident", "", json!({ "title": "New" }))
            .await?;
        assert_eq!(resp.body["method"], "PUT");
        assert_eq!(resp.body["path"], "/api/incident");
        assert_eq!(resp.body["body"], r#"{"data":{"title":"New"}}"#);
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn delete_without_id_and_with_empty_misc_props_sends_no_body() -> TestResult {
        let (base, server) = spawn_echo_server().await?;
        let resp = ApiClient::new(&base, "k")?
            .delete("/incident", "", Some(json!({})))
            .await?;
        assert_eq!(resp.body["method"], "DELETE");
        assert_eq!(resp.body["path"], "/api/incident");
        assert_eq!(resp.body["body"], "");
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn create_leaves_out_empty_misc_data_props() -> TestResult {
        let (base, server) = spawn_echo_server().await?;
        let resp = ApiClient::new(&base, "k")?
            .create("/incident", json!({ "title": "T" }), Some(json!({})))
            .await?;
        assert_eq!(resp.body["path"], "/api/incident");
        assert_eq!(resp.body["body"], r#"{"data":{"title":"T"}}"#);
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn empty_api_key_sends_no_api_key_header() -> TestResult {
        let (base, server) = spawn_echo_server().await?;
        let resp = ApiClient::new(&base, "")?
            .count("/incident", json!({}))
            .await?;
        assert_eq!(resp.body["path"], "/api/incident/count");
        assert_eq!(resp.body["apiKey"], Value::Null);
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn successful_response_without_body_is_null() -> TestResult {
        let (base, server) = serve(Router::new().fallback(|| async { StatusCode::OK })).await?;
        let resp = ApiClient::new(&base, "k")?
            .delete("/incident", "inc-1", None)
            .await?;
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, Value::Null);
        server.abort();
        Ok(())
    }

    /// A refusal keeps the Retry-After it was sent, for a caller that sends the request again
    /// (`dsym upload`); what the error prints is the same with or without one.
    #[tokio::test]
    async fn a_refusal_keeps_the_retry_after_it_was_sent() -> TestResult {
        let app = Router::new()
            .route(
                "/asks-to-wait",
                post(|| async {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "12")],
                        Json(json!({ "error": "Too many uploads" })),
                    )
                }),
            )
            .route(
                "/says-nothing",
                post(|| async { (StatusCode::SERVICE_UNAVAILABLE, "") }),
            );
        let (base, server) = serve(app).await?;

        let refused = ApiClient::new(&base, "")?
            .post_ingest("key-1", "/asks-to-wait", json!({}))
            .await
            .err()
            .ok_or("a 429 is an error")?;
        assert_eq!(refused.retry_after.as_deref(), Some("12"));
        assert_eq!(refused.message, "API error (429): Too many uploads");
        let unprinted = CliError {
            retry_after: None,
            ..refused.clone()
        };
        for (json, color) in [(true, false), (false, false), (false, true)] {
            assert_eq!(
                refused.format_stderr(json, color),
                unprinted.format_stderr(json, color)
            );
        }

        let silent = ApiClient::new(&base, "")?
            .post_ingest("key-1", "/says-nothing", json!({}))
            .await
            .err()
            .ok_or("a 503 is an error")?;
        assert_eq!(silent.status_code, Some(503));
        assert_eq!(silent.retry_after, None);
        server.abort();
        Ok(())
    }

    #[test]
    fn redirect_policy_enforces_same_server() -> Result<(), Box<dyn std::error::Error>> {
        let origin = Url::parse("http://oneuptime.local/api/version")?;
        assert!(is_same_server_redirect(
            &origin,
            &Url::parse("http://oneuptime.local/api/v2/version")?
        ));
        assert!(is_same_server_redirect(
            &origin,
            &Url::parse("https://oneuptime.local/api/version")?
        ));
        assert!(!is_same_server_redirect(
            &origin,
            &Url::parse("https://evil.example/api/version")?
        ));
        assert!(!is_same_server_redirect(
            &origin,
            &Url::parse("http://user:pass@oneuptime.local/api/version")?
        ));
        assert!(!is_same_server_redirect(
            &origin,
            &Url::parse("http://oneuptime.local:8443/api/version")?
        ));
        assert!(!is_same_server_redirect(
            &origin,
            &Url::parse("ftp://oneuptime.local/api/version")?
        ));
        assert!(is_semver_triplet("18.7.0"));
        assert!(!is_semver_triplet("18.7"));
        assert!(!is_semver_triplet("18.7.0-rc1"));
        Ok(())
    }

    #[tokio::test]
    async fn api_client_exercises_all_routes_headers_and_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/api/version",
                get(|| async { Json(json!({ "version": "18.8.0" })) }),
            )
            .route(
                "/api/project/get-list",
                post(|headers: AxumHeaders| async move {
                    let key = headers
                        .get("APIKey")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    match key {
                        "valid-key" => (
                            StatusCode::OK,
                            Json(json!({ "data": [{ "_id": "p1", "name": "Prod" }] })),
                        ),
                        "limited-key" => (
                            StatusCode::UNPROCESSABLE_ENTITY,
                            Json(json!({ "error": "No read permission" })),
                        ),
                        _ => (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "Invalid API Key" })),
                        ),
                    }
                }),
            )
            .route(
                "/api/incident",
                post(|Json(body): Json<Value>| async move {
                    let mut h = AxumHeaders::new();
                    h.insert(
                        "x-oneuptime-fields-left-out",
                        HeaderValue::from_static("slug"),
                    );
                    (
                        StatusCode::OK,
                        h,
                        Json(json!({ "_id": "inc-1", "echo": body })),
                    )
                }),
            )
            .route(
                "/api/incident/{id}/get-item",
                post(|Path(id): Path<String>| async move {
                    Json(json!({ "_id": id, "title": "Outage" }))
                }),
            )
            .route(
                "/api/incident/get-list",
                post(|| async { Json(json!({ "data": [{ "_id": "inc-1" }], "count": 1 })) }),
            )
            .route(
                "/api/incident/count",
                post(|| async { Json(json!({ "count": 7 })) }),
            )
            .route(
                "/api/incident/count-by-group",
                post(|| async { Json(json!({ "groups": [], "hasMore": false })) }),
            )
            .route(
                "/api/incident/{id}/",
                put(
                    |Path(id): Path<String>, Json(body): Json<Value>| async move {
                        Json(json!({ "_id": id, "updated": body }))
                    },
                ),
            )
            .route(
                "/api/custom-role/{id}/",
                delete(|Path(id): Path<String>, body: Bytes| async move {
                    Json(json!({ "_id": id, "bodyLen": body.len() }))
                }),
            )
            .route(
                "/api/admin/health/doctor",
                get(|headers: AxumHeaders| async move {
                    let key = headers
                        .get("APIKey")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    match key {
                        "valid-key" => (StatusCode::OK, Json(json!({ "findings": [] }))),
                        "limited-key" => {
                            (StatusCode::FORBIDDEN, Json(json!({ "error": "forbidden" })))
                        }
                        _ => (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({ "error": "boom" })),
                        ),
                    }
                }),
            )
            .route(
                "/telemetry/change-events/v1/ingest",
                post(|headers: AxumHeaders| async move {
                    let tok = headers
                        .get("x-oneuptime-token")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if tok == "ing-123" {
                        (StatusCode::OK, Json(json!({ "ingested": 1 })))
                    } else {
                        (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "bad token" })),
                        )
                    }
                }),
            )
            .route(
                "/api/cloud-cost/export",
                post(|| async { "Cost,Service\n10.0,EC2\n" }),
            )
            .route(
                "/api/redir-same",
                get(|| async {
                    let mut h = AxumHeaders::new();
                    h.insert("location", HeaderValue::from_static("/api/version"));
                    (StatusCode::FOUND, h)
                }),
            )
            .route(
                "/api/redir-evil",
                get(|| async {
                    let mut h = AxumHeaders::new();
                    h.insert(
                        "location",
                        HeaderValue::from_static("https://evil.example/steal"),
                    );
                    (StatusCode::FOUND, h)
                }),
            );

        let (base, server) = serve(app).await?;
        let client = ApiClient::new(&base, "valid-key")?;
        assert_eq!(client.base_url(), base);
        assert_eq!(
            client.get_server_version().await?.as_deref(),
            Some("18.8.0")
        );
        assert!(client.read_key_project().await?.is_some());

        let limited = ApiClient::new(&base, "limited-key")?;
        assert!(limited.read_key_project().await?.is_none());

        let bad = ApiClient::new(&base, "bad-key")?;
        assert!(bad.read_key_project().await.is_err());

        let created = client
            .create(
                "/incident",
                json!({ "title": "Test" }),
                Some(json!({ "email": "a@b.com" })),
            )
            .await?;
        assert_eq!(created.fields_left_out.as_deref(), Some("slug"));
        assert_eq!(created.body["echo"]["miscDataProps"]["email"], "a@b.com");

        let got = client.read("/incident", "inc-1", json!({})).await?;
        assert_eq!(got.body["title"], "Outage");

        let listed = client
            .list("/incident", json!({}), json!({}), 0, 10, json!({}))
            .await?;
        assert_eq!(listed.body["count"], 1);

        let cnt = client.count("/incident", json!({})).await?;
        assert_eq!(cnt.body["count"], 7);

        let grouped = client
            .count_by_group("/incident", json!({}), json!(["severity"]))
            .await?;
        assert_eq!(grouped.body["hasMore"], false);

        let upd = client
            .update("/incident", "inc-1", json!({ "title": "New" }))
            .await?;
        assert_eq!(upd.body["updated"]["data"]["title"], "New");

        // Delete with empty miscDataProps sends empty body; with miscDataProps sends body
        let del_empty = client.delete("/custom-role", "r1", None).await?;
        assert_eq!(del_empty.body["bodyLen"], 0);
        let del_with_misc = client
            .delete(
                "/custom-role",
                "r1",
                Some(json!({ "workflowsRunAs": "Default" })),
            )
            .await?;
        assert!(del_with_misc.body["bodyLen"].as_u64().unwrap_or(0) > 0);

        // Admin health doctor variants
        assert!(matches!(
            client.get_admin_doctor_health().await?,
            AdminDoctorHealthResponse::Ok(_)
        ));
        assert!(matches!(
            limited.get_admin_doctor_health().await?,
            AdminDoctorHealthResponse::Skipped(403)
        ));
        assert!(matches!(
            bad.get_admin_doctor_health().await?,
            AdminDoctorHealthResponse::Error { status: 500, .. }
        ));

        // Telemetry ingest + CSV post
        let ing = ApiClient::new(&base, "")?
            .post_ingest(
                "ing-123",
                "/telemetry/change-events/v1/ingest",
                json!({ "events": [] }),
            )
            .await?;
        assert_eq!(ing.body["ingested"], 1);

        // A wrong ingestion key is an authentication failure (exit code 2)
        let wrong_key = ApiClient::new(&base, "")?
            .post_ingest(
                "ing-wrong",
                "/telemetry/change-events/v1/ingest",
                json!({ "events": [] }),
            )
            .await
            .err()
            .ok_or("a wrong ingestion key must be refused")?;
        assert_eq!(wrong_key.status_code, Some(401));
        assert_eq!(wrong_key.message, "API error (401): bad token");
        assert_eq!(wrong_key.exit_code(), CliExitCode::AuthError);

        let csv = client
            .post_api("/api/cloud-cost/export", json!({}), true)
            .await?;
        assert!(csv.body.as_str().unwrap_or("").contains("Cost,Service"));

        // Live redirect policy tests (same-server followed, cross-host refused)
        let same_resp = client
            .http
            .get(format!("{base}/api/redir-same"))
            .send()
            .await?;
        assert_eq!(same_resp.status(), StatusCode::OK);
        let evil_resp = client
            .http
            .get(format!("{base}/api/redir-evil"))
            .send()
            .await;
        assert!(evil_resp.is_err());

        server.abort();
        Ok(())
    }

    #[test]
    fn api_client_redacts_api_key_in_debug() -> Result<(), Box<dyn std::error::Error>> {
        let client = ApiClient::new("https://oneuptime.example.com", "cli-secret-api-key-123")?;
        let dbg = format!("{client:?}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("cli-secret-api-key-123"));
        Ok(())
    }
}
