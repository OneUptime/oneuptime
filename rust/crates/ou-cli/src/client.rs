//! HTTP API client with strict same-server redirect enforcement matching
//! `packages/CLI/Core/ApiClient.ts` (`#13728`).

use crate::error::{CliError, CERTIFICATE_REFUSED};
use crate::js_value::JsValue;
use ou_http_kit::{
    connecting_within, program_user_agent, through_the_proxies, tls_error, with_roots,
    CertificateCheck, ProxyConfig, ProxySettingError, TrustRoots,
};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, CONTENT_TYPE};
use reqwest::redirect::Policy;
use serde::Serialize;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;
use url::Url;

/// Response returned by an API call along with selected metadata headers.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiResponse {
    /// Parsed JSON body (or string value for text/csv responses), for the CLI to read: its
    /// objects' keys sorted.
    pub body: Value,
    /// The same body as `JSON.parse` gave it to Node's CLI: its objects' keys in the order the
    /// server sent them, the order the CLI prints them in.
    pub answer: JsValue,
    /// HTTP status code.
    pub status: u16,
    /// Optional `X-OneUptime-Fields-Left-Out` server header.
    pub fields_left_out: Option<String>,
    /// Optional `X-OneUptime-Write-Warning` server header: what the write takes from others.
    pub write_warning: Option<String>,
    /// Optional `Retry-After` header (raw string).
    pub retry_after: Option<String>,
    /// Optional `Date` response header (for server clock in `logs --follow`).
    pub server_date: Option<String>,
}

/// What a list is asked for.
#[derive(Serialize)]
struct ListRequest<Sort> {
    query: Value,
    select: Value,
    skip: Value,
    limit: Value,
    /// Its fields in the order they were given: the one named first counts first.
    sort: Sort,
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

/// Why a redirect to another server was not followed, in the words of Node's
/// `RedirectOffServerError`. It names the servers alone: the rest of a redirect's address can
/// carry anything.
#[derive(Debug)]
struct RedirectOffServer(String);

impl RedirectOffServer {
    fn new(from: &Url, to: &Url) -> Self {
        let from = from.origin().ascii_serialization();
        let kept = "so it was not sent on: a request that carries a key follows redirects only on the server it was sent to.";
        Self(if to.origin().is_tuple() {
            let to = to.origin().ascii_serialization();
            format!("The request to {from} was redirected to {to}, another server, {kept} If the server is at {to}, set its address to that.")
        } else {
            format!(
                "The request to {from} was redirected to an address that could not be read, {kept}"
            )
        })
    }
}

impl std::fmt::Display for RedirectOffServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RedirectOffServer {}

/// The release of this CLI.
pub const CLI_VERSION: &str = match option_env!("ONEUPTIME_CLI_VERSION") {
    Some(version) if !version.is_empty() => version,
    _ => env!("CARGO_PKG_VERSION"),
};

/// How long the CLI waits to connect to the server before it gives up.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the CLI waits for the server's answer to an API call, and then between two
/// parts of it, before it gives up. Uploads (`post_ingest`) have no such limit: a large dSYM
/// batch on a slow uplink takes as long as it takes, as with Node's CLI, which set none.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(300);

/// What the CLI's connections trust and whether they check it, as the environment says. Node's
/// runtime trusted the certificates of the file `NODE_EXTRA_CA_CERTS` names beside its own
/// roots, and took any certificate with `NODE_TLS_REJECT_UNAUTHORIZED=0`; so does the CLI.
#[derive(Debug, Clone)]
pub struct ConnectionSettings {
    /// Mozilla's list, what this machine trusts (its store, or what `SSL_CERT_FILE` and
    /// `SSL_CERT_DIR` name), and the certificates of `NODE_EXTRA_CA_CERTS`'s file.
    roots: TrustRoots,
    /// `NODE_TLS_REJECT_UNAUTHORIZED=0`: no certificate is checked.
    check: CertificateCheck,
}

impl ConnectionSettings {
    /// The settings `env` gives, and the warnings Node printed for them: a file of extra
    /// certificates that could not be read, and certificate checks turned off.
    pub fn from_env(env: &ou_config::EnvSource) -> (Self, Vec<String>) {
        // Read once, by the environment of this process. What is wrong with its file is said
        // below, as `env` names it too.
        let _ = TrustRoots::trust_the_systems();
        let mut roots = TrustRoots::of_process();
        let mut warnings = Vec::new();
        if let Some(path) = env.get_non_empty("NODE_EXTRA_CA_CERTS") {
            warnings.extend(problem_with_extra_certificates(Path::new(&path)));
            roots = roots.with_file(Path::new(&path)).0;
        }
        if let Some(path) = env.get_non_empty("SSL_CERT_FILE") {
            roots = roots.with_file(Path::new(&path)).0;
        }
        let check = match env.get("NODE_TLS_REJECT_UNAUTHORIZED") {
            Some("0") => CertificateCheck::Skipped,
            _ => CertificateCheck::Required,
        };
        if check == CertificateCheck::Skipped {
            warnings.push("Warning: Setting the NODE_TLS_REJECT_UNAUTHORIZED environment variable to '0' makes TLS connections and HTTPS requests insecure by disabling certificate verification.".to_string());
        }
        (Self { roots, check }, warnings)
    }

