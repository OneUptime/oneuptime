//! The SIP transports (`openSipTransport` in `SipClient.ts`): UDP, TCP, and
//! TLS with the web PKI's roots and your own certificate authorities.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{broadcast, Mutex};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use ou_http_kit::{CertificateCheck, TrustRoots};

use crate::js;
use crate::sip_message::{extract_sip_stream_messages, parse_sip_message, SipMessage};
use crate::srtp::SipSrtpMode;
use crate::transaction::{Repeats, SipTimers};
use crate::GatewayError;

/// How SIP reaches the PBX.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SipTransportKind {
    #[default]
    Udp,
    Tcp,
    Tls,
}

impl SipTransportKind {
    /// `tls` or `tcp` in any case; anything else is `udp`.
    pub fn parse_lenient(value: &str) -> Self {
        match value.to_lowercase().as_str() {
            "tls" => Self::Tls,
            "tcp" => Self::Tcp,
            _ => Self::Udp,
        }
    }

    /// As a Via header names it.
    pub fn via_name(self) -> &'static str {
        match self {
            Self::Udp => "UDP",
            Self::Tcp => "TCP",
            Self::Tls => "TLS",
        }
    }

    /// As a `transport=` URI parameter names it.
    pub fn param(self) -> &'static str {
        match self {
            Self::Udp => "udp",
            Self::Tcp => "tcp",
            Self::Tls => "tls",
        }
    }
}

/// A PBX and how to reach it (`SipEndpointConfig`). Ports are JavaScript
/// numbers, as the Node.js gateway read them, and are checked when used.
#[derive(Debug, Clone, Default)]
pub struct SipEndpointConfig {
    pub pbx_host: String,
    pub pbx_port: f64,
    pub transport: SipTransportKind,
    pub domain: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub from_number: Option<String>,
    pub local_ip: Option<String>,
    pub custom_ca_pem: Option<String>,
    pub reject_unauthorized: Option<bool>,
    pub rtp_port_min: Option<f64>,
    pub rtp_port_max: Option<f64>,
    pub srtp_mode: Option<SipSrtpMode>,
    pub timers: SipTimers,
}

impl SipEndpointConfig {
    /// The SIP domain: `domain`, else the PBX's host.
    pub fn domain_or_host(&self) -> &str {
        self.domain
            .as_deref()
            .filter(|domain| !domain.is_empty())
            .unwrap_or(&self.pbx_host)
    }

    /// The address RTP binds to: loopback when the PBX is `127.0.0.1`, else every interface.
    pub fn rtp_bind_ip(&self) -> &'static str {
        if self.pbx_host == "127.0.0.1" {
            "127.0.0.1"
        } else {
            "0.0.0.0"
        }
    }

    pub fn srtp(&self) -> SipSrtpMode {
        self.srtp_mode.unwrap_or_default()
    }
}

/// The PBX's port as a socket takes it; Node's words when it is none
/// (`>= 0` for a TCP connection, `> 0` for a UDP datagram).
fn socket_port(port: f64, udp: bool) -> Result<u16, GatewayError> {
    let lowest = if udp { 1.0 } else { 0.0 };
    if js::is_integer(port) && port >= lowest && port <= 65_535.0 {
        // An integer in range.
        return Ok(port as u16);
    }
    let bound = if udp { "> 0" } else { ">= 0" };
    Err(GatewayError::Message(format!(
        "Port should be {bound} and < 65536. Received type number ({}).",
        js::number_to_string(port)
    )))
}

/// The IPv4 address `host` names: itself, or the first IPv4 address it resolves to.
pub(crate) async fn resolve_host_ipv4(host: &str, port: u16) -> Result<SocketAddr, GatewayError> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Ok(SocketAddr::from((ip, port)));
    }
    let mut addresses = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| GatewayError::Message(format!("getaddrinfo ENOTFOUND {host}")))?;
    addresses
        .find(SocketAddr::is_ipv4)
        .ok_or_else(|| GatewayError::Message(format!("getaddrinfo ENOTFOUND {host}")))
}

