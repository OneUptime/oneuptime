//! How a connector asks a product's API: one request, one answer
//! (`Server/Utils/DataSource/HttpFetch.ts`, `EgressGuard.ts`).
//!
//! [`GuardedTransport`] is the one the server uses. A connection's address is one a project member
//! typed, so every request:
//!
//! - is refused for a loopback, link-local, cloud metadata or reserved address, and for a private
//!   one where the server keeps off private networks (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, and
//!   OneUptime Cloud always);
//! - goes to the very addresses that were checked, whatever the name resolves to a moment later,
//!   through the outbound proxy the operator configured where there is one;
//! - follows no redirect, reads at most 20 MB unless it says otherwise, takes at most its time,
//!   and says it is OneUptime.
//!
//! An answer comes back whatever its status: the clients read what a refusal says.

use async_trait::async_trait;
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use ou_http_kit::egress::{check_address, ip_literal};
use ou_http_kit::{
    AllowlistEntry, CertificateCheck, NameMismatch, PinnedRequest, PinnedRequestError, RetryConfig,
    SsrfPolicy, TlsOptions, Unanswered,
};
use ou_security::log_parsers::client_address_trust::{
    get_security_address_scope, SecurityAddressScope,
};
use ou_security::log_parsers::js::js_prefix;
use ou_security::log_parsers::json::{self, JsObject, JsValue};
use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;
use std::time::Duration;
use url::Url;

/// The most of an answer that is read (`DATA_SOURCE_MAX_RESPONSE_SIZE_IN_BYTES`).
pub const MAX_RESPONSE_BYTES: usize = 20 * 1024 * 1024;
/// The most of a refusal a message quotes (`getDataSourceHttpStatusError`).
pub const MAX_QUOTED_BODY_LENGTH: usize = 500;
/// What the egress guard's refusals call an address no request names otherwise
/// (`DEFAULT_TARGET_LABEL`).
pub const DEFAULT_TARGET_LABEL: &str = "Data source";

/// What a request carries.
#[derive(Clone, PartialEq, Eq)]
pub enum HttpBody {
    /// Text, JSON unless a header says otherwise.
    Text(String),
    /// A form's fields.
    Form(Vec<(String, String)>),
}

/// A body may hold credentials: only what kind it is, and a form's field names, are printed.
impl fmt::Debug for HttpBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => write!(f, "Text({} bytes)", text.len()),
            Self::Form(fields) => f
                .debug_list()
                .entries(fields.iter().map(|(name, _)| name))
                .finish(),
        }
    }
}

/// One request (`DataSourceHttpRequest`).
#[derive(Clone)]
pub struct HttpRequest {
    /// Its method.
    pub method: Method,
    /// Its whole address, query included.
    pub url: String,
    /// Its headers, the credentials' among them.
    pub headers: Vec<(String, String)>,
    /// Its body.
    pub body: Option<HttpBody>,
    /// How long it may take.
    pub timeout: Duration,
    /// Its TLS: the CA its server's certificate is checked against in place of the usual ones,
    /// and the certificate and key it signs in with. Never printed.
    pub tls: TlsOptions,
    /// The most of its answer that is read, where it is not [`MAX_RESPONSE_BYTES`].
    pub max_response_bytes: Option<usize>,
    /// What the egress guard's refusals call the address (`targetLabel`), where it is not
    /// [`DEFAULT_TARGET_LABEL`].
    pub target_label: Option<&'static str>,
}

impl HttpRequest {
    /// A `method` request to `url`, taking at most `timeout`.
    pub fn new(method: Method, url: impl Into<String>, timeout: Duration) -> Self {
        Self {
            method,
            url: url.into(),
            headers: Vec::new(),
            body: None,
            timeout,
            tls: TlsOptions::default(),
            max_response_bytes: None,
            target_label: None,
        }
    }

    /// The same, its address called `label` in the egress guard's refusals (`targetLabel`): a
    /// watchlist's file, say, rather than a data source.
    #[must_use]
    pub fn labelled(mut self, label: &'static str) -> Self {
        self.target_label = Some(label);
        self
    }

    /// The same, reading at most `bytes` of its answer: for a product whose answers are larger
    /// than the usual 20 MB by design.
    #[must_use]
    pub fn reading_up_to(mut self, bytes: usize) -> Self {
        self.max_response_bytes = Some(bytes);
        self
    }

    /// The same, with its own TLS.
    #[must_use]
    pub fn with_tls(mut self, tls: TlsOptions) -> Self {
        self.tls = tls;
        self
    }

