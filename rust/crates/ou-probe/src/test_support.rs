//! Shared helpers for `ou-probe` unit tests.

use crate::monitors::snmp::{
    compare_oid_str, decode_snmp_message, encode_snmp_v1_v2c_message, encode_snmp_v3_pdu_message,
    oid_is_under, SnmpMessage, SnmpV3Pdu, SnmpV3SecurityContext, SnmpValue, SnmpVarbind,
    SnmpVersion, PDU_GET_BULK_REQUEST, PDU_GET_NEXT_REQUEST, PDU_GET_REQUEST, PDU_GET_RESPONSE,
    PDU_REPORT,
};
use parking_lot::Mutex;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Waits up to 10 s for a spawned test task (a fake server, say) to finish: a check that
/// went somewhere else fails its test instead of hanging it.
pub(crate) async fn joined<T>(task: tokio::task::JoinHandle<T>) -> std::io::Result<T> {
    tokio::time::timeout(std::time::Duration::from_secs(10), task)
        .await
        .map_err(std::io::Error::other)?
        .map_err(std::io::Error::other)
}

/// Polls `done` every few milliseconds, failing after ten seconds instead of hanging.
pub(crate) async fn wait_until(done: &dyn Fn() -> bool) -> Result<(), tokio::time::error::Elapsed> {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
}

/// An SNMP agent over v1 and v2c that holds `tree`, sorted by OID, and answers whatever community
/// it is asked with. It stops when the sender is used or dropped.
pub(crate) async fn spawn_mock_snmp_walk_agent(
    tree: Vec<SnmpVarbind>,
) -> Result<
    (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        tokio::sync::oneshot::Sender<()>,
    ),
    std::io::Error,
> {
    spawn_mock_snmp_agent_silent_about(tree, None).await
}

/// The same agent, which does not answer at all when it is asked for something under `silent`.
pub(crate) async fn spawn_mock_snmp_agent_silent_about(
    tree: Vec<SnmpVarbind>,
    silent: Option<&'static str>,
) -> Result<
    (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        tokio::sync::oneshot::Sender<()>,
    ),
    std::io::Error,
> {
    let sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    let addr = sock.local_addr()?;
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                recv = sock.recv_from(&mut buf) => {
                    let Ok((len, peer)) = recv else { break };
                    let Ok(req) = decode_snmp_message(&buf[..len]) else { continue };
                    let is_silent = |asked: &SnmpVarbind| {
                        silent.is_some_and(|root| oid_is_under(&asked.oid, root))
                    };
                    if req.varbinds.iter().any(is_silent) {
                        continue;
                    }
                    if let Some(reply) = snmp_answer(&tree, &req) {
                        let _ = sock.send_to(&reply, peer).await;
                    }
                }
            }
        }
    });
    Ok((addr, handle, stop_tx))
}

/// What an agent that holds `tree` answers.
fn snmp_answer(tree: &[SnmpVarbind], request: &SnmpMessage) -> Option<Vec<u8>> {
    let varbinds: Vec<SnmpVarbind> = match request.pdu_tag {
        PDU_GET_REQUEST => request
            .varbinds
            .iter()
            .map(|asked| {
                let held = tree.iter().find(|held| held.oid == asked.oid);
                held.cloned().unwrap_or(SnmpVarbind {
                    oid: asked.oid.clone(),
                    value: SnmpValue::NoSuchObject,
                })
            })
            .collect(),
        PDU_GET_NEXT_REQUEST | PDU_GET_BULK_REQUEST => {
            let from = request.varbinds.first()?.oid.as_str();
            let count = if request.pdu_tag == PDU_GET_BULK_REQUEST {
                usize::try_from(request.error_index.max(1)).ok()?
            } else {
                1
            };
            let is_next = |held: &&SnmpVarbind| compare_oid_str(&held.oid, from).is_gt();
            // As many as fit into one datagram (RFC 3416 4.2.3).
            let mut room = 60_000_usize;
            let fits = |held: &&SnmpVarbind| {
                let size = match &held.value {
                    SnmpValue::OctetString(text) => text.len(),
                    _ => 8,
                };
                let left = room.checked_sub(size + held.oid.len());
                room = left.unwrap_or_default();
                left.is_some()
            };
            let next = tree.iter().filter(is_next).take(count).take_while(fits);
            let mut next: Vec<SnmpVarbind> = next.cloned().collect();
            if next.is_empty() {
                next.push(SnmpVarbind {
                    oid: from.to_string(),
                    value: SnmpValue::EndOfMibView,
                });
            }
            next
        }
        _ => Vec::new(),
    };
    // SNMPv1 has no word for an object that is not there: it refuses the whole request with
    // noSuchName, and names the object (RFC 1157 4.1.2).
    let is_not_there = |found: &SnmpVarbind| {
        request.version == SnmpVersion::V1
            && matches!(
                found.value,
                SnmpValue::NoSuchObject | SnmpValue::EndOfMibView
            )
    };
    match varbinds.iter().position(is_not_there) {
        Some(at) => snmp_reply(request, (2, i64::try_from(at).ok()? + 1), &request.varbinds),
        None => snmp_reply(request, (0, 0), &varbinds),
    }
}

/// An agent's reply to `request`, with this error-status and error-index.
fn snmp_reply(
    request: &SnmpMessage,
    (status, index): (i64, i64),
    varbinds: &[SnmpVarbind],
) -> Option<Vec<u8>> {
    if let Some(v3) = &request.v3 {
        // The first question names no engine: it is refused with the agent's own (RFC 3414 4).
        let unknown_engine_ids = [SnmpVarbind {
            oid: "1.3.6.1.6.3.15.1.1.4.0".to_string(),
            value: SnmpValue::Counter32(1),
        }];
        let (pdu_tag, varbinds) = match v3.engine_id.is_empty() {
            true => (PDU_REPORT, unknown_engine_ids.as_slice()),
            false => (PDU_GET_RESPONSE, varbinds),
        };
        let security = SnmpV3SecurityContext {
            engine_id: &[0x80, 0, 0x1f, 0x88, 1, 0xaa, 0, 0xbb],
            engine_boots: 1,
            engine_time: 1,
            user_name: &v3.user_name,
            context_name: &v3.context_name,
            auth: None,
            privacy: None,
        };
        let pdu = SnmpV3Pdu {
            pdu_tag,
            request_id: request.request_id,
            error_status_or_non_rep: status,
            error_index_or_max_rep: index,
            varbinds,
        };
        return encode_snmp_v3_pdu_message(v3.msg_id, security, pdu).ok();
    }
    encode_snmp_v1_v2c_message(
        request.version,
        request.community.as_deref().unwrap_or("public"),
        PDU_GET_RESPONSE,
        request.request_id,
        status,
        index,
        varbinds,
    )
    .ok()
}

