//! One HTTP call to the API of a cluster or a cloud the agent serves (Node's `nodeTransport` and
//! `httpsTransport`): over a connection of its own, never the proxy the agent reaches OneUptime
//! through. A redirect is an answer like any other, never followed. The whole call is bounded by
//! its time, and the answer is read up to a cap.
//!
//! An HTTPS server is checked against the authorities the agent trusts anywhere, or against those
//! of one PEM bundle alone, and for the name it is asked by, which counts in its Common Name where
//! it lists none ([`Trust::Listed`] says otherwise). A certificate the bundle holds itself
//! (`openssl req -x509` makes one) is trusted as it is, once it is valid now and names the server.

use crate::trust::agent_roots;
use bytes::Bytes;
use http::header::{CONNECTION, HOST};
use http::{HeaderMap, Method};
use http_body_util::{BodyExt, Full};
use hyper::ext::ReasonPhrase;
use hyper_util::rt::TokioIo;
use ou_http_kit::{
    connect_to_one_of, node_tls_config_with, tls_error, CertificateCheck, ClientTls, NameMismatch,
    TlsError, TrustRoots,
};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use std::fmt;
use std::future::Future;
use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::Instant;
use url::{Position, Url};

/// What `encodeURIComponent` leaves as it is.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// Whose certificates an HTTPS server may present.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Trust {
    /// What the authorities signed that the agent trusts anywhere: the web's, the system's and
    /// those of `NODE_EXTRA_CA_CERTS`.
    Agent,
    /// The certificates of this PEM bundle, and what they signed. Nothing else.
    Only(String),
    /// The same, where they list the name in their subjectAltName: the Common Name never counts.
    Listed(String),
    /// Anyone's: whoever set the agent up turned the check off.
    Anyone,
}

/// One HTTP request, exactly as it is sent.
#[derive(Clone)]
pub(crate) struct DirectRequest {
    pub(crate) method: Method,
    pub(crate) is_https: bool,
    /// A name or an address, an IPv6 one without its brackets.
    pub(crate) host: String,
    pub(crate) port: u16,
    /// With its query, encoded.
    pub(crate) path: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Option<String>,
    pub(crate) trust: Trust,
    /// The name its certificate has to have, where that is not the host's.
    pub(crate) server_name: Option<String>,
    /// How long the whole call may take.
    pub(crate) timeout: Duration,
    /// How much of that connecting may take, the TLS handshake included, where not all of it.
    pub(crate) connect_timeout: Option<Duration>,
    pub(crate) max_response_bytes: usize,
}

impl DirectRequest {
    /// A request to `url` without headers or a body, which reads the whole answer. `None` for an
    /// address that is not http or https.
    pub(crate) fn to(method: Method, url: &Url, trust: Trust, timeout: Duration) -> Option<Self> {
        let is_https = match url.scheme() {
            "https" => true,
            "http" => false,
            _ => return None,
        };
        Some(Self {
            method,
            is_https,
            host: url.host_str()?.trim_matches(['[', ']']).to_string(),
            port: url.port_or_known_default()?,
            path: url[Position::BeforePath..Position::AfterQuery].to_string(),
            headers: Vec::new(),
            body: None,
            trust,
            server_name: None,
            timeout,
            connect_timeout: None,
            max_response_bytes: usize::MAX,
        })
    }

    /// The `Host` header: an IPv6 address in brackets, and the port unless it is the scheme's.
    fn host_header(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == if self.is_https { 443 } else { 80 } {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }
}

// Its headers carry a token and its body a secret: neither is printed.
impl fmt::Debug for DirectRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DirectRequest")
            .field("method", &self.method)
            .field("is_https", &self.is_https)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("path", &self.path)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// A path of a request, each segment encoded on its own: an id can hold ":", "@" and "!".
pub(crate) fn encode_path(path: &str) -> String {
    let segments = path.split('/').filter(|segment| !segment.is_empty());
    segments
        .map(|segment| format!("/{}", utf8_percent_encode(segment, URI_COMPONENT)))
        .collect()
}

/// `application/x-www-form-urlencoded`, as a query and as a body.
pub(crate) fn encode_params<'p>(params: impl Iterator<Item = (&'p String, &'p String)>) -> String {
    let encoded = |text: &'p str| utf8_percent_encode(text, URI_COMPONENT);
    let pairs: Vec<String> = params
        .map(|(name, value)| format!("{}={}", encoded(name), encoded(value)))
        .collect();
    pairs.join("&")
}

/// What a server answered.
#[derive(Clone, Default)]
pub(crate) struct DirectResponse {
    pub(crate) status: u16,
    /// What the status line says after the number.
    pub(crate) reason: String,
    pub(crate) headers: HeaderMap,
    /// As much of the body as was read.
    pub(crate) body: String,
    /// The body was longer than the request reads.
    pub(crate) truncated: bool,
}

impl DirectResponse {
    /// A header's value, where it is text.
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }
}

