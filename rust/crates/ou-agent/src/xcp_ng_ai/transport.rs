//! How the XCP-ng AI agent reaches Xen Orchestra (Node's `xoHttpsTransport`): one HTTPS
//! connection per call, of its own (never the proxy the agent reaches OneUptime through), no
//! redirect followed, the whole call bounded by its budget and the answer read up to a cap.
//!
//! The certificate is always verified, against the certificates of the agent's CA file alone,
//! and for the name it is checked against: the address the agent connects to, or
//! `XO_TLS_SERVER_NAME`. A certificate must name it in its subjectAltName, as the collector
//! requires. A certificate the CA file holds itself (Xen Orchestra's pinned certificate) is
//! trusted as it is, as OpenSSL trusts one, once it is valid now and names that name.

use crate::direct_http::{self, DirectRequest, FailureKind, Trust};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

/// A method Xen Orchestra's REST API is called with.
pub use ou_resource_policy::xcp_ng::XenOrchestraApiMethod;

/// One HTTPS request exactly as it is sent (`XoHttpRequest`).
#[derive(Clone, PartialEq, Eq)]
pub struct XoHttpRequest {
    pub method: XenOrchestraApiMethod,
    pub hostname: String,
    pub port: u16,
    /// `/rest/v0/...`, query string included.
    pub path: String,
    pub headers: Vec<(String, String)>,
    /// A POST's JSON body; `None` for a GET.
    pub body: Option<String>,
    /// PEM: the only certificates trusted for this call.
    pub ca: String,
    /// The name the certificate must list in its subjectAltName.
    pub tls_server_name: String,
    pub timeout_in_ms: u64,
    pub max_response_bytes: usize,
}

impl XoHttpRequest {
    /// A header's value, by its name in any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

// The cookie carries a token: never printed.
impl fmt::Debug for XoHttpRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("XoHttpRequest")
            .field("method", &self.method)
            .field("hostname", &self.hostname)
            .field("port", &self.port)
            .field("path", &self.path)
            .field("tls_server_name", &self.tls_server_name)
            .field("timeout_in_ms", &self.timeout_in_ms)
            .finish_non_exhaustive()
    }
}

/// Xen Orchestra's answer (`XoHttpResponse`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XoHttpResponse {
    pub status_code: u16,
    /// A redirect's target (never followed).
    pub location: Option<String>,
    pub content_type: Option<String>,
    /// At most `max_response_bytes` of the body.
    pub body: String,
    /// The body was longer than `max_response_bytes`.
    pub truncated: bool,
}

/// Why a call got no answer (`XoTransportFailureKind`):
/// - `Connect`: no connection (refused, unresolvable, unreachable), or none in time: the
///   request was never sent;
/// - `Tls`: the TLS handshake failed (an untrusted certificate, one that names no address, not
///   an HTTPS port): never sent;
/// - `Timeout`: connected and sent, no (complete) answer in time;
/// - `Reset`: connected and sent, the connection closed first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XoTransportFailureKind {
    Connect,
    Tls,
    Timeout,
    Reset,
}

/// A call without an answer (`XoTransportError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XoTransportError {
    pub kind: XoTransportFailureKind,
    pub message: String,
    /// What Node called the failure (`ECONNREFUSED`, `ERR_TLS_CERT_ALTNAME_INVALID`, ...).
    pub code: Option<String>,
}

impl XoTransportError {
    pub fn new(
        kind: XoTransportFailureKind,
        message: impl Into<String>,
        code: Option<&str>,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            code: code.map(str::to_string),
        }
    }

    /// The request may have reached Xen Orchestra (and a change may have landed).
    pub fn may_have_been_sent(&self) -> bool {
        matches!(
            self.kind,
            XoTransportFailureKind::Timeout | XoTransportFailureKind::Reset
        )
    }
}

impl fmt::Display for XoTransportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for XoTransportError {}

/// What is said of a certificate that names no address at all: the one Xen Orchestra makes for
/// itself (autoCert), whose subject is empty and which has no subjectAltName.
pub(super) use crate::direct_http::CERTIFICATE_NAMES_NO_ADDRESS;

/// The future a transport answers with.
pub type XoTransportFuture =
    Pin<Box<dyn Future<Output = Result<XoHttpResponse, XoTransportError>> + Send>>;

/// Sends one request (`XoTransport`). Tests put a fake of the same shape in its place.
pub type XoTransport = Arc<dyn Fn(XoHttpRequest) -> XoTransportFuture + Send + Sync>;

/// The real transport.
pub fn xo_https_transport() -> XoTransport {
    Arc::new(|request: XoHttpRequest| -> XoTransportFuture { Box::pin(send(request)) })
}

/// The real call (Node's `xoHttpsTransport`): the certificates of the CA file alone are
/// trusted, for the name the agent checks.
pub async fn send(request: XoHttpRequest) -> Result<XoHttpResponse, XoTransportError> {
    let answer = direct_http::send(DirectRequest {
        method: match request.method {
            XenOrchestraApiMethod::Get => http::Method::GET,
            XenOrchestraApiMethod::Post => http::Method::POST,
        },
        is_https: true,
        host: request.hostname,
        port: request.port,
        path: request.path,
        headers: request.headers,
        body: request.body,
        trust: Trust::Listed(request.ca),
        server_name: Some(request.tls_server_name),
        timeout: Duration::from_millis(request.timeout_in_ms.max(1)),
        connect_timeout: None,
        max_response_bytes: request.max_response_bytes,
    });
    let answer = answer.await.map_err(|err| {
        let kind = match err.kind {
            FailureKind::Connect | FailureKind::ConnectTimeout => XoTransportFailureKind::Connect,
            FailureKind::Tls => XoTransportFailureKind::Tls,
            FailureKind::Timeout => XoTransportFailureKind::Timeout,
            FailureKind::Reset => XoTransportFailureKind::Reset,
        };
        XoTransportError::new(kind, err.message, err.code)
    })?;
    Ok(XoHttpResponse {
        status_code: answer.status,
        location: answer.header("location").map(str::to_string),
        content_type: answer.header("content-type").map(str::to_string),
        body: answer.body,
        truncated: answer.truncated,
    })
}
