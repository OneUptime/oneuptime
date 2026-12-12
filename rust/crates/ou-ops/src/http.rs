//! The requests the install scripts make of OneUptime on this server, as
//! Doctor.js's and BackupScriptRun.js's `defaultRequest`: no redirect
//! followed, ten seconds, and an error said by its Node code.

use std::error::Error as _;
use std::io::ErrorKind;
use std::time::Duration;

use reqwest::header::{HeaderName, HeaderValue, HOST};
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
}

/// Asks, and never fails: an error is said by its Node code.
pub async fn ask(request: &Request) -> Asked {
    let client = reqwest::Client::builder()
        .redirect(Policy::none())
        .timeout(request.timeout)
        .build()
        .map_err(code_of_owned)?;
    let mut builder = client
        .request(request.method.clone(), &request.url)
        .header(HOST, header_value(&request.host)?);
    for (name, value) in &request.headers {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| "EINVAL".to_string())?;
        builder = builder.header(name, header_value(value)?);
    }
    builder = match &request.body {
        Some(body) => builder
            .header("Content-Type", "application/json")
            .body(body.to_string()),
        None if request.method == reqwest::Method::GET => builder,
        None => builder.header("Content-Length", "0"),
    };
    let mut response = builder.send().await.map_err(code_of_owned)?;
    let status = response.status().as_u16();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(code_of_owned)? {
        let room = request.limit.saturating_sub(bytes.len());
        bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
    }
    let body = String::from_utf8_lossy(&bytes).into_owned();
    let json = serde_json::from_str(&body).ok();
    Ok(Answer { status, body, json })
}

fn header_value(value: &str) -> Result<HeaderValue, String> {
    HeaderValue::from_str(value).map_err(|_| "EINVAL".to_string())
}

fn code_of_owned(error: reqwest::Error) -> String {
    code_of(&error)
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
