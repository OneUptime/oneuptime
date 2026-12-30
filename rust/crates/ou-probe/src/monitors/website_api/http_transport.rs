//! Direct hyper HTTP/1.1 + HTTP/2 transport for Website and API monitor hops (#21666):
//! - Raises HTTP/1.1 `max_headers` to `1000` (hyper's default is 100, rejecting valid sites).
//! - Rewrites `HTTP/2.0 ` status lines written over HTTP/1.1 connections to `HTTP/1.1 `
//!   (matching Node's `llhttp` and browsers).
//! - Streams raw response bytes with memory/size caps and decompresses via
//!   `ou_http_kit::decompress_bounded` (case-insensitive `gzip`/`x-gzip`, multi-member gzip,
//!   zlib + raw `deflate`, and `br`).

use super::*;
use crate::proxy_tunnel::{basic_credentials, open_tunnel, tls_to_proxy, Tunnel};
use http::Uri;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo};
use ou_http_kit::{
    connect_in_turn, connect_to_one_of, decompress_bounded, ensure_empty_body_content_length,
    has_supported_encoding, in_nodes_order, parse_content_encodings, unanswered_of_unreached,
    ChunkControl, DecompressError, Unreached, DEFAULT_ACCEPT_ENCODING,
};
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::lookup_host;

/// Maximum number of HTTP/1.1 response headers accepted by Website and API monitors (#21666).
pub(super) const MONITOR_MAX_RESPONSE_HEADERS: usize = 1000;

/// Leading prefix some gateways mistakenly write on an HTTP/1.1 connection.
const HTTP2_TEXT_PREFIX: &[u8; 9] = b"HTTP/2.0 ";
const HTTP1_TEXT_PREFIX: &[u8; 9] = b"HTTP/1.1 ";

/// Result of attempting a single HTTP hop.
pub(super) enum HopError {
    /// Server stapled an unreadable OCSP response; caller should retry without requesting OCSP.
    UnreadableOcsp,
    /// Classified attempt failure.
    Failed(AttemptFailure),
}

/// Response head plus unread streaming body from a single HTTP hop.
pub(super) struct HopResponse {
    pub(super) status: StatusCode,
    pub(super) headers: HeaderMap,
    pub(super) body: Incoming,
}

/// Wraps an HTTP/1.1 stream and rewrites a leading `HTTP/2.0 ` response status line to
/// `HTTP/1.1 ` without delaying short or non-matching responses.
struct Http1VersionFixStream<S> {
    inner: S,
    checked: bool,
    pending: Vec<u8>,
    pending_pos: usize,
}

impl<S> Http1VersionFixStream<S> {
    fn new(inner: S) -> Self {
        Self {
            inner,
            checked: false,
            pending: Vec::with_capacity(HTTP2_TEXT_PREFIX.len()),
            pending_pos: 0,
        }
    }

    fn flush_pending(&mut self, buf: &mut ReadBuf<'_>) -> bool {
        let avail = self.pending.len().saturating_sub(self.pending_pos);
        if avail == 0 {
            return false;
        }
        let n = avail.min(buf.remaining());
        buf.put_slice(&self.pending[self.pending_pos..self.pending_pos + n]);
        self.pending_pos += n;
        if self.pending_pos >= self.pending.len() {
            self.pending.clear();
            self.pending_pos = 0;
        }
        true
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Http1VersionFixStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        if this.checked {
            if this.flush_pending(buf) {
                return Poll::Ready(Ok(()));
            }
            return Pin::new(&mut this.inner).poll_read(cx, buf);
        }

        while this.pending.len() < HTTP2_TEXT_PREFIX.len() {
            let need = HTTP2_TEXT_PREFIX.len() - this.pending.len();
            let mut scratch = [0u8; 9];
            let mut tmp = ReadBuf::new(&mut scratch[..need]);
            match Pin::new(&mut this.inner).poll_read(cx, &mut tmp) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                Poll::Ready(Ok(())) => {
                    let read = tmp.filled();
                    if read.is_empty() {
                        // EOF before 9 bytes: hand over whatever arrived without stalling.
                        this.checked = true;
                        let _ = this.flush_pending(buf);
                        return Poll::Ready(Ok(()));
                    }
                    this.pending.extend_from_slice(read);
                    if !HTTP2_TEXT_PREFIX.starts_with(&this.pending) {
                        this.checked = true;
                        let _ = this.flush_pending(buf);
                        return Poll::Ready(Ok(()));
                    }
                }
            }
        }