/// For which requests an agent has another answer than what it holds: the error-status and the
/// error-index that it refuses them with.
pub(crate) type Refuses = fn(&SnmpMessage) -> Option<(i64, i64)>;

/// An SNMP agent over v1, v2c and, without a signature, v3, for tests of how a device is asked. It
/// says what it was asked for, it can lose requests and take its time, and it can come to hold
/// something else.
pub(crate) struct SnmpAgent {
    pub(crate) address: std::net::SocketAddr,
    state: Arc<Mutex<SnmpAgentState>>,
    serving: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct SnmpAgentState {
    holds: Vec<SnmpVarbind>,
    asked: Vec<String>,
    lost: (String, usize),
    refuses: Option<Refuses>,
    ignores: Option<fn(&SnmpMessage) -> bool>,
    takes: Duration,
}

impl SnmpAgent {
    /// An agent that holds `tree`, sorted by OID.
    pub(crate) async fn holding(tree: Vec<SnmpVarbind>) -> std::io::Result<Self> {
        let socket = Arc::new(tokio::net::UdpSocket::bind("127.0.0.1:0").await?);
        let address = socket.local_addr()?;
        let state = Arc::new(Mutex::new(SnmpAgentState {
            holds: tree,
            ..SnmpAgentState::default()
        }));
        let of_agent = Arc::clone(&state);
        let serving = tokio::spawn(async move {
            let mut buffer = [0u8; 4096];
            while let Ok((length, peer)) = socket.recv_from(&mut buffer).await {
                let Ok(request) = decode_snmp_message(&buffer[..length]) else {
                    continue;
                };
                let (answer, takes) = {
                    let mut state = of_agent.lock();
                    (state.answer(&request), state.takes)
                };
                if let Some(answer) = answer {
                    let socket = Arc::clone(&socket);
                    tokio::spawn(async move {
                        tokio::time::sleep(takes).await;
                        let _ = socket.send_to(&answer, peer).await;
                    });
                }
            }
        });
        Ok(Self {
            address,
            state,
            serving,
        })
    }

    pub(crate) fn hold(&self, tree: Vec<SnmpVarbind>) {
        self.state.lock().holds = tree;
    }

    /// Loses this many of the next requests for something under `root`, and no others.
    pub(crate) fn lose(&self, root: &str, requests: usize) {
        self.state.lock().lost = (root.to_string(), requests);
    }

    /// Refuses the requests that `refuses` names from now on.
    pub(crate) fn refuse(&self, refuses: Refuses) {
        self.state.lock().refuses = Some(refuses);
    }

    /// Does not answer the requests that `ignores` names from now on.
    pub(crate) fn ignore(&self, ignores: fn(&SnmpMessage) -> bool) {
        self.state.lock().ignores = Some(ignores);
    }

    /// Takes this long for each answer from now on.
    pub(crate) fn take(&self, time: Duration) {
        self.state.lock().takes = time;
    }

    /// What it was asked for since the last call, answered or not.
    pub(crate) fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.state.lock().asked)
    }
}

impl Drop for SnmpAgent {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

impl SnmpAgentState {
    fn answer(&mut self, request: &SnmpMessage) -> Option<Vec<u8>> {
        let asked: Vec<String> = request.varbinds.iter().map(|it| it.oid.clone()).collect();
        let (root, requests) = &mut self.lost;
        let is_lost = *requests > 0 && asked.iter().any(|oid| oid_is_under(oid, root));
        self.asked.extend(asked);
        if is_lost {
            *requests -= 1;
        }
        if is_lost || self.ignores.is_some_and(|ignores| ignores(request)) {
            return None;
        }
        if let Some(refused) = self.refuses.and_then(|refuses| refuses(request)) {
            return snmp_reply(request, refused, &request.varbinds);
        }
        snmp_answer(&self.holds, request)
    }
}

/// What a recorded agent holds: each object with its kind and its value, in the order of a walk.
pub(crate) fn held(recorded: &serde_json::Value) -> Option<Vec<SnmpVarbind>> {
    let mut tree = recorded
        .as_array()?
        .iter()
        .map(|object| {
            let number = object[2].as_i64();
            let text = object[2].as_str();
            let value = match object[1].as_str()? {
                "Integer" => SnmpValue::Integer(number?),
                "Gauge32" => SnmpValue::Gauge32(u32::try_from(number?).ok()?),
                "Counter32" => SnmpValue::Counter32(u32::try_from(number?).ok()?),
                "Counter64" => SnmpValue::Counter64(u64::try_from(number?).ok()?),
                "TimeTicks" => SnmpValue::TimeTicks(u32::try_from(number?).ok()?),
                "OID" => SnmpValue::ObjectIdentifier(text?.to_string()),
                _ => SnmpValue::OctetString(match object[2]["hex"].as_str() {
                    Some(bytes) => hex::decode(bytes).ok()?,
                    None => text?.as_bytes().to_vec(),
                }),
            };
            let oid = object[0].as_str()?.to_string();
            Some(SnmpVarbind { oid, value })
        })
        .collect::<Option<Vec<_>>>()?;
    tree.sort_by(|a, b| compare_oid_str(&a.oid, &b.oid));
    Some(tree)
}

/// Items recorded by a fake ingest endpoint.
pub(crate) type Collected = Arc<Mutex<Vec<serde_json::Value>>>;

/// Builds a `ProbeApiClient` that talks to `base_url` (a local fake).
pub(crate) fn probe_client(
    base_url: &str,
) -> Result<crate::client::ProbeApiClient, Box<dyn std::error::Error>> {
    let env = ou_config::EnvSource::from_pairs([
        ("ONEUPTIME_URL", base_url),
        ("PROBE_ID", "probe-test"),
        ("PROBE_KEY", "a-strong-random-key-for-tests"),
    ]);
    let config = crate::config::ProbeConfig::from_env(&env, None)?;
    Ok(crate::client::ProbeApiClient::new(&config)?)
}

/// Parses a JSON request body sent by the probe client, inflating it first when
/// it was gzip-compressed. Undecodable bodies become `Null`.
pub(crate) fn decode_json_body(headers: &axum::http::HeaderMap, body: &[u8]) -> serde_json::Value {
    let gzipped = headers
        .get(axum::http::header::CONTENT_ENCODING)
        .is_some_and(|v| v == "gzip");
    let raw = if gzipped {
        let mut inflated = Vec::new();
        let _ = std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(body), &mut inflated);
        inflated
    } else {
        body.to_vec()
    };
    serde_json::from_slice(&raw).unwrap_or(serde_json::Value::Null)
}

