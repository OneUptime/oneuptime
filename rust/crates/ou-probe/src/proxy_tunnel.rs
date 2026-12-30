//! The tunnels (`CONNECT`) through the probe's proxy that reqwest does not open itself (#14006):
//!
//!   - an SSL Certificate check's, to the host and port it checks, as the Node probe's
//!     `SSLMonitor` opened one through its proxy agent;
//!   - a Website or API check's to an `https:` URL, to the address its URL check approved
//!     rather than to the name, which the proxy would look up again, as the Node probe's
//!     `PinnedHttpsProxyAgent` opened it. reqwest opens a tunnel to the URL's name only, so it
//!     is handed a proxy of the probe's own on 127.0.0.1 ([`PinnedTunnel`]) that opens this one.

use crate::trusted_ca::roots_with;
use axum::serve::Listener;
use base64::Engine;
use ou_http_kit::connect_to_one_of;
use ou_tls::{Check, Connector, Options, TlsStream};
use parking_lot::Mutex;
use percent_encoding::percent_decode_str;
use rustls_pki_types::CertificateDer;
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{lookup_host, TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;
use url::Url;

/// A connection a check speaks through: to its server, or to it through the proxy.
pub trait Tunnel: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> Tunnel for T {}

/// The most of a request's or an answer's head that is read: a request line or a status line
/// and a few headers.
const MAX_HEAD_BYTES: usize = 16 * 1024;

/// Structured classification of a failed outbound proxy tunnel attempt so callers
/// (such as Website/API checks) can format it in `ProxyTunnelRefusal`'s address-free
/// words without parsing the display string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelErrorKind {
    /// Failed to establish TCP connection to the proxy itself.
    ConnectFailed {
        /// Underlying IO error kind, if available.
        io_kind: std::io::ErrorKind,
    },
    /// TLS handshake with an `https://` proxy failed.
    TlsFailed,
    /// Proxy closed or errored before returning a complete `CONNECT` response head.
    Unanswered {
        /// True when the proxy closed the connection (EOF) before answering.
        eof: bool,
        /// Underlying IO error kind.
        io_kind: std::io::ErrorKind,
    },
    /// Proxy replied to `CONNECT` with a non-2xx status line (or non-HTTP banner).
    Refused {
        /// First line of the proxy's reply (e.g. `HTTP/1.1 403 Forbidden` or `SSH-2.0-OpenSSH`).
        status_line: String,
        /// Parsed HTTP status code if the reply began with `HTTP/`.
        status_code: Option<u16>,
    },
}

/// Why a tunnel through the proxy was not opened. It names the proxy by its address only,
/// never with the user name and password its URL may hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelError {
    message: String,
    kind: TunnelErrorKind,
}

impl TunnelError {
    /// Structured reason this tunnel failed.
    pub fn kind(&self) -> &TunnelErrorKind {
        &self.kind
    }
}

impl fmt::Display for TunnelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TunnelError {}