    /// The same, with a header.
    #[must_use]
    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_owned(), value.into()));
        self
    }

    /// The same, carrying `json`.
    #[must_use]
    pub fn json(mut self, json: String) -> Self {
        self.body = Some(HttpBody::Text(json));
        self.header("Content-Type", "application/json")
    }

    /// The same, carrying a form of `fields`.
    #[must_use]
    pub fn form(mut self, fields: &[(&str, &str)]) -> Self {
        self.body = Some(HttpBody::Form(
            fields
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        ));
        self
    }

    /// The header `name`, whatever its case.
    pub fn header_value(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Its headers and body carry credentials, and its query may: none of them is printed.
impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let address = self.url.split('?').next().unwrap_or("");
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &address)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// One answer (`DataSourceHttpResponse`).
#[derive(Clone, PartialEq)]
pub struct HttpResponse {
    /// Its status.
    pub status: u16,
    /// Its body.
    pub body_text: String,
    /// Its body as JSON, when it is.
    pub body_json: Option<JsValue>,
    /// Its headers, by lowercase name.
    pub headers: BTreeMap<String, String>,
}

impl HttpResponse {
    /// The answer `status` with `body_text`, read as JSON where it is.
    pub fn new(
        status: u16,
        body_text: impl Into<String>,
        headers: BTreeMap<String, String>,
    ) -> Self {
        let body_text = body_text.into();
        Self {
            status,
            body_json: json::parse(&body_text),
            body_text,
            headers,
        }
    }

    /// Whether the status is one of success.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The header `name`, in lower case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    /// The body, when it is a JSON object.
    pub fn json_object(&self) -> Option<&JsObject> {
        self.body_json.as_ref().and_then(JsValue::as_object)
    }
}

/// A body can hold a token: it is not printed.
impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("body_length", &self.body_text.len())
            .finish_non_exhaustive()
    }
}

/// Why no answer came back, in Node's words: `Could not reach data source: Timeout Error.`, or the
/// egress guard's refusal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct TransportError {
    /// What happened.
    pub message: String,
    /// Node's code for a TLS handshake that failed (`DEPTH_ZERO_SELF_SIGNED_CERT`,
    /// `ERR_TLS_CERT_ALTNAME_INVALID`, `ERR_SSL_TLSV13_ALERT_CERTIFICATE_REQUIRED`), when it did.
    pub code: Option<&'static str>,
}

impl TransportError {
    /// No answer, for `message`.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: None,
        }
    }

    /// Node's code for the TLS handshake that failed, when one did.
    pub fn code(&self) -> Option<&'static str> {
        self.code
    }
}

/// The TLS alerts a server sends a client it refuses, with Node's (OpenSSL's) code for each: how
/// rustls names one it received, then the code.
const ALERTS: [(&str, &str); 9] = [
    (
        "CertificateRequired",
        "ERR_SSL_TLSV13_ALERT_CERTIFICATE_REQUIRED",
    ),
    ("UnknownCA", "ERR_SSL_TLSV1_ALERT_UNKNOWN_CA"),
    (
        "CertificateExpired",
        "ERR_SSL_SSLV3_ALERT_CERTIFICATE_EXPIRED",
    ),
    (
        "CertificateRevoked",
        "ERR_SSL_SSLV3_ALERT_CERTIFICATE_REVOKED",
    ),
    (
        "CertificateUnknown",
        "ERR_SSL_SSLV3_ALERT_CERTIFICATE_UNKNOWN",
    ),
    ("BadCertificate", "ERR_SSL_SSLV3_ALERT_BAD_CERTIFICATE"),
    ("AccessDenied", "ERR_SSL_TLSV1_ALERT_ACCESS_DENIED"),
    ("DecryptError", "ERR_SSL_TLSV1_ALERT_DECRYPT_ERROR"),
    ("HandshakeFailure", "ERR_SSL_SSLV3_ALERT_HANDSHAKE_FAILURE"),
];

/// Node's code for a request whose TLS handshake failed: the server's certificate refused, or the
/// server refusing this client's.
fn tls_code(error: &PinnedRequestError) -> Option<&'static str> {
    let PinnedRequestError::Unanswered { reason, detail } = error else {
        return None;
    };
    match reason {
        Unanswered::Certificate(problem) => Some(problem.code()),
        Unanswered::NameMismatch(_) => Some(NameMismatch::CODE),
        reason => {
            let said = format!("{reason} {detail}");
            ALERTS
                .iter()
                .find(|(alert, _)| said.contains(&format!("received fatal alert: {alert}")))
                .map(|(_, code)| *code)
        }
    }
}