/// What a fake endpoint answers. A test may change it.
pub(crate) type Answer = Arc<Mutex<axum::http::StatusCode>>;

#[derive(Clone)]
struct Collector {
    field: &'static str,
    answer: Answer,
    items: Collected,
}

async fn collect(
    axum::extract::State(collector): axum::extract::State<Collector>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::http::StatusCode {
    let json = decode_json_body(&headers, &body);
    let answer = *collector.answer.lock();
    if answer.is_success() {
        let items = json[collector.field].as_array().cloned();
        collector.items.lock().extend(items.unwrap_or_default());
    }
    answer
}

/// Starts a fake probe-ingest endpoint at `path` that answers with `status`, and records every
/// element of the `field` array of each request body that it takes.
/// Returns the base URL to configure as `ONEUPTIME_URL` and the recorded items.
pub(crate) async fn spawn_ingest_collector(
    path: &str,
    field: &'static str,
    status: axum::http::StatusCode,
) -> std::io::Result<(String, Collected)> {
    spawn_changing_collector(path, field, Arc::new(Mutex::new(status))).await
}

/// The endpoint of [`spawn_ingest_collector`], with an answer that the test changes.
pub(crate) async fn spawn_changing_collector(
    path: &str,
    field: &'static str,
    answer: Answer,
) -> std::io::Result<(String, Collected)> {
    let items = Collected::default();
    let app = axum::Router::new()
        .route(path, axum::routing::post(collect))
        .with_state(Collector {
            field,
            answer,
            items: Arc::clone(&items),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(std::future::IntoFuture::into_future(axum::serve(
        listener, app,
    )));
    Ok((base_url, items))
}

/// A listener whose accept queue (backlog 0) is already full: Linux drops further SYNs,
/// so a new connection attempt hangs until the caller gives up. Keep both values alive.
pub(crate) async fn saturated_listener(
) -> std::io::Result<(tokio::net::TcpListener, tokio::net::TcpStream)> {
    saturated_listener_on(std::net::Ipv4Addr::LOCALHOST).await
}

/// [`saturated_listener`] on `address`, which may stand for all of this machine's.
pub(crate) async fn saturated_listener_on(
    address: std::net::Ipv4Addr,
) -> std::io::Result<(tokio::net::TcpListener, tokio::net::TcpStream)> {
    let socket = tokio::net::TcpSocket::new_v4()?;
    socket.bind(std::net::SocketAddr::from((address, 0)))?;
    let listener = socket.listen(0)?;
    let port = listener.local_addr()?.port();
    let queued = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    Ok((listener, queued))
}

/// A port free for UDP and TCP on 127.0.0.1 and on ::1, for a receiver that listens on both, or
/// `None` on a host without IPv6 loopback. It is below the ports the system gives to whoever does
/// not ask for one, so that no connection of another test takes it before the receiver does.
pub(crate) fn port_free_on_both_loopbacks() -> Option<u16> {
    static TRIED: AtomicU32 = AtomicU32::new(0);
    std::net::UdpSocket::bind("[::1]:0").ok()?;
    (0..100).find_map(|_| {
        let tried = TRIED.fetch_add(1, Ordering::Relaxed);
        let number = std::process::id().wrapping_add(tried.wrapping_mul(97));
        let port = u16::try_from(20_000 + number % 10_000).ok()?;
        let is_free = ["127.0.0.1", "::1"].iter().all(|address| {
            std::net::UdpSocket::bind((*address, port)).is_ok()
                && std::net::TcpListener::bind((*address, port)).is_ok()
        });
        is_free.then_some(port)
    })
}

/// A UDP socket whose first receive fails, its address, and the one address it hears from: what
/// it sent there was refused, as nothing listens there until the test does.
pub(crate) async fn failing_socket() -> std::io::Result<(
    tokio::net::UdpSocket,
    std::net::SocketAddr,
    std::net::SocketAddr,
)> {
    let refused_at = ou_runtime::testing::address_of_its_own()?;
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    socket.connect(refused_at).await?;
    socket.send(b"is anybody there?").await?;
    let address = socket.local_addr()?;
    Ok((socket, address, refused_at))
}

/// Serves `app` on an ephemeral loopback port for the rest of the test.
pub(crate) async fn serve(app: axum::Router) -> std::io::Result<std::net::SocketAddr> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(std::future::IntoFuture::into_future(axum::serve(
        listener, app,
    )));
    Ok(addr)
}

/// This machine's address in the private network it is in, or, on a machine without a network,
/// loopback, which a probe that refuses private addresses refuses as well.
pub(crate) fn own_address() -> std::net::IpAddr {
    crate::interface_addresses::list_local_interface_addresses()
        .iter()
        .filter_map(|address| address.parse::<std::net::IpAddr>().ok())
        .find(|&ip| {
            ip.is_ipv4() && ou_http_kit::classify_ip(ip) == ou_http_kit::AddressTier::Private
        })
        .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
}

/// SSRF policy that lets monitors reach local fakes on `127.0.0.1` and `::1`.
pub(crate) fn loopback_ssrf_policy() -> ou_http_kit::SsrfPolicy {
    ou_http_kit::SsrfPolicy {
        allow_private_networks: true,
        allowlist: ["127.0.0.1/32", "::1/128"]
            .into_iter()
            .filter_map(ou_http_kit::AllowlistEntry::parse)
            .collect(),
        ..ou_http_kit::SsrfPolicy::default()
    }
}

/// A policy that lets checks reach this machine by its name too: `localhost` may be either
/// loopback address.
pub(crate) fn localhost_policy() -> ou_http_kit::SsrfPolicy {
    let mut policy = loopback_ssrf_policy();
    let this_machine = ou_http_kit::AllowlistEntry::parse("localhost");
    policy.allowlist.extend(this_machine);
    policy
}

/// A raw fake's task: resolves to the request bytes it read.
pub(crate) type RawHttpServer = tokio::task::JoinHandle<std::io::Result<Vec<u8>>>;

/// Starts a bare TCP server that answers one connection with the raw bytes in
/// `response`, for exercising malformed or truncated HTTP responses. Await the
/// returned task to get the request it read once the client has hung up.
pub(crate) async fn serve_raw_http(
    response: &'static [u8],
) -> std::io::Result<(std::net::SocketAddr, RawHttpServer)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    Ok((addr, tokio::spawn(answer_raw_http_once(listener, response))))
}

/// Reads the request, writes `response`, closes the write side and drains the
/// client until it hangs up (so the kernel never turns unread bytes into a reset).
async fn answer_raw_http_once(
    listener: tokio::net::TcpListener,
    response: &'static [u8],
) -> std::io::Result<Vec<u8>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut stream, _) = listener.accept().await?;
    let mut request = vec![0u8; 8192];
    let n = stream.read(&mut request).await?;
    request.truncate(n);
    stream.write_all(response).await?;
    stream.shutdown().await?;
    let _ = stream.read_to_end(&mut Vec::new()).await;
    Ok(request)
}

