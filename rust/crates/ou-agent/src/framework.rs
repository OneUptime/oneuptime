//! Core agent framework: `Collector` trait, modular registry, `Retry-After`
//! parsing, and the `sameServerRedirectsOnly` HTTP redirect guard.

use crate::config::{resolved_agent_version, AgentRuntimeConfig, CollectorKind, ConfigError};
use crate::health::HealthState;
use crate::otlp::OtlpExporter;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_http_kit::{program_user_agent, with_process_roots};
use reqwest::{redirect, Client, NoProxy, Proxy};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use thiserror::Error;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{error, info};
use url::{Position, Url};

/// Maximum redirects allowed by `same_server_redirects_only`.
pub const MAX_REDIRECTS: usize = 10;

/// Minimum `Retry-After` clamp (1 second).
pub const MIN_RETRY_AFTER_SECS: u64 = 1;

/// Maximum `Retry-After` clamp (300 seconds / 5 minutes).
pub const MAX_RETRY_AFTER_SECS: u64 = 300;

/// Error returned when a redirect violates `same_server_redirects_only`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{reason}")]
pub struct RedirectRefused {
    /// Human-readable reason naming only origin (never credentials/path/query).
    pub reason: String,
}

/// Top-level error type for `ou-agent`.
#[derive(Debug, Error)]
pub enum AgentError {
    /// Configuration error.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// Redirect refused by `same_server_redirects_only`.
    #[error(transparent)]
    RedirectRefused(#[from] RedirectRefused),
    /// HTTP transport or status error.
    #[error("HTTP error: {0}")]
    Http(String),
    /// I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON error.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// Collector or runtime failure.
    #[error("{0}")]
    Other(String),
}

/// Convenience result alias for agent operations.
pub type AgentResult<T> = Result<T, AgentError>;

/// Returns `true` when `address` uses `http` or `https` and has a non-empty host.
pub fn is_server_address(address: &Url) -> bool {
    server_host(address).is_some()
}

/// The non-empty host of an `http`/`https` URL.
fn server_host(address: &Url) -> Option<&str> {
    let scheme = address.scheme();
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return None;
    }
    address.host_str().filter(|h| !h.is_empty())
}

/// Returns the effective port of `address` (explicit or scheme default 80/443).
pub fn port_of(address: &Url) -> u16 {
    if let Some(port) = address.port() {
        return port;
    }
    if address.scheme().eq_ignore_ascii_case("https") {
        443
    } else {
        80
    }
}

/// Formats only `scheme://host[:port]` for safe inclusion in error messages
/// (never userinfo, path, or query).
pub fn origin_of(address: &Url) -> String {
    let Some(host) = address.host_str() else {
        return "an address that could not be read".to_string();
    };
    let scheme = address.scheme().to_ascii_lowercase();
    match address.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    }
}

/// Returns `true` when redirecting from `from` to `to` stays on the same server:
/// - both URLs are `http` or `https` with a host;
/// - `to` carries no userinfo (`username` empty and `password` absent);
/// - hostnames match ASCII case-insensitively;
/// - same scheme & effective port, OR `http:80 -> https:443`.
pub fn is_redirect_on_same_server(from: &Url, to: &Url) -> bool {
    let (Some(from_host), Some(to_host)) = (server_host(from), server_host(to)) else {
        return false;
    };
    if !to.username().is_empty() || to.password().is_some() {
        return false;
    }
    if !from_host.eq_ignore_ascii_case(to_host) {
        return false;
    }
    let from_scheme = from.scheme().to_ascii_lowercase();
    let to_scheme = to.scheme().to_ascii_lowercase();
    if from_scheme == to_scheme {
        return port_of(from) == port_of(to);
    }
    from_scheme == "http" && to_scheme == "https" && port_of(from) == 80 && port_of(to) == 443
}

/// Pure validator equivalent to Go's `sameServerRedirectsOnly(req, via)`.
pub fn check_same_server_redirect(next: &Url, previous: &[Url]) -> Result<(), RedirectRefused> {
    if previous.len() >= MAX_REDIRECTS {
        return Err(RedirectRefused {
            reason: format!("stopped after {MAX_REDIRECTS} redirects"),
        });
    }
    let Some(origin_url) = previous.first() else {
        return Ok(());
    };
    if !is_redirect_on_same_server(origin_url, next) {
        let to = origin_of(next);
        return Err(RedirectRefused {
            reason: format!(
                "the request to {} was redirected to {to}, another server, so it was not sent on: the agent follows redirects only on the server it was sent to. If the server is at {to}, set the agent's OneUptime URL to that",
                origin_of(origin_url),
            ),
        });
    }
    Ok(())
}