/// The address this host reaches `target` from, to advertise in SIP and SDP
/// when `SIP_LOCAL_IP` names none (`detectLocalIp`): loopback for a target on
/// loopback, else the address of the interface the system routes to it by
/// (in a container, its one interface), else loopback.
///
/// The Node.js gateway took the first IPv4 interface the host listed, which
/// on a host with several (a pod with `hostNetwork`) could be one the PBX
/// cannot reach.
pub(crate) async fn detect_local_ip(target_host: &str) -> String {
    if target_host == "127.0.0.1" || target_host == "localhost" || target_host == "::1" {
        return "127.0.0.1".to_string();
    }
    let target = match target_host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => Some(ip),
        Ok(IpAddr::V6(_)) => None,
        Err(_) => resolve_host_ipv4(target_host, 5060)
            .await
            .ok()
            .and_then(|addr| match addr.ip() {
                IpAddr::V4(ip) => Some(ip),
                IpAddr::V6(_) => None,
            }),
    };
    let routed = target.and_then(|ip| {
        // Connecting a UDP socket sends nothing: it only asks for the route.
        let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        socket.connect((ip, 9)).ok()?;
        let local = socket.local_addr().ok()?.ip();
        (!local.is_unspecified()).then(|| local.to_string())
    });
    routed.unwrap_or_else(|| "127.0.0.1".to_string())
}

/// Node's words for a connection that failed.
fn connect_error(error: &std::io::Error, host: &str, port: u16) -> GatewayError {
    let code = match error.kind() {
        std::io::ErrorKind::ConnectionRefused => Some("ECONNREFUSED"),
        std::io::ErrorKind::ConnectionReset => Some("ECONNRESET"),
        std::io::ErrorKind::TimedOut => Some("ETIMEDOUT"),
        std::io::ErrorKind::HostUnreachable => Some("EHOSTUNREACH"),
        std::io::ErrorKind::NetworkUnreachable => Some("ENETUNREACH"),
        std::io::ErrorKind::AddrNotAvailable => Some("EADDRNOTAVAIL"),
        _ => None,
    };
    match code {
        Some(code) => GatewayError::Message(format!("connect {code} {host}:{port}")),
        None => GatewayError::Message(error.to_string()),
    }
}

/// The words of a TLS handshake that failed: the certificate problem as
/// OpenSSL names it, or the name the certificate does not match.
fn tls_error(error: std::io::Error) -> GatewayError {
    let source: &(dyn std::error::Error + 'static) = &error;
    if let Some(problem) = ou_http_kit::certificate_problem(source) {
        let words = problem.to_string();
        // Node.js's hint about its own flags says nothing of this gateway.
        let words = words.split("; if the root CA").next().unwrap_or_default();
        return GatewayError::Certificate {
            code: problem.code(),
            message: words.to_string(),
        };
    }
    if let Some(mismatch) = ou_http_kit::certificate_name_mismatch(source) {
        return GatewayError::Certificate {
            code: ou_http_kit::NameMismatch::CODE,
            message: mismatch.to_string(),
        };
    }
    GatewayError::Message(error.to_string())
}

/// The roots SIP over TLS trusts: with no CA of the endpoint's own, this
/// process's (the web PKI's and the file `NODE_EXTRA_CA_CERTS` names), as
/// Node's default store held them; with one, the web PKI's and it, as
/// `ca: [...tls.rootCertificates, customCaPem]` did.
fn tls_roots(custom_ca_pem: Option<&str>) -> TrustRoots {
    match custom_ca_pem.filter(|pem| !pem.is_empty()) {
        Some(pem) => TrustRoots::web_pki()
            .with_extra(CertificateDer::pem_slice_iter(pem.as_bytes()).map_while(Result::ok)),
        None => TrustRoots::of_process(),
    }
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

enum Sender {
    Udp {
        socket: Arc<UdpSocket>,
        host: String,
        port: f64,
    },
    Stream(Mutex<tokio::io::WriteHalf<Box<dyn Stream>>>),
}

/// An open SIP transport to one PBX (`SipTransportHandle`): what it
/// advertises as its own address, a sender, and every message it receives
/// for whoever subscribes.
pub struct SipTransport {
    pub local_address: String,
    pub local_port: u16,
    pub transport_name: &'static str,
    sender: Sender,
    /// The PBX's address, once something was sent there: a call stays with the PBX it began with.
    peer: OnceLock<SocketAddr>,
    messages: broadcast::Sender<Arc<SipMessage>>,
    reader: JoinHandle<()>,
    /// Cancelled once nothing more can be sent or received.
    closed: CancellationToken,
}

impl std::fmt::Debug for SipTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SipTransport")
            .field("local_address", &self.local_address)
            .field("local_port", &self.local_port)
            .field("transport_name", &self.transport_name)
            .finish()
    }
}