/// Resolver answering every lookup after `delay` with `answer` (addresses get the port).
#[derive(Debug)]
pub(crate) struct FakeResolver {
    delay: std::time::Duration,
    answer: Result<Vec<std::net::IpAddr>, &'static str>,
}

impl FakeResolver {
    /// Resolves every name to `ips`.
    pub(crate) fn answering(ips: &[std::net::IpAddr]) -> Self {
        Self {
            delay: std::time::Duration::ZERO,
            answer: Ok(ips.to_vec()),
        }
    }

    /// Resolves every name to `ips`, `delay` after being asked.
    pub(crate) fn answering_after(delay: std::time::Duration, ips: &[std::net::IpAddr]) -> Self {
        Self {
            delay,
            answer: Ok(ips.to_vec()),
        }
    }

    /// Fails every lookup with `message`.
    pub(crate) fn failing(message: &'static str) -> Self {
        Self {
            delay: std::time::Duration::ZERO,
            answer: Err(message),
        }
    }

    /// Never finishes a lookup (within any test's patience).
    pub(crate) fn hanging() -> Self {
        Self {
            delay: std::time::Duration::from_secs(3600),
            answer: Ok(Vec::new()),
        }
    }
}

#[async_trait::async_trait]
impl crate::monitors::network::HostResolver for FakeResolver {
    async fn lookup(&self, _host: &str, port: u16) -> std::io::Result<Vec<std::net::SocketAddr>> {
        tokio::time::sleep(self.delay).await;
        match &self.answer {
            Ok(ips) => Ok(ips
                .iter()
                .map(|ip| std::net::SocketAddr::new(*ip, port))
                .collect()),
            Err(message) => Err(std::io::Error::new(std::io::ErrorKind::NotFound, *message)),
        }
    }
}

/// Resolver that panics when it is asked for `panics.example.com`, as an error in the code of a
/// check does, and gives any other name `127.0.0.1`.
#[derive(Debug)]
pub(crate) struct PanickingResolver;

#[async_trait::async_trait]
impl crate::monitors::network::HostResolver for PanickingResolver {
    async fn lookup(&self, host: &str, port: u16) -> std::io::Result<Vec<std::net::SocketAddr>> {
        if host == "panics.example.com" {
            std::panic::resume_unwind(Box::new("index out of bounds"));
        }
        Ok(vec![std::net::SocketAddr::from(([127, 0, 0, 1], port))])
    }
}