        if this.pending.as_slice() == HTTP2_TEXT_PREFIX {
            this.pending.copy_from_slice(HTTP1_TEXT_PREFIX);
        }
        this.checked = true;
        let _ = this.flush_pending(buf);
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Http1VersionFixStream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

/// Sends a single HTTP/1.1 or HTTP/2 request hop directly or through the configured outbound
/// proxy, pinning every connection to `resolved_ips`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn send_monitor_http_hop(
    config: &HttpMonitorRequestConfig,
    validated_url: &Url,
    resolved_ips: &[IpAddr],
    hop: &RedirectStepState,
    tls_connector: &Connector,
    clock: &ConnectClock,
    attempt_deadline: Instant,
) -> Result<HopResponse, HopError> {
    let raw_host = validated_url.host_str().unwrap_or("");
    let bare_host = raw_host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let is_https = validated_url.scheme().eq_ignore_ascii_case("https");
    let target_port = validated_url
        .port_or_known_default()
        .unwrap_or(if is_https { 443 } else { 80 });
    let is_ipv6_dest = is_ipv6_destination(&bare_host, resolved_ips);
    let target_authority = authority(raw_host, target_port);

    let mut headers = hop.headers.clone();
    let send_body = if hop.method == Method::HEAD {
        None
    } else {
        hop.body.clone()
    };
    ensure_empty_body_content_length(&hop.method, &mut headers, send_body.as_ref());
    if !headers.contains_key(header::ACCEPT_ENCODING) {
        headers.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static(DEFAULT_ACCEPT_ENCODING),
        );
    }
    let body_bytes = send_body.unwrap_or_default();
    if !body_bytes.is_empty()
        && !headers.contains_key(header::CONTENT_LENGTH)
        && !headers.contains_key(header::TRANSFER_ENCODING)
    {
        if let Ok(len) = HeaderValue::from_str(&body_bytes.len().to_string()) {
            headers.insert(header::CONTENT_LENGTH, len);
        }
    }

    let host_header = match validated_url.port() {
        Some(port) => format!("{raw_host}:{port}"),
        None => raw_host.to_string(),
    };
    let proxied = config
        .proxy
        .proxy_for(validated_url)
        .zip(resolved_ips.first());

    if let Some((proxy, &pinned_ip)) = proxied {
        if is_https {
            let pinned_authority = authority(&pinned_ip.to_string(), target_port);
            let tunnel = open_tunnel(proxy, &pinned_authority, config.trusted_cas.certificates())
                .await
                .map_err(|err| HopError::Failed(classify_tunnel_error(&err, &target_authority)))?;
            let tls_stream = tls_connector
                .connect(&bare_host, tunnel)
                .await
                .map_err(|err| classify_tls_io_error(&err, &bare_host, is_ipv6_dest))?;
            if tls_stream.session().alpn() == Some(b"h2") {
                return send_h2(
                    tls_stream,
                    hop.method.clone(),
                    validated_url,
                    headers,
                    body_bytes,
                    &bare_host,
                    is_ipv6_dest,
                )
                .await;
            }
            return send_h1(
                Http1VersionFixStream::new(tls_stream),
                hop.method.clone(),
                origin_form_uri(validated_url)?,
                &host_header,
                headers,
                body_bytes,
                &bare_host,
                is_ipv6_dest,
            )
            .await;
        }

        // Plain HTTP through outbound proxy: ask the proxy for the approved IP with original Host.
        let proxy_stream =
            connect_http_proxy(proxy, config.trusted_cas.certificates(), &target_authority).await?;
        if let Some(creds) = basic_credentials(proxy) {
            if !headers.contains_key(header::PROXY_AUTHORIZATION) {
                if let Ok(val) = HeaderValue::from_str(&format!("Basic {creds}")) {
                    headers.insert(header::PROXY_AUTHORIZATION, val);
                }
            }
        }
        let mut req_url = validated_url.clone();
        let _ = req_url.set_ip_host(pinned_ip);
        let uri = req_url.as_str().parse::<Uri>().map_err(|err| {
            HopError::Failed(answered_badly(
                "INVALID_URL",
                "Invalid request URL.",
                err.to_string(),
            ))
        })?;
        return send_h1(
            Http1VersionFixStream::new(proxy_stream),
            hop.method.clone(),
            uri,
            &host_header,
            headers,
            body_bytes,
            &bare_host,
            is_ipv6_dest,
        )
        .await;
    }

    // Direct connection pinned to resolved_ips (or literal IP in URL).
    let addrs = dial_addresses(&bare_host, resolved_ips, target_port);
    clock.mark_opened();
    let deadline = tokio::time::Instant::from_std(attempt_deadline);
    let tcp = connect_in_turn(&addrs, Some(deadline))
        .await
        .map_err(|unreached| HopError::Failed(classify_unreached(&unreached, &bare_host)))?;
    let _ = tcp.set_nodelay(true);

    if is_https {
        let tls_stream = tls_connector
            .connect(&bare_host, tcp)
            .await
            .map_err(|err| classify_tls_io_error(&err, &bare_host, is_ipv6_dest))?;
        clock.mark_ready();
        if tls_stream.session().alpn() == Some(b"h2") {
            return send_h2(
                tls_stream,
                hop.method.clone(),
                validated_url,
                headers,
                body_bytes,
                &bare_host,
                is_ipv6_dest,
            )
            .await;
        }
        return send_h1(
            Http1VersionFixStream::new(tls_stream),
            hop.method.clone(),
            origin_form_uri(validated_url)?,
            &host_header,
            headers,
            body_bytes,
            &bare_host,
            is_ipv6_dest,
        )
        .await;
    }

    clock.mark_ready();
    send_h1(
        Http1VersionFixStream::new(tcp),
        hop.method.clone(),
        origin_form_uri(validated_url)?,
        &host_header,
        headers,
        body_bytes,
        &bare_host,
        is_ipv6_dest,
    )
    .await
}