/// Builds a `reqwest::redirect::Policy` enforcing `same_server_redirects_only`.
pub fn same_server_redirect_policy() -> redirect::Policy {
    redirect::Policy::custom(|attempt| {
        match check_same_server_redirect(attempt.url(), attempt.previous()) {
            Ok(()) => attempt.follow(),
            Err(refused) => attempt.error(refused),
        }
    })
}

/// Checks whether a `reqwest::Error` was caused by `RedirectRefused`.
pub fn is_redirect_refused_error(err: &reqwest::Error) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(current) = source {
        if current.downcast_ref::<RedirectRefused>().is_some() {
            return true;
        }
        source = current.source();
    }
    false
}

/// Returns a `reqwest::ClientBuilder` trusting Mozilla's bundled web PKI roots,
/// `NODE_EXTRA_CA_CERTS` (`ou_http_kit::with_process_roots`), and the host OS
/// native CA store / `SSL_CERT_FILE` / `SSL_CERT_DIR` (`rustls_native_certs`),
/// matching both Go `agents/InfrastructureAgent` and Node `--use-openssl-ca`.
///
/// It speaks HTTP/1.1, as Node's agents did. The library offers HTTP/2 as well when another crate
/// of the same build asks for that, and an agent is the same one however it was built.
///
/// Its requests say that the agent sends them, but for one that gives a name of its own,
/// as the AI agents' do.
pub(crate) fn agent_http_builder() -> reqwest::ClientBuilder {
    static NATIVE_CERTS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    let native = NATIVE_CERTS.get_or_init(|| {
        let loaded = rustls_native_certs::load_native_certs();
        if !loaded.errors.is_empty() {
            tracing::debug!(
                count = loaded.errors.len(),
                "some OS native CA certificates could not be loaded"
            );
        }
        loaded.certs.into_iter().map(|c| c.to_vec()).collect()
    });
    native
        .iter()
        .filter_map(|der| reqwest::Certificate::from_der(der).ok())
        .fold(
            with_process_roots(Client::builder()),
            reqwest::ClientBuilder::add_root_certificate,
        )
        .http1_only()
        .user_agent(agent_user_agent())
}

/// What the agent calls itself, with the version its heartbeats report: this process's own.
fn agent_user_agent() -> String {
    let env = EnvSource::from_os_pairs(std::env::vars_os());
    program_user_agent("OneUptime-Agent", &resolved_agent_version(&env))
}

/// Builds a pooled `reqwest::Client` configured with `same_server_redirect_policy`,
/// timeout, and optional proxy URL (honoring `NO_PROXY` / `no_proxy` from env).
pub fn build_http_client(
    proxy_url: Option<&str>,
    timeout: Duration,
    follow_same_server_redirects: bool,
) -> AgentResult<Client> {
    let policy = if follow_same_server_redirects {
        same_server_redirect_policy()
    } else {
        redirect::Policy::none()
    };
    let mut builder = agent_http_builder().timeout(timeout).redirect(policy);
    if let Some(raw_proxy) = proxy_url.map(str::trim).filter(|p| !p.is_empty()) {
        let mut proxy = Proxy::all(raw_proxy).map_err(http_error("invalid proxy URL"))?;
        if let Some(no_proxy) = NoProxy::from_env() {
            proxy = proxy.no_proxy(Some(no_proxy));
        }
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(http_error("failed to build HTTP client"))
}

/// Builds a pooled `reqwest::Client` that respects separate `HTTP_PROXY`, `HTTPS_PROXY`,
/// and `NO_PROXY` settings (both uppercase and lowercase) from `env`, automatically
/// excluding in-cluster Kubernetes and loopback hosts from proxying.
pub fn build_http_client_with_proxy(
    http_proxy: Option<&str>,
    https_proxy: Option<&str>,
    no_proxy: Option<&str>,
    timeout: Duration,
    follow_same_server_redirects: bool,
) -> AgentResult<Client> {
    let policy = if follow_same_server_redirects {
        same_server_redirect_policy()
    } else {
        redirect::Policy::none()
    };
    let mut builder = agent_http_builder()
        .timeout(timeout)
        .redirect(policy)
        .no_proxy();

    let combined_no_proxy = build_effective_no_proxy(no_proxy, None);
    let parsed_no_proxy = NoProxy::from_string(&combined_no_proxy);

    let http_clean = http_proxy.map(str::trim).filter(|p| !p.is_empty());
    let https_clean = https_proxy.map(str::trim).filter(|p| !p.is_empty());

    if let Some(raw) = http_clean {
        let proxy = Proxy::http(raw)
            .map_err(http_error("invalid HTTP proxy URL"))?
            .no_proxy(parsed_no_proxy.clone());
        builder = builder.proxy(proxy);
    }
    if let Some(raw) = https_clean {
        let proxy = Proxy::https(raw)
            .map_err(http_error("invalid HTTPS proxy URL"))?
            .no_proxy(parsed_no_proxy);
        builder = builder.proxy(proxy);
    }

    builder
        .build()
        .map_err(http_error("failed to build HTTP client"))
}

/// The client the collectors of one program share, through the proxies of `config`.
///
/// An agent that runs commands for OneUptime AI, and every agent of the Kubernetes agent chart,
/// goes on without a proxy whose address is not valid, says so, and leaves the proxies out of
/// `config` and `env` (Node's `setUpProxy`): one that ended would start over and over again. The
/// other collectors end with the error.
pub fn build_shared_http_client(
    collectors: &[CollectorKind],
    config: &mut AgentRuntimeConfig,
    env: &mut EnvSource,
) -> AgentResult<Client> {
    let build = |config: &AgentRuntimeConfig| {
        build_http_client_with_proxy(
            config.http_proxy.as_deref(),
            config.https_proxy.as_deref(),
            config.no_proxy.as_deref(),
            Duration::from_secs(30),
            true,
        )
    };
    let built = build(config);
    let has_proxy = config.http_proxy.is_some() || config.https_proxy.is_some();
    if !has_proxy
        || !collectors
            .iter()
            .all(|kind| kind.goes_on_without_its_proxy())
    {
        return built;
    }
    let shown = |address: &Option<String>| address.as_deref().map(shown_proxy);
    let (https_proxy, http_proxy) = (shown(&config.https_proxy), shown(&config.http_proxy));
    let (https_proxy, http_proxy) = (https_proxy.as_deref(), http_proxy.as_deref());
    if built.is_ok() {
        let no_proxy = config.no_proxy.as_deref();
        info!(
            https_proxy,
            http_proxy, no_proxy, "Connecting to OneUptime through the configured proxy"
        );
        return built;
    }
    error!(https_proxy, http_proxy, "The proxy settings are not valid, so the agent connects to OneUptime directly. Fix HTTPS_PROXY / HTTP_PROXY in the agent's environment.");
    config.proxy_url = None;
    config.http_proxy = None;
    config.https_proxy = None;
    for name in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
        env.set(name, "");
    }
    build(config)
}