/// Writes an executable `/bin/sh` script `name` into `dir`.
///
/// A child process writes it, so this process never holds it open for writing:
/// exec'ing a file fails with ETXTBSY ("Text file busy") while any process has it
/// open for writing, and a child another test thread forks right then keeps a copy
/// of every descriptor open here until it execs.
pub(crate) fn write_script(
    dir: &std::path::Path,
    name: &str,
    body: &str,
) -> std::io::Result<std::path::PathBuf> {
    let path = dir.join(name);
    std::process::Command::new("/bin/sh")
        .args(["-c", r#"printf '%s' "$1" > "$0""#])
        .arg(&path)
        .arg(format!("#!/bin/sh\n{body}\n"))
        .status()?
        .success()
        .then_some(())
        .ok_or(std::io::Error::other("could not write the script"))?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(path)
}

/// A script that announces itself on the FIFO `$0.fifo`, then hangs holding it open.
pub(crate) const HANGING_SCRIPT: &str = "exec 3> \"$0.fifo\"\necho started >&3\nexec sleep 30";

/// Creates the FIFO of a [`HANGING_SCRIPT`] at `script` and opens its read end, which
/// reaches end-of-file once the script has started and its process is gone.
pub(crate) fn hanging_script_fifo(
    script: &std::path::Path,
) -> std::io::Result<tokio::net::unix::pipe::Receiver> {
    let fifo = std::path::PathBuf::from(format!("{}.fifo", script.display()));
    std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()?
        .success()
        .then_some(())
        .ok_or(std::io::Error::other("mkfifo failed"))?;
    tokio::net::unix::pipe::OpenOptions::new().open_receiver(&fifo)
}

/// Reads everything a [`HANGING_SCRIPT`] wrote to `fifo`, waiting up to 10 s for its exit.
pub(crate) async fn read_until_script_exits(
    fifo: &mut tokio::net::unix::pipe::Receiver,
) -> Result<String, Box<dyn std::error::Error>> {
    use tokio::io::AsyncReadExt;
    let mut announced = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        fifo.read_to_string(&mut announced),
    )
    .await
    .ok()
    .ok_or("the script process outlived the check")??;
    Ok(announced)
}

/// What iputils' ping prints for 127.0.0.1 answering five echo requests.
pub(crate) const PING_ANSWERED: &str = "PING 127.0.0.1 (127.0.0.1) 56(84) bytes of data.
64 bytes from 127.0.0.1: icmp_seq=1 ttl=64 time=0.041 ms
64 bytes from 127.0.0.1: icmp_seq=2 ttl=64 time=0.052 ms
64 bytes from 127.0.0.1: icmp_seq=3 ttl=64 time=0.048 ms
64 bytes from 127.0.0.1: icmp_seq=4 ttl=64 time=0.060 ms
64 bytes from 127.0.0.1: icmp_seq=5 ttl=64 time=0.049 ms

--- 127.0.0.1 ping statistics ---
5 packets transmitted, 5 received, 0% packet loss, time 816ms
rtt min/avg/max/mdev = 0.041/0.050/0.060/0.006 ms
";

/// What it prints for a host that answers none of them.
pub(crate) const PING_UNANSWERED: &str = "PING 192.0.2.1 (192.0.2.1) 56(84) bytes of data.

--- 192.0.2.1 ping statistics ---
5 packets transmitted, 0 received, 100% packet loss, time 820ms
";

/// A ping script `dir/name` that records its arguments and `LANG` in `dir/name.args`, then
/// prints `output` and exits with `status`.
pub(crate) fn fake_ping(
    dir: &std::path::Path,
    name: &str,
    output: &str,
    status: u8,
) -> std::io::Result<()> {
    let body = format!(
        "printf '%s LANG=%s\\n' \"$*\" \"$LANG\" >> \"$0.args\"\ncat <<'OUTPUT'\n{output}\nOUTPUT\nexit {status}"
    );
    write_script(dir, name, &body).map(|_| ())
}

/// The TC flag of a DNS answer: truncated, ask again over TCP.
pub(crate) const DNS_FLAG_TC: u16 = 0x0200;

/// The AD flag of a DNS answer: the resolver validated it with DNSSEC.
pub(crate) const DNS_FLAG_AD: u16 = 0x0020;

/// The queries a [`FakeDns`] got.
type DnsQueries = Arc<Mutex<Vec<Vec<u8>>>>;

/// What a [`FakeDns`] answers a UDP query with: any number of datagrams.
type DnsUdpReplies = Box<dyn Fn(&[u8]) -> Vec<Vec<u8>> + Send + Sync>;

/// What a [`FakeDns`] answers a TCP query with.
type DnsTcpReply = fn(&[u8]) -> Vec<u8>;

/// The two datagrams a [`FakeDns`] answers a UDP query with.
type TwoDnsReplies = fn(&[u8]) -> (Vec<u8>, Vec<u8>);

/// A DNS server on a loopback port for tests. It answers each UDP query with the datagrams
/// its reply function makes of it (none: it stays silent), and each TCP query with its TCP
/// reply function's answer, and keeps the queries. It runs until the test's runtime stops.
pub(crate) struct FakeDns {
    pub(crate) address: std::net::SocketAddr,
    udp_queries: DnsQueries,
    tcp_queries: DnsQueries,
}

impl FakeDns {
    /// Answers each UDP query with `reply(query)`, if any.
    pub(crate) async fn start(reply: fn(&[u8]) -> Option<Vec<u8>>) -> std::io::Result<Self> {
        Self::start_with(
            Box::new(move |query| reply(query).into_iter().collect()),
            None,
        )
    }

    /// Answers each UDP query with the datagrams `replies` makes of it.
    pub(crate) async fn start_replying(
        replies: impl Fn(&[u8]) -> Vec<Vec<u8>> + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        Self::start_with(Box::new(replies), None)
    }

    /// Answers each UDP query with both datagrams of `reply(query)`, in turn.
    pub(crate) async fn start_answering_twice(reply: TwoDnsReplies) -> std::io::Result<Self> {
        Self::start_with(
            Box::new(move |query| {
                let (first, second) = reply(query);
                vec![first, second]
            }),
            None,
        )
    }

    /// Answers UDP queries with `udp(query)`, if any, and TCP ones with `tcp(query)`.
    pub(crate) async fn start_with_tcp(
        udp: fn(&[u8]) -> Option<Vec<u8>>,
        tcp: DnsTcpReply,
    ) -> std::io::Result<Self> {
        Self::start_with(
            Box::new(move |query| udp(query).into_iter().collect()),
            Some(tcp),
        )
    }

    fn start_with(udp: DnsUdpReplies, tcp: Option<DnsTcpReply>) -> std::io::Result<Self> {
        let (socket, listener) = udp_and_tcp_on_one_port()?;
        let address = socket.local_addr()?;
        let (udp_queries, tcp_queries) = (DnsQueries::default(), DnsQueries::default());
        let udp_log = Arc::clone(&udp_queries);
        tokio::spawn(async move {
            let mut buf = vec![0u8; 4096];
            loop {
                let received = socket.recv_from(&mut buf).await;
                let _ = answer_dns_over_udp(&socket, &buf, received, &udp, &udp_log).await;
            }
        });
        if let Some(tcp) = tcp {
            let tcp_log = Arc::clone(&tcp_queries);
            tokio::spawn(async move {
                loop {
                    let accepted = listener.accept().await;
                    let _ = answer_dns_over_tcp(accepted, tcp, &tcp_log).await;
                }
            });
        }
        Ok(Self {
            address,
            udp_queries,
            tcp_queries,
        })
    }

    /// The UDP queries so far.
    pub(crate) fn queries(&self) -> Vec<Vec<u8>> {
        self.udp_queries.lock().clone()
    }

    /// The TCP queries so far.
    pub(crate) fn tcp_queries(&self) -> Vec<Vec<u8>> {
        self.tcp_queries.lock().clone()
    }
}

/// A UDP socket and a TCP listener on the same loopback port, as a DNS server has.
fn udp_and_tcp_on_one_port() -> std::io::Result<(tokio::net::UdpSocket, tokio::net::TcpListener)> {
    let (udp, tcp) = (0..64)
        .find_map(|_| {
            let tcp = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
            let udp = std::net::UdpSocket::bind(tcp.local_addr().ok()?).ok()?;
            Some((udp, tcp))
        })
        .ok_or(std::io::Error::other(
            "no loopback port free for UDP and TCP",
        ))?;
    udp.set_nonblocking(true)?;
    tcp.set_nonblocking(true)?;
    Ok((
        tokio::net::UdpSocket::from_std(udp)?,
        tokio::net::TcpListener::from_std(tcp)?,
    ))
}

/// Keeps a received UDP query and sends it its answers.
async fn answer_dns_over_udp(
    socket: &tokio::net::UdpSocket,
    buf: &[u8],
    received: std::io::Result<(usize, std::net::SocketAddr)>,
    replies: &DnsUdpReplies,
    queries: &DnsQueries,
) -> std::io::Result<()> {
    let (length, peer) = received?;
    let query = buf[..length].to_vec();
    queries.lock().push(query.clone());
    for datagram in replies(&query) {
        socket.send_to(&datagram, peer).await?;
    }
    Ok(())
}

/// Reads an accepted connection's query, keeps it, and sends its answer.
async fn answer_dns_over_tcp(
    accepted: std::io::Result<(tokio::net::TcpStream, std::net::SocketAddr)>,
    reply: DnsTcpReply,
    queries: &DnsQueries,
) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut stream, _) = accepted?;
    let mut query = vec![0u8; usize::from(stream.read_u16().await?)];
    stream.read_exact(&mut query).await?;
    queries.lock().push(query.clone());
    let answer = reply(&query);
    let length = u16::try_from(answer.len())
        .unwrap_or(u16::MAX)
        .to_be_bytes();
    stream.write_all(&[&length[..], &answer].concat()).await?;
    Ok(())
}

