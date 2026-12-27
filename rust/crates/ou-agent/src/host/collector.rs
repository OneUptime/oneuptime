//! Host key verification, ingest backoff, HostCollector, and platform report collection.

use super::*;

// ============================================================================
// Verification, Backoff & Ingest Protocol
// ============================================================================

/// Outcome of a single secret key verification probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyVerificationOutcome {
    /// Key accepted (HTTP 200), optionally carrying watched process filters.
    Accepted(Option<WatchedProcesses>),
    /// Key refused (permanent 4xx or refused cross-server redirect): stop trying.
    Refused(String),
    /// Transient error (network, 408, 429, 5xx): retry with doubling backoff.
    NotVerified {
        /// Diagnostic message (secret-redacted).
        reason: String,
        /// Optional `Retry-After` duration.
        retry_after: Option<Duration>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct VerifyKeyBody {
    watched_processes: Option<WatchedProcesses>,
}

/// [`LONGEST_PAUSE`] without its random part of up to a fifth, which keeps the agents that lost
/// OneUptime together from asking again at one moment.
const LONGEST_PAUSE_BASE: Duration = Duration::from_secs(60);

/// The longest pause of the agent while OneUptime does not answer. With the half minute until its
/// next report it is shorter than the two minutes that OneUptime gives its agents to come back
/// after an outage (`ComesBack::SOON` of `ou-workers`): a server that runs is not called offline.
pub const LONGEST_PAUSE: Duration = Duration::from_secs(LONGEST_PAUSE_BASE.as_secs() * 6 / 5);

const FIRST_KEY_VERIFICATION_RETRY: Duration = Duration::from_secs(5);

/// Computes the next key-verification retry wait, before its random part: doubles
/// `5s -> 10s -> 20s -> 40s -> 1m`.
pub fn next_key_verification_retry(previous: Option<Duration>) -> Duration {
    match previous.filter(|previous| !previous.is_zero()) {
        None => FIRST_KEY_VERIFICATION_RETRY,
        Some(previous) => previous.saturating_mul(2).min(LONGEST_PAUSE_BASE),
    }
}

/// How long the agent waits before it asks about its key again: `retry` with its random part, or
/// what the answer asked for when that is longer.
fn key_verification_wait(retry: Duration, asked: Option<Duration>) -> Duration {
    jitter_delay(retry, FIRST_KEY_VERIFICATION_RETRY, LONGEST_PAUSE)
        .max(asked.map(asked_wait).unwrap_or_default())
}

/// The wait that an answer asked for (`Retry-After`), with up to a fifth more at random.
fn asked_wait(asked: Duration) -> Duration {
    let asked = asked.min(LONGEST_PAUSE_BASE);
    let at_most = (asked / 5).as_millis() as u64;
    asked + Duration::from_millis(rand::thread_rng().gen_range(0..=at_most))
}

/// Performs one `GET <url>/server-monitor/secret-key/verify/<secret_key>` request.
pub async fn verify_secret_key_once(
    client: &Client,
    oneuptime_url: &str,
    secret_key: &str,
    agent_version: &str,
) -> KeyVerificationOutcome {
    if secret_key.trim().is_empty() {
        return KeyVerificationOutcome::Refused("secret key is empty".to_string());
    }
    let url = format!(
        "{}/server-monitor/secret-key/verify/{}",
        oneuptime_url.trim_end_matches('/'),
        secret_key
    );
    let mut req = client.get(&url);
    if !agent_version.trim().is_empty() {
        req = req.header(AGENT_VERSION_HEADER, agent_version.trim());
    }
    match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            let retry_after = parse_retry_after(
                resp.headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok()),
                Utc::now(),
                MIN_RETRY_AFTER_SECS,
                MAX_RETRY_AFTER_SECS,
            );
            if status == StatusCode::OK {
                let watched = resp
                    .bytes()
                    .await
                    .ok()
                    .and_then(|b| serde_json::from_slice::<VerifyKeyBody>(&b).ok())
                    .and_then(|v| v.watched_processes)
                    .map(|w| normalize_watched_processes(&w));
                KeyVerificationOutcome::Accepted(watched)
            } else if status.is_server_error()
                || status == StatusCode::REQUEST_TIMEOUT
                || status == StatusCode::TOO_MANY_REQUESTS
            {
                KeyVerificationOutcome::NotVerified {
                    reason: format!("HTTP {}", status.as_u16()),
                    retry_after,
                }
            } else {
                KeyVerificationOutcome::Refused(format!("HTTP {}", status.as_u16()))
            }
        }
        Err(err) => {
            let safe_err = redact_secret(&told_of_oneuptime(&err), secret_key);
            if is_redirect_refused_error(&err) {
                KeyVerificationOutcome::Refused(safe_err)
            } else {
                KeyVerificationOutcome::NotVerified {
                    reason: safe_err,
                    retry_after: None,
                }
            }
        }
    }
}