/// How a connector asks a product (`ConnectorTransport`): [`GuardedTransport`] on a server, a fake
/// product in tests.
#[async_trait]
pub trait ConnectorTransport: Send + Sync + fmt::Debug {
    /// Sends `request` and hands back the answer, whatever its status.
    ///
    /// # Errors
    ///
    /// When no answer came back.
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError>;

    /// Whether the server may call `url` at all, asked when a connection is saved or tested so
    /// that an address it may not is said on the form.
    ///
    /// # Errors
    ///
    /// Why it may not.
    async fn assert_url_allowed(&self, _url: &str) -> Result<(), TransportError> {
        Ok(())
    }
}

/// The server's transport: see the module.
#[derive(Debug, Clone)]
pub struct GuardedTransport {
    block_private_addresses: bool,
    allowlist: Vec<AllowlistEntry>,
    user_agent: String,
}

impl GuardedTransport {
    /// The transport of a server that keeps off private networks or not
    /// (`shouldBlockPrivateAddresses`), naming itself with `user_agent`.
    pub fn new(block_private_addresses: bool, user_agent: impl Into<String>) -> Self {
        Self {
            block_private_addresses,
            allowlist: Vec::new(),
            user_agent: user_agent.into(),
        }
    }

    /// The transport, reaching `addresses` whatever the guard says of them: for a test's own
    /// server, which is on this machine.
    #[cfg(feature = "testing")]
    #[must_use]
    pub fn reaching(mut self, addresses: Vec<AllowlistEntry>) -> Self {
        self.allowlist = addresses;
        self
    }