/// `name` in DNS wire form: length-prefixed labels and the root's zero.
pub(crate) fn dns_name(name: &str) -> Vec<u8> {
    let mut encoded: Vec<u8> = name
        .split('.')
        .flat_map(|label| [&[label.len() as u8][..], label.as_bytes()].concat())
        .collect();
    encoded.push(0);
    encoded
}

/// The name a DNS query asks about.
pub(crate) fn dns_question(query: &[u8]) -> String {
    let mut labels = Vec::new();
    let mut at = 12;
    while query[at] != 0 {
        let end = at + 1 + usize::from(query[at]);
        labels.push(String::from_utf8_lossy(&query[at + 1..end]).into_owned());
        at = end;
    }
    labels.join(".")
}

/// The answer to `query`: its ID and question, the QR, RD and RA flags with `flags` (a
/// response code, [`DNS_FLAG_TC`], [`DNS_FLAG_AD`]) and `answers` (owner, type, TTL, RDATA),
/// owned by the question's name where the owner is `None`.
pub(crate) fn dns_reply(
    query: &[u8],
    flags: u16,
    answers: &[(Option<&str>, u16, u32, Vec<u8>)],
) -> Vec<u8> {
    let question_end = 12 + dns_name(&dns_question(query)).len() + 4;
    let mut reply = query[..2].to_vec();
    reply.extend_from_slice(&(0x8180 | flags).to_be_bytes());
    reply.extend_from_slice(&[0, 1]);
    reply.extend_from_slice(&(answers.len() as u16).to_be_bytes());
    reply.extend_from_slice(&[0, 0, 0, 0]);
    reply.extend_from_slice(&query[12..question_end]);
    for (owner, record_type, ttl, rdata) in answers {
        reply.extend(owner.map_or(vec![0xc0, 0x0c], dns_name));
        reply.extend_from_slice(&record_type.to_be_bytes());
        reply.extend_from_slice(&[0, 1]);
        reply.extend_from_slice(&ttl.to_be_bytes());
        reply.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        reply.extend_from_slice(rdata);
    }
    reply
}

/// Every event emitted while a [`capture_logs`] guard is alive, rendered as
/// `LEVEL field=value ...` lines.
#[derive(Clone, Default, Debug)]
pub(crate) struct CapturedLogs(Arc<Mutex<Vec<String>>>);

impl CapturedLogs {
    /// Number of captured lines containing `needle`.
    pub(crate) fn count(&self, needle: &str) -> usize {
        self.0
            .lock()
            .iter()
            .filter(|line| line.contains(needle))
            .count()
    }

    /// Every captured line, oldest first.
    pub(crate) fn lines(&self) -> Vec<String> {
        self.0.lock().clone()
    }
}

/// A live [`capture_logs`] capture: the thread whose events it receives.
struct Capture {
    id: u64,
    thread: std::thread::ThreadId,
    logs: CapturedLogs,
}

/// Every live capture, newest last.
static CAPTURES: Mutex<Vec<Capture>> = parking_lot::const_mutex(Vec::new());

/// Source of [`Capture::id`]s.
static NEXT_CAPTURE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

struct FieldsVisitor<'a>(&'a mut String);