async fn connect_http_proxy(
    proxy: &Url,
    extra_roots: &[CertificateDer<'static>],
    target_authority: &str,
) -> Result<Box<dyn Tunnel>, HopError> {
    let host = proxy.host_str().unwrap_or_default();
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    let port = proxy.port_or_known_default().unwrap_or(80);
    let tcp = async {
        let addrs: Vec<SocketAddr> = lookup_host((bare_host, port)).await?.collect();
        connect_to_one_of(&addrs).await
    }
    .await
    .map_err(|err| {
        HopError::Failed(AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("PROXY_CONNECTION_FAILED".to_string()),
            failure_cause: format!(
                "The outbound proxy could not be reached, so the request to {target_authority} was not sent."
            ),
            error_description: DESC_CONNECTION_REFUSED.to_string(),
            raw_error_message: Some(err.to_string()),
            is_timeout: err.kind() == std::io::ErrorKind::TimedOut,
            refusal: None,
        })
    })?;
    if proxy.scheme().eq_ignore_ascii_case("https") {
        let tls = tls_to_proxy(bare_host, tcp, extra_roots).await.map_err(|err| {
            HopError::Failed(AttemptFailure {
                phase: RequestFailedPhase::TlsHandshake,
                error_code: Some("TLS_ERROR".to_string()),
                failure_cause: format!(
                    "The TLS handshake with the outbound proxy failed, so the request to {target_authority} was not sent."
                ),
                error_description: DESC_TLS_HANDSHAKE_FAILED.to_string(),
                raw_error_message: Some(err.to_string()),
                is_timeout: false,
                refusal: None,
            })
        })?;
        return Ok(Box::new(tls));
    }
    Ok(Box::new(tcp))
}

fn dial_addresses(bare_host: &str, resolved_ips: &[IpAddr], port: u16) -> Vec<SocketAddr> {
    if !resolved_ips.is_empty() {
        return in_nodes_order(resolved_ips.iter().map(|&ip| SocketAddr::new(ip, port)));
    }
    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        return vec![SocketAddr::new(ip, port)];
    }
    Vec::new()
}

fn origin_form_uri(url: &Url) -> Result<Uri, HopError> {
    let path_and_query = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_string(),
    };
    let pq = if path_and_query.is_empty() {
        "/".to_string()
    } else {
        path_and_query
    };
    pq.parse::<Uri>().map_err(|err| {
        HopError::Failed(answered_badly(
            "INVALID_URL",
            "Invalid request URI.",
            err.to_string(),
        ))
    })
}

#[allow(clippy::too_many_arguments)]
async fn send_h1<S>(
    stream: S,
    method: Method,
    uri: Uri,
    host_header: &str,
    mut headers: HeaderMap,
    body_bytes: Bytes,
    bare_host: &str,
    is_ipv6_dest: bool,
) -> Result<HopResponse, HopError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    if !headers.contains_key(header::HOST) {
        if let Ok(hv) = HeaderValue::from_str(host_header) {
            headers.insert(header::HOST, hv);
        }
    }
    let (mut sender, conn) = hyper::client::conn::http1::Builder::new()
        .max_headers(MONITOR_MAX_RESPONSE_HEADERS)
        .allow_spaces_after_header_name_in_responses(true)
        .handshake(TokioIo::new(stream))
        .await
        .map_err(|err| HopError::Failed(classify_hyper_error(&err, bare_host, is_ipv6_dest)))?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder = http::Request::builder().method(method).uri(uri);
    if let Some(req_headers) = builder.headers_mut() {
        *req_headers = headers;
    }
    let req = builder.body(Full::new(body_bytes)).map_err(|err| {
        HopError::Failed(answered_badly(
            "INVALID_REQUEST",
            "Failed to build HTTP request.",
            err.to_string(),
        ))
    })?;
    let resp = sender
        .send_request(req)
        .await
        .map_err(|err| HopError::Failed(classify_hyper_error(&err, bare_host, is_ipv6_dest)))?;
    let (parts, body) = resp.into_parts();
    Ok(HopResponse {
        status: parts.status,
        headers: parts.headers,
        body,
    })
}

