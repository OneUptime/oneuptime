//! Shared helpers for `ou-probe` unit tests.

use parking_lot::Mutex;
use std::sync::Arc;

/// Waits up to 10 s for a spawned test task (a fake server, say) to finish: a check that
/// went somewhere else fails its test instead of hanging it.
pub(crate) async fn joined<T>(task: tokio::task::JoinHandle<T>) -> std::io::Result<T> {
    tokio::time::timeout(std::time::Duration::from_secs(10), task)
        .await
        .map_err(std::io::Error::other)?
        .map_err(std::io::Error::other)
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

#[derive(Clone)]
struct Collector {
    field: &'static str,
    status: axum::http::StatusCode,
    items: Collected,
}

async fn collect(
    axum::extract::State(collector): axum::extract::State<Collector>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::http::StatusCode {
    let json = decode_json_body(&headers, &body);
    let items = json[collector.field]
        .as_array()
        .cloned()
        .unwrap_or_default();
    collector.items.lock().extend(items);
    collector.status
}

/// Starts a fake probe-ingest endpoint at `path` that records every element of
/// the `field` array of each request body and answers with `status`.
/// Returns the base URL to configure as `ONEUPTIME_URL` and the recorded items.
pub(crate) async fn spawn_ingest_collector(
    path: &str,
    field: &'static str,
    status: axum::http::StatusCode,
) -> std::io::Result<(String, Collected)> {
    let items = Collected::default();
    let app = axum::Router::new()
        .route(path, axum::routing::post(collect))
        .with_state(Collector {
            field,
            status,
            items: Arc::clone(&items),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(std::future::IntoFuture::into_future(axum::serve(
        listener, app,
    )));
    Ok((base_url, items))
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

/// SSRF policy that lets monitors reach local fakes on `127.0.0.1`.
pub(crate) fn loopback_ssrf_policy() -> ou_http_kit::SsrfPolicy {
    ou_http_kit::SsrfPolicy {
        allow_private_networks: true,
        allowlist: ou_http_kit::AllowlistEntry::parse("127.0.0.1/32")
            .into_iter()
            .collect(),
        ..ou_http_kit::SsrfPolicy::default()
    }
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

/// Every event emitted while a [`capture_logs`] guard is alive, rendered as
/// `LEVEL field=value ...` lines.
#[derive(Clone, Default)]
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