/// Whether OneUptime refuses a report itself, for its key or for what it says. It will do so again,
/// so the agent asks less and less often. Any other answer may come from what is in between while
/// OneUptime is away, as the 404 of a proxy that does not find it.
fn is_refusal(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::BAD_REQUEST
            | StatusCode::UNAUTHORIZED
            | StatusCode::PAYMENT_REQUIRED
            | StatusCode::FORBIDDEN
            | StatusCode::PAYLOAD_TOO_LARGE
            | StatusCode::UNPROCESSABLE_ENTITY
    )
}

/// Tracks ingest backoff state: while OneUptime does not answer (`30s -> 1m`), and after its
/// refusals (`1m -> 30m`).
#[derive(Debug, Default)]
pub struct IngestBackoff {
    consecutive_failures: u32,
    next_allowed: Option<DateTime<Utc>>,
}

impl IngestBackoff {
    /// Returns `true` when `now` is still inside the active backoff window.
    pub fn should_skip(&self, now: DateTime<Utc>) -> bool {
        self.next_allowed.is_some_and(|until| now < until)
    }

    /// Resets failure counter and backoff deadline after HTTP 200.
    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.next_allowed = None;
    }

    /// Records a failure (`status = None` for transport errors) and returns the computed backoff delay.
    pub fn record_failure(
        &mut self,
        status: Option<StatusCode>,
        retry_after: Option<Duration>,
        now: DateTime<Utc>,
    ) -> Duration {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let delay = if status.is_some_and(is_refusal) {
            let shift = self.consecutive_failures.saturating_sub(1).min(5);
            let base = Duration::from_secs(60)
                .saturating_mul(1u32 << shift)
                .min(Duration::from_secs(1800));
            jitter_delay(base, Duration::from_secs(30), Duration::from_secs(1800))
        } else if let Some(asked) = retry_after {
            asked_wait(asked)
        } else {
            let shift = self.consecutive_failures.saturating_sub(1).min(4);
            let base = Duration::from_secs(30)
                .saturating_mul(1u32 << shift)
                .min(LONGEST_PAUSE_BASE);
            jitter_delay(base, Duration::from_secs(5), LONGEST_PAUSE)
        };
        // Every delay above is capped at 30 minutes, well inside chrono's range.
        let chrono_dur = chrono::Duration::from_std(delay).unwrap_or(chrono::Duration::seconds(30));
        self.next_allowed = Some(now + chrono_dur);
        delay
    }
}

pub(super) fn jitter_delay(base: Duration, min: Duration, max: Duration) -> Duration {
    let spread_ms = (base.as_millis() / 5) as u64;
    if spread_ms == 0 {
        return base.clamp(min, max);
    }
    let delta = rand::thread_rng().gen_range(0..=(spread_ms * 2));
    let base_ms = base.as_millis() as u64;
    Duration::from_millis(base_ms.saturating_sub(spread_ms).saturating_add(delta)).clamp(min, max)
}