impl tracing::field::Visit for FieldsVisitor<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!(" {}={value:?}", field.name()));
    }
}

/// The process-wide layer that hands each event to the capture of the thread emitting it.
struct CaptureRouter;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for CaptureRouter {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let thread = std::thread::current().id();
        let captures = CAPTURES.lock();
        if let Some(capture) = captures.iter().rev().find(|c| c.thread == thread) {
            let mut line = event.metadata().level().to_string();
            event.record(&mut FieldsVisitor(&mut line));
            capture.logs.0.lock().push(line);
        }
    }
}

/// Stops its capture when dropped.
pub(crate) struct CaptureGuard {
    id: u64,
}

impl Drop for CaptureGuard {
    fn drop(&mut self) {
        CAPTURES.lock().retain(|capture| capture.id != self.id);
    }
}

/// Captures every `tracing` event (all levels) emitted on the current thread
/// until the returned guard is dropped. Use with current-thread runtimes.
///
/// Events reach captures through one subscriber installed for the whole test binary.
/// A per-thread `set_default` subscriber lost events when tests ran in parallel
/// threads: while it was the only one, tracing cached a callsite's interest from the
/// first thread to reach it, and a thread capturing nothing caches "never".
pub(crate) fn capture_logs() -> (CapturedLogs, CaptureGuard) {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        use tracing_subscriber::layer::SubscriberExt;
        let subscriber = tracing_subscriber::registry().with(CaptureRouter);
        // Nothing else in the test binary installs a global subscriber.
        let _ = tracing::subscriber::set_global_default(subscriber);
    });
    let logs = CapturedLogs::default();
    let id = NEXT_CAPTURE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    CAPTURES.lock().push(Capture {
        id,
        thread: std::thread::current().id(),
        logs: logs.clone(),
    });
    (logs, CaptureGuard { id })
}

/// What a test helper fails with.
pub(crate) type BoxError = Box<dyn std::error::Error + Send + Sync>;
type TestResult<T = ()> = Result<T, BoxError>;

/// Runs the `openssl` CLI with `args`.
pub(crate) fn openssl(args: &[&str]) -> TestResult {
    let out = std::process::Command::new("openssl").args(args).output()?;
    let failure = format!(
        "openssl {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
    out.status.success().then_some(()).ok_or(failure)?;
    Ok(())
}

/// An ephemeral P-256 certificate authority made with the `openssl` CLI.
pub(crate) struct TestCa {
    dir: tempfile::TempDir,
    /// The authority's own certificate.
    pub(crate) cert: CertificateDer<'static>,
}

impl TestCa {
    pub(crate) fn new() -> TestResult<Self> {
        let dir = tempfile::tempdir()?;
        let file = |name: &str| dir.path().join(name).display().to_string();
        openssl(&[
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-keyout",
            &file("ca.key"),
            "-out",
            &file("ca.pem"),
            "-days",
            "30",
            "-nodes",
            "-subj",
            "/CN=OneUptime Test CA/O=OneUptime Test",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
        ])?;
        openssl(&[
            "x509",
            "-in",
            &file("ca.pem"),
            "-outform",
            "DER",
            "-out",
            &file("ca.der"),
        ])?;
        let cert = CertificateDer::from(std::fs::read(file("ca.der"))?);
        Ok(Self { dir, cert })
    }

    /// The authority's certificate as a PEM block, as OpenSSL writes it.
    pub(crate) fn pem(&self) -> String {
        pem_of(&self.cert)
    }

    /// Issues a P-256 leaf for `subject` carrying the openssl extfile `extensions`.
    pub(crate) fn issue(
        &self,
        name: &str,
        subject: &str,
        extensions: &str,
    ) -> TestResult<(Vec<u8>, PrivateKeyDer<'static>)> {
        let file = |suffix: &str| {
            self.dir
                .path()
                .join(format!("{name}.{suffix}"))
                .display()
                .to_string()
        };
        std::fs::write(file("ext"), extensions)?;
        openssl(&[
            "req",
            "-new",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-keyout",
            &file("key"),
            "-out",
            &file("csr"),
            "-nodes",
            "-subj",
            subject,
        ])?;
        openssl(&[
            "x509",
            "-req",
            "-in",
            &file("csr"),
            "-CA",
            &self.dir.path().join("ca.pem").display().to_string(),
            "-CAkey",
            &self.dir.path().join("ca.key").display().to_string(),
            "-CAcreateserial",
            "-outform",
            "DER",
            "-out",
            &file("der"),
            "-days",
            "30",
            "-extfile",
            &file("ext"),
        ])?;
        let key_base64: String = std::fs::read_to_string(file("key"))?
            .lines()
            .filter(|line| !line.starts_with("-----"))
            .collect();
        let key = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, key_base64)?;
        Ok((
            std::fs::read(file("der"))?,
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)),
        ))
    }
}

pub(crate) const SERVER_EXTENSIONS: &str = "basicConstraints=CA:FALSE\nkeyUsage=digitalSignature\n\
    extendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,IP:127.0.0.1\n";
pub(crate) const LEAF_SUBJECT: &str = "/CN=localhost/O=OneUptime Test/OU=Probe/L=SF/ST=CA/C=US";

/// Issues the standard `localhost` / `127.0.0.1` server certificate of `ca`.
pub(crate) fn localhost_leaf(ca: &TestCa) -> TestResult<(Vec<u8>, PrivateKeyDer<'static>)> {
    ca.issue("leaf", LEAF_SUBJECT, SERVER_EXTENSIONS)
}