impl SipTransport {
    /// Every message received from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<SipMessage>> {
        self.messages.subscribe()
    }

    /// Sends one message's bytes.
    pub async fn send(&self, buf: &[u8]) -> Result<(), GatewayError> {
        match &self.sender {
            Sender::Udp { socket, host, port } => {
                let to = match self.peer.get() {
                    Some(address) => *address,
                    None => {
                        let found = resolve_host_ipv4(host, socket_port(*port, true)?).await?;
                        *self.peer.get_or_init(|| found)
                    }
                };
                socket.send_to(buf, to).await?;
                Ok(())
            }
            Sender::Stream(writer) => {
                if self.closed.is_cancelled() {
                    return Err(GatewayError::Message("SIP socket closed.".to_string()));
                }
                let mut writer = writer.lock().await;
                writer.write_all(buf).await?;
                writer.flush().await?;
                Ok(())
            }
        }
    }

    /// Whether messages can be lost on the way, and are therefore sent again.
    pub(crate) fn is_udp(&self) -> bool {
        matches!(self.sender, Sender::Udp { .. })
    }

    /// From where the PBX signals, once something was sent there.
    pub(crate) fn peer_ip(&self) -> Option<IpAddr> {
        self.peer.get().map(|peer| peer.ip().to_canonical())
    }

    /// Waits until the connection is lost or closed.
    pub(crate) async fn closed(&self) {
        self.closed.cancelled().await;
    }

    /// Sends `request` and waits up to `limit` for the message `is_answer` takes. Over UDP the
    /// request is sent again until then.
    pub(crate) async fn ask(
        &self,
        request: &[u8],
        timers: &SipTimers,
        limit: Duration,
        is_answer: impl FnMut(&SipMessage) -> bool,
    ) -> Result<Option<Arc<SipMessage>>, GatewayError> {
        let mut messages = self.subscribe();
        self.send(request).await?;
        let mut repeats = Repeats::of_message(timers, self.is_udp());
        let mut answer = pin!(wait_for_message(&mut messages, limit, is_answer));
        loop {
            tokio::select! {
                // An answer that came before the connection was closed counts.
                biased;
                answer = &mut answer => return Ok(answer),
                () = self.closed() => return Ok(None),
                () = repeats.due() => {
                    let _ = self.send(request).await;
                }
            }
        }
    }

    /// Closes the transport (`close`).
    pub fn close(&self) {
        self.reader.abort();
        self.closed.cancel();
    }
}

impl Drop for SipTransport {
    fn drop(&mut self) {
        self.close();
    }
}

/// Waits for the first message `matches` takes, until `limit`; `None` when
/// the time runs out or the transport closes.
pub async fn wait_for_message(
    messages: &mut broadcast::Receiver<Arc<SipMessage>>,
    limit: Duration,
    mut matches: impl FnMut(&SipMessage) -> bool,
) -> Option<Arc<SipMessage>> {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        match tokio::time::timeout_at(deadline, messages.recv()).await {
            Err(_) => return None,
            Ok(Ok(message)) => {
                if matches(&message) {
                    return Some(message);
                }
            }
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(broadcast::error::RecvError::Closed)) => return None,
        }
    }
}

const MESSAGE_BACKLOG: usize = 1024;