    /// `url`, read, with the addresses its host may be reached at, its refusals calling it
    /// `label` (`assertUrlAllowedAndPin`).
    async fn allowed(&self, url: &str, label: &str) -> Result<(Url, Vec<IpAddr>), String> {
        let lower = label.to_lowercase();
        if url.trim().is_empty() {
            return Err(format!("{label} URL is required."));
        }
        let parsed = Url::parse(url).map_err(|_| format!("Invalid {lower} URL: {url}"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(format!(
                "{label} URL must use http or https (got {}).",
                parsed.scheme()
            ));
        }
        let host = parsed.host_str().unwrap_or_default();
        let host = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(host)
            .to_owned();
        if host.is_empty() {
            return Err(format!("{label} host is required."));
        }
        let block = self.block_private_addresses;
        let refusal = |ip: IpAddr| {
            if self.allowlist.iter().any(|entry| entry.matches_ip(ip)) {
                None
            } else {
                check_address(ip, block)
            }
        };
        if let Some(ip) = ip_literal(&host) {
            return match refusal(ip) {
                Some(blocked) => Err(format!(
                    "{label} host {host} is not allowed: {}.",
                    blocked.reason
                )),
                None => Ok((parsed, vec![ip])),
            };
        }
        // What a name resolved to maps the network it was looked up on: said only where whoever
        // types it also runs the network (`shouldIncludeResolutionDetail`).
        let says_why = !block;
        let unreachable = format!("{label} host {host} could not be reached.");
        let addresses = match look_up(&host).await {
            Ok(addresses) if !addresses.is_empty() => addresses,
            Ok(_) if says_why => return Err(format!("Could not resolve {lower} host {host}.")),
            Err(error) if says_why => {
                return Err(format!("Could not resolve {lower} host {host}: {error}"))
            }
            _ => return Err(unreachable),
        };
        let blocked = addresses
            .iter()
            .find_map(|ip| refusal(*ip).map(|blocked| (ip, blocked)));
        match blocked {
            None => Ok((parsed, addresses)),
            Some((ip, blocked)) if says_why => Err(format!(
                "{label} host {host} resolves to {ip}, which is not allowed: {}.",
                blocked.reason
            )),
            Some(_) => Err(unreachable),
        }
    }

    fn headers_of(&self, request: &HttpRequest) -> Result<HeaderMap, TransportError> {
        let mut headers = HeaderMap::new();
        for (name, value) in &request.headers {
            let (Ok(header), Ok(mut value)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) else {
                // The value may be a credential: its name is enough.
                return Err(TransportError::new(format!(
                    "Could not reach data source: the {name} header holds characters a header cannot."
                )));
            };
            value.set_sensitive(true);
            headers.insert(header, value);
        }
        if let Ok(user_agent) = HeaderValue::from_str(&self.user_agent) {
            headers
                .entry(http::header::USER_AGENT)
                .or_insert(user_agent);
        }
        match &request.body {
            Some(HttpBody::Form(_)) => {
                headers.insert(
                    http::header::CONTENT_TYPE,
                    HeaderValue::from_static("application/x-www-form-urlencoded"),
                );
            }
            Some(HttpBody::Text(_)) => {
                headers
                    .entry(http::header::CONTENT_TYPE)
                    .or_insert(HeaderValue::from_static("application/json"));
            }
            None => {}
        }
        Ok(headers)
    }
}

/// Every address `host` resolves to.
async fn look_up(host: &str) -> Result<Vec<IpAddr>, String> {
    let found = tokio::net::lookup_host((host, 0))
        .await
        .map_err(|error| error.to_string())?;
    let mut addresses: Vec<IpAddr> = Vec::new();
    for address in found {
        if !addresses.contains(&address.ip()) {
            addresses.push(address.ip());
        }
    }
    Ok(addresses)
}

fn unreached(why: &str) -> TransportError {
    TransportError::new(format!("Could not reach data source: {why}"))
}

/// Why a request got no answer, in the words people are given (`API.getFriendlyErrorMessage`).
fn friendly(error: &PinnedRequestError) -> String {
    let (said, detail) = match error {
        PinnedRequestError::TooLarge { max_bytes, .. } => {
            return format!("maxContentLength size of {max_bytes} exceeded")
        }
        PinnedRequestError::Unanswered { reason, detail } => match reason {
            Unanswered::Refused(_) => return "Connection Refused.".to_owned(),
            Unanswered::Reset => return "Connection Reset.".to_owned(),
            reason => (reason.to_string(), detail.to_lowercase()),
        },
        other => (other.to_string(), String::new()),
    };
    let lower = said.to_lowercase();
    for (words, friendly) in [
        ("timed out", "Timeout Error."),
        ("timeout", "Timeout Error."),
        ("etimedout", "Timeout Error."),
        ("econnrefused", "Connection Refused."),
        ("econnreset", "Connection Reset."),
        ("certificate has expired", "SSL Certificate Expired."),
        ("self-signed certificate", "Self Signed Certificate."),
        ("self signed certificate", "Self Signed Certificate."),
    ] {
        if lower.contains(words) || detail.contains(words) {
            return friendly.to_owned();
        }
    }
    said
}

#[async_trait]
impl ConnectorTransport for GuardedTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let label = request.target_label.unwrap_or(DEFAULT_TARGET_LABEL);
        let (url, addresses) = self
            .allowed(&request.url, label)
            .await
            .map_err(TransportError::new)?;
        let headers = self.headers_of(&request)?;
        let body = request.body.map(|body| match body {
            HttpBody::Text(text) => text,
            HttpBody::Form(fields) => url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(fields)
                .finish(),
        });
        let policy = SsrfPolicy {
            allow_private_networks: !self.block_private_addresses,
            allowlist: self.allowlist.clone(),
            opaque_errors: true,
            ..SsrfPolicy::default()
        };
        let retry = RetryConfig {
            max_attempts: 1,
            request_timeout: request.timeout,
            max_response_bytes: request.max_response_bytes.unwrap_or(MAX_RESPONSE_BYTES),
            ..RetryConfig::default()
        };
        let pinned = PinnedRequest {
            method: request.method,
            url: url.as_str(),
            resolved_ips: addresses,
            headers,
            body: body.map(Into::into),
            certificate_check: CertificateCheck::Required,
            tls_options: request.tls,
        };
        // The whole request is held to its time, however many addresses it tries.
        let answer = tokio::time::timeout(request.timeout, pinned.send(&policy, &retry))
            .await
            .map_err(|_| unreached("Timeout Error."))?
            .map_err(|error| TransportError {
                code: tls_code(&error),
                ..unreached(&friendly(&error))
            })?;
        let mut answered: BTreeMap<String, String> = BTreeMap::new();
        for name in answer.headers.keys() {
            let values: Vec<&str> = answer
                .headers
                .get_all(name)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .collect();
            answered.insert(name.as_str().to_lowercase(), values.join(", "));
        }
        Ok(HttpResponse::new(
            answer.status.as_u16(),
            String::from_utf8_lossy(&answer.body),
            answered,
        ))
    }

    async fn assert_url_allowed(&self, url: &str) -> Result<(), TransportError> {
        self.allowed(url, DEFAULT_TARGET_LABEL)
            .await
            .map(|_| ())
            .map_err(TransportError::new)
    }
}