async fn send_h2<S>(
    stream: S,
    method: Method,
    url: &Url,
    mut headers: HeaderMap,
    body_bytes: Bytes,
    bare_host: &str,
    is_ipv6_dest: bool,
) -> Result<HopResponse, HopError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    // Strip HTTP/1.1 connection-specific headers disallowed in HTTP/2.
    headers.remove(header::CONNECTION);
    headers.remove("keep-alive");
    headers.remove("proxy-connection");
    headers.remove(header::TRANSFER_ENCODING);
    headers.remove(header::UPGRADE);

    let uri = url.as_str().parse::<Uri>().map_err(|err| {
        HopError::Failed(answered_badly(
            "INVALID_URL",
            "Invalid request URI.",
            err.to_string(),
        ))
    })?;
    let (mut sender, conn) = hyper::client::conn::http2::Builder::new(TokioExecutor::new())
        .handshake(TokioIo::new(stream))
        .await
        .map_err(|err| HopError::Failed(classify_hyper_error(&err, bare_host, is_ipv6_dest)))?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder = http::Request::builder().method(method).uri(uri);
    if let Some(req_headers) = builder.headers_mut() {
        *req_headers = headers;
    }
    let req = builder.body(Full::new(body_bytes)).map_err(|err| {
        HopError::Failed(answered_badly(
            "INVALID_REQUEST",
            "Failed to build HTTP/2 request.",
            err.to_string(),
        ))
    })?;
    let resp = sender
        .send_request(req)
        .await
        .map_err(|err| HopError::Failed(classify_hyper_error(&err, bare_host, is_ipv6_dest)))?;
    let (parts, body) = resp.into_parts();
    Ok(HopResponse {
        status: parts.status,
        headers: parts.headers,
        body,
    })
}

/// Reads a hyper response body bounded by `max_bytes` and decompresses supported
/// `Content-Encoding` layers (stripping `Content-Encoding` and `Content-Length` headers).
pub(super) async fn read_and_decompress_hyper_body(
    mut body: Incoming,
    method: &Method,
    resp_headers: &mut HeaderMap,
    max_bytes: usize,
) -> Result<Bytes, AttemptFailure> {
    if *method == Method::HEAD {
        return Ok(Bytes::new());
    }
    let too_large = || {
        let words = "Remote response exceeded the allowed size.";
        answered_badly(RESPONSE_TOO_LARGE, words, words.to_string())
    };
    let no_memory = || {
        let words = "The probe had no memory left to read the answer.";
        AttemptFailure {
            refusal: Some(Refusal::NoMemory),
            ..answered_badly("NO_MEMORY_LEFT", words, words.to_string())
        }
    };

    if let Some(content_len) = resp_headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        if content_len > max_bytes as u64 {
            return Err(too_large());
        }
    }

    let encodings = parse_content_encodings(resp_headers);
    let decompress = *method != Method::HEAD && has_supported_encoding(&encodings);
    if decompress {
        resp_headers.remove(header::CONTENT_ENCODING);
        resp_headers.remove(header::CONTENT_LENGTH);
    }

    let mut raw = Vec::new();
    while let Some(frame) = body.frame().await {
        match frame {
            Ok(frame) => {
                if let Some(data) = frame.data_ref() {
                    if raw.len().saturating_add(data.len()) > max_bytes {
                        return Err(too_large());
                    }
                    raw.extend_from_slice(data);
                    answers_memory::hold(raw.len(), max_bytes).map_err(|_| no_memory())?;
                }
            }
            Err(err) => return Err(classify_hyper_body_error(&err)),
        }
    }

    if !decompress || raw.is_empty() {
        return Ok(Bytes::from(raw));
    }

    match decompress_bounded(&raw, &encodings, max_bytes, true, |chunk, written| {
        let next = written.saturating_add(chunk.len());
        if next > max_bytes {
            return Err(DecompressError::TooLarge { received: next });
        }
        answers_memory::hold(next, max_bytes)
            .map_err(|_| DecompressError::NoMemory { received: next })?;
        Ok(ChunkControl::Continue)
    }) {
        Ok(bytes) => Ok(Bytes::from(bytes)),
        Err(DecompressError::TooLarge { .. }) => Err(too_large()),
        Err(DecompressError::NoMemory { .. } | DecompressError::BudgetSpent { .. }) => {
            Err(no_memory())
        }
        Err(DecompressError::InvalidData(raw_msg)) => {
            let words = "The response could not be decompressed. It is not compressed as its Content-Encoding header says.";
            Err(answered_badly("Z_DATA_ERROR", words, raw_msg))
        }
    }
}