/// The address of a proxy as the log may show it: never the login it may hold. Without a scheme
/// it is an `http` one, as the client reads it.
fn shown_proxy(address: &str) -> String {
    let scheme = if address.contains("://") {
        ""
    } else {
        "http://"
    };
    match Url::parse(&format!("{scheme}{address}")) {
        Ok(url) if url.has_host() => {
            let host = &url[Position::BeforeHost..Position::AfterPort];
            format!("{}://{host}", url.scheme())
        }
        _ => "(not a URL)".to_string(),
    }
}

/// Builds a pooled `reqwest::Client` explicitly bypassing all HTTP(S) proxies,
/// for in-cluster Kubernetes API, cost engine, and Prometheus requests.
pub fn build_in_cluster_http_client(
    timeout: Duration,
    follow_same_server_redirects: bool,
) -> AgentResult<Client> {
    let policy = if follow_same_server_redirects {
        same_server_redirect_policy()
    } else {
        redirect::Policy::none()
    };
    agent_http_builder()
        .timeout(timeout)
        .redirect(policy)
        .no_proxy()
        .build()
        .map_err(http_error("failed to build in-cluster HTTP client"))
}

/// Builds the combined `NO_PROXY` string by merging explicit entries with
/// loopback and Kubernetes in-cluster suffixes (`.svc`, `.svc.cluster.local`,
/// `.cluster.local`, plus optional `KUBERNETES_SERVICE_HOST`).
pub fn build_effective_no_proxy(
    no_proxy: Option<&str>,
    kubernetes_service_host: Option<&str>,
) -> String {
    let mut entries: Vec<String> = vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
        ".svc".to_string(),
        ".svc.cluster.local".to_string(),
        ".cluster.local".to_string(),
    ];
    if let Some(k8s_host) = kubernetes_service_host
        .map(str::trim)
        .filter(|h| !h.is_empty())
    {
        if !entries.iter().any(|e| e.eq_ignore_ascii_case(k8s_host)) {
            entries.push(k8s_host.to_string());
        }
    }
    if let Some(raw) = no_proxy {
        for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            if !entries.iter().any(|e| e.eq_ignore_ascii_case(part)) {
                entries.push(part.to_string());
            }
        }
    }
    entries.join(",")
}

