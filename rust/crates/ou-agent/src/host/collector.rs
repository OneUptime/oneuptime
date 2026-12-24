//! Host key verification, ingest backoff, HostCollector, and platform report collection.

use super::*;
#[cfg(any(target_os = "windows", test))]
use base64::Engine as _;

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

/// Computes the next key-verification retry wait: doubles `5s -> 10s -> 20s -> ... -> 5m`.
pub fn next_key_verification_retry(previous: Option<Duration>) -> Duration {
    const FIRST: Duration = Duration::from_secs(5);
    const MAX: Duration = Duration::from_secs(300);
    match previous {
        None => FIRST,
        Some(prev) if prev.is_zero() => FIRST,
        Some(prev) => prev.saturating_mul(2).min(MAX),
    }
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
            let safe_err = redact_secret(&err.to_string(), secret_key);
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

/// Tracks ingest backoff state for transient (`30s -> 5m`) and client-error (`1m -> 30m`) failures.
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
        let is_client_err = status.is_some_and(|s| {
            s.is_client_error()
                && s != StatusCode::REQUEST_TIMEOUT
                && s != StatusCode::TOO_MANY_REQUESTS
        });
        let delay = if is_client_err {
            let shift = self.consecutive_failures.saturating_sub(1).min(5);
            let base = Duration::from_secs(60)
                .saturating_mul(1u32 << shift)
                .min(Duration::from_secs(1800));
            jitter_delay(base, Duration::from_secs(30), Duration::from_secs(1800))
        } else if let Some(ra) = retry_after {
            let cap = (ra / 4).min(Duration::from_secs(15));
            let jitter = if cap.as_millis() > 0 {
                Duration::from_millis(rand::thread_rng().gen_range(0..=(cap.as_millis() as u64)))
            } else {
                Duration::ZERO
            };
            (ra + jitter).min(Duration::from_secs(300))
        } else {
            let shift = self.consecutive_failures.saturating_sub(1).min(4);
            let base = Duration::from_secs(30)
                .saturating_mul(1u32 << shift)
                .min(Duration::from_secs(300));
            jitter_delay(base, Duration::from_secs(5), Duration::from_secs(300))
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
            let redacted = redact_secret(&err.to_string(), &report.secret_key);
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

    /// Creates a `HostCollector` with custom intervals (for tests).
    pub fn with_intervals(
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

        // Verify secret key with doubling backoff 5s -> 5m until accepted, refused, or shutdown.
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
                    let sleep_for = retry_after.unwrap_or_default().max(next);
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
/// - Windows: uses PowerShell CIM (`Win32_*`) queries and `COMPUTERNAME`.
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

/// Collects a platform-appropriate [`ServerMonitorReport`]: on Windows, from
/// PowerShell CIM (`Win32_*`) queries and `COMPUTERNAME` (`reader`, Linux's
/// `/proc`, is not read).
#[cfg(target_os = "windows")]
pub fn collect_platform_report(
    _reader: &LinuxMetricsReader,
    secret_key: &str,
    agent_version: &str,
    watched: Option<&WatchedProcesses>,
) -> ServerMonitorReport {
    collect_windows_report(secret_key, agent_version, watched)
}

/// Maximum duration a host metrics OS helper command (macOS/BSD `ps`/`sysctl`)
/// may run before being killed to prevent collection-loop hangs.
pub const HOST_METRICS_CMD_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum duration a Windows PowerShell host metrics probe may run before being killed.
/// Stays strictly below [`DEFAULT_HOST_REPORT_INTERVAL`] (30s) while allowing cold-start
/// PowerShell execution on Windows ARM64 hosts.
pub const WINDOWS_METRICS_CMD_TIMEOUT: Duration = Duration::from_secs(25);

/// Maximum stdout bytes captured from a host metrics OS helper command. The arguments of every process of a large
/// server are some megabytes.
const MAX_HOST_CMD_STDOUT_BYTES: u64 = 64 * 1024 * 1024;

/// Maximum stderr bytes captured for diagnostic logging when a helper command fails (`4 KiB`).
const MAX_HOST_CMD_STDERR_BYTES: u64 = 4 * 1024;

/// What a command of the system printed, and why it failed, if it did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct CommandOutput {
    pub(super) stdout: String,
    pub(super) failure: Option<String>,
}

/// Commands that were ended at their time limit and are still there: the system holds whoever asks it for a network
/// share whose server is gone. Such a command is not started a second time meanwhile.
pub(super) static HELD_COMMANDS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// Runs a command of the system for at most `timeout`. What it printed is kept when it fails: `sysctl` fails when the
/// system does not know one of many values, and prints the others.
pub(super) fn run_command(mut command: Command, timeout: Duration) -> CommandOutput {
    let program = command.get_program().to_string_lossy().into_owned();
    let line = format!("{command:?}");
    let failed = |failure: String| CommandOutput {
        failure: Some(failure),
        ..CommandOutput::default()
    };
    if HELD_COMMANDS.lock().contains(&line) {
        return failed(format!(
            "{program} was started before and has not ended yet"
        ));
    }
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(err) => return failed(format!("spawn {program} failed: {err}")),
    };
    let stdout = read_beside(child.stdout.take(), MAX_HOST_CMD_STDOUT_BYTES);
    let stderr = read_beside(child.stderr.take(), MAX_HOST_CMD_STDERR_BYTES);
    let deadline = Instant::now() + timeout;
    let status = loop {
        let failure = match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            Ok(None) => format!("{program} timed out after {}s", timeout.as_secs()),
            Err(err) => format!("wait {program} failed: {err}"),
        };
        let _ = child.kill();
        HELD_COMMANDS.lock().insert(line.clone());
        std::thread::spawn(move || {
            let _ = child.wait();
            HELD_COMMANDS.lock().remove(&line);
        });
        return failed(failure);
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    let failure = (!status.success()).then(|| match stderr.trim() {
        "" => format!("{program} exited with {status}"),
        reason => format!("{program} exited with {status}: {reason}"),
    });
    CommandOutput { stdout, failure }
}

/// Reads what a command prints while it runs, so that it does not wait for a reader. A letter that is not UTF-8, as in
/// the name of a process that the system cut, is replaced.
fn read_beside(
    pipe: Option<impl Read + Send + 'static>,
    limit: u64,
) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = pipe {
            let _ = pipe.take(limit).read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Runs a host-metrics subprocess with a hard wall-clock `timeout` and bounded stdout/stderr
/// capture, killing the child process if it stalls, and returns a concise diagnostic reason on
/// failure.
pub(super) fn run_command_with_timeout_result(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<String, String> {
    let mut command = Command::new(program);
    command.args(args);
    let output = run_command(command, timeout);
    match output.failure {
        Some(failure) => Err(failure),
        None => Ok(output.stdout),
    }
}

/// Runs a host-metrics subprocess with a hard wall-clock `timeout` and bounded stdout capture,
/// killing the child process if it stalls (e.g., stalled WMI).
pub fn run_command_with_timeout(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    run_command_with_timeout_result(program, args, timeout).ok()
}

/// PowerShell script used on Windows to gather CPU, memory, fixed disk, OS, and process metrics.
///
/// Avoids `Get-CimInstance Win32_Processor` (which blocks 1–3s+ sampling CPU ticks and causes
/// emulated Windows PowerShell 5.1 on Windows ARM64 to time out) and `Win32_LogicalDisk` in
/// favor of instant in-process .NET APIs (`[Environment]::ProcessorCount`,
/// `[System.IO.DriveInfo]::GetDrives()`), a non-blocking perf-counter query for CPU load, and
/// a single `Win32_OperatingSystem` query (with `ComputerInfo` memory fallback).
#[cfg(any(target_os = "windows", test))]
pub(super) const WINDOWS_METRICS_PS_SCRIPT: &str = r#"
$ProgressPreference = 'SilentlyContinue'
$ErrorActionPreference = 'SilentlyContinue'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}
$os = try { Get-CimInstance Win32_OperatingSystem -ErrorAction Stop } catch { $null }
$cores = [int][Environment]::ProcessorCount
if ($cores -lt 1) { $cores = 1 }
$load = 0.0
try {
  $perf = Get-CimInstance Win32_PerfFormattedData_PerfOS_Processor -Filter "Name='_Total'" -ErrorAction Stop
  if ($null -ne $perf -and $null -ne $perf.PercentProcessorTime) { $load = [double]$perf.PercentProcessorTime }
} catch {}
$disks = @([System.IO.DriveInfo]::GetDrives() | Where-Object { $_.DriveType -eq 'Fixed' -and $_.IsReady } | ForEach-Object {
  try { @{ diskPath = $_.Name.TrimEnd('\'); total = [uint64]$_.TotalSize; free = [uint64]$_.AvailableFreeSpace; fstype = $_.DriveFormat } } catch {}
})
$procs = @(try {
  $cpuByPid = @{}
  try {
    foreach ($pp in (Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -ErrorAction Stop)) {
      if ($null -ne $pp.IDProcess -and $pp.IDProcess -gt 0 -and $null -ne $pp.PercentProcessorTime) {
        $cpuByPid[[int]$pp.IDProcess] = [double]$pp.PercentProcessorTime
      }
    }
  } catch {}
  foreach ($p in (Get-CimInstance Win32_Process -ErrorAction Stop)) {
    $pidVal = [int]$p.ProcessId
    if ($pidVal -le 0) { continue }
    $pname = if ($null -ne $p.Name) { [string]$p.Name } else { '' }
    $cmd = if (-not [string]::IsNullOrWhiteSpace([string]$p.CommandLine)) { [string]$p.CommandLine } else { $pname }
    $mem = if ($null -ne $p.WorkingSetSize) { [uint64]$p.WorkingSetSize } else { [uint64]0 }
    $threads = if ($null -ne $p.ThreadCount) { [int]$p.ThreadCount } else { 1 }
    $cpuPct = if ($cpuByPid.ContainsKey($pidVal)) { [double]$cpuByPid[$pidVal] } else { 0.0 }
    @{ pid = $pidVal; name = $pname; command = $cmd; memoryBytes = $mem; threads = $threads; cpuPercent = $cpuPct }
  }
} catch {})
if ($procs.Count -eq 0) {
  $procs = @(try {
    Get-Process | ForEach-Object {
      $t = 1
      try { $t = [int]$_.Threads.Count } catch {}
      @{ pid = [int]$_.Id; name = $_.ProcessName; command = $_.ProcessName; memoryBytes = [uint64]$_.WorkingSet64; threads = $t; cpuPercent = 0.0 }
    }
  } catch {})
}
$netIfaces = @(try {
  Get-NetAdapterStatistics -ErrorAction Stop | ForEach-Object {
    $rxPkts = [uint64]0
    if ($null -ne $_.ReceivedUnicastPackets) { $rxPkts += [uint64]$_.ReceivedUnicastPackets }
    if ($null -ne $_.ReceivedBroadcastPackets) { $rxPkts += [uint64]$_.ReceivedBroadcastPackets }
    if ($null -ne $_.ReceivedMulticastPackets) { $rxPkts += [uint64]$_.ReceivedMulticastPackets }
    $txPkts = [uint64]0
    if ($null -ne $_.SentUnicastPackets) { $txPkts += [uint64]$_.SentUnicastPackets }
    if ($null -ne $_.SentBroadcastPackets) { $txPkts += [uint64]$_.SentBroadcastPackets }
    if ($null -ne $_.SentMulticastPackets) { $txPkts += [uint64]$_.SentMulticastPackets }
    @{
      interfaceName = [string]$_.Name
      bytesReceived = [uint64]$_.ReceivedBytes
      bytesSent = [uint64]$_.SentBytes
      packetsReceived = $rxPkts
      packetsSent = $txPkts
      errorsIn = [uint64]$_.InboundPacketErrors
      errorsOut = [uint64]$_.OutboundPacketErrors
      dropsIn = [uint64]$_.InboundDiscardedPackets
      dropsOut = [uint64]$_.OutboundDiscardedPackets
    }
  }
} catch {})
if ($netIfaces.Count -eq 0) {
  $netIfaces = @(try {
    Get-CimInstance Win32_PerfRawData_Tcpip_NetworkInterface -ErrorAction Stop | ForEach-Object {
      @{
        interfaceName = [string]$_.Name
        bytesReceived = [uint64]$_.BytesReceivedPersec
        bytesSent = [uint64]$_.BytesSentPersec
        packetsReceived = [uint64]$_.PacketsReceivedPersec
        packetsSent = [uint64]$_.PacketsSentPersec
        errorsIn = [uint64]$_.PacketsReceivedErrors
        errorsOut = [uint64]$_.PacketsOutboundErrors
        dropsIn = [uint64]$_.PacketsReceivedDiscarded
        dropsOut = [uint64]$_.PacketsOutboundDiscarded
      }
    }
  } catch {})
}
$connEstab = 0
$connListen = 0
$connTotal = 0
try {
  $tcp = @(Get-NetTCPConnection -ErrorAction Stop)
  $connTotal += $tcp.Count
  foreach ($c in $tcp) {
    if ($c.State -eq 'Established') { $connEstab++ }
    elseif ($c.State -eq 'Listen') { $connListen++ }
  }
} catch {}
try {
  $udp = @(Get-NetUDPEndpoint -ErrorAction Stop)
  $connTotal += $udp.Count
} catch {}
$network = @{
  interfaces = $netIfaces
  connectionsEstablished = $connEstab
  connectionsListen = $connListen
  connectionsTotal = $connTotal
}
$uptime = [uint64]0
$bootTime = [uint64]0
if ($null -ne $os -and $null -ne $os.LastBootUpTime) {
  $secs = ((Get-Date) - $os.LastBootUpTime).TotalSeconds
  if ($secs -gt 0) { $uptime = [uint64]$secs }
  try {
    $bt = ([DateTimeOffset]$os.LastBootUpTime).ToUnixTimeSeconds()
    if ($bt -gt 0) { $bootTime = [uint64]$bt }
  } catch {}
}
$hostId = ''
try {
  $mg = (Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Cryptography' -Name MachineGuid -ErrorAction Stop).MachineGuid
  if ($null -ne $mg) { $hostId = ([string]$mg).Trim() }
} catch {}
if ([string]::IsNullOrWhiteSpace($hostId)) {
  try {
    $csp = Get-CimInstance Win32_ComputerSystemProduct -ErrorAction Stop
    if ($null -ne $csp -and $null -ne $csp.UUID) { $hostId = ([string]$csp.UUID).Trim() }
  } catch {}
}
$memTotal = if ($null -ne $os -and $null -ne $os.TotalVisibleMemorySize) { [uint64]$os.TotalVisibleMemorySize * 1024 } else { [uint64]0 }
$memFree = if ($null -ne $os -and $null -ne $os.FreePhysicalMemory) { [uint64]$os.FreePhysicalMemory * 1024 } else { [uint64]0 }
if ($memTotal -eq 0) {
  try {
    Add-Type -AssemblyName Microsoft.VisualBasic -ErrorAction Stop
    $ci = New-Object Microsoft.VisualBasic.Devices.ComputerInfo
    $memTotal = [uint64]$ci.TotalPhysicalMemory
    $memFree = [uint64]$ci.AvailablePhysicalMemory
  } catch {}
}
@{
  hostname = $env:COMPUTERNAME
  hostId = $hostId
  platform = 'windows'
  platformVersion = if ($null -ne $os -and $null -ne $os.Version) { [string]$os.Version } else { [Environment]::OSVersion.Version.ToString() }
  kernelVersion = if ($null -ne $os -and $null -ne $os.BuildNumber) { [string]$os.BuildNumber } else { [string][Environment]::OSVersion.Version.Build }
  uptimeSeconds = $uptime
  bootTime = $bootTime
  cpu = @{ percentUsed = $load; cores = $cores }
  memory = @{ total = $memTotal; free = $memFree }
  disks = $disks
  network = $network
  totalProcessCount = $procs.Count
  processes = $procs
} | ConvertTo-Json -Depth 5 -Compress
"#;

/// Encodes a PowerShell script as base64 UTF-16LE for `-EncodedCommand`, avoiding Windows
/// command-line quoting and newline-escaping hazards in `CreateProcessW`.
#[cfg(any(target_os = "windows", test))]
pub(super) fn encode_powershell_command(script: &str) -> String {
    let mut utf16_le = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        utf16_le.extend_from_slice(&unit.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(utf16_le)
}

/// Ordered PowerShell executables to try on Windows: prefers native `pwsh` (PowerShell 7+,
/// native ARM64 on Windows on Arm) before falling back to Windows PowerShell 5.1 (`powershell`).
#[cfg(any(target_os = "windows", test))]
pub(super) fn windows_powershell_candidates() -> Vec<&'static str> {
    let mut candidates = vec!["pwsh"];
    const PWSH_DEFAULT_PATH: &str = r"C:\Program Files\PowerShell\7\pwsh.exe";
    if Path::new(PWSH_DEFAULT_PATH).is_file() {
        candidates.push(PWSH_DEFAULT_PATH);
    }
    candidates.push("powershell");
    candidates
}

#[cfg(target_os = "windows")]
pub(super) fn collect_windows_report(
    secret_key: &str,
    agent_version: &str,
    watched: Option<&WatchedProcesses>,
) -> ServerMonitorReport {
    let encoded = encode_powershell_command(WINDOWS_METRICS_PS_SCRIPT);
    let mut parsed = None;
    let mut errors = Vec::new();
    for program in windows_powershell_candidates() {
        match run_command_with_timeout_result(
            program,
            &["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded],
            WINDOWS_METRICS_CMD_TIMEOUT,
        ) {
            Ok(stdout) => match parse_windows_cim_snapshot(&stdout) {
                Some(snapshot) => {
                    let complete = snapshot.1.cpu_metrics.is_some()
                        && snapshot.1.memory_metrics.is_some()
                        && snapshot
                            .1
                            .disk_metrics
                            .as_ref()
                            .is_some_and(|d| !d.is_empty());
                    if complete {
                        parsed = Some(snapshot);
                        break;
                    }
                    errors.push(format!("{program}: incomplete metrics snapshot"));
                    if parsed.is_none() {
                        parsed = Some(snapshot);
                    }
                }
                None => {
                    errors.push(format!("{program}: unparseable JSON snapshot"));
                }
            },
            Err(err) => errors.push(err),
        }
    }
    if parsed.is_none() {
        warn!(
            errors = %errors.join("; "),
            "Windows host metrics collection failed; reporting empty metrics"
        );
    }
    let (hostname, metrics, all_procs) = parsed.unwrap_or_else(|| {
        let host = std::env::var("COMPUTERNAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        (host, BasicInfrastructureMetrics::default(), Vec::new())
    });
    let processes = if all_procs.is_empty() {
        None
    } else {
        let mut sorted = all_procs;
        sorted.sort_by(|a, b| {
            b.cpu_percent
                .total_cmp(&a.cpu_percent)
                .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        Some(select_top_and_watched_processes(
            sorted,
            watched,
            MAX_REPORTED_PROCESSES,
        ))
    };
    let watched_out = if processes.is_some() {
        watched.cloned()
    } else {
        None
    };
    ServerMonitorReport {
        secret_key: secret_key.to_string(),
        basic_infrastructure_metrics: metrics,
        request_received_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        only_check_request_received_at: false,
        processes,
        watched_processes: watched_out,
        hostname,
        agent_version: agent_version.to_string(),
    }
}