// Keystone's answer to a login has the token in a header: neither headers nor body are printed.
impl fmt::Debug for DirectResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DirectResponse")
            .field("status", &self.status)
            .field("reason", &self.reason)
            .field("truncated", &self.truncated)
            .finish_non_exhaustive()
    }
}

/// Why a call got no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FailureKind {
    /// No connection: refused, a name that does not resolve, no route. Nothing was sent.
    Connect,
    /// No connection in time. Nothing was sent.
    ConnectTimeout,
    /// The TLS handshake failed. Nothing was sent.
    Tls,
    /// Sent, and no whole answer in time.
    Timeout,
    /// Sent, and the connection closed first.
    Reset,
}

/// A call without an answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub(crate) struct DirectError {
    pub(crate) kind: FailureKind,
    pub(crate) message: String,
    /// What Node called it: `ECONNREFUSED`, `CERT_HAS_EXPIRED`.
    pub(crate) code: Option<&'static str>,
}

impl DirectError {
    pub(crate) fn new(
        kind: FailureKind,
        message: impl Into<String>,
        code: Option<&'static str>,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            code,
        }
    }

    /// The server could not be reached: another one may be asked.
    pub(crate) fn is_unreachable(&self) -> bool {
        matches!(
            self.kind,
            FailureKind::Connect | FailureKind::ConnectTimeout
        )
    }

    /// The request may have reached the server, which may then have done what it asks.
    pub(crate) fn may_have_been_sent(&self) -> bool {
        matches!(self.kind, FailureKind::Timeout | FailureKind::Reset)
    }
}

/// What a transport answers with.
pub(crate) type DirectFuture =
    Pin<Box<dyn Future<Output = Result<DirectResponse, DirectError>> + Send>>;

/// Sends one request. Tests put a fake of the same shape in its place.
pub(crate) type DirectTransport = Arc<dyn Fn(DirectRequest) -> DirectFuture + Send + Sync>;

/// The real transport.
pub(crate) fn direct_transport() -> DirectTransport {
    Arc::new(|request: DirectRequest| -> DirectFuture { Box::pin(send(request)) })
}

/// Sends `request` over a connection of its own.
pub(crate) async fn send(request: DirectRequest) -> Result<DirectResponse, DirectError> {
    let given_up_at = Instant::now() + request.timeout;
    let connecting = request
        .connect_timeout
        .map_or(request.timeout, |limit| limit.min(request.timeout));
    let outgoing = outgoing(&request)?;
    let stream = tokio::time::timeout(connecting, connect(&request))
        .await
        .map_err(|_| {
            let words = format!("no connection within {}ms", connecting.as_millis());
            DirectError::new(FailureKind::ConnectTimeout, words, None)
        })??;
    tokio::time::timeout_at(
        given_up_at,
        exchange(outgoing, stream, request.max_response_bytes),
    )
    .await
    .map_err(|_| {
        let words = format!("no answer within {}ms", request.timeout.as_millis());
        DirectError::new(FailureKind::Timeout, words, None)
    })?
}

/// The request as hyper sends it.
fn outgoing(request: &DirectRequest) -> Result<http::Request<Full<Bytes>>, DirectError> {
    let mut builder = http::Request::builder()
        .method(request.method.clone())
        .uri(request.path.as_str())
        .header(HOST, request.host_header())
        .header(CONNECTION, "close");
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder
        .body(Full::new(Bytes::from(
            request.body.clone().unwrap_or_default(),
        )))
        .map_err(|err| DirectError::new(FailureKind::Connect, err.to_string(), None))
}

/// A connection to the server, plain or secured.
trait Connection: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> Connection for T {}

async fn connect(request: &DirectRequest) -> Result<Box<dyn Connection>, DirectError> {
    if !request.is_https {
        return Ok(Box::new(connect_tcp(&request.host, request.port).await?));
    }
    let name = request.server_name.as_ref().unwrap_or(&request.host);
    let tls = tls_of(&request.trust)
        .map_err(|problem| DirectError::new(FailureKind::Tls, problem, Some("EPROTO")))?;
    let stream = connect_tcp(&request.host, request.port).await?;
    let secured = tls.connect(name, stream).await;
    let secured = secured.map_err(|error| no_tls(&error))?;
    if matches!(request.trust, Trust::Listed(_)) && !secured.presented().lists(name) {
        let code = Some(NameMismatch::CODE);
        let words = CERTIFICATE_NAMES_NO_ADDRESS.to_string();
        return Err(DirectError::new(FailureKind::Tls, words, code));
    }
    Ok(Box::new(secured))
}