/// Whether `url` is reached over http across a network, where whoever is between reads what it
/// carries: not a loopback or private address, which is a network of the operator's own
/// (`isLapiReachedInTheClear`, `isControllerReachedInTheClear`).
pub fn is_reached_in_the_clear(url: &str) -> bool {
    let Ok(url) = Url::parse(url) else {
        return false;
    };
    if url.scheme() != "http" {
        return false;
    }
    let host = url.host_str().unwrap_or_default();
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
        .to_lowercase();
    if host == "localhost" || host.ends_with(".localhost") {
        return false;
    }
    !matches!(
        get_security_address_scope(&host),
        Some(SecurityAddressScope::Private | SecurityAddressScope::Local)
    )
}

/// What a message quotes of a refusal's body.
pub(crate) fn quoted(body: &str) -> &str {
    js_prefix(body, MAX_QUOTED_BODY_LENGTH)
}

/// The `rel="next"` address of a `Link` header, as RFC 8288 writes it (`Utils/LinkHeader`): an
/// address between `<` and `>`, taken whole, then parameters.
pub fn next_link(header: &str) -> Option<String> {
    let mut next = None;
    let mut rest = header;
    while let Some(start) = rest.find('<') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('>') else {
            break;
        };
        let url = after[..end].trim();
        let (is_next, remaining) = link_is_next(&after[end + 1..]);
        if is_next && !url.is_empty() {
            next = Some(url.to_owned());
        }
        rest = remaining;
    }
    next
}

/// Whether a link's parameters name the relation `next`, and the text after them: the next link.
fn link_is_next(text: &str) -> (bool, &str) {
    let mut relation: Option<String> = None;
    let mut characters = text.char_indices().peekable();
    let mut name = String::new();
    let mut value: Option<String> = None;
    let mut quoted = false;
    let mut end = text.len();
    let mut keep = |name: &mut String, value: &mut Option<String>| {
        let key = std::mem::take(name).trim().to_lowercase();
        let said = value.take();
        // The first parameter of a name is the one that counts.
        if key == "rel" && relation.is_none() {
            relation = Some(said.unwrap_or_default());
        }
    };
    while let Some((at, character)) = characters.next() {
        match character {
            '\\' if quoted => {
                if let (Some((_, escaped)), Some(value)) = (characters.next(), value.as_mut()) {
                    value.push(escaped);
                }
            }
            '"' if value.is_some() => quoted = !quoted,
            _ if quoted => {
                if let Some(value) = value.as_mut() {
                    value.push(character);
                }
            }
            ';' => keep(&mut name, &mut value),
            ',' => {
                end = at + 1;
                break;
            }
            '=' if value.is_none() => value = Some(String::new()),
            _ => match value.as_mut() {
                Some(value) => value.push(character),
                None => name.push(character),
            },
        }
    }
    keep(&mut name, &mut value);
    let is_next = relation.is_some_and(|relation| {
        relation
            .split([' ', '\t'])
            .any(|kind| kind.eq_ignore_ascii_case("next"))
    });
    (is_next, text.get(end..).unwrap_or(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_page_is_read_off_a_link_header() {
        for (header, next) in [
            (
                r#"<https://acme.okta.com/api/v1/logs?limit=1000>; rel="self", <https://acme.okta.com/api/v1/logs?after=a,b;c>; rel="next""#,
                Some("https://acme.okta.com/api/v1/logs?after=a,b;c"),
            ),
            (
                r#"<https://a.example/2>; title="x, <y>; rel=\"next\""; rel="prefetch NEXT""#,
                Some("https://a.example/2"),
            ),
            (
                "<https://a.example/2>; rel=next",
                Some("https://a.example/2"),
            ),
            (r#"<https://a.example/1>; rel="self""#, None),
            ("<https://a.example/2; rel=next", None),
            ("", None),
        ] {
            assert_eq!(next_link(header).as_deref(), next, "{header}");
        }
    }

    #[test]
    fn a_request_is_printed_without_what_signs_it() {
        let request = HttpRequest::new(
            Method::POST,
            "https://api.example.com/token?key=hunter2",
            Duration::from_secs(5),
        )
        .header("Authorization", "Bearer hunter2")
        .form(&[("client_secret", "hunter2")]);
        let printed = format!("{request:?}");
        assert!(
            printed.contains("https://api.example.com/token"),
            "{printed}"
        );
        assert!(!printed.contains("hunter2"), "{printed}");
    }
}
