//! The requests the install scripts make of OneUptime on this server, as
//! Doctor.js's and BackupScriptRun.js's `defaultRequest`: no redirect
//! followed, ten seconds, and an error said by its Node code.

use std::fmt;
use std::io::ErrorKind;
use std::time::Duration;

use ou_config::EnvSource;
use ou_http_kit::cluster_key::CLUSTER_KEY_HEADER;
use ou_http_kit::{
    causes, outbound_user_agent, through_the_outbound_proxy, tls_failure_code, with_roots,
    CertificateCheck, TrustRoots,
};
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
#[derive(Clone, PartialEq)]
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

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let header_names: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("host", &self.host)
            .field("header_names", &header_names)
            .field("has_body", &self.body.is_some())
            .field("limit", &self.limit)
            .field("timeout", &self.timeout)
            .field("has_ca", &self.ca.is_some())
            .finish()
    }
}

/// Whether `request` carries internal credentials or targets a cluster CA and must therefore
/// bypass outbound HTTP(S) proxies instead of leaking secrets to a proxy.
fn should_bypass_outbound_proxy(request: &Request) -> bool {
    if request.ca.is_some() {
        return true;
    }
    request.headers.iter().any(|(name, _)| {
        name.eq_ignore_ascii_case(CLUSTER_KEY_HEADER)
            || name.eq_ignore_ascii_case("authorization")
            || name.eq_ignore_ascii_case("x-oneuptime-cluster-key")
    })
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
    let roots = match &request.ca {
        Some(ca) => TrustRoots::of_pem(ca.as_bytes()),
        None => TrustRoots::of_process(),
    };
    let check = match accept_invalid_certs {
        true => CertificateCheck::Skipped,
        false => CertificateCheck::of_process(),
    };
    let base_builder = with_roots(reqwest::Client::builder(), check, &roots);
    let client_builder = if should_bypass_outbound_proxy(request) {
        base_builder.no_proxy()
    } else {
        through_the_outbound_proxy(base_builder)
    };
    let client = client_builder
        .user_agent(own_name())
        .redirect(Policy::none())
        .timeout(request.timeout)
        .build()
        .map_err(NoAnswer::Failed)?;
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
        if room == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if bytes.len() >= request.limit {
            break;
        }
    }
    let body = String::from_utf8_lossy(&bytes).into_owned();
    let json = serde_json::from_str(&body).ok();
    Ok(Answer { status, body, json })
}

/// What the requests of these programs say sends them, such as
/// `OneUptime/19.0.0 (+https://oneuptime.com)`. A firewall in front of OneUptime may turn away
/// one that does not say it, and OneUptime would seem not to answer at its address.
pub(crate) fn own_name() -> String {
    outbound_user_agent(&EnvSource::from_os_pairs(std::env::vars_os()).app_version())
}

/// The Node error code of a failed request.
pub fn code_of(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        return "ETIMEDOUT".to_string();
    }
    if let Some(code) = tls_failure_code(error) {
        return code;
    }
    for cause in causes(error).skip(1) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::testing::{CalledServer, TestError};

    #[tokio::test]
    async fn every_request_says_that_oneuptime_sends_it() -> Result<(), TestError> {
        let oneuptime = CalledServer::answering("{}").await?;
        let asked = |method: reqwest::Method, path: &str| Request {
            method,
            url: format!("{}{path}", oneuptime.url()),
            host: "oneuptime.example.com".to_string(),
            headers: Vec::new(),
            body: None,
            limit: 1024,
            timeout: REQUEST_TIMEOUT,
            ca: None,
        };
        ask(&asked(reqwest::Method::GET, "/api/version")).await?;
        ask_accepting_any_cert(&asked(reqwest::Method::GET, "/status/live")).await?;
        let sent = exchange(&asked(reqwest::Method::POST, "/backups")).await;
        assert!(sent.is_ok(), "{sent:?}");

        let name = own_name();
        assert!(name.starts_with("OneUptime/"), "{name}");
        assert_eq!(
            oneuptime.callers(),
            [
                format!("GET /api/version {name}"),
                format!("GET /status/live {name}"),
                format!("POST /backups {name}"),
            ]
        );
        Ok(())
    }

    #[test]
    fn request_debug_redacts_header_values_and_bypasses_proxy_for_credentials() {
        let req = Request {
            method: reqwest::Method::POST,
            url: "http://127.0.0.1:3002/api/admin/health/doctor".to_string(),
            host: "127.0.0.1:3002".to_string(),
            headers: vec![(
                CLUSTER_KEY_HEADER.to_string(),
                "super-secret-cluster-key".to_string(),
            )],
            body: Some(serde_json::json!({"token": "secret-body"})),
            limit: 1024,
            timeout: REQUEST_TIMEOUT,
            ca: None,
        };
        let debug_text = format!("{req:?}");
        assert!(!debug_text.contains("super-secret-cluster-key"));
        assert!(!debug_text.contains("secret-body"));
        assert!(should_bypass_outbound_proxy(&req));

        let public_req = Request {
            headers: Vec::new(),
            body: None,
            ..req
        };
        assert!(!should_bypass_outbound_proxy(&public_req));
    }
}