    /// The settings of this process's own environment.
    #[cfg(test)]
    pub fn from_process() -> Self {
        Self::from_env(&crate::config::process_env()).0
    }
}

/// Why the certificates of the file at `path` are not trusted, or not all of them.
fn problem_with_extra_certificates(path: &Path) -> Option<String> {
    let (certificates, warning) = TrustRoots::of_pem(&[]).with_file(path);
    let holds_none = || {
        format!(
            "Warning: Ignoring extra certs from `{}`, load failed: the file holds no PEM certificate.",
            path.display()
        )
    };
    warning.or_else(|| certificates.is_empty().then(holds_none))
}

/// Builds a `reqwest::Client` enforcing `sameServerRedirectsOnly` (max 10 hops), trusting what
/// `settings` name, that gives up on a connection after [`CONNECT_TIMEOUT`] and, when
/// `answer_timeout` is given, on an answer that does not come. Its requests say that this CLI
/// sends them, and take the proxies the environment names.
pub fn build_same_server_client(
    settings: &ConnectionSettings,
    answer_timeout: Option<Duration>,
) -> Result<reqwest::Client, CliError> {
    same_server_client(settings, answer_timeout)
        .build()
        .map_err(transport_error("Failed to initialize HTTP client"))
}

/// What [`build_same_server_client`] builds its client of.
fn same_server_client(
    settings: &ConnectionSettings,
    answer_timeout: Option<Duration>,
) -> reqwest::ClientBuilder {
    let policy = Policy::custom(|attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.error("Too many redirects");
        }
        // reqwest lists the original request URL first, so every hop is checked against it.
        let refused = attempt
            .previous()
            .first()
            .filter(|first| !is_same_server_redirect(first, attempt.url()))
            .map(|first| RedirectOffServer::new(first, attempt.url()));
        match refused {
            Some(refused) => attempt.error(refused),
            None => attempt.follow(),
        }
    });

    let mut builder = through_the_proxies(
        ProxyConfig::of_process().outside_the_server(),
        with_roots(reqwest::Client::builder(), settings.check, &settings.roots),
    )
    .redirect(policy)
    .user_agent(program_user_agent("OneUptime-CLI", CLI_VERSION))
    .tcp_keepalive(Duration::from_secs(60));
    builder = connecting_within(builder, CONNECT_TIMEOUT);
    if let Some(timeout) = answer_timeout {
        builder = builder.read_timeout(timeout);
    }
    builder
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
/// information`, `Connection refused`). Why TLS failed is said with its code. Of a proxy that
/// cannot be used, what is wrong with the setting that names it; of a redirect to another server,
/// which one it is.
pub fn describe_transport_error(error: &reqwest::Error) -> String {
    if let Some(reason) = tls_error(error) {
        let kind = match reason.is_of_certificate() {
            true => CERTIFICATE_REFUSED,
            false => "No TLS connection was made",
        };
        return format!("{kind}: {}", reason.in_full());
    }
    let mut causes: Vec<String> = Vec::new();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        if let Some(problem) = cause.downcast_ref::<ProxySettingError>() {
            return problem.to_string();
        }
        if let Some(refused) = cause.downcast_ref::<RedirectOffServer>() {
            return refused.to_string();
        }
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
    #[cfg(any(test, feature = "testkit"))]
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Result<Self, CliError> {
        let (settings, _) = ConnectionSettings::from_env(&crate::config::process_env());
        Self::with_settings(base_url, api_key, &settings)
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
    #[cfg(any(test, feature = "testkit"))]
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
        body: Option<impl Serialize>,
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
        let write_warning = header_string(resp.headers(), "x-oneuptime-write-warning");
        let retry_after = header_string(resp.headers(), "retry-after");
        let server_date = header_string(resp.headers(), "date");
        let content_type = header_string(resp.headers(), "content-type");
        let raw_text = resp
            .text()
            .await
            .map_err(transport_error("Failed reading response body"))?;

        if !(200..300).contains(&status) {
            let failed = if failed_with_a_web_page(&raw_text, content_type.as_deref()) {
                CliError::web_page(status, &self.base_url)
            } else {
                CliError::api(status, extract_error_message(&raw_text))
            };
            return Err(CliError {
                retry_after: retry_after.map(String::into_boxed_str),
                ..failed
            });
        }

        let answer = self.answer_of(raw_text, content_type.as_deref(), expect_text)?;
        Ok(ApiResponse {
            body: answer.to_value(),
            answer,
            status,
            fields_left_out,
            write_warning,
            retry_after,
            server_date,
        })
    }

    /// The body of a success: the text of a file where `expect_text`, else the JSON object or
    /// list that OneUptime answers with. A web page, any other text and nothing at all are not
    /// OneUptime's.
    fn answer_of(
        &self,
        raw: String,
        content_type: Option<&str>,
        expect_text: bool,
    ) -> Result<JsValue, CliError> {
        if !expect_text {
            if let Ok(answer @ (JsValue::Object(_) | JsValue::Array(_))) = JsValue::parse(&raw) {
                return Ok(answer);
            }
        }
        let answered = if raw.trim().is_empty() {
            "with an empty page"
        } else if is_web_page(&raw, content_type) {
            "with a web page"
        } else if expect_text {
            return Ok(JsValue::String(raw));
        } else {
            "with plain text"
        };
        Err(CliError::not_from_oneuptime(&self.base_url, answered))
    }

    /// `answer`, when it `holds` what the command needs of it: OneUptime's always does. `what`
    /// names it, for the refusal of any other.
    pub(crate) fn holding(
        &self,
        answer: ApiResponse,
        what: &str,
        holds: impl FnOnce(&Value) -> bool,
    ) -> Result<ApiResponse, CliError> {
        if holds(&answer.body) {
            Ok(answer)
        } else {
            Err(CliError::not_from_oneuptime(
                &self.base_url,
                &format!("without {what}"),
            ))
        }
    }

    /// `POST /api<api_path>` — create a resource, and answer it with its ID.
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
        let answer = self
            .send_json(
                reqwest::Method::POST,
                &format!("/api{api_path}"),
                Some(Value::Object(payload)),
                self.api_headers("application/json")?,
                false,
            )
            .await?;
        self.holding(answer, "the record's ID", has_id)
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
        let answer = self
            .send_json(
                reqwest::Method::POST,
                &path,
                Some(json!({ "select": select })),
                self.api_headers("application/json")?,
                false,
            )
            .await?;
        self.holding(answer, "the record's ID", has_id)
    }

    /// `POST /api<api_path>/get-list` — list resources: the answer holds them as `data`, or, of
    /// an older server, is the list itself.
    pub async fn list(
        &self,
        api_path: &str,
        query: Value,
        select: Value,
        skip: impl Into<Value>,
        limit: impl Into<Value>,
        sort: impl Serialize,
    ) -> Result<ApiResponse, CliError> {
        let answer = self
            .send_json_with(
                &self.http,
                reqwest::Method::POST,
                &format!("/api{api_path}/get-list"),
                Some(ListRequest {
                    query,
                    select,
                    skip: skip.into(),
                    limit: limit.into(),
                    sort,
                }),
                self.api_headers("application/json")?,
                false,
            )
            .await?;
        self.holding(answer, "a list of records", |body| {
            body.is_array() || holds_list(body, "data")
        })
    }

    /// `POST /api<api_path>/count` — count resources matching a query.
    pub async fn count(&self, api_path: &str, query: Value) -> Result<ApiResponse, CliError> {
        let answer = self
            .send_json(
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
            .await?;
        self.holding(answer, "a count", |body| {
            body.get("count").is_some_and(Value::is_number)
        })
    }

    /// `POST /api<api_path>/count-by-group` — grouped resource counts.
    pub async fn count_by_group(
        &self,
        api_path: &str,
        query: Value,
        group_by: Value,
    ) -> Result<ApiResponse, CliError> {
        let answer = self
            .send_json(
                reqwest::Method::POST,
                &format!("/api{api_path}/count-by-group"),
                Some(json!({
                    "query": query,
                    "groupBy": group_by,
                })),
                self.api_headers("application/json")?,
                false,
            )
            .await?;
        self.holding(answer, "the groups", |body| holds_list(body, "groups"))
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
        let Some(version) = resp.body.get("version").and_then(Value::as_str) else {
            return Err(CliError::not_from_oneuptime(
                &self.base_url,
                "without its version",
            ));
        };
        let version = version.trim();
        Ok(is_semver_triplet(version).then(|| version.to_string()))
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
        let content_type = header_string(resp.headers(), "content-type");
        let raw = resp
            .text()
            .await
            .map_err(transport_error("Failed reading doctor health body"))?;
        if (200..300).contains(&status) {
            let report = self.answer_of(raw, content_type.as_deref(), false)?;
            return Ok(AdminDoctorHealthResponse::Ok(report.to_value()));
        }
        if matches!(status, 401 | 403 | 404 | 422) {
            return Ok(AdminDoctorHealthResponse::Skipped(status));
        }
        // `response.message || \`HTTP ${statusCode}\``, and a web page by what it is.
        let message = match stated_message(&raw) {
            message if message.is_empty() => format!("HTTP {status}"),
            _ if failed_with_a_web_page(&raw, content_type.as_deref()) => {
                CliError::not_from_oneuptime(&self.base_url, "with a web page").message
            }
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

/// Whether an answer is a record: it says its ID.
fn has_id(body: &Value) -> bool {
    body.get("_id").is_some_and(|id| !id.is_null())
}

/// Whether an answer holds a list as `key`.
pub(crate) fn holds_list(body: &Value, key: &str) -> bool {
    body.get(key).is_some_and(Value::is_array)
}

fn header_string(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned)
}

/// Whether an answer's body is a web page: markup, or what its server calls one.
fn is_web_page(raw: &str, content_type: Option<&str>) -> bool {
    raw.trim_start().starts_with('<')
        || content_type.is_some_and(|kind| kind.to_ascii_lowercase().contains("html"))
}

/// Whether the body of a failure is a web page. JSON is OneUptime's, whatever it is called.
fn failed_with_a_web_page(raw: &str, content_type: Option<&str>) -> bool {
    !raw.trim().is_empty()
        && is_web_page(raw, content_type)
        && serde_json::from_str::<Value>(raw).is_err()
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
        http::{HeaderMap as AxumHeaders, StatusCode},
        routing::{get, post},
        Json, Router,
    };
    use ou_http_kit::testing::{goes_by_no_proxy, TestError};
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

    /// Stand-in, as a real server never cuts its answer short: answers one `GET path` with
    /// headers promising 100 body bytes, then hangs up after 11 of them. Any other request is
    /// answered 404.
    async fn spawn_truncated_body_server(
        path: &'static str,
    ) -> Result<(String, Server), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await?;
            let mut reader = BufReader::new(socket);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).await?;
            let mut line = String::new();
            // A GET has no body: the request ends at the blank line after its headers.
            while reader.read_line(&mut line).await? > 2 {
                line.clear();
            }
            // The route asked for, without its query.
            let target = request_line.split(' ').nth(1).unwrap_or_default();
            let route = target.split('?').next().unwrap_or_default();
            let answer: &[u8] = if request_line.starts_with("GET ") && route == path {
                b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{\"partial\":"
            } else {
                b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n"
            };
            reader.get_mut().write_all(answer).await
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
            ("Bad Gateway\n", "Bad Gateway\n"),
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

    /// Stand-in: OneUptime does not redirect its API; a proxy in front of it might.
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

    /// Stand-in: OneUptime does not redirect its API; a proxy in front of it might.
    #[tokio::test]
    async fn a_redirect_to_another_server_names_the_address_to_set() -> TestResult {
        let away = [("location", "https://other.example/x?token=t")];
        let app = Router::new().route(
            "/api/away",
            get(move || async move { (StatusCode::FOUND, away) }),
        );
        let (base, server) = serve(app).await?;
        let client = ApiClient::new(&base, "")?;
        let sent = client.http.get(format!("{base}/api/away")).send().await;
        let error = request_failed(&sent.err().ok_or("a cross-server redirect must fail")?);
        assert_eq!(
            error.message,
            format!("Request failed to {base}/api/away. The request to {base} was redirected to https://other.example, another server, so it was not sent on: a request that carries a key follows redirects only on the server it was sent to. If the server is at https://other.example, set its address to that.")
        );
        let unread = RedirectOffServer::new(&Url::parse(&base)?, &Url::parse("app://other/x")?);
        assert_eq!(
            unread.to_string(),
            format!("The request to {base} was redirected to an address that could not be read, so it was not sent on: a request that carries a key follows redirects only on the server it was sent to.")
        );
        server.abort();
        Ok(())
    }

    /// An API call waits [`ANSWER_TIMEOUT`] for an answer that does not come, and says so;
    /// an upload's client waits however long the answer takes (#14472, finding 9). Stand-in:
    /// a real server answers in time.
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
        let (settings, _) = ConnectionSettings::from_env(&ou_config::EnvSource::default());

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
        let (base, server) = spawn_truncated_body_server("/api/version").await?;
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
        let (base, server) = spawn_truncated_body_server("/api/admin/health/doctor").await?;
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

    /// Another web site, a proxy that asks for a sign-in and a health check answer any request
    /// with a success. Where JSON is asked for only an object or a list is OneUptime's, and
    /// where a CSV file is, any text that is no web page. Stand-in: OneUptime answers none of these.
    #[tokio::test]
    async fn a_success_that_is_not_oneuptimes_is_refused() -> TestResult {
        let (page, nothing, text) = ("with a web page", "with an empty page", "with plain text");
        for (content_type, body, for_json, for_csv) in [
            ("text/plain", "\n <!doctype html><p>Hi", page, Some(page)),
            ("text/HTML; charset=utf-8", "Sign in", page, Some(page)),
            ("application/json", "\n", nothing, Some(nothing)),
            ("text/plain", "OK", text, None),
            ("application/json", "\"OK\"", text, None),
        ] {
            let answer = move || async move { ([("content-type", content_type)], body) };
            let (base, server) = serve(Router::new().fallback(answer)).await?;
            let client = ApiClient::new(&base, "k")?;
            let refused = |answered| format!("{base} answered {answered}, not as OneUptime does.");

            let err = client
                .delete("/incident", "inc-1", None)
                .await
                .err()
                .ok_or_else(|| format!("{body:?} was taken for OneUptime's answer"))?;
            assert_eq!(err.message, refused(for_json));
            assert_eq!(err.exit_code(), CliExitCode::GeneralError);
            let csv = client
                .post_api("/api/cloud-cost/export", json!({}), true)
                .await
                .map(|answer| answer.body)
                .map_err(|err| err.message);
            assert_eq!(
                csv,
                for_csv.map_or(Ok(json!(body)), |how| Err(refused(how)))
            );
            server.abort();
        }
        Ok(())
    }

    /// An address that holds words of another kind of error exits with 1 all the same.
    #[test]
    fn another_servers_answer_exits_as_a_server_that_cannot_be_reached() {
        let err =
            CliError::not_from_oneuptime("https://credentials.example.com", "with plain text");
        assert_eq!(err.exit_code(), CliExitCode::GeneralError);
        assert!(err.is_not_from_oneuptime());
        assert!(!CliError::new("Request failed to https://example.com").is_not_from_oneuptime());
    }

    /// A refusal keeps the Retry-After it was sent, for a caller that sends the request again
    /// (`dsym upload`); what the error prints is the same with or without one. Stand-in:
    /// OneUptime rate limits only under a load a test cannot make.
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

    /// Stand-in: OneUptime lets each key read its project and answers its admin health with
    /// its findings or a 422, so a refused project, a 403 and a 500 come only from another
    /// server. Each route against a real server is in `tests/real_server/client.rs`.
    #[tokio::test]
    async fn answers_a_real_server_does_not_give_are_read_as_node_reads_them() -> TestResult {
        let app = Router::new()
            .route(
                "/api/project/get-list",
                post(|| async {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({ "error": "No read permission" })),
                    )
                }),
            )
            .route(
                "/api/admin/health/doctor",
                get(|headers: AxumHeaders| async move {
                    match headers.get("APIKey").and_then(|v| v.to_str().ok()) {
                        Some("limited-key") => {
                            (StatusCode::FORBIDDEN, Json(json!({ "error": "forbidden" })))
                        }
                        _ => (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({ "error": "boom" })),
                        ),
                    }
                }),
            );
        let (base, server) = serve(app).await?;
        let limited = ApiClient::new(&base, "limited-key")?;
        assert!(limited.read_key_project().await?.is_none());
        assert!(matches!(
            limited.get_admin_doctor_health().await?,
            AdminDoctorHealthResponse::Skipped(403)
        ));
        assert!(matches!(
            ApiClient::new(&base, "other-key")?
                .get_admin_doctor_health()
                .await?,
            AdminDoctorHealthResponse::Error { status: 500, .. }
        ));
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

    #[test]
    fn connection_settings_debug_and_invalid_extra_ca_certs_warnings(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let empty_pem = dir.path().join("empty.pem");
        std::fs::write(&empty_pem, "not a pem block\n")?;
        let (_, warnings_empty) = ConnectionSettings::from_env(&ou_config::EnvSource::from_pairs(
            [("NODE_EXTRA_CA_CERTS", empty_pem.to_str().ok_or("utf8")?)],
        ));
        assert!(
            warnings_empty
                .iter()
                .any(|w| w.contains("holds no PEM certificate") || w.contains("load failed")),
            "{warnings_empty:?}"
        );

        let bad_pem = dir.path().join("bad.pem");
        std::fs::write(
            &bad_pem,
            "-----BEGIN CERTIFICATE-----\n@@@invalid@@@\n-----END CERTIFICATE-----\n",
        )?;
        let (_, warnings_bad) =
            ConnectionSettings::from_env(&ou_config::EnvSource::from_pairs([(
                "NODE_EXTRA_CA_CERTS",
                bad_pem.to_str().ok_or("utf8")?,
            )]));
        assert!(
            warnings_bad.iter().any(|w| w.contains("load failed")),
            "{warnings_bad:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_cli_reaches_the_hosts_in_no_proxy_directly() -> Result<(), TestError> {
        let test = "client::tests::the_cli_reaches_the_hosts_in_no_proxy_directly";
        let (settings, _) = ConnectionSettings::from_env(&ou_config::EnvSource::default());
        goes_by_no_proxy(test, || Ok(vec![same_server_client(&settings, None)])).await
    }

    #[tokio::test]
    async fn a_proxy_that_cannot_be_used_is_told_by_its_setting() -> TestResult {
        let proxies = ProxyConfig {
            all_proxy: Some("socks5://me:secret@proxy.example.com:1080".to_string()),
            ..ProxyConfig::default()
        };
        let client = through_the_proxies(proxies, reqwest::Client::builder()).build()?;
        let sent = client.get("http://oneuptime.example.com/").send().await;
        let error = request_failed(&sent.err().ok_or("the request was answered")?);
        assert_eq!(error.message, "Request failed to http://oneuptime.example.com/. The outbound proxy set in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY is not an http or https proxy.");
        Ok(())
    }

    #[tokio::test]
    async fn describe_transport_error_classifies_redirect_body_and_reset(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Redirect loop -> "Redirect refused"
        let redir_listener = TcpListener::bind("127.0.0.1:0").await?;
        let redir_addr = redir_listener.local_addr()?;
        let redir_server = tokio::spawn(async move {
            for _ in 0..12 {
                if let Ok((mut s, _)) = redir_listener.accept().await {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{redir_addr}/loop\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                }
            }
        });
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::limited(2))
            .build()?;
        let redir_err = http
            .get(format!("http://{redir_addr}/loop"))
            .send()
            .await
            .err()
            .ok_or("expected redirect error")?;
        assert!(
            describe_transport_error(&redir_err).contains("Redirect refused"),
            "{}",
            describe_transport_error(&redir_err)
        );
        redir_server.abort();

        // Truncated body -> "The answer could not be read"
        let body_listener = TcpListener::bind("127.0.0.1:0").await?;
        let body_addr = body_listener.local_addr()?;
        let body_server = tokio::spawn(async move {
            if let Ok((mut s, _)) = body_listener.accept().await {
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nshort")
                    .await;
                let _ = s.shutdown().await;
            }
        });
        let resp = http.get(format!("http://{body_addr}/")).send().await?;
        let body_err = resp.text().await.err().ok_or("expected body error")?;
        assert!(
            describe_transport_error(&body_err).contains("The answer could not be read"),
            "{}",
            describe_transport_error(&body_err)
        );
        body_server.abort();

        // Immediate socket close before response headers -> "Request failed" / reset
        let closed_listener = TcpListener::bind("127.0.0.1:0").await?;
        let closed_addr = closed_listener.local_addr()?;
        let closed_server = tokio::spawn(async move {
            if let Ok((s, _)) = closed_listener.accept().await {
                drop(s);
            }
        });
        let closed_err = http
            .get(format!("http://{closed_addr}/"))
            .send()
            .await
            .err()
            .ok_or("expected closed error")?;
        assert!(!describe_transport_error(&closed_err).is_empty());
        closed_server.abort();
        Ok(())
    }
}