/// Sends one gzipped `ServerMonitorReport` to `POST <url>/server-monitor/response/ingest/<secret_key>`.
pub async fn post_server_monitor_report(
    client: &Client,
    oneuptime_url: &str,
    report: &ServerMonitorReport,
) -> AgentResult<(StatusCode, Option<Duration>)> {
    let envelope = ServerMonitorIngestEnvelope {
        server_monitor_response: report.clone(),
    };
    let raw_json = serde_json::to_vec(&envelope)?;
    let gzipped = gzip_bytes(&raw_json)?;
    let url = format!(
        "{}/server-monitor/response/ingest/{}",
        oneuptime_url.trim_end_matches('/'),
        report.secret_key
    );
    let mut req = client
        .post(&url)
        .header("Content-Type", "application/json")
        .header("Content-Encoding", "gzip")
        .body(gzipped);
    if !report.agent_version.trim().is_empty() {
        req = req.header(AGENT_VERSION_HEADER, report.agent_version.trim());
    }
    match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            let ra = parse_retry_after(
                resp.headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok()),
                Utc::now(),
                MIN_RETRY_AFTER_SECS,
                MAX_RETRY_AFTER_SECS,
            );
            let _ = resp.bytes().await;
            Ok((status, ra))
        }
        Err(err) => {
            let redacted = redact_secret(&told_of_oneuptime(&err), &report.secret_key);
            Err(AgentError::Http(redacted))
        }
    }
}

/// Native host collector implementing [`Collector`] (`--collector=host`).
#[derive(Debug)]
pub struct HostCollector {
    report_interval: Duration,
    watched_refresh_interval: Duration,
    startup_jitter_max: Duration,
    initial_cpu_sample_delay: Duration,
    reader: LinuxMetricsReader,
}

impl Default for HostCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl HostCollector {
    /// Creates a `HostCollector` with production intervals (30s report, 5m watched refresh, 10s jitter, 1s CPU prime).
    pub fn new() -> Self {
        Self {
            report_interval: DEFAULT_HOST_REPORT_INTERVAL,
            watched_refresh_interval: DEFAULT_WATCHED_REFRESH_INTERVAL,
            startup_jitter_max: Duration::from_secs(10),
            initial_cpu_sample_delay: DEFAULT_INITIAL_CPU_SAMPLE_DELAY,
            reader: LinuxMetricsReader::default(),
        }
    }

    /// One that reports as often as a test asks.
    #[cfg(test)]
    pub(super) fn with_intervals(
        report_interval: Duration,
        watched_refresh_interval: Duration,
        startup_jitter_max: Duration,
    ) -> Self {
        Self {
            report_interval,
            watched_refresh_interval,
            startup_jitter_max,
            initial_cpu_sample_delay: Duration::ZERO,
            reader: LinuxMetricsReader::default(),
        }
    }

    pub(super) fn resolve_host_config(
        &self,
        ctx: &CollectorContext,
    ) -> AgentResult<HostConfigFile> {
        let cfg_path = HostConfigFile::resolve_path(&ctx.env);
        let mut cfg = if cfg_path.exists() {
            HostConfigFile::load_from_path(&cfg_path)?
        } else {
            HostConfigFile::default()
        };
        // The key `configure` saved comes first. `SECRET_KEY` is never read: many programs keep
        // a secret of their own under that name.
        if cfg.secret_key.trim().is_empty() {
            if let Some(key) = ctx.env.get_non_empty("ONEUPTIME_SECRET_KEY") {
                info!(
                    "The configuration has no secret key: the agent uses the one in ONEUPTIME_SECRET_KEY."
                );
                cfg.secret_key = key;
            }
        }
        if cfg.oneuptime_url.trim().is_empty() {
            cfg.oneuptime_url = ctx.config.oneuptime_url.clone();
        }
        if cfg.proxy_url.trim().is_empty() {
            if let Some(p) = &ctx.config.proxy_url {
                // The environment's proxy is whole as it is: what config.json says about a
                // proxy of its own (its port, its credentials) is not about this one.
                cfg.proxy_url = p.clone();
                cfg.proxy_port = String::new();
                cfg.proxy_username = String::new();
                cfg.proxy_password = String::new();
            }
        }
        cfg.validate().map_err(AgentError::Config)?;
        Ok(cfg)
    }
}