/// Opens a transport to the endpoint's PBX (`openSipTransport`): a UDP
/// socket, or a TCP or TLS connection made within `connect_timeout_ms`.
pub async fn open_sip_transport(
    config: &SipEndpointConfig,
    connect_timeout_ms: u64,
) -> Result<SipTransport, GatewayError> {
    let (messages, _) = broadcast::channel(MESSAGE_BACKLOG);
    let closed = CancellationToken::new();

    if config.transport == SipTransportKind::Udp {
        let bind_ip = if config.pbx_host == "127.0.0.1" {
            Ipv4Addr::LOCALHOST
        } else {
            Ipv4Addr::UNSPECIFIED
        };
        let socket = Arc::new(UdpSocket::bind((bind_ip, 0)).await?);
        let local = socket.local_addr()?;
        let advertised = match config.local_ip.as_deref().filter(|ip| !ip.is_empty()) {
            Some(ip) => ip.to_string(),
            None if local.ip().is_unspecified() => detect_local_ip(&config.pbx_host).await,
            None => local.ip().to_string(),
        };
        let reader_socket = Arc::clone(&socket);
        let sink = messages.clone();
        let reader = tokio::spawn(async move {
            let mut buf = vec![0_u8; 65_536];
            loop {
                match reader_socket.recv_from(&mut buf).await {
                    Ok((len, _)) => {
                        // Datagrams that are no SIP are ignored.
                        if let Ok(message) = parse_sip_message(buf.get(..len).unwrap_or_default()) {
                            let _ = sink.send(Arc::new(message));
                        }
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(1)).await,
                }
            }
        });
        return Ok(SipTransport {
            local_address: advertised,
            local_port: local.port(),
            transport_name: "UDP",
            sender: Sender::Udp {
                socket,
                host: config.pbx_host.clone(),
                port: config.pbx_port,
            },
            peer: OnceLock::new(),
            messages,
            reader,
            closed,
        });
    }

    let port = socket_port(config.pbx_port, false)?;
    let host = config.pbx_host.clone();
    let timeout = Duration::from_millis(connect_timeout_ms);
    let timed_out = || {
        GatewayError::Message(format!(
            "SIP connection timed out after {connect_timeout_ms}ms."
        ))
    };

    let connect = async {
        // A host that does not resolve is refused in Node's words, as
        // `net.connect` reports its lookup.
        let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
            .await
            .map_err(|_| GatewayError::Message(format!("getaddrinfo ENOTFOUND {host}")))?
            .collect();
        if addresses.is_empty() {
            return Err(GatewayError::Message(format!(
                "getaddrinfo ENOTFOUND {host}"
            )));
        }
        let tcp = TcpStream::connect(addresses.as_slice())
            .await
            .map_err(|error| connect_error(&error, &host, port))?;
        let (local, peer) = (tcp.local_addr()?, tcp.peer_addr()?);
        let stream: Box<dyn Stream> = if config.transport == SipTransportKind::Tls {
            let check = if config.reject_unauthorized == Some(false) {
                CertificateCheck::Skipped
            } else {
                CertificateCheck::Required
            };
            let mut tls_config = ou_http_kit::node_tls_config_with(
                check,
                &tls_roots(config.custom_ca_pem.as_deref()),
            )
            .map_err(GatewayError::Message)?;
            // SIP over TLS asks for no application protocol.
            tls_config.alpn_protocols.clear();
            let server_name = match host.parse::<IpAddr>() {
                Ok(ip) => ServerName::IpAddress(ip.into()),
                Err(_) => ServerName::try_from(host.clone())
                    .map_err(|error| GatewayError::Message(error.to_string()))?,
            };
            let connector = tokio_rustls::TlsConnector::from(Arc::new(tls_config));
            let tls = connector
                .connect(server_name, tcp)
                .await
                .map_err(tls_error)?;
            Box::new(tls)
        } else {
            Box::new(tcp)
        };
        Ok::<_, GatewayError>((stream, local, peer))
    };

    let (stream, local, peer) = tokio::time::timeout(timeout, connect)
        .await
        .map_err(|_| timed_out())??;

    let advertised = match config.local_ip.as_deref().filter(|ip| !ip.is_empty()) {
        Some(ip) => ip.to_string(),
        None => match local.ip() {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => ip
                .to_ipv4_mapped()
                .map_or_else(|| ip.to_string(), |mapped| mapped.to_string()),
        },
    };
    let local_port = if local.port() == 0 {
        5060
    } else {
        local.port()
    };

    let (mut read_half, write_half) = tokio::io::split(stream);
    let is_over = closed.clone();
    let sink = messages.clone();
    let reader = tokio::spawn(async move {
        let mut stream_buf: Vec<u8> = Vec::new();
        let mut chunk = vec![0_u8; 16 * 1024];
        loop {
            match read_half.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(len) => {
                    if stream_buf.len().saturating_add(len)
                        > crate::sip_message::MAX_SIP_STREAM_BUFFER_BYTES
                    {
                        tracing::warn!(
                            "Closing outbound SIP TCP/TLS stream after exceeding {} byte buffer cap",
                            crate::sip_message::MAX_SIP_STREAM_BUFFER_BYTES
                        );
                        break;
                    }
                    stream_buf.extend_from_slice(chunk.get(..len).unwrap_or_default());
                    let (parsed, remainder) = extract_sip_stream_messages(&stream_buf);
                    if remainder.len() > crate::sip_message::MAX_SIP_STREAM_BUFFER_BYTES {
                        break;
                    }
                    stream_buf = remainder;
                    for message in parsed {
                        let _ = sink.send(Arc::new(message));
                    }
                }
            }
        }
        is_over.cancel();
    });

    Ok(SipTransport {
        local_address: advertised,
        local_port,
        transport_name: config.transport.via_name(),
        sender: Sender::Stream(Mutex::new(write_half)),
        peer: OnceLock::from(peer),
        messages,
        reader,
        closed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn port_validation_connect_errors_and_endpoint_helpers() {
        assert_eq!(socket_port(5060.0, true).ok(), Some(5060));
        assert_eq!(socket_port(0.0, false).ok(), Some(0));
        assert!(socket_port(0.0, true).is_err());
        assert!(socket_port(65_536.0, false).is_err());
        assert!(socket_port(f64::NAN, true).is_err());

        for (kind, expected) in [
            (ErrorKind::ConnectionRefused, "ECONNREFUSED"),
            (ErrorKind::ConnectionReset, "ECONNRESET"),
            (ErrorKind::TimedOut, "ETIMEDOUT"),
            (ErrorKind::HostUnreachable, "EHOSTUNREACH"),
            (ErrorKind::NetworkUnreachable, "ENETUNREACH"),
            (ErrorKind::AddrNotAvailable, "EADDRNOTAVAIL"),
        ] {
            let err = connect_error(&std::io::Error::from(kind), "pbx.test", 5060);
            assert!(err.to_string().contains(expected), "{err}");
        }
        let other = connect_error(&std::io::Error::other("custom boom"), "pbx.test", 5060);
        assert!(other.to_string().contains("custom boom"), "{other}");

        let plain_tls_err = tls_error(std::io::Error::other("broken pipe"));
        assert!(plain_tls_err.to_string().contains("broken pipe"));

        let ep_local = SipEndpointConfig {
            pbx_host: "127.0.0.1".to_string(),
            pbx_port: 5060.0,
            transport: SipTransportKind::Udp,
            ..SipEndpointConfig::default()
        };
        assert_eq!(ep_local.rtp_bind_ip(), "127.0.0.1");
        let ep_remote = SipEndpointConfig {
            pbx_host: "198.51.100.10".to_string(),
            ..ep_local
        };
        assert_eq!(ep_remote.rtp_bind_ip(), "0.0.0.0");
    }

    #[tokio::test]
    async fn detect_local_ip_resolve_and_tcp_buffer_cap_and_timeouts() -> TestResult {
        assert_eq!(detect_local_ip("127.0.0.1").await, "127.0.0.1");
        assert_eq!(detect_local_ip("::1").await, "127.0.0.1");
        assert_eq!(detect_local_ip("2001:db8::1").await, "127.0.0.1");
        assert!(!detect_local_ip("198.51.100.10").await.is_empty());
        assert_eq!(
            resolve_host_ipv4("127.0.0.1", 5060).await?,
            SocketAddr::from((Ipv4Addr::LOCALHOST, 5060))
        );
        assert_eq!(
            resolve_host_ipv4("localhost", 5060).await?.ip(),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
        let not_found = resolve_host_ipv4("nonexistent.invalid", 5060)
            .await
            .err()
            .ok_or("expected ENOTFOUND")?;
        assert!(not_found.to_string().contains("ENOTFOUND"), "{not_found}");

        // Outbound TCP transport: local_ip override + oversized stream triggers cap and closes.
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let peer = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                // Flood more than MAX_SIP_STREAM_BUFFER_BYTES without CRLFCRLF.
                let chunk = vec![b'X'; 32 * 1024];
                for _ in 0..20 {
                    if sock.write_all(&chunk).await.is_err() {
                        break;
                    }
                }
            }
        });
        let transport = open_sip_transport(
            &SipEndpointConfig {
                pbx_host: "127.0.0.1".to_string(),
                pbx_port: f64::from(port),
                transport: SipTransportKind::Tcp,
                local_ip: Some("10.0.0.42".to_string()),
                ..SipEndpointConfig::default()
            },
            2000,
        )
        .await?;
        assert_eq!(transport.local_address, "10.0.0.42");
        let _ = peer.await;
        // Closed stream returns None on wait_for_message with short timeout.
        let mut rx = transport.subscribe();
        assert!(
            wait_for_message(&mut rx, Duration::from_millis(50), |_| true)
                .await
                .is_none()
        );
        transport.close();

        // Unresolvable TCP host returns ENOTFOUND.
        let err = open_sip_transport(
            &SipEndpointConfig {
                pbx_host: "nonexistent.invalid".to_string(),
                pbx_port: 5060.0,
                transport: SipTransportKind::Tcp,
                ..SipEndpointConfig::default()
            },
            2000,
        )
        .await
        .err()
        .ok_or("expected ENOTFOUND")?;
        assert!(err.to_string().contains("ENOTFOUND"), "{err}");

        // UDP transport with local_ip override and non-SIP datagram ignored cleanly.
        let udp = open_sip_transport(
            &SipEndpointConfig {
                pbx_host: "127.0.0.1".to_string(),
                pbx_port: 5060.0,
                transport: SipTransportKind::Udp,
                local_ip: Some("10.0.0.99".to_string()),
                ..SipEndpointConfig::default()
            },
            2000,
        )
        .await?;
        assert_eq!(udp.local_address, "10.0.0.99");
        let sender = UdpSocket::bind("127.0.0.1:0").await?;
        sender
            .send_to(b"not a sip message", ("127.0.0.1", udp.local_port))
            .await?;
        udp.close();

        // Wait on closed broadcast channel exits immediately.
        let (tx, mut closed_rx) = broadcast::channel::<Arc<SipMessage>>(1);
        drop(tx);
        assert!(
            wait_for_message(&mut closed_rx, Duration::from_secs(1), |_| true)
                .await
                .is_none()
        );

        // Debug formatting, detect_local_ip variants (IPv6, hostname, loopback),
        // non-loopback UDP bind, stream send-after-close, and stream buffer cap disconnect.
        assert_eq!(detect_local_ip("localhost").await, "127.0.0.1");
        assert_eq!(detect_local_ip("::1").await, "127.0.0.1");
        assert_eq!(detect_local_ip("2001:db8::1").await, "127.0.0.1");
        assert!(!detect_local_ip("nonexistent.invalid").await.is_empty());

        let udp_any = open_sip_transport(
            &SipEndpointConfig {
                pbx_host: "localhost".to_string(),
                pbx_port: 5060.0,
                transport: SipTransportKind::Udp,
                ..SipEndpointConfig::default()
            },
            1000,
        )
        .await?;
        assert!(format!("{udp_any:?}").contains("SipTransport"));
        udp_any.close();

        // TCP stream sends error after close(), and closes when peer floods past MAX_SIP_STREAM_BUFFER_BYTES.
        let flood_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let flood_port = flood_listener.local_addr()?.port();
        let flood_srv = tokio::spawn(async move {
            if let Ok((mut sock, _)) = flood_listener.accept().await {
                let junk = vec![b'A'; 128 * 1024];
                for _ in 0..16 {
                    if sock.write_all(&junk).await.is_err() {
                        break;
                    }
                }
            }
        });
        let tcp_flood = open_sip_transport(
            &SipEndpointConfig {
                pbx_host: "127.0.0.1".to_string(),
                pbx_port: f64::from(flood_port),
                transport: SipTransportKind::Tcp,
                ..SipEndpointConfig::default()
            },
            2000,
        )
        .await?;
        assert!(format!("{tcp_flood:?}").contains("TCP"));
        let _ = flood_srv.await;
        tcp_flood.close();
        assert!(tcp_flood
            .send(b"OPTIONS sip:a@b SIP/2.0\r\n\r\n")
            .await
            .is_err());

        // Lagged broadcast receiver skips lagged error and still receives next message.
        let (lag_tx, mut lag_rx) = broadcast::channel::<Arc<SipMessage>>(1);
        let msg = Arc::new(parse_sip_message(
            b"SIP/2.0 200 OK\r\nVia: SIP/2.0/UDP 127.0.0.1:5060\r\nFrom: <sip:a@b>\r\nTo: <sip:a@b>\r\nCall-ID: lag1\r\nCSeq: 1 OPTIONS\r\nContent-Length: 0\r\n\r\n",
        )?);
        let _ = lag_tx.send(Arc::clone(&msg));
        let _ = lag_tx.send(Arc::clone(&msg));
        assert!(
            wait_for_message(&mut lag_rx, Duration::from_secs(1), |m| m.code() == 200)
                .await
                .is_some()
        );
        Ok(())
    }
}