fn classify_unreached(unreached: &[Unreached], host: &str) -> AttemptFailure {
    if let Some(one) = most_telling(unreached) {
        let failure = classify_io_error(&one.error, host, one.address.is_ipv6(), None);
        return AttemptFailure {
            raw_error_message: Some(unanswered_of_unreached(unreached).to_string()),
            ..failure
        };
    }
    classify_io_error(
        &std::io::Error::new(std::io::ErrorKind::NotFound, "no address"),
        host,
        false,
        None,
    )
}

fn classify_tls_io_error(err: &std::io::Error, host: &str, is_ipv6_dest: bool) -> HopError {
    let hung_up = |words: &str| {
        HopError::Failed(AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ECONNRESET".to_string()),
            failure_cause: words.to_string(),
            error_description: DESC_CONNECTION_RESET.to_string(),
            raw_error_message: Some(words.to_string()),
            is_timeout: false,
            refusal: None,
        })
    };
    if let Some(tls_err) = causes(err).find_map(|c| c.downcast_ref::<TlsError>()) {
        if *tls_err == TlsError::UnreadableOcsp {
            return HopError::UnreadableOcsp;
        }
        if *tls_err == TlsError::Closed {
            return hung_up(CLOSED_IN_HANDSHAKE);
        }
        if let Some(fault) = CertificateFault::of(tls_err) {
            return HopError::Failed(classify_certificate_fault(fault));
        }
        return HopError::Failed(AttemptFailure {
            phase: RequestFailedPhase::TlsHandshake,
            error_code: Some("TLS_ERROR".to_string()),
            failure_cause: handshake_words(tls_err),
            error_description: DESC_TLS_HANDSHAKE_FAILED.to_string(),
            raw_error_message: Some(tls_err.to_string()),
            is_timeout: false,
            refusal: None,
        });
    }
    if err.kind() == std::io::ErrorKind::UnexpectedEof {
        return hung_up(CLOSED_IN_HANDSHAKE);
    }
    HopError::Failed(classify_io_error(err, host, is_ipv6_dest, None))
}

fn classify_hyper_error(err: &hyper::Error, host: &str, is_ipv6_dest: bool) -> AttemptFailure {
    if let Some(io_err) = causes(err)
        .filter_map(|c| c.downcast_ref::<std::io::Error>())
        .last()
    {
        return classify_io_error(io_err, host, is_ipv6_dest, None);
    }
    if err.is_parse() {
        return not_http(err);
    }
    if err.is_incomplete_message() || err.is_closed() || err.is_canceled() {
        return AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ECONNRESET".to_string()),
            failure_cause: "socket hang up".to_string(),
            error_description: DESC_CONNECTION_RESET.to_string(),
            raw_error_message: Some("socket hang up".to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    classify_error_text(&err.to_string(), false)
}

fn classify_hyper_body_error(err: &hyper::Error) -> AttemptFailure {
    let is_invalid_http_io = causes(err)
        .find_map(|c| c.downcast_ref::<std::io::Error>())
        .is_some_and(|io_err| {
            matches!(
                io_err.kind(),
                std::io::ErrorKind::InvalidInput | std::io::ErrorKind::InvalidData
            )
        });
    if err.is_parse() || is_invalid_http_io {
        let words = "The server's answer is not valid HTTP/1.1.";
        return answered_badly("INVALID_HTTP_RESPONSE", words, err.to_string());
    }
    let words = "The connection closed before the whole response arrived.";
    AttemptFailure {
        phase: RequestFailedPhase::TcpConnection,
        error_code: Some("ECONNRESET".to_string()),
        failure_cause: words.to_string(),
        error_description: DESC_CONNECTION_RESET.to_string(),
        raw_error_message: Some(err.to_string()),
        is_timeout: false,
        refusal: None,
    }
}