/// Evaluates whether a target URL should bypass an HTTP proxy given a `NO_PROXY` list.
pub fn should_bypass_proxy(
    url: &Url,
    no_proxy: Option<&str>,
    kubernetes_service_host: Option<&str>,
) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host_lc = host.trim_matches(['[', ']']).to_ascii_lowercase();
    let effective = build_effective_no_proxy(no_proxy, kubernetes_service_host);
    for rule in effective
        .split(',')
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        if rule == "*" {
            return true;
        }
        let rule_host = rule
            .split(':')
            .next()
            .unwrap_or(rule)
            .trim()
            .to_ascii_lowercase();
        if rule_host.is_empty() {
            continue;
        }
        if let Some(suffix) = rule_host.strip_prefix('.') {
            if host_lc == suffix || host_lc.ends_with(&format!(".{suffix}")) {
                return true;
            }
        } else if host_lc == rule_host || host_lc.ends_with(&format!(".{rule_host}")) {
            return true;
        }
    }
    false
}

/// Maps a `reqwest::Error` to `AgentError::Http` prefixed with `context`.
fn http_error(context: &'static str) -> impl Fn(reqwest::Error) -> AgentError {
    move |e| AgentError::Http(format!("{context}: {e}"))
}

/// Parses an HTTP `Retry-After` header (non-negative integer delta-seconds or
/// RFC 2822 / HTTP-date) relative to `now`, clamped to `[min_secs, max_secs]`.
///
/// Rejects fractional/negative/garbage strings (such as `"1.5"`, `"-5"`, `"5 seconds"`).
pub fn parse_retry_after(
    header: Option<&str>,
    now: DateTime<Utc>,
    min_secs: u64,
    max_secs: u64,
) -> Option<Duration> {
    let raw = header?.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.bytes().all(|b| b.is_ascii_digit()) {
        let secs = raw.parse::<u64>().ok()?;
        return Some(Duration::from_secs(secs.clamp(min_secs, max_secs)));
    }
    if let Ok(parsed) = DateTime::parse_from_rfc2822(raw) {
        let delta = parsed.with_timezone(&Utc).signed_duration_since(now);
        let secs = u64::try_from(delta.num_seconds().max(0)).unwrap_or(0);
        return Some(Duration::from_secs(secs.clamp(min_secs, max_secs)));
    }
    None
}

/// Shared runtime context handed to every `Collector`.
#[derive(Debug, Clone)]
pub struct CollectorContext {
    /// Shared runtime configuration.
    pub config: Arc<AgentRuntimeConfig>,
    /// Shared environment snapshot.
    pub env: Arc<EnvSource>,
    /// Shared gzipped OTLP-HTTP exporter.
    pub otlp: Arc<OtlpExporter>,
    /// Shared local health & status store.
    pub health: Arc<HealthState>,
    /// Shared HTTP client with `same_server_redirects_only`.
    pub http: Client,
}

/// Modular collector trait implemented by all 10 native collectors.
#[async_trait]
pub trait Collector: Send + Sync {
    /// Canonical collector name (matches `CollectorKind::as_str`).
    fn name(&self) -> &'static str;

    /// Runs the collector loop until `shutdown` transitions to `true`.
    async fn run(&self, ctx: CollectorContext, shutdown: watch::Receiver<bool>) -> AgentResult<()>;
}

/// Registry holding collector implementations keyed by `CollectorKind`.
pub struct CollectorRegistry {
    collectors: BTreeMap<CollectorKind, Arc<dyn Collector>>,
}

impl std::fmt::Debug for CollectorRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&'static str> = self.collectors.keys().map(|k| k.as_str()).collect();
        f.debug_struct("CollectorRegistry")
            .field("collectors", &names)
            .finish()
    }
}