#[async_trait]
impl Collector for HostCollector {
    fn name(&self) -> &'static str {
        "host"
    }

    async fn run(
        &self,
        ctx: CollectorContext,
        mut shutdown: watch::Receiver<bool>,
    ) -> AgentResult<()> {
        let host_cfg = self.resolve_host_config(&ctx)?;
        info!(
            secret_key = %mask_secret(&host_cfg.secret_key),
            oneuptime_url = %host_cfg.oneuptime_url,
            "starting native host collector"
        );
        let proxy = host_cfg.effective_proxy_url().map_err(AgentError::Config)?;
        let client = build_http_client(proxy.as_deref(), Duration::from_secs(20), true)?;

        // Verify secret key with doubling backoff 5s -> 1m until accepted, refused, or shutdown.
        let mut retry_wait: Option<Duration> = None;
        let mut watched: Option<WatchedProcesses> = loop {
            if *shutdown.borrow() {
                return Ok(());
            }
            match verify_secret_key_once(
                &client,
                &host_cfg.oneuptime_url,
                &host_cfg.secret_key,
                &ctx.config.agent_version,
            )
            .await
            {
                KeyVerificationOutcome::Accepted(w) => {
                    break w;
                }
                // The Go agent's words, which the server monitor docs'
                // troubleshooting quotes (`server-monitor.md`).
                KeyVerificationOutcome::Refused(reason) => {
                    error!(
                        reason = %reason,
                        "Secret key is invalid. If you are sure that the secret key is correct, please check the OneUptime URL ({}) and Proxy URL ({}) and try again.",
                        host_cfg.oneuptime_url,
                        host_cfg.proxy_url_for_log()
                    );
                    return Err(AgentError::Config(ConfigError::InvalidValue {
                        key: "secret_key".to_string(),
                        reason: format!("Secret key is invalid: verification refused ({reason})"),
                    }));
                }
                KeyVerificationOutcome::NotVerified {
                    reason,
                    retry_after,
                } => {
                    let next = next_key_verification_retry(retry_wait);
                    retry_wait = Some(next);
                    let sleep_for = key_verification_wait(next, retry_after);
                    warn!(
                        reason = %reason,
                        wait_secs = sleep_for.as_secs(),
                        "The secret key could not be verified with OneUptime yet; asking again in {}s",
                        sleep_for.as_secs()
                    );
                    tokio::select! {
                        _ = tokio::time::sleep(sleep_for) => {}
                        _ = shutdown.changed() => return Ok(()),
                    }
                }
            }
        };

        // Optional startup jitter before first report.
        if !self.startup_jitter_max.is_zero() {
            let jitter_ms =
                rand::thread_rng().gen_range(0..=(self.startup_jitter_max.as_millis() as u64));
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(jitter_ms)) => {}
                _ = shutdown.changed() => return Ok(()),
            }
        }

        // Honor HOST_PROC (and optional HOST_ETC) when configured.
        let custom_reader = ctx.env.get_non_empty("HOST_PROC").map(|host_proc| {
            let host_etc = ctx
                .env
                .get_non_empty("HOST_ETC")
                .unwrap_or_else(|| "/etc".to_string());
            LinuxMetricsReader::new(host_proc, host_etc)
        });
        let active_reader = custom_reader.as_ref().unwrap_or(&self.reader);

        // Prime initial CPU reading and sample for 1s (matching Go cpu.go:139) so the first report
        // carries a real CPU reading rather than ~0% (or lifetime average on BSD).
        let _ = active_reader.read_cpu();
        #[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd"))]
        THIS_HOST.read_cpu_ticks();
        #[cfg(target_os = "windows")]
        THIS_HOST.prepare();
        if !self.initial_cpu_sample_delay.is_zero() {
            tokio::select! {
                _ = tokio::time::sleep(self.initial_cpu_sample_delay) => {}
                _ = shutdown.changed() => return Ok(()),
            }
        }
        let mut backoff = IngestBackoff::default();
        let mut report_tick = tokio::time::interval(self.report_interval);
        let mut watched_tick = tokio::time::interval(self.watched_refresh_interval);
        watched_tick.tick().await; // skip immediate first refresh

        loop {
            tokio::select! {
                // Stop on `true`, and also once the shutdown sender is gone.
                _ = async { shutdown.wait_for(|stop| *stop).await.map(drop) } => break,
                _ = watched_tick.tick() => {
                    if let KeyVerificationOutcome::Accepted(w) = verify_secret_key_once(
                        &client,
                        &host_cfg.oneuptime_url,
                        &host_cfg.secret_key,
                        &ctx.config.agent_version,
                    ).await {
                        watched = w;
                    }
                }
                _ = report_tick.tick() => {
                    let now = Utc::now();
                    if backoff.should_skip(now) {
                        continue;
                    }
                    let report = collect_platform_report(
                        active_reader,
                        &host_cfg.secret_key,
                        &ctx.config.agent_version,
                        watched.as_ref(),
                    );
                    match post_server_monitor_report(&client, &host_cfg.oneuptime_url, &report).await {
                        Ok((StatusCode::OK, _)) => {
                            backoff.record_success();
                            ctx.health.set_last_export_error(None);
                            info!(
                                status = 200,
                                endpoint = %format!("{}/server-monitor/response/ingest/{REDACTED_PLACEHOLDER}", host_cfg.oneuptime_url),
                                "Metrics successfully pushed to OneUptime server"
                            );
                        }
                        Ok((status, ra)) => {
                            let delay = backoff.record_failure(Some(status), ra, Utc::now());
                            let msg = format!("host ingest HTTP {}", status.as_u16());
                            ctx.health.set_last_export_error(Some(msg.clone()));
                            warn!(status = status.as_u16(), backoff_secs = delay.as_secs(), "host ingest failed");
                        }
                        Err(err) => {
                            let delay = backoff.record_failure(None, None, Utc::now());
                            let msg = err.to_string();
                            ctx.health.set_last_export_error(Some(msg.clone()));
                            error!(error = %msg, backoff_secs = delay.as_secs(), "host ingest transport error");
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// Collects a platform-appropriate [`ServerMonitorReport`]:
/// - Linux: uses `reader` (`/proc` & `/etc`, honoring `HOST_PROC`).
/// - macOS / FreeBSD / OpenBSD: uses `statfs` and the system's commands (`mac_bsd`).
/// - Windows: uses its API, its registry and its management classes (`windows_answers`).
#[cfg(not(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "freebsd",
    target_os = "openbsd"
)))]
pub fn collect_platform_report(
    reader: &LinuxMetricsReader,
    secret_key: &str,
    agent_version: &str,
    watched: Option<&WatchedProcesses>,
) -> ServerMonitorReport {
    reader.collect_report(secret_key, agent_version, watched)
}

/// Collects the [`ServerMonitorReport`] of a Mac, a FreeBSD or an OpenBSD server
/// (`mac_bsd`; `reader`, Linux's `/proc`, is not read).
#[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd"))]
pub fn collect_platform_report(
    _reader: &LinuxMetricsReader,
    secret_key: &str,
    agent_version: &str,
    watched: Option<&WatchedProcesses>,
) -> ServerMonitorReport {
    THIS_HOST.report(
        secret_key,
        agent_version,
        watched,
        Instant::now(),
        Utc::now(),
    )
}

/// Collects the [`ServerMonitorReport`] of a Windows server (`windows_answers`; `reader`, Linux's `/proc`, is not
/// read).
#[cfg(target_os = "windows")]
pub fn collect_platform_report(
    _reader: &LinuxMetricsReader,
    secret_key: &str,
    agent_version: &str,
    watched: Option<&WatchedProcesses>,
) -> ServerMonitorReport {
    THIS_HOST.report(secret_key, agent_version, watched)
}