async fn connect_tcp(host: &str, port: u16) -> Result<tokio::net::TcpStream, DirectError> {
    let not_found = |why: String| {
        let is_for_now = why.contains("Temporary failure") || why.contains("try again");
        let code = if is_for_now { "EAI_AGAIN" } else { "ENOTFOUND" };
        let words = format!("getaddrinfo {code} {host}{why}");
        DirectError::new(FailureKind::Connect, words, Some(code))
    };
    let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|err| not_found(format!(" ({err})")))?
        .collect();
    if addresses.is_empty() {
        return Err(not_found(String::new()));
    }
    connect_to_one_of(&addresses).await.map_err(|err| {
        let code = connect_code(&err);
        DirectError::new(FailureKind::Connect, format!("connect {err}"), code)
    })
}

/// What Node calls a failure of a connection, from the error the system gave.
fn connect_code(err: &io::Error) -> Option<&'static str> {
    Some(match err.kind() {
        ErrorKind::ConnectionRefused => "ECONNREFUSED",
        ErrorKind::HostUnreachable => "EHOSTUNREACH",
        ErrorKind::NetworkUnreachable => "ENETUNREACH",
        ErrorKind::TimedOut => "ETIMEDOUT",
        ErrorKind::ConnectionReset => "ECONNRESET",
        ErrorKind::AddrNotAvailable => "EADDRNOTAVAIL",
        _ => return None,
    })
}

/// What Node calls a file that cannot be read, or the system's words for it.
pub(crate) fn file_problem(err: &io::Error) -> String {
    match err.kind() {
        ErrorKind::NotFound => "ENOENT".to_string(),
        ErrorKind::PermissionDenied => "EACCES".to_string(),
        ErrorKind::IsADirectory => "EISDIR".to_string(),
        _ => err.to_string(),
    }
}

/// Stops the task that drives a connection when the call is over.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Sends the request and reads its answer, at most `max_response_bytes` of the body.
async fn exchange(
    outgoing: http::Request<Full<Bytes>>,
    stream: Box<dyn Connection>,
    max_response_bytes: usize,
) -> Result<DirectResponse, DirectError> {
    let reset = |why: String| DirectError::new(FailureKind::Reset, why, Some("ECONNRESET"));
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|err| reset(err.to_string()))?;
    let _driver = AbortOnDrop(tokio::spawn(async move {
        let _ = connection.await;
    }));
    let answer = sender
        .send_request(outgoing)
        .await
        .map_err(|err| reset(err.to_string()))?;
    let (parts, mut body) = answer.into_parts();
    let reason = match parts.extensions.get::<ReasonPhrase>() {
        Some(own) => String::from_utf8_lossy(own.as_bytes()).into_owned(),
        None => parts.status.canonical_reason().unwrap_or("").to_string(),
    };
    let mut received: Vec<u8> = Vec::new();
    let mut truncated = false;
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| {
            reset("the connection closed before the whole answer arrived".to_string())
        })?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        let room = max_response_bytes.saturating_sub(received.len());
        truncated = data.len() > room;
        received.extend_from_slice(&data[..data.len().min(room)]);
        if truncated {
            break;
        }
    }
    Ok(DirectResponse {
        status: parts.status.as_u16(),
        reason,
        headers: parts.headers,
        body: String::from_utf8_lossy(&received).into_owned(),
        truncated,
    })
}

// ---- Whom a server's certificate is trusted by -------------------------------------------------

/// What is said of a certificate that lists no address at all (`CERTIFICATE_NAMES_NO_ADDRESS`).
pub(crate) const CERTIFICATE_NAMES_NO_ADDRESS: &str =
    "the certificate names no address (it has no subjectAltName)";

/// The TLS of a call to a server whose certificate `trust` is about.
fn tls_of(trust: &Trust) -> Result<ClientTls, String> {
    let (check, roots) = match trust {
        Trust::Agent => (CertificateCheck::Required, agent_roots()),
        Trust::Only(pem) | Trust::Listed(pem) => {
            let roots = TrustRoots::of_pem(pem.as_bytes());
            if roots.is_empty() {
                return Err("the CA file holds no certificate the agent can trust".to_string());
            }
            (CertificateCheck::Required, roots)
        }
        Trust::Anyone => (CertificateCheck::Skipped, agent_roots()),
    };
    node_tls_config_with(check, &roots)
}

/// Why the TLS handshake failed, as Node called it and said it.
fn no_tls(error: &io::Error) -> DirectError {
    let Some(reason) = tls_error(error) else {
        let words = format!("the connection closed during the TLS handshake ({error})");
        let code = connect_code(error).or(Some("ECONNRESET"));
        return DirectError::new(FailureKind::Tls, words, code);
    };
    let code = match &reason {
        TlsError::Certificate(problem) => problem.code(),
        TlsError::Name(_) | TlsError::NoName(_) => NameMismatch::CODE,
        TlsError::Closed => "ECONNRESET",
        _ => "EPROTO",
    };
    let words = match &reason {
        TlsError::Name(mismatch) if mismatch.lists_no_names() => {
            CERTIFICATE_NAMES_NO_ADDRESS.to_string()
        }
        reason => reason.to_string(),
    };
    DirectError::new(FailureKind::Tls, words, Some(code))
}

#[cfg(test)]
mod tests;