impl Default for CollectorRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl CollectorRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self {
            collectors: BTreeMap::new(),
        }
    }

    /// Registers a collector under `kind`.
    pub fn register(&mut self, kind: CollectorKind, collector: Arc<dyn Collector>) {
        self.collectors.insert(kind, collector);
    }

    /// Retrieves a registered collector by `kind`.
    pub fn get(&self, kind: CollectorKind) -> Option<Arc<dyn Collector>> {
        self.collectors.get(&kind).cloned()
    }

    /// Lists all registered collector kinds.
    pub fn registered_kinds(&self) -> Vec<CollectorKind> {
        self.collectors.keys().copied().collect()
    }

    /// Spawns all requested collectors concurrently and waits for them after
    /// `shutdown` fires.
    pub async fn run_selected(
        &self,
        selected: &[CollectorKind],
        ctx: CollectorContext,
        shutdown: watch::Receiver<bool>,
    ) -> AgentResult<()> {
        let mut handles: Vec<(&'static str, JoinHandle<AgentResult<()>>)> = Vec::new();
        for &kind in selected {
            let collector = self.get(kind).ok_or_else(|| {
                AgentError::Other(format!("collector '{}' is not registered", kind.as_str()))
            })?;
            let collector_ctx = ctx.clone();
            let rx = shutdown.clone();
            let name = collector.name();
            ctx.health.set_collector_status(name, "running", None);
            handles.push((
                name,
                tokio::spawn(async move {
                    let _panic_status = PanicStatusGuard {
                        health: Arc::clone(&collector_ctx.health),
                        name,
                    };
                    let res = collector.run(collector_ctx.clone(), rx).await;
                    match &res {
                        Ok(()) => collector_ctx
                            .health
                            .set_collector_status(name, "stopped", None),
                        Err(err) => collector_ctx.health.set_collector_status(
                            name,
                            "error",
                            Some(err.to_string()),
                        ),
                    }
                    res
                }),
            ));
        }
        ctx.health.set_ready(true);
        let mut first_err: Option<AgentError> = None;
        for (name, handle) in handles {
            match handle.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
                Err(join_err) => {
                    if first_err.is_none() {
                        first_err = Some(AgentError::Other(format!(
                            "collector '{name}' task join failed: {join_err}"
                        )));
                    }
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

/// Records `"error"` for a collector whose task unwinds: a panic skips the normal
/// status update, which would leave `/status` reporting a dead collector as running.
///
/// Only tests ever run this: a shipped agent ends at once on a panic
/// (`ou_runtime::faults::stop_on_panic`), and the supervisor's restart is what recovers it.
struct PanicStatusGuard {
    health: Arc<HealthState>,
    name: &'static str,
}

impl Drop for PanicStatusGuard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.health.set_collector_status(
                self.name,
                "error",
                Some("collector task panicked".to_string()),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp::OtlpExporterConfig;
    use crate::test_support::LogCapture;
    use ou_http_kit::testing::{run_again, TestCa};
    use std::future::IntoFuture;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::TlsAcceptor;

    #[derive(Clone, Copy)]
    enum Mode {
        /// Run until shutdown.
        Wait,
        /// Fail immediately with `"<name> failed"`.
        Fail,
        /// Unwind (without the linted `panic!` macro).
        Panic,
    }

    struct DummyCollector {
        name: &'static str,
        mode: Mode,
    }

    #[async_trait]
    impl Collector for DummyCollector {
        fn name(&self) -> &'static str {
            self.name
        }

        async fn run(
            &self,
            _ctx: CollectorContext,
            mut shutdown: watch::Receiver<bool>,
        ) -> AgentResult<()> {
            match self.mode {
                Mode::Fail => Err(AgentError::Other(format!("{} failed", self.name))),
                Mode::Panic => std::panic::resume_unwind(Box::new("collector bug")),
                Mode::Wait => {
                    if !*shutdown.borrow() {
                        let _ = shutdown.changed().await;
                    }
                    Ok(())
                }
            }
        }
    }

    fn test_context() -> Result<(CollectorContext, Arc<HealthState>), Box<dyn std::error::Error>> {
        let env = Arc::new(EnvSource::new());
        let config = Arc::new(AgentRuntimeConfig::from_env(vec![], &env)?);
        let otlp = Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
            "http://127.0.0.1:1",
            "tok",
        ))?);
        let health = Arc::new(HealthState::new("test"));
        let ctx = CollectorContext {
            config,
            env,
            otlp,
            health: Arc::clone(&health),
            http: build_http_client(None, Duration::from_secs(5), true)?,
        };
        Ok((ctx, health))
    }

    fn registry(collectors: &[(CollectorKind, &'static str, Mode)]) -> CollectorRegistry {
        let mut reg = CollectorRegistry::new();
        for &(kind, name, mode) in collectors {
            reg.register(kind, Arc::new(DummyCollector { name, mode }));
        }
        reg
    }

    #[tokio::test]
    async fn panicked_collector_fails_the_run_and_is_reported_as_errored(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let reg = registry(&[(CollectorKind::Host, "host", Mode::Panic)]);
        let (ctx, health) = test_context()?;
        let (_tx, rx) = watch::channel(true);
        let err = reg
            .run_selected(&[CollectorKind::Host], ctx, rx)
            .await
            .err()
            .ok_or("a panicked collector must fail the run")?;
        assert!(
            err.to_string()
                .starts_with("collector 'host' task join failed:"),
            "{err}"
        );
        let status = health
            .snapshot()
            .collectors
            .get("host")
            .cloned()
            .ok_or("missing collector status")?;
        assert_eq!(status.state, "error");
        assert_eq!(
            status.last_error.as_deref(),
            Some("collector task panicked")
        );
        Ok(())
    }

    #[tokio::test]
    async fn run_selected_reports_the_first_failure_in_selection_order(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let reg = registry(&[
            (CollectorKind::Host, "host", Mode::Fail),
            (CollectorKind::Docker, "docker", Mode::Fail),
            (CollectorKind::Podman, "podman", Mode::Panic),
        ]);
        let (ctx, health) = test_context()?;
        let (_tx, rx) = watch::channel(true);
        let err = reg
            .run_selected(
                &[
                    CollectorKind::Host,
                    CollectorKind::Docker,
                    CollectorKind::Podman,
                ],
                ctx,
                rx,
            )
            .await
            .err()
            .ok_or("failing collectors must fail the run")?;
        assert_eq!(err.to_string(), "host failed");
        let collectors = health.snapshot().collectors;
        for name in ["host", "docker", "podman"] {
            let state = collectors.get(name).map(|c| c.state.as_str());
            assert_eq!(state, Some("error"), "{name}");
        }
        Ok(())
    }

    #[test]
    fn server_addresses_are_http_or_https_urls_with_a_host() -> Result<(), url::ParseError> {
        assert!(is_server_address(&Url::parse("http://oneuptime.com")?));
        assert!(is_server_address(&Url::parse("HTTPS://10.0.0.1:8443/x")?));
        assert!(!is_server_address(&Url::parse("ftp://oneuptime.com")?));
        assert!(!is_server_address(&Url::parse("mailto:ops@oneuptime.com")?));
        Ok(())
    }

    #[test]
    fn same_server_redirect_rules_match_go_agent() -> Result<(), Box<dyn std::error::Error>> {
        let http_root = Url::parse("http://ou.example.com/a?secret=1")?;
        let http_same = Url::parse("http://OU.EXAMPLE.COM:80/b")?;
        let https_upgrade = Url::parse("https://ou.example.com/b")?;
        let https_explicit = Url::parse("https://ou.example.com:443/b")?;
        let https_custom = Url::parse("https://ou.example.com:8443/b")?;
        let other_host = Url::parse("https://evil.example.com/b")?;
        let downgrade = Url::parse("http://ou.example.com/b")?;
        let with_userinfo = Url::parse("https://user:pass@ou.example.com/b")?;
        let ftp_url = Url::parse("ftp://ou.example.com/b")?;

        assert!(is_redirect_on_same_server(&http_root, &http_same));
        assert!(is_redirect_on_same_server(&http_root, &https_upgrade));
        assert!(is_redirect_on_same_server(&http_root, &https_explicit));
        assert!(!is_redirect_on_same_server(&http_root, &https_custom));
        assert!(!is_redirect_on_same_server(&http_root, &other_host));
        assert!(!is_redirect_on_same_server(&https_upgrade, &downgrade));
        assert!(!is_redirect_on_same_server(&http_root, &with_userinfo));
        assert!(!is_redirect_on_same_server(&http_root, &ftp_url));

        // 10-hop cap
        let ten: Vec<Url> = vec![http_root.clone(); MAX_REDIRECTS];
        let err = check_same_server_redirect(&https_upgrade, &ten);
        assert!(err.is_err());

        // Cross-server refusal includes only origin, never path or query
        let e = check_same_server_redirect(&other_host, std::slice::from_ref(&http_root))
            .err()
            .ok_or("cross-server redirect must be refused")?;
        assert!(e.reason.contains("http://ou.example.com"));
        assert!(e.reason.contains("https://evil.example.com"));
        assert!(!e.reason.contains("secret=1"));

        assert!(check_same_server_redirect(&http_same, &[]).is_ok());
        assert_eq!(origin_of(&https_custom), "https://ou.example.com:8443");
        Ok(())
    }

    #[test]
    fn parse_retry_after_handles_seconds_dates_and_clamping(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")?.with_timezone(&Utc);
        assert_eq!(
            parse_retry_after(Some("0"), now, 1, 300),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            parse_retry_after(Some("45"), now, 1, 300),
            Some(Duration::from_secs(45))
        );
        assert_eq!(
            parse_retry_after(Some("999"), now, 1, 300),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            parse_retry_after(Some("Mon, 01 Jun 2026 12:01:00 GMT"), now, 1, 300),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            parse_retry_after(Some("Mon, 01 Jun 2026 11:00:00 GMT"), now, 1, 300),
            Some(Duration::from_secs(1))
        );
        assert_eq!(parse_retry_after(Some("1.5"), now, 1, 300), None);
        assert_eq!(parse_retry_after(Some("-5"), now, 1, 300), None);
        assert_eq!(parse_retry_after(Some("  "), now, 1, 300), None);
        assert_eq!(parse_retry_after(None, now, 1, 300), None);
        Ok(())
    }

    #[tokio::test]
    async fn collector_registry_runs_and_handles_shutdown_and_error(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let reg = registry(&[
            (CollectorKind::Host, "host", Mode::Wait),
            (CollectorKind::Docker, "docker", Mode::Fail),
        ]);
        assert_eq!(
            reg.registered_kinds(),
            vec![CollectorKind::Host, CollectorKind::Docker]
        );
        assert!(format!("{reg:?}").contains("host"));

        let (ctx, health) = test_context()?;

        let (tx, rx) = watch::channel(false);
        let tx_clone = tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let _ = tx_clone.send(true);
        });
        reg.run_selected(&[CollectorKind::Host], ctx.clone(), rx)
            .await?;
        assert!(health.is_ready());
        assert_eq!(
            health
                .snapshot()
                .collectors
                .get("host")
                .map(|c| c.state.as_str()),
            Some("stopped")
        );

        // Error propagation
        let (_tx2, rx2) = watch::channel(true);
        let err = reg
            .run_selected(&[CollectorKind::Docker], ctx.clone(), rx2)
            .await;
        assert!(err.is_err());

        // Missing registration
        let (_tx3, rx3) = watch::channel(true);
        let err2 = reg.run_selected(&[CollectorKind::Proxmox], ctx, rx3).await;
        assert!(err2.is_err());
        Ok(())
    }

    /// A proxy address nobody can use ends a collector, and never an AI agent, which would
    /// start over and over again.
    #[test]
    fn an_ai_agent_goes_on_without_a_proxy_whose_address_is_wrong(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let logs = LogCapture::start()?;
        let start = |kind, proxy: &str| {
            let mut env = EnvSource::from_pairs([
                ("HTTPS_PROXY", proxy),
                ("HTTP_PROXY", "http://me:secret@proxy.example.com:3128"),
            ]);
            let mut config = AgentRuntimeConfig::from_env(vec![kind], &env)?;
            build_shared_http_client(&[kind], &mut config, &mut env)?;
            Ok::<_, AgentError>((config, env))
        };
        let wrong = "http://me:secret@proxy example.com";
        let (config, env) = start(CollectorKind::HostAi, wrong)?;
        assert_eq!(config.proxy_url, None);
        assert_eq!((config.http_proxy, config.https_proxy), (None, None));
        for name in ["HTTPS_PROXY", "HTTP_PROXY"] {
            assert_eq!(env.get_non_empty(name), None, "{name}");
        }
        assert!(logs.text()?.contains("The proxy settings are not valid, so the agent connects to OneUptime directly. Fix HTTPS_PROXY / HTTP_PROXY in the agent's environment. https_proxy=\"(not a URL)\" http_proxy=\"http://proxy.example.com:3128\""));

        let valid = "me:secret@proxy.example.com:8080";
        let (config, _) = start(CollectorKind::ResourceAi, valid)?;
        assert_eq!(config.https_proxy.as_deref(), Some(valid));
        let text = logs.text()?;
        assert!(text.contains("Connecting to OneUptime through the configured proxy https_proxy=\"http://proxy.example.com:8080\""), "{text}");
        assert!(!text.contains("secret"), "{text}");

        // Nor what else the Kubernetes agent chart runs in a pod.
        for kind in [
            CollectorKind::K8sAi,
            CollectorKind::K8sLogs,
            CollectorKind::K8sCost,
        ] {
            assert_eq!(start(kind, wrong)?.0.https_proxy, None, "{kind:?}");
        }
        assert!(start(CollectorKind::Host, wrong).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn redirect_policy_proxy_origin_and_registry_default_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use axum::http::StatusCode;
        use axum::response::Redirect;
        use axum::routing::get;
        use axum::Router;
        use tokio::net::TcpListener;

        // origin_of without host & registry default/debug
        let no_host = Url::parse("mailto:ops@example.com")?;
        assert!(origin_of(&no_host).contains("could not be read"));
        let def_reg = CollectorRegistry::default();
        assert!(def_reg.registered_kinds().is_empty());
        assert!(format!("{def_reg:?}").contains("CollectorRegistry"));

        // build_http_client with valid and invalid proxy URL
        assert!(
            build_http_client(Some("http://127.0.0.1:8080"), Duration::from_secs(2), true).is_ok()
        );
        assert!(build_http_client(Some("://bad proxy"), Duration::from_secs(2), true).is_err());

        // End-to-end redirect test against local Axum server
        let app = Router::new()
            .route("/same", get(|| async { Redirect::temporary("/target") }))
            .route("/target", get(|| async { (StatusCode::OK, "ok") }))
            .route(
                "/cross",
                get(|| async { Redirect::temporary("http://other.invalid/steal") }),
            );
        let l = TcpListener::bind("127.0.0.1:0").await?;
        let addr = l.local_addr()?;
        tokio::spawn(axum::serve(l, app).into_future());

        let client = build_http_client(None, Duration::from_secs(5), true)?;
        let ok_resp = client.get(format!("http://{addr}/same")).send().await?;
        assert_eq!(ok_resp.status(), StatusCode::OK);

        let refused = client
            .get(format!("http://{addr}/cross"))
            .send()
            .await
            .err()
            .ok_or("cross-server redirect must fail")?;
        assert!(is_redirect_refused_error(&refused));

        // Non-redirect transport error returns false from is_redirect_refused_error
        let net_err = client
            .get("http://127.0.0.1:1/nope")
            .send()
            .await
            .err()
            .ok_or("closed port must fail")?;
        assert!(!is_redirect_refused_error(&net_err));
        Ok(())
    }

    #[test]
    fn no_proxy_bypasses_in_cluster_and_explicit_hosts() -> Result<(), Box<dyn std::error::Error>> {
        let svc_url = Url::parse("http://opencost.oneuptime.svc.cluster.local:9003/allocation")?;
        let k8s_ip = Url::parse("https://10.96.0.1:443/api/v1/pods")?;
        let external = Url::parse("https://oneuptime.com/otlp/v1/logs")?;
        let custom_bypass = Url::parse("https://internal.corp.example/api")?;

        assert!(should_bypass_proxy(&svc_url, None, Some("10.96.0.1")));
        assert!(should_bypass_proxy(&k8s_ip, None, Some("10.96.0.1")));
        assert!(!should_bypass_proxy(&external, None, Some("10.96.0.1")));
        assert!(should_bypass_proxy(
            &custom_bypass,
            Some(".corp.example"),
            Some("10.96.0.1")
        ));
        assert!(should_bypass_proxy(&external, Some("*"), None));

        assert!(build_in_cluster_http_client(Duration::from_secs(5), false).is_ok());
        assert!(build_http_client_with_proxy(
            Some("http://127.0.0.1:8080"),
            Some("http://127.0.0.1:8443"),
            Some(".internal.local"),
            Duration::from_secs(5),
            true,
        )
        .is_ok());
        assert!(build_http_client_with_proxy(
            Some("://bad"),
            None,
            None,
            Duration::from_secs(5),
            true,
        )
        .is_err());
        Ok(())
    }

    async fn serve_one_https_ok(
        ca: &TestCa,
    ) -> Result<(u16, tokio::task::JoinHandle<()>), Box<dyn std::error::Error + Send + Sync>> {
        let server_cfg = Arc::new(ca.server_config(&["localhost", "127.0.0.1"])?);
        let acceptor = TlsAcceptor::from(server_cfg);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let handle = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                if let Ok(mut tls) = acceptor.accept(stream).await {
                    let mut buf = [0u8; 1024];
                    let _ = tls.read(&mut buf).await;
                    let _ = tls
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await;
                    let _ = tls.shutdown().await;
                }
            }
        });
        Ok((port, handle))
    }

    #[tokio::test]
    async fn agent_http_clients_trust_node_extra_ca_certs_and_ssl_cert_file(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if let Ok(url) = std::env::var("OU_AGENT_TEST_TLS_URL") {
            let client = build_http_client(None, Duration::from_secs(5), false)?;
            let resp = client.get(&url).send().await?;
            assert_eq!(resp.status(), reqwest::StatusCode::OK);
            assert_eq!(resp.text().await?, "ok");
            return Ok(());
        }

        // 1. NODE_EXTRA_CA_CERTS trusted by build_http_client.
        let ca1 = TestCa::new("OneUptime Agent Extra CA")?;
        let pem1 = ca1.pem_file()?;
        let (port1, server1) = serve_one_https_ok(&ca1).await?;
        let url1 = format!("https://127.0.0.1:{port1}/health");
        run_again(
            "framework::tests::agent_http_clients_trust_node_extra_ca_certs_and_ssl_cert_file",
            &[
                ("OU_AGENT_TEST_TLS_URL", url1.into()),
                (
                    "NODE_EXTRA_CA_CERTS",
                    pem1.path().as_os_str().to_os_string(),
                ),
            ],
            &["SSL_CERT_FILE", "SSL_CERT_DIR"],
        )
        .await?;
        let _ = server1.await;

        // 2. SSL_CERT_FILE trusted by build_http_client (Go InfrastructureAgent parity).
        let ca2 = TestCa::new("OneUptime Agent OpenSSL CA")?;
        let pem2 = ca2.pem_file()?;
        let (port2, server2) = serve_one_https_ok(&ca2).await?;
        let url2 = format!("https://127.0.0.1:{port2}/health");
        run_again(
            "framework::tests::agent_http_clients_trust_node_extra_ca_certs_and_ssl_cert_file",
            &[
                ("OU_AGENT_TEST_TLS_URL", url2.into()),
                ("SSL_CERT_FILE", pem2.path().as_os_str().to_os_string()),
            ],
            &["NODE_EXTRA_CA_CERTS", "SSL_CERT_DIR"],
        )
        .await?;
        let _ = server2.await;

        Ok(())
    }
}