/// `host:port` as `CONNECT` names it: an IPv6 address in brackets.
pub fn authority(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// The proxy's address, `host:port`, for messages.
fn proxy_address(proxy: &Url) -> String {
    authority(
        proxy.host_str().unwrap_or_default(),
        proxy.port_or_known_default().unwrap_or(80),
    )
}

/// The `Proxy-Authorization` credentials the proxy's URL holds, as Node's proxy agents sent
/// them: its user name and password, percent-decoded.
pub(crate) fn basic_credentials(proxy: &Url) -> Option<String> {
    if proxy.username().is_empty() && proxy.password().is_none() {
        return None;
    }
    let decode = |part: &str| percent_decode_str(part).decode_utf8_lossy().into_owned();
    let pair = format!(
        "{}:{}",
        decode(proxy.username()),
        decode(proxy.password().unwrap_or_default())
    );
    Some(base64::engine::general_purpose::STANDARD.encode(pair))
}

/// TLS over `tcp` to the proxy at `host`, trusting `extra_roots` beside what the probe trusts and
/// checking as the installation says.
pub(crate) async fn tls_to_proxy(
    host: &str,
    tcp: TcpStream,
    extra_roots: &[CertificateDer<'static>],
) -> std::io::Result<TlsStream<TcpStream>> {
    let options = Options {
        check: Check::of_process(),
        ..Options::default()
    };
    let connector = Connector::new(&roots_with(extra_roots), options)?;
    connector.connect(host, tcp).await
}

/// Reads an HTTP head, to the blank line that ends it, a byte at a time: whatever follows it
/// is the tunnel's, and stays unread.
async fn read_head<S: AsyncRead + Unpin + ?Sized>(stream: &mut S) -> std::io::Result<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_HEAD_BYTES {
            return Err(std::io::Error::other("its answer did not end"));
        }
        head.push(stream.read_u8().await?);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// The status code of an HTTP answer's head, if it is one.
fn status_of(head: &str) -> Option<u16> {
    let mut parts = head.lines().next()?.split_whitespace();
    let version = parts.next()?;
    let code = parts.next()?.parse().ok()?;
    version.starts_with("HTTP/").then_some(code)
}

/// Opens a tunnel through `proxy` to `target` (see [`authority`]), trusting `extra_roots`
/// beside the public certificate authorities when the proxy is an `https:` one. The proxy's
/// user name and password, when its URL holds them, go with the request.
pub async fn open_tunnel(
    proxy: &Url,
    target: &str,
    extra_roots: &[CertificateDer<'static>],
) -> Result<Box<dyn Tunnel>, TunnelError> {
    let address = proxy_address(proxy);
    let host = proxy.host_str().unwrap_or_default();
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    let port = proxy.port_or_known_default().unwrap_or(80);
    let connecting = async {
        let addresses: Vec<SocketAddr> = lookup_host((bare_host, port)).await?.collect();
        connect_to_one_of(&addresses).await
    };
    let tcp = connecting.await.map_err(|e| TunnelError {
        message: format!("could not connect to the proxy {address}: {e}"),
        kind: TunnelErrorKind::ConnectFailed { io_kind: e.kind() },
    })?;
    let mut stream: Box<dyn Tunnel> = if proxy.scheme() == "https" {
        let tls = tls_to_proxy(bare_host, tcp, extra_roots).await;
        Box::new(tls.map_err(|e| TunnelError {
            message: format!("the TLS handshake with the proxy {address} failed: {e}"),
            kind: TunnelErrorKind::TlsFailed,
        })?)
    } else {
        Box::new(tcp)
    };
    let credentials = basic_credentials(proxy)
        .map(|credentials| format!("Proxy-Authorization: Basic {credentials}\r\n"))
        .unwrap_or_default();
    let request = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n{credentials}\r\n");
    let unanswered = |e: std::io::Error| TunnelError {
        message: format!("the proxy {address} did not answer: {e}"),
        kind: TunnelErrorKind::Unanswered {
            eof: e.kind() == std::io::ErrorKind::UnexpectedEof,
            io_kind: e.kind(),
        },
    };
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(unanswered)?;
    let head = read_head(&mut stream).await.map_err(unanswered)?;
    let status = status_of(&head);
    match status {
        Some(200..=299) => Ok(stream),
        _ => {
            let status_line = head.lines().next().unwrap_or_default().to_string();
            Err(TunnelError {
                message: format!(
                    "the proxy {address} did not open a tunnel to {target}: it answered \"{status_line}\""
                ),
                kind: TunnelErrorKind::Refused {
                    status_line,
                    status_code: status,
                },
            })
        }
    }
}

/// What the probe's own proxy answers a request without its key.
const NOT_ITS_KEY: &str = "HTTP/1.1 407 Proxy Authentication Required\r\n\r\n";

/// What it answers a request for a tunnel it was not started for.
const NOT_ITS_TARGET: &str = "HTTP/1.1 403 Forbidden\r\n\r\n";

/// What it answers when the tunnel through the probe's proxy was not opened.
const NOT_OPENED: &str = "HTTP/1.1 502 Bad Gateway\r\n\r\n";

/// What it answers when it was.
const OPENED: &[u8] = b"HTTP/1.1 200 Connection established\r\n\r\n";

/// A proxy of the probe's own, on 127.0.0.1, that a Website or API check's request to an
/// `https:` URL goes through. reqwest asks it for a tunnel to the URL's host and port, and it
/// opens one through the probe's proxy to the address the check's URL check approved, as the
/// Node probe's `PinnedHttpsProxyAgent` did; the TLS inside it is reqwest's, to the URL's
/// name. It opens that tunnel only, and only for a request with its key: nothing else on the
/// machine can use it. It closes when dropped.
#[derive(Debug)]
pub struct PinnedTunnel {
    url: Url,
    refusal: Arc<Mutex<Option<TunnelError>>>,
    closed: CancellationToken,
    task: JoinHandle<()>,
}

/// What a [`PinnedTunnel`] lets through, and where it opens its tunnel.
struct Gate {
    credentials: String,
    target: String,
    pinned: String,
    proxy: Url,
    extra_roots: Vec<CertificateDer<'static>>,
    refusal: Arc<Mutex<Option<TunnelError>>>,
}

impl PinnedTunnel {
    /// Starts one that opens tunnels to `pinned` through `proxy` for requests to `target`
    /// (see [`authority`]), trusting `extra_roots` when the proxy is an `https:` one.
    pub async fn start(
        proxy: &Url,
        target: String,
        pinned: SocketAddr,
        extra_roots: &[CertificateDer<'static>],
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let key = hex::encode(rand::random::<[u8; 32]>());
        let url = Url::parse(&format!("http://probe:{key}@127.0.0.1:{port}"))
            .map_err(std::io::Error::other)?;
        let refusal = Arc::new(Mutex::new(None));
        let gate = Gate {
            credentials: base64::engine::general_purpose::STANDARD.encode(format!("probe:{key}")),
            target,
            pinned: authority(&pinned.ip().to_string(), pinned.port()),
            proxy: proxy.clone(),
            extra_roots: extra_roots.to_vec(),
            refusal: Arc::clone(&refusal),
        };
        let closed = CancellationToken::new();
        let task = tokio::spawn(serve(listener, Arc::new(gate), closed.clone()));
        Ok(Self {
            url,
            refusal,
            closed,
            task,
        })
    }

    /// The URL reqwest is to take as its proxy, key and all.
    pub fn url(&self) -> &Url {
        &self.url
    }

    /// Why the tunnel through the probe's proxy was not opened, if it was not.
    pub fn refusal(&self) -> Option<String> {
        self.refusal.lock().as_ref().map(ToString::to_string)
    }

    /// Structured reason why the tunnel through the probe's proxy was not opened.
    pub fn refusal_error(&self) -> Option<TunnelError> {
        self.refusal.lock().clone()
    }

    /// Closes it, and waits until it has.
    #[cfg(test)]
    async fn close(mut self) -> Result<(), tokio::task::JoinError> {
        self.closed.cancel();
        (&mut self.task).await
    }
}

impl Drop for PinnedTunnel {
    fn drop(&mut self) {
        self.closed.cancel();
        self.task.abort();
    }
}

/// Answers the connections to `listener` until `closed`; those still open close with it. One that
/// cannot be accepted is said in the log, and the next is tried a moment later.
async fn serve(mut listener: TcpListener, gate: Arc<Gate>, closed: CancellationToken) {
    let mut relays = JoinSet::new();
    loop {
        let stream = tokio::select! {
            () = closed.cancelled() => break,
            accepted = next_connection(&mut listener) => accepted,
        };
        relays.spawn(relay(stream, Arc::clone(&gate)));
    }
}

/// The next connection to `listener`. What is written to it is sent at once: the time of a check
/// is measured through it.
async fn next_connection(listener: &mut TcpListener) -> TcpStream {
    let (stream, _) = Listener::accept(listener).await;
    let _ = stream.set_nodelay(true);
    stream
}

impl Gate {
    /// Whether the request with `head` carries the key and asks for the tunnel this was
    /// started for; what to answer it when not.
    fn admit(&self, head: &str) -> Result<(), &'static str> {
        let mut lines = head.split("\r\n");
        let request_line = lines.next().unwrap_or_default();
        let presented = lines
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.trim().eq_ignore_ascii_case("proxy-authorization"))
            .and_then(|(_, value)| value.trim().strip_prefix("Basic "))
            .unwrap_or_default();
        if !bool::from(presented.as_bytes().ct_eq(self.credentials.as_bytes())) {
            return Err(NOT_ITS_KEY);
        }
        let target = request_line
            .strip_prefix("CONNECT ")
            .and_then(|rest| rest.strip_suffix(" HTTP/1.1"));
        match target {
            Some(target) if target.eq_ignore_ascii_case(&self.target) => Ok(()),
            _ => Err(NOT_ITS_TARGET),
        }
    }
}

/// Answers one connection to a [`PinnedTunnel`]: opens the tunnel it asks for, if it may,
/// and carries what passes through it.
async fn relay(mut local: TcpStream, gate: Arc<Gate>) {
    // A connection that ends before it asks is refused as one without the key is.
    let head = read_head(&mut local).await.unwrap_or_default();
    let answer = match gate.admit(&head) {
        Err(answer) => answer,
        Ok(()) => match open_tunnel(&gate.proxy, &gate.pinned, &gate.extra_roots).await {
            Ok(mut tunnel) => {
                let _ = carry(&mut local, &mut tunnel).await;
                return;
            }
            Err(refusal) => {
                *gate.refusal.lock() = Some(refusal);
                NOT_OPENED
            }
        },
    };
    let _ = local.write_all(answer.as_bytes()).await;
}

/// Tells `local` its tunnel is open, then carries what passes between it and `tunnel`.
async fn carry(local: &mut TcpStream, tunnel: &mut Box<dyn Tunnel>) -> std::io::Result<()> {
    local.write_all(OPENED).await?;
    tokio::io::copy_bidirectional(local, tunnel).await?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::test_support::{localhost_leaf, TestCa};
    use ou_testkit::FailingListener;
    use rustls::crypto::aws_lc_rs;
    use rustls_pki_types::PrivateKeyDer;
    use std::net::IpAddr;
    use std::time::Duration;
    use tokio::io::AsyncBufReadExt;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    /// What a [`FakeProxy`] answers `CONNECT`, after which it carries the tunnel to the server
    /// it was started for, whatever address the request names.
    #[derive(Clone, Copy)]
    pub(crate) enum ProxyAnswer {
        Opens,
        /// Opens tunnels, but never answers a request that names this.
        OpensUnless(&'static str),
        Answers(&'static str),
        Closes,
        Rambles,
    }

    /// A proxy for tests: records the head of each `CONNECT` it is sent.
    pub(crate) struct FakeProxy {
        pub(crate) url: Url,
        /// `url` without its user name and password.
        pub(crate) anonymous_url: Url,
        pub(crate) requests: Arc<Mutex<Vec<String>>>,
        task: JoinHandle<()>,
    }

    impl Drop for FakeProxy {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl FakeProxy {
        /// Starts one on 127.0.0.1 whose tunnels lead to `server`; with `tls`, it speaks TLS
        /// as `localhost` with `tls`'s certificate first.
        pub(crate) async fn start(
            server: SocketAddr,
            answer: ProxyAnswer,
            tls: Option<(Vec<u8>, PrivateKeyDer<'static>)>,
        ) -> TestResult<Self> {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let port = listener.local_addr()?.port();
            let acceptor = match tls {
                Some((cert, key)) => Some(tokio_rustls::TlsAcceptor::from(Arc::new(
                    rustls::ServerConfig::builder_with_provider(Arc::new(
                        aws_lc_rs::default_provider(),
                    ))
                    .with_safe_default_protocol_versions()?
                    .with_no_client_auth()
                    .with_single_cert(vec![CertificateDer::from(cert)], key)?,
                ))),
                None => None,
            };
            let scheme = if acceptor.is_some() { "https" } else { "http" };
            let requests = Arc::new(Mutex::new(Vec::new()));
            let recorded = Arc::clone(&requests);
            let task = tokio::spawn(async move {
                loop {
                    let accepted = listener.accept().await;
                    let recorded = Arc::clone(&recorded);
                    tokio::spawn(act_as_proxy(
                        accepted,
                        acceptor.clone(),
                        answer,
                        recorded,
                        server,
                    ));
                }
            });
            Ok(Self {
                url: Url::parse(&format!("{scheme}://user%40corp:p%3Ass@localhost:{port}"))?,
                anonymous_url: Url::parse(&format!("{scheme}://localhost:{port}"))?,
                requests,
                task,
            })
        }

        pub(crate) fn requests(&self) -> Vec<String> {
            self.requests.lock().clone()
        }
    }

    /// Answers the connection `accepted` as a proxy that answers `CONNECT` with `answer`,
    /// recording the head of what it was sent in `recorded`; with `acceptor`, it speaks TLS
    /// first. An answer of 200 opens a tunnel to `server`.
    async fn act_as_proxy(
        accepted: std::io::Result<(TcpStream, SocketAddr)>,
        acceptor: Option<tokio_rustls::TlsAcceptor>,
        answer: ProxyAnswer,
        recorded: Arc<Mutex<Vec<String>>>,
        server: SocketAddr,
    ) -> std::io::Result<()> {
        let (stream, _) = accepted?;
        let mut client: Box<dyn Tunnel> = match acceptor {
            Some(acceptor) => Box::new(acceptor.accept(stream).await?),
            None => Box::new(stream),
        };
        let head = read_head(&mut client).await.unwrap_or_default();
        let is_ignored = matches!(answer, ProxyAnswer::OpensUnless(name) if head.contains(name));
        recorded.lock().push(head);
        if is_ignored {
            // Until the client hangs up.
            return client.read_to_end(&mut Vec::new()).await.map(drop);
        }
        let answer = match answer {
            ProxyAnswer::Opens | ProxyAnswer::OpensUnless(_) => {
                "HTTP/1.1 200 Connection established\r\n\r\n"
            }
            ProxyAnswer::Answers(answer) => answer,
            ProxyAnswer::Closes => return Ok(()),
            ProxyAnswer::Rambles => return client.write_all(&[b'x'; MAX_HEAD_BYTES]).await,
        };
        client.write_all(answer.as_bytes()).await?;
        if status_of(answer) != Some(200) {
            return Ok(());
        }
        let mut upstream = TcpStream::connect(server).await?;
        tokio::io::copy_bidirectional(&mut client, &mut upstream)
            .await
            .map(drop)
    }

    /// An echo server on 127.0.0.1: answers the first line of each connection with that line.
    async fn echo_server() -> TestResult<(SocketAddr, JoinHandle<()>)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let task = tokio::spawn(async move {
            loop {
                let accepted = listener.accept().await;
                tokio::spawn(echo(accepted));
            }
        });
        Ok((address, task))
    }

    /// Answers the first line `accepted` is sent with that line.
    async fn echo(accepted: std::io::Result<(TcpStream, SocketAddr)>) -> std::io::Result<()> {
        let (read, mut write) = accepted?.0.into_split();
        let line = tokio::io::BufReader::new(read).lines().next_line().await?;
        write
            .write_all(format!("{}\n", line.unwrap_or_default()).as_bytes())
            .await
    }

    async fn ask(tunnel: &mut Box<dyn Tunnel>, line: &str) -> TestResult<String> {
        tunnel.write_all(format!("{line}\n").as_bytes()).await?;
        let mut answer = Vec::new();
        while !answer.ends_with(b"\n") {
            answer.push(tunnel.read_u8().await?);
        }
        Ok(String::from_utf8(answer)?)
    }

    #[tokio::test]
    async fn a_tunnel_goes_through_the_proxy_with_its_credentials() -> TestResult {
        let (server, echo) = echo_server().await?;
        let proxy = FakeProxy::start(server, ProxyAnswer::Opens, None).await?;

        let mut tunnel = open_tunnel(&proxy.url, "example.com:443", &[]).await?;

        assert_eq!(ask(&mut tunnel, "hello").await?, "hello\n");
        assert_eq!(
            proxy.requests(),
            [format!(
                "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nProxy-Authorization: Basic {}\r\n\r\n",
                base64::engine::general_purpose::STANDARD.encode("user@corp:p:ss")
            )]
        );

        // Without credentials, none are sent.
        let anonymous = proxy.anonymous_url.clone();
        let mut tunnel = open_tunnel(&anonymous, &authority("2001:db8::1", 8443), &[]).await?;
        assert_eq!(ask(&mut tunnel, "again").await?, "again\n");
        assert_eq!(
            proxy.requests().get(1).map(String::as_str),
            Some("CONNECT [2001:db8::1]:8443 HTTP/1.1\r\nHost: [2001:db8::1]:8443\r\n\r\n")
        );
        echo.abort();
        Ok(())
    }

    #[tokio::test]
    async fn a_tunnel_goes_through_an_https_proxy_it_trusts() -> TestResult {
        let ca = TestCa::new()?;
        let (server, echo) = echo_server().await?;
        let proxy =
            FakeProxy::start(server, ProxyAnswer::Opens, Some(localhost_leaf(&ca)?)).await?;

        let mut tunnel = open_tunnel(
            &proxy.url,
            "example.com:443",
            std::slice::from_ref(&ca.cert),
        )
        .await?;
        assert_eq!(ask(&mut tunnel, "hello").await?, "hello\n");

        // A proxy whose certificate it does not trust is not sent the request.
        let port = proxy.url.port().ok_or("no port")?;
        let error = open_tunnel(&proxy.url, "example.com:443", &[])
            .await
            .err()
            .ok_or("opened")?;
        assert!(
            error.to_string().starts_with(&format!(
                "the TLS handshake with the proxy localhost:{port} failed: unable to verify the first certificate"
            )),
            "{error}"
        );
        assert_eq!(proxy.requests().len(), 1);
        echo.abort();
        Ok(())
    }

    #[tokio::test]
    async fn a_proxy_that_does_not_open_the_tunnel_is_named_without_its_credentials() -> TestResult
    {
        let (server, echo) = echo_server().await?;
        for (answer, expected) in [
            (
                ProxyAnswer::Answers("HTTP/1.1 403 Forbidden\r\nX-Reason: policy\r\n\r\n"),
                "did not open a tunnel to example.com:443: it answered \"HTTP/1.1 403 Forbidden\"",
            ),
            (
                ProxyAnswer::Answers("SSH-2.0-OpenSSH\r\n\r\n"),
                "did not open a tunnel to example.com:443: it answered \"SSH-2.0-OpenSSH\"",
            ),
            (
                ProxyAnswer::Closes,
                "did not answer: unexpected end of file",
            ),
            (
                ProxyAnswer::Rambles,
                "did not answer: its answer did not end",
            ),
        ] {
            let proxy = FakeProxy::start(server, answer, None).await?;
            let port = proxy.url.port().ok_or("no port")?;
            let error = open_tunnel(&proxy.url, "example.com:443", &[])
                .await
                .err()
                .ok_or("opened")?;
            assert_eq!(
                error.to_string(),
                format!("the proxy localhost:{port} {expected}")
            );
            assert!(!error.to_string().contains("p:ss") && !error.to_string().contains("corp"));
        }

        // One nothing listens on.
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        drop(listener);
        let nowhere = Url::parse(&format!("http://127.0.0.1:{port}"))?;
        let error = open_tunnel(&nowhere, "example.com:443", &[])
            .await
            .err()
            .ok_or("opened")?;
        assert!(
            error.to_string().starts_with(&format!(
                "could not connect to the proxy 127.0.0.1:{port}: "
            )),
            "{error}"
        );
        echo.abort();
        Ok(())
    }

    /// Sends `request` to the pinned tunnel and reads its answer's head.
    async fn send(tunnel: &PinnedTunnel, request: &str) -> TestResult<(TcpStream, String)> {
        let address: SocketAddr = (
            IpAddr::from(Ipv4Addr::LOCALHOST),
            tunnel.url().port().ok_or("no port")?,
        )
            .into();
        let mut stream = TcpStream::connect(address).await?;
        stream.write_all(request.as_bytes()).await?;
        let head = read_head(&mut stream).await?;
        Ok((stream, head))
    }

    #[tokio::test]
    async fn the_probe_s_own_proxy_opens_its_tunnel_only_for_requests_with_its_key() -> TestResult {
        let (server, echo) = echo_server().await?;
        let proxy = FakeProxy::start(server, ProxyAnswer::Opens, None).await?;
        let pinned: SocketAddr = "93.184.216.34:443".parse()?;
        let tunnel =
            PinnedTunnel::start(&proxy.url, "example.com:443".to_string(), pinned, &[]).await?;
        let key = tunnel.url().password().ok_or("no key")?.to_string();
        assert_eq!(tunnel.url().username(), "probe");
        assert_eq!(key.len(), 64);
        let credentials = base64::engine::general_purpose::STANDARD.encode(format!("probe:{key}"));

        // Without the key, or with another, nothing is opened.
        for request in [
            "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n".to_string(),
            "CONNECT example.com:443 HTTP/1.1\r\nProxy-Authorization: Basic cHJvYmU6eA==\r\n\r\n".to_string(),
            format!("CONNECT example.com:443 HTTP/1.1\r\nProxy-Authorization: Bearer {credentials}\r\n\r\n"),
        ] {
            let (_, head) = send(&tunnel, &request).await?;
            assert_eq!(head, NOT_ITS_KEY);
        }
        // With the key, only the tunnel it was started for.
        for request in [
            format!("CONNECT other.example:443 HTTP/1.1\r\nProxy-Authorization: Basic {credentials}\r\n\r\n"),
            format!("GET http://example.com/ HTTP/1.1\r\nProxy-Authorization: Basic {credentials}\r\n\r\n"),
        ] {
            let (_, head) = send(&tunnel, &request).await?;
            assert_eq!(head, NOT_ITS_TARGET);
        }
        assert!(proxy.requests().is_empty());

        // That one goes to the approved address through the probe's proxy.
        let (stream, head) = send(
            &tunnel,
            &format!("CONNECT Example.COM:443 HTTP/1.1\r\nproxy-authorization:  Basic {credentials}\r\n\r\n"),
        )
        .await?;
        assert_eq!(head.as_bytes(), OPENED);
        let mut opened: Box<dyn Tunnel> = Box::new(stream);
        assert_eq!(ask(&mut opened, "through").await?, "through\n");
        assert_eq!(
            proxy.requests().first().map(|head| head
                .lines()
                .next()
                .unwrap_or_default()
                .to_string()),
            Some("CONNECT 93.184.216.34:443 HTTP/1.1".to_string())
        );
        assert_eq!(tunnel.refusal(), None);

        // A connection that closes before asking is let go.
        drop(TcpStream::connect(("127.0.0.1", tunnel.url().port().ok_or("no port")?)).await?);

        tunnel.close().await?;
        echo.abort();
        Ok(())
    }

    /// The system can fail to hand a connection over, as while the probe has too many files open:
    /// the check that waits for its tunnel does not fail for it.
    #[tokio::test]
    async fn the_probe_s_own_proxy_takes_the_next_connection_when_one_cannot_be_accepted(
    ) -> TestResult {
        let (failing, listener) = ou_testkit::or_skip!(FailingListener::new()?);
        let gate = Gate {
            credentials: "a key".to_string(),
            target: "example.com:443".to_string(),
            pinned: "93.184.216.34:443".to_string(),
            proxy: Url::parse("http://proxy.example.com:3128")?,
            extra_roots: Vec::new(),
            refusal: Arc::default(),
        };
        let closed = CancellationToken::new();
        let serving = tokio::spawn(serve(listener, Arc::new(gate), closed.clone()));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!serving.is_finished());

        let mut check = TcpStream::connect(failing.recovers()?).await?;
        let request = b"CONNECT example.com:443 HTTP/1.1\r\n\r\n";
        check.write_all(request).await?;
        assert_eq!(read_head(&mut check).await?, NOT_ITS_KEY);
        closed.cancel();
        serving.await?;
        Ok(())
    }

    /// A check's time is measured through the connection: a small message on it does not wait
    /// until the one before it is confirmed.
    #[tokio::test]
    async fn what_passes_through_the_probe_s_own_proxy_is_sent_at_once() -> TestResult {
        let mut listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let accepting = next_connection(&mut listener);
        let (check, accepted) = tokio::join!(TcpStream::connect(address), accepting);
        assert!(accepted.nodelay()?);
        drop(check?);
        Ok(())
    }

    #[tokio::test]
    async fn the_probe_s_own_proxy_keeps_why_its_tunnel_was_not_opened() -> TestResult {
        let (server, echo) = echo_server().await?;
        let proxy = FakeProxy::start(
            server,
            ProxyAnswer::Answers("HTTP/1.1 403 Forbidden\r\n\r\n"),
            None,
        )
        .await?;
        let pinned: SocketAddr = "[2001:db8::1]:8443".parse()?;
        let tunnel =
            PinnedTunnel::start(&proxy.url, "example.com:8443".to_string(), pinned, &[]).await?;
        let key = tunnel.url().password().ok_or("no key")?.to_string();
        let credentials = base64::engine::general_purpose::STANDARD.encode(format!("probe:{key}"));

        let (_, head) = send(
            &tunnel,
            &format!("CONNECT example.com:8443 HTTP/1.1\r\nProxy-Authorization: Basic {credentials}\r\n\r\n"),
        )
        .await?;

        assert_eq!(head, NOT_OPENED);
        let port = proxy.url.port().ok_or("no port")?;
        assert_eq!(
            tunnel.refusal(),
            Some(format!(
                "the proxy localhost:{port} did not open a tunnel to [2001:db8::1]:8443: it answered \"HTTP/1.1 403 Forbidden\""
            ))
        );
        drop(tunnel);
        echo.abort();
        Ok(())
    }

    #[test]
    fn heads_are_read_as_http_reads_them() {
        assert_eq!(status_of("HTTP/1.0 200 OK\r\n\r\n"), Some(200));
        assert_eq!(status_of("HTTP/1.1 abc OK\r\n\r\n"), None);
        assert_eq!(status_of("HTTP/1.1\r\n\r\n"), None);
        assert_eq!(status_of(""), None);
        assert_eq!(authority("[::1]", 443), "[::1]:443");
        assert_eq!(authority("example.com", 80), "example.com:80");
        let proxy = Url::parse("http://:secret@proxy.internal").ok();
        assert_eq!(
            proxy.as_ref().and_then(basic_credentials),
            Some(base64::engine::general_purpose::STANDARD.encode(":secret"))
        );
        assert_eq!(
            proxy.as_ref().map(proxy_address).as_deref(),
            Some("proxy.internal:80")
        );
    }
}
