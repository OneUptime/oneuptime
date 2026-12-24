//! The requests the install scripts make of OneUptime on this server, as
//! Doctor.js's and BackupScriptRun.js's `defaultRequest`: no redirect
//! followed, ten seconds, and an error said by its Node code.

use std::error::Error as _;
use std::io::ErrorKind;
use std::time::Duration;

use reqwest::header::{HeaderName, HeaderValue};
use reqwest::redirect::Policy;

/// How long the scripts wait for an answer.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// An answer: its status, its body (cut at `limit` bytes) and the body as JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    /// The HTTP status.
    pub status: u16,
    /// The body, as text.
    pub body: String,
    /// The body as JSON, when it is.
    pub json: Option<serde_json::Value>,
}

/// An answer, or the Node code of why there was none (`ECONNREFUSED`).
pub type Asked = Result<Answer, String>;

/// A request: method, URL, Host header, other headers, JSON body.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// GET or POST.
    pub method: reqwest::Method,
    /// Where.
    pub url: String,
    /// The Host header.
    pub host: String,
    /// Other headers.
    pub headers: Vec<(String, String)>,
    /// A JSON body, sent with `Content-Type: application/json`.
    pub body: Option<serde_json::Value>,
    /// The most of the body kept.
    pub limit: usize,
    /// How long to wait.
    pub timeout: Duration,
    /// The one certificate authority an `https` answer is trusted by, as
    /// PEM, in place of the system's: a Kubernetes cluster's own.
    pub ca: Option<String>,
}

/// Why a request got no answer.
#[derive(Debug)]
pub enum NoAnswer {
    /// It could not be made: this header's name or value cannot be sent.
    BadHeader(String),
    /// It was made, and failed.
    Failed(reqwest::Error),
}

/// Asks, and never fails: an error is said by its Node code.
pub async fn ask(request: &Request) -> Asked {
    exchange_inner(request, false)
        .await
        .map_err(|no_answer| match no_answer {
            NoAnswer::BadHeader(_) => "EINVAL".to_string(),
            NoAnswer::Failed(error) => code_of(&error),
        })
}

/// Asks while accepting any TLS certificate (for the public address proof
/// request, where `Doctor.js::defaultRequest` uses `rejectUnauthorized: false`
/// and the separate certificate check reports TLS problems).
pub async fn ask_accepting_any_cert(request: &Request) -> Asked {
    exchange_inner(request, true)
        .await
        .map_err(|no_answer| match no_answer {
            NoAnswer::BadHeader(_) => "EINVAL".to_string(),
            NoAnswer::Failed(error) => code_of(&error),
        })
}

/// Asks: the answer, or why there was none.
pub async fn exchange(request: &Request) -> Result<Answer, NoAnswer> {
    exchange_inner(request, false).await
}

async fn exchange_inner(request: &Request, accept_invalid_certs: bool) -> Result<Answer, NoAnswer> {
    // A CA of its own is trusted alone, as Node's `ca` is: neither the web
    // PKI's roots nor NODE_EXTRA_CA_CERTS's certificates. Without one, this
    // process's roots are.
    let mut client = match &request.ca {
        Some(_) => ou_http_kit::through_the_outbound_proxy(
            reqwest::Client::builder().tls_built_in_root_certs(false),
        ),
        None => ou_http_kit::trusting_process_roots(reqwest::Client::builder()),
    }
    // As the kit's clients.
    .use_rustls_tls()
    .redirect(Policy::none())
    .timeout(request.timeout);
    if accept_invalid_certs {
        client = client.danger_accept_invalid_certs(true);
    }
    if let Some(ca) = &request.ca {
        for ca in reqwest::Certificate::from_pem_bundle(ca.as_bytes()).map_err(NoAnswer::Failed)? {
            client = client.add_root_certificate(ca);
        }
    }
    let client = client.build().map_err(NoAnswer::Failed)?;
    let mut builder = client.request(request.method.clone(), &request.url);
    let host = ("Host".to_string(), request.host.clone());
    for (name, value) in std::iter::once(&host).chain(&request.headers) {
        let bad = || NoAnswer::BadHeader(name.clone());
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| bad())?;
        builder = builder.header(name, HeaderValue::from_str(value).map_err(|_| bad())?);
    }
    builder = match &request.body {
        Some(body) => builder
            .header("Content-Type", "application/json")
            .body(body.to_string()),
        None if request.method == reqwest::Method::GET => builder,
        None => builder.header("Content-Length", "0"),
    };
    let mut response = builder.send().await.map_err(NoAnswer::Failed)?;
    let status = response.status().as_u16();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(NoAnswer::Failed)? {
        let room = request.limit.saturating_sub(bytes.len());
        bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
    }
    let body = String::from_utf8_lossy(&bytes).into_owned();
    let json = serde_json::from_str(&body).ok();
    Ok(Answer { status, body, json })
}

/// The Node error code of a failed request.
pub fn code_of(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        return "ETIMEDOUT".to_string();
    }
    let mut source = error.source();
    while let Some(cause) = source {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            return io_code_of(io.kind()).to_string();
        }
        let words = cause.to_string();
        if words.contains("dns error") {
            return "ENOTFOUND".to_string();
        }
        if words.contains("connection closed") {
            return "ECONNRESET".to_string();
        }
        source = cause.source();
    }
    "ERROR".to_string()
}

/// The Node code of an I/O error's kind.
pub fn io_code_of(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::ConnectionRefused => "ECONNREFUSED",
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::UnexpectedEof => {
            "ECONNRESET"
        }
        ErrorKind::TimedOut => "ETIMEDOUT",
        ErrorKind::HostUnreachable => "EHOSTUNREACH",
        ErrorKind::NetworkUnreachable => "ENETUNREACH",
        _ => "ERROR",
    }
}