/// Issues a self-signed `localhost` / `127.0.0.1` leaf certificate (subject == issuer).
pub(crate) fn self_signed_localhost_leaf() -> TestResult<(Vec<u8>, PrivateKeyDer<'static>)> {
    let dir = tempfile::tempdir()?;
    let file = |name: &str| dir.path().join(name).display().to_string();
    openssl(&[
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:prime256v1",
        "-keyout",
        &file("self.key"),
        "-out",
        &file("self.pem"),
        "-days",
        "30",
        "-nodes",
        "-subj",
        LEAF_SUBJECT,
        "-addext",
        "basicConstraints=CA:FALSE",
        "-addext",
        "keyUsage=digitalSignature",
        "-addext",
        "extendedKeyUsage=serverAuth",
        "-addext",
        "subjectAltName=DNS:localhost,IP:127.0.0.1",
    ])?;
    openssl(&[
        "x509",
        "-in",
        &file("self.pem"),
        "-outform",
        "DER",
        "-out",
        &file("self.der"),
    ])?;
    let key_base64: String = std::fs::read_to_string(file("self.key"))?
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect();
    let key = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, key_base64)?;
    Ok((
        std::fs::read(file("self.der"))?,
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)),
    ))
}

/// Issues a cryptographically valid but expired `localhost` / `127.0.0.1` server
/// certificate signed by `ca` (validity 2020-01-01 to 2021-01-01).
pub(crate) fn expired_localhost_leaf(ca: &TestCa) -> TestResult<(Vec<u8>, PrivateKeyDer<'static>)> {
    let file = |name: &str| ca.dir.path().join(name).display().to_string();
    std::fs::write(file("index.txt"), "")?;
    std::fs::write(file("serial"), "1000\n")?;
    std::fs::create_dir_all(ca.dir.path().join("newcerts"))?;
    let conf = format!(
        "[ca]\ndefault_ca = CA_default\n\
         [CA_default]\ndir = {}\ndatabase = $dir/index.txt\nnew_certs_dir = $dir/newcerts\n\
         certificate = $dir/ca.pem\nprivate_key = $dir/ca.key\nserial = $dir/serial\n\
         default_md = sha256\npolicy = policy_any\nx509_extensions = v3_leaf\n\
         [policy_any]\ncommonName = supplied\norganizationName = optional\norganizationalUnitName = optional\nlocalityName = optional\nstateOrProvinceName = optional\ncountryName = optional\n\
         [v3_leaf]\n{SERVER_EXTENSIONS}",
        ca.dir.path().display()
    );
    std::fs::write(file("ca.cnf"), conf)?;
    openssl(&[
        "req",
        "-new",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:prime256v1",
        "-keyout",
        &file("expired.key"),
        "-out",
        &file("expired.csr"),
        "-nodes",
        "-subj",
        LEAF_SUBJECT,
    ])?;
    openssl(&[
        "ca",
        "-batch",
        "-config",
        &file("ca.cnf"),
        "-in",
        &file("expired.csr"),
        "-out",
        &file("expired.pem"),
        "-startdate",
        "20200101000000Z",
        "-enddate",
        "20210101000000Z",
    ])?;
    openssl(&[
        "x509",
        "-in",
        &file("expired.pem"),
        "-outform",
        "DER",
        "-out",
        &file("expired.der"),
    ])?;
    let key_base64: String = std::fs::read_to_string(file("expired.key"))?
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect();
    let key = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, key_base64)?;
    Ok((
        std::fs::read(file("expired.der"))?,
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)),
    ))
}

/// Serves HTTPS on 127.0.0.1 with an explicit DER certificate and key.
pub(crate) async fn serve_https_with_cert(
    cert: Vec<u8>,
    key: PrivateKeyDer<'static>,
    body: &'static str,
) -> TestResult<(std::net::SocketAddr, tokio::task::JoinHandle<()>)> {
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(vec![CertificateDer::from(cert)], key)?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        loop {
            let accepted = listener.accept().await;
            tokio::spawn(answer_https(accepted, acceptor.clone(), body));
        }
    });
    Ok((addr, task))
}

/// `der` as a PEM certificate block, its base64 in lines of 64 as OpenSSL writes them.
pub(crate) fn pem_of(der: &[u8]) -> String {
    let base64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, der);
    let lines: Vec<&str> = base64
        .as_bytes()
        .chunks(64)
        .filter_map(|line| std::str::from_utf8(line).ok())
        .collect();
    format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        lines.join("\n")
    )
}

/// Serves HTTPS on 127.0.0.1 with `ca`'s `localhost` certificate, answering every request
/// `200` with the JSON `body`, until the task is dropped.
pub(crate) async fn serve_https(
    ca: &TestCa,
    body: &'static str,
) -> TestResult<(std::net::SocketAddr, tokio::task::JoinHandle<()>)> {
    let (cert, key) = localhost_leaf(ca)?;
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(vec![CertificateDer::from(cert)], key)?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        loop {
            let accepted = listener.accept().await;
            tokio::spawn(answer_https(accepted, acceptor.clone(), body));
        }
    });
    Ok((addr, task))
}

/// Answers the request on `accepted`, over TLS through `acceptor`, with `body`.
async fn answer_https(
    accepted: std::io::Result<(tokio::net::TcpStream, std::net::SocketAddr)>,
    acceptor: tokio_rustls::TlsAcceptor,
    body: &'static str,
) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (stream, _) = accepted?;
    // A client that does not trust the certificate ends here.
    let mut tls = acceptor.accept(stream).await?;
    let mut request = Vec::new();
    let mut chunk = [0_u8; 1024];
    let mut read = 1;
    while read > 0 && !request.windows(4).any(|end| end == b"\r\n\r\n") {
        read = tls.read(&mut chunk).await?;
        request.extend_from_slice(chunk.get(..read).unwrap_or_default());
    }
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    tls.write_all(response.as_bytes()).await?;
    tls.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::capture_logs;

    /// Emits the event of the test below from one callsite.
    fn log_from_a_shared_callsite() {
        tracing::warn!("event from a shared callsite");
    }

    #[test]
    fn a_capture_sees_events_whose_callsite_another_thread_reached_first() {
        let (logs, _guard) = capture_logs();
        // A thread capturing nothing is the first to reach the callsite.
        std::thread::scope(|scope| {
            scope.spawn(log_from_a_shared_callsite);
        });
        log_from_a_shared_callsite();
        assert_eq!(logs.count("event from a shared callsite"), 1);
    }
}
