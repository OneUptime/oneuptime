//! Synthetic monitor client (`BrowserRunnerClient`) dispatching browser script jobs
//! over HTTP (`http://...`) or Unix domain socket (`unix:///path/to.sock`) to the
//! isolated `oneuptime-browser-runner` Playwright sidecar with strict timeouts,
//! concurrency limits, TOTP redaction, the check's screenshot budget, and complete fault
//! isolation.

use crate::client::error_chain;
use crate::monitors::check_budget::CheckLimit;
use crate::monitors::totp::{TotpCodeIssuer, TotpSecretSpec};
use crate::unreadable;
use crate::wire::{
    BrowserType, CapturedMetric, RetryAttempt, ScreenSizeType, SyntheticMonitorResponse,
};
use bytes::Bytes;
use http::{header, HeaderValue, Method, Request, StatusCode, Uri};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use parking_lot::Mutex;
use reqwest::Client;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UnixStream;
use tokio::sync::Notify;

/// The screenshot bytes one check keeps unless told otherwise
/// (`PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK`, 8 MiB).
pub const DEFAULT_SYNTHETIC_SCREENSHOT_BYTES_PER_CHECK: u64 = 8 * 1024 * 1024;

/// Maximum script retry count allowed by `retryCountOnError` (`MonitorStep.tsx`).
pub const MAX_SYNTHETIC_RETRY_COUNT_ON_ERROR: u32 = 5;

/// Delay between retrying a failed synthetic script attempt (`RETRY_DELAY_IN_MS` in
/// `SyntheticMonitor.ts`).
pub const DEFAULT_SYNTHETIC_RETRY_DELAY: Duration = Duration::from_millis(1_000);

/// How often the probe re-queries `GET /healthz` on the browser runner to sync its
/// effective concurrency cap.
const RUNNER_CONCURRENCY_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

/// Timeout for querying `GET /healthz` on the browser runner.
const RUNNER_HEALTHZ_TIMEOUT: Duration = Duration::from_secs(3);

/// How long a check waits, all its runs together, for a browser runner that does not answer. The
/// runner restarts when it is updated, when it fails and when it runs out of memory.
const RUNNER_RETURN_WAIT: Duration = Duration::from_secs(60);

/// Optional response header carrying the runner's effective concurrency limit.
const HEADER_RUNNER_CONCURRENCY: &str = "x-browser-runner-concurrency";

/// How much longer than its script a check may take in the runner, as the TS probe allowed it:
/// two minutes waiting for a worker (`queueTimeoutInMs`), two more for the worker and its
/// browser to start (`SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS`), and five seconds
/// for the request itself.
const RUNNER_TIME_ALLOWANCE: Duration =
    Duration::from_millis(2 * crate::config::SYNTHETIC_WORKER_STARTUP_ALLOWANCE_MS + 5_000);

/// The bytes of screenshots base64 holds (`getScreenshotBytes` in the TS probe's
/// `SyntheticMonitorWorkerTypes.ts`).
fn screenshot_bytes(encoded: &str) -> u64 {
    let length = u64::try_from(encoded.len()).unwrap_or(u64::MAX);
    let padding = if encoded.ends_with("==") {
        2
    } else {
        u64::from(encoded.ends_with('='))
    };
    (length / 4 * 3).saturating_sub(padding)
}

/// The screenshot bytes one check keeps, over all its runs, as the TS probe's
/// `CheckScreenshotBudget` kept them: each run is given an equal share of what the runs
/// before it left, and what it does not keep is left to the runs after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CheckScreenshotBudget {
    bytes_left: u64,
    runs_left: u64,
}

impl CheckScreenshotBudget {
    const fn new(bytes: u64, runs: u64) -> Self {
        Self {
            bytes_left: bytes,
            runs_left: runs,
        }
    }

    /// What the next run may keep.
    const fn allowance(&self) -> u64 {
        match self.bytes_left.checked_div(self.runs_left) {
            Some(share) => share,
            None => 0,
        }
    }

    /// A run is done, and kept `bytes`.
    const fn take(&mut self, bytes: u64) {
        self.bytes_left = self.bytes_left.saturating_sub(bytes);
        self.runs_left = self.runs_left.saturating_sub(1);
    }
}

/// Transport endpoint for reaching the `oneuptime-browser-runner` sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserRunnerEndpoint {
    /// TCP HTTP endpoint (e.g. `http://127.0.0.1:4100`).
    Http(String),
    /// Local Unix domain socket path (e.g. `/tmp/oneuptime-browser-runner.sock`).
    UnixSocket(PathBuf),
}

impl BrowserRunnerEndpoint {
    /// Parses `PROBE_BROWSER_RUNNER_URL` (`http://...`, `https://...`, or `unix:///path/to.sock`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if let Some(path) = trimmed.strip_prefix("unix://") {
            if path.is_empty() {
                return Err("unix:// browser runner path is empty".to_string());
            }
            return Ok(Self::UnixSocket(PathBuf::from(path)));
        }
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return Ok(Self::Http(trimmed.trim_end_matches('/').to_string()));
        }
        Err(format!(
            "unsupported browser runner URL '{trimmed}' (expected http://, https://, or unix://)"
        ))
    }
}

/// Request payload dispatched to `POST /run` on `oneuptime-browser-runner`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserRunnerJobRequest {
    /// Playwright script body to execute.
    pub script: String,
    /// Browser engine (`Chromium` or `Firefox`).
    pub browser_type: BrowserType,
    /// Viewport preset (`Desktop`, `Tablet`, `Mobile`).
    pub screen_size_type: ScreenSizeType,
    /// Viewport width in pixels.
    pub viewport_width: u32,
    /// Viewport height in pixels.
    pub viewport_height: u32,
    /// Hard script timeout in milliseconds.
    pub timeout_ms: u64,
    /// Whether the sidecar's SSRF guard may allow RFC 1918 private IPs.
    pub allow_private_networks: bool,
    /// Optional refusal hint for private-network addresses (`PrivateNetworkMonitorPolicy.getRefusalHint`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_network_hint: Option<String>,
    /// The screenshot bytes this run may keep: its share of the check's budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_screenshot_bytes: Option<u64>,
    /// One-time code (TOTP) secrets the script may request via `oneuptime.getTotpCode(name)`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub totp_secrets: BTreeMap<String, TotpSecretSpec>,
}

/// JSON response payload returned by `oneuptime-browser-runner` `POST /run`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserRunnerJobResponse {
    /// Optional return value from the script.
    #[serde(default)]
    pub result: Option<Value>,
    /// Script or browser runtime error, if any.
    #[serde(default)]
    pub script_error: Option<String>,
    /// Captured `console.log` lines.
    #[serde(default)]
    pub log_messages: Vec<String>,
    /// Captured metrics.
    #[serde(default)]
    pub captured_metrics: Vec<CapturedMetric>,
    /// Base64 screenshots keyed by screenshot name.
    #[serde(default)]
    pub screenshots: Option<BTreeMap<String, String>>,
    /// Sidecar-measured execution duration in ms.
    #[serde(rename = "executionTimeInMS", default)]
    pub execution_time_in_ms: f64,
    /// Optional TOTP codes issued by the runner via `oneuptime.getTotpCode` so the probe
    /// redacts them alongside any pre-filled codes.
    #[serde(default)]
    pub issued_totp_codes: Vec<String>,
}

/// What each check sent to the browser runner carries to show it comes from this probe: the
/// runner refuses any other (`Authorization: Bearer <key>`).
#[derive(Clone, Default, PartialEq, Eq)]
pub enum BrowserRunnerKey {
    /// No key is set: the runner refuses the checks.
    #[default]
    Unset,
    /// The key itself (`PROBE_BROWSER_RUNNER_KEY`).
    Value(String),
    /// The file the key is in (`PROBE_BROWSER_RUNNER_KEY_FILE`), read for each check: a runner
    /// beside the probe writes a new key there each time it starts.
    File(PathBuf),
}

impl std::fmt::Debug for BrowserRunnerKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unset => f.write_str("BrowserRunnerKey::Unset"),
            Self::Value(_) => f.write_str("BrowserRunnerKey::Value(<redacted>)"),
            Self::File(path) => f.debug_tuple("BrowserRunnerKey::File").field(path).finish(),
        }
    }
}

impl BrowserRunnerKey {
    /// `PROBE_BROWSER_RUNNER_KEY`, else `PROBE_BROWSER_RUNNER_KEY_FILE`.
    pub fn from_settings(key: Option<&str>, file: Option<&str>) -> Self {
        match (key, file) {
            (Some(key), _) => Self::Value(key.to_string()),
            (None, Some(file)) => Self::File(PathBuf::from(file)),
            (None, None) => Self::Unset,
        }
    }

    /// The key a check carries now, if one is set.
    fn current(&self) -> Result<Option<String>, String> {
        match self {
            Self::Unset => Ok(None),
            Self::Value(key) => Ok(Some(key.clone())),
            Self::File(file) => {
                let key = std::fs::read_to_string(file).map_err(|error| {
                    format!(
                        "Could not read the browser runner's key from {} ({error})",
                        file.display()
                    )
                })?;
                let key = key.trim();
                if key.is_empty() {
                    return Err(format!(
                        "The browser runner's key file {} is empty",
                        file.display()
                    ));
                }
                Ok(Some(key.to_string()))
            }
        }
    }
}

/// Why the browser runner made no run. It says nothing of the website.
#[derive(Debug)]
struct RunnerFailure {
    /// What people are told. They cannot see the runner.
    cause: String,
    /// What the probe's log says.
    details: String,
}

impl RunnerFailure {
    fn new(cause: &str, details: impl fmt::Display) -> Self {
        Self {
            cause: format!("{cause} The probe's log says why."),
            details: details.to_string(),
        }
    }

    /// It could not be reached, hung up, or took longer than any run may.
    fn no_answer(details: impl fmt::Display) -> Self {
        Self::new("The probe's browser runner did not answer.", details)
    }

    /// It answered `status` in place of a result, and may have said why.
    fn refused(status: StatusCode, body: &[u8]) -> Self {
        let answer: Option<Value> = serde_json::from_slice(body).ok();
        let why = answer
            .as_ref()
            .and_then(|answer| answer.get("error")?.as_str());
        let why = why.map_or_else(
            || format!("it answered with HTTP {status}."),
            str::to_string,
        );
        let body: String = String::from_utf8_lossy(body).chars().take(500).collect();
        Self {
            cause: format!("The probe's browser runner did not make the run: {why}"),
            details: format!("HTTP {status}: {body}"),
        }
    }

    /// It answered with something that is no result.
    fn no_result(error: &serde_json::Error) -> Self {
        let cause = "The probe's browser runner sent an answer that the probe could not read.";
        Self::new(cause, error)
    }
}

/// Whether a run that failed is made again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Retry {
    /// It would end the same.
    Never,
    /// The script failed, or the browser: as often as the monitor says.
    AsSet,
    /// The browser runner did not make it: once more at least, when the runner answers again.
    WhenTheRunnerIsBack,
}

#[derive(Debug)]
struct LimiterState {
    active: usize,
    runner_concurrency: Option<usize>,
    /// Whether the runner has answered at least once.
    has_answered: bool,
    runner_ready: Option<bool>,
    runner_error: Option<String>,
    last_synced: Option<Instant>,
}

/// Dynamic concurrency limiter bounding in-flight synthetic runs to
/// `min(probe_max_concurrency, runner_concurrency)` (at least 1), as the TS probe's synthetic
/// runtime bounded its executions (`SyntheticRuntime/ConcurrencyLimiter.ts`). The probe's
/// synthetic lane (`crate::check_slots`) starts no more checks than that, so a run waits here
/// only for a test of a monitor, or when the runner has come back with less memory.
#[derive(Debug)]
struct ConcurrencyLimiter {
    probe_max_concurrency: usize,
    state: Mutex<LimiterState>,
    notify: Notify,
}

struct ConcurrencyPermit {
    limiter: Arc<ConcurrencyLimiter>,
}

impl Drop for ConcurrencyPermit {
    fn drop(&mut self) {
        {
            let mut state = self.limiter.state.lock();
            state.active = state.active.saturating_sub(1);
        }
        self.limiter.notify.notify_waiters();
    }
}

impl ConcurrencyLimiter {
    fn new(probe_max_concurrency: usize) -> Self {
        Self {
            probe_max_concurrency: probe_max_concurrency.max(1),
            state: Mutex::new(LimiterState {
                active: 0,
                runner_concurrency: None,
                has_answered: false,
                runner_ready: None,
                runner_error: None,
                last_synced: None,
            }),
            notify: Notify::new(),
        }
    }

    fn effective_limit(&self) -> usize {
        let state = self.state.lock();
        state
            .runner_concurrency
            .map_or(self.probe_max_concurrency, |r| {
                self.probe_max_concurrency.min(r.max(1))
            })
            .max(1)
    }

    fn needs_sync(&self) -> bool {
        let state = self.state.lock();
        state
            .last_synced
            .is_none_or(|ts| ts.elapsed() >= RUNNER_CONCURRENCY_REFRESH_INTERVAL)
    }

    fn mark_synced(&self, runner_concurrency: Option<usize>, ready: bool, error: Option<String>) {
        let should_notify = {
            let mut state = self.state.lock();
            let prev = state
                .runner_concurrency
                .map_or(self.probe_max_concurrency, |r| {
                    self.probe_max_concurrency.min(r.max(1))
                })
                .max(1);
            if let Some(c) = runner_concurrency.filter(|&c| c >= 1) {
                state.runner_concurrency = Some(c);
            }
            state.has_answered |= ready;
            state.runner_ready = Some(ready);
            state.runner_error = error;
            state.last_synced = Some(Instant::now());
            let next = state
                .runner_concurrency
                .map_or(self.probe_max_concurrency, |r| {
                    self.probe_max_concurrency.min(r.max(1))
                })
                .max(1);
            next > prev
        };
        if should_notify {
            self.notify.notify_waiters();
        }
    }

    fn runner_health(&self) -> (Option<bool>, Option<String>) {
        let state = self.state.lock();
        (state.runner_ready, state.runner_error.clone())
    }

    /// Waits for a place among the runs that go at once: for `at_most` that long, where it says so.
    async fn acquire(self: &Arc<Self>, at_most: Option<Duration>) -> Option<ConcurrencyPermit> {
        let deadline = at_most.map(|time| tokio::time::Instant::now() + time);
        loop {
            let notified = {
                let mut state = self.state.lock();
                let limit = state
                    .runner_concurrency
                    .map_or(self.probe_max_concurrency, |r| {
                        self.probe_max_concurrency.min(r.max(1))
                    })
                    .max(1);
                if state.active < limit {
                    state.active += 1;
                    return Some(ConcurrencyPermit {
                        limiter: Arc::clone(self),
                    });
                }
                self.notify.notified()
            };
            match deadline {
                Some(deadline) => tokio::time::timeout_at(deadline, notified).await.ok()?,
                None => notified.await,
            }
        }
    }
}

/// Fault-isolated client for dispatching `SyntheticMonitor` checks to `oneuptime-browser-runner`.
#[derive(Debug, Clone)]
pub struct BrowserRunnerClient {
    endpoint: Option<BrowserRunnerEndpoint>,
    http: Client,
    limiter: Arc<ConcurrencyLimiter>,
    allow_private_networks: bool,
    private_network_hint: Option<String>,
    key: BrowserRunnerKey,
    screenshot_bytes_per_check: u64,
    retry_delay: Duration,
    runner_return_wait: Duration,
    runner_concurrency_discovery: bool,
}

/// The runs of a synthetic check: its script in each browser at each screen size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyntheticRuns(Vec<(BrowserType, ScreenSizeType)>);

impl SyntheticRuns {
    /// Each of `screen_sizes` (Desktop when there are none) in each of `browsers` (Chromium when
    /// there are none).
    fn new(browsers: &[BrowserType], screen_sizes: &[ScreenSizeType]) -> Self {
        let browsers = if browsers.is_empty() {
            &[BrowserType::Chromium]
        } else {
            browsers
        };
        let screen_sizes = if screen_sizes.is_empty() {
            &[ScreenSizeType::Desktop]
        } else {
            screen_sizes
        };
        let at_each_size = |browser: &BrowserType| {
            let browser = *browser;
            screen_sizes.iter().map(move |size| (browser, *size))
        };
        Self(browsers.iter().flat_map(at_each_size).collect())
    }

    /// The runs that the step of a monitor asks for.
    pub(crate) fn of_step(step: &Value) -> Self {
        Self::new(
            &named_by(step.get("browserTypes")),
            &named_by(step.get("screenSizeTypes")),
        )
    }

    /// The results of the runs when `cause` kept them all from starting.
    pub(crate) fn all_failed(&self, cause: &str) -> Vec<SyntheticMonitorResponse> {
        let failed = |(browser, size): &(BrowserType, ScreenSizeType)| {
            error_synthetic_response(*browser, *size, cause.to_string(), 0.0)
        };
        self.0.iter().map(failed).collect()
    }
}

/// The entries of a list in a step that this probe knows, each once: whoever writes a step can
/// name one as often as they like.
fn named_by<T: DeserializeOwned + PartialEq>(list: Option<&Value>) -> Vec<T> {
    let mut named = Vec::new();
    for name in list.and_then(Value::as_array).into_iter().flatten() {
        match T::deserialize(name) {
            Ok(name) if !named.contains(&name) => named.push(name),
            _ => {}
        }
    }
    named
}

/// A check of a synthetic monitor.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SyntheticCheck<'a> {
    pub(crate) script: &'a str,
    pub(crate) runs: &'a SyntheticRuns,
    /// The time that a run of the script may take.
    pub(crate) timeout: Duration,
    pub(crate) totp_secrets: &'a BTreeMap<String, TotpSecretSpec>,
    /// How often a failed run is made again, at most [`MAX_SYNTHETIC_RETRY_COUNT_ON_ERROR`]
    /// times.
    pub(crate) retry_count_on_error: u32,
    /// When the check must have ended, for one that must.
    pub(crate) limit: Option<CheckLimit>,
}

/// How the runs of a check share the time it has.
struct TimeOfRuns {
    limit: Option<CheckLimit>,
    /// The runs that are still to come after the present one.
    to_come: u32,
    /// The time that the longest run so far took.
    longest: Duration,
    /// How much longer the check waits for a runner that does not answer.
    runner_return_wait: Duration,
}

impl TimeOfRuns {
    /// Whether the present run can be made again and every one that is to come still have its
    /// turn, each as long as the longest so far.
    fn holds_another_run(&self) -> bool {
        self.limit.is_none_or(|limit| {
            let runs = self.to_come.saturating_add(1);
            limit.left() >= self.longest.saturating_mul(runs)
        })
    }
}

#[derive(Clone, Copy)]
struct SyntheticRunTarget<'a> {
    check: SyntheticCheck<'a>,
    browser_type: BrowserType,
    screen_size_type: ScreenSizeType,
    max_screenshot_bytes: u64,
}

impl BrowserRunnerClient {
    /// Creates a new `BrowserRunnerClient`. Passing `endpoint: None` disables browser runs
    /// and returns clean `SyntheticMonitorResponse` errors without crashing the probe.
    pub fn new(
        endpoint: Option<BrowserRunnerEndpoint>,
        max_concurrency: usize,
        allow_private_networks: bool,
    ) -> Self {
        // The runner is beside the probe: never reached through a proxy the environment names.
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .unwrap_or_default();
        let limiter = Arc::new(ConcurrencyLimiter::new(max_concurrency.max(1)));
        Self {
            endpoint,
            http,
            limiter,
            allow_private_networks,
            private_network_hint: None,
            key: BrowserRunnerKey::Unset,
            screenshot_bytes_per_check: DEFAULT_SYNTHETIC_SCREENSHOT_BYTES_PER_CHECK,
            retry_delay: DEFAULT_SYNTHETIC_RETRY_DELAY,
            runner_return_wait: RUNNER_RETURN_WAIT,
            runner_concurrency_discovery: false,
        }
    }

    /// This client, each check keeping at most `bytes` of screenshots over all its runs
    /// (`PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK`).
    pub const fn with_screenshot_bytes_per_check(mut self, bytes: u64) -> Self {
        self.screenshot_bytes_per_check = bytes;
        self
    }

    /// This client, its checks carrying `key`.
    pub fn with_key(mut self, key: BrowserRunnerKey) -> Self {
        self.key = key;
        self
    }

    /// Attaches the private-network refusal hint forwarded to `oneuptime-browser-runner`.
    pub fn with_private_network_hint(mut self, hint: impl Into<String>) -> Self {
        let hint = hint.into();
        self.private_network_hint = (!hint.is_empty()).then_some(hint);
        self
    }

    /// Overrides the delay between script error retries (defaults to `1000ms`).
    #[cfg(test)]
    pub const fn with_retry_delay(mut self, delay: Duration) -> Self {
        self.retry_delay = delay;
        self
    }

    /// This client, a check waiting at most `wait` for a runner that does not answer.
    #[cfg(test)]
    pub(crate) const fn with_runner_return_wait(mut self, wait: Duration) -> Self {
        self.runner_return_wait = wait;
        self
    }

    /// Enables or disables automatic `GET /healthz` runner-concurrency discovery before
    /// dispatching checks.
    pub const fn with_runner_concurrency_discovery(mut self, enabled: bool) -> Self {
        self.runner_concurrency_discovery = enabled;
        self
    }

    /// Returns the currently enforced maximum concurrency (`min(probe_max, runner_concurrency)`).
    pub fn effective_concurrency(&self) -> usize {
        self.limiter.effective_limit()
    }

    /// How many checks the probe starts at once: as many as the runner makes runs, and one until it
    /// has said how many. The check that started past them would only wait there.
    pub(crate) fn checks_at_once(&self) -> usize {
        if self.limiter.state.lock().has_answered {
            self.effective_concurrency()
        } else {
            1
        }
    }

    /// Returns `true` if a sidecar endpoint is configured.
    pub fn is_configured(&self) -> bool {
        self.endpoint.is_some()
    }

    /// Returns `(playwrightReady, playwrightError)` for heartbeat `ProbeReplicaDiagnostics`.
    pub fn playwright_status(&self) -> (bool, Option<String>) {
        if self.endpoint.is_none() {
            return (
                false,
                Some(
                    "Browser runner is not configured (PROBE_BROWSER_RUNNER_URL unset)."
                        .to_string(),
                ),
            );
        }
        if let Err(key_err) = self.key.current() {
            return (false, Some(key_err));
        }
        let (ready, err) = self.limiter.runner_health();
        (ready.unwrap_or(true), err)
    }

    /// Queries `GET /healthz` on the configured browser runner, updates the effective
    /// concurrency ceiling when `{ "concurrency": N }` is reported, and returns the
    /// discovered runner concurrency (if any).
    pub async fn sync_runner_concurrency(&self) -> Option<usize> {
        self.ask_runner().await.ok().flatten()
    }

    /// Whether the runner answers.
    async fn runner_answers(&self) -> bool {
        self.ask_runner().await.is_ok()
    }

    /// Asks the runner how it is, and keeps the answer: how many runs it makes at once, if it
    /// says, or why it does not answer.
    async fn ask_runner(&self) -> Result<Option<usize>, String> {
        let Some(endpoint) = self.endpoint.as_ref() else {
            return Ok(None);
        };
        let res = match endpoint {
            BrowserRunnerEndpoint::Http(base_url) => {
                self.fetch_healthz_concurrency_http(base_url).await
            }
            BrowserRunnerEndpoint::UnixSocket(sock_path) => {
                self.fetch_healthz_concurrency_unix(sock_path).await
            }
        };
        match &res {
            Ok(discovered) => self.limiter.mark_synced(*discovered, true, None),
            Err(error) => self.limiter.mark_synced(None, false, Some(error.clone())),
        }
        res
    }

    async fn maybe_sync_runner_concurrency(&self) {
        if self.runner_concurrency_discovery && self.limiter.needs_sync() {
            let _ = self.sync_runner_concurrency().await;
        }
    }

    async fn fetch_healthz_concurrency_http(
        &self,
        base_url: &str,
    ) -> Result<Option<usize>, String> {
        let url = format!("{base_url}/healthz");
        let resp = self
            .http
            .get(&url)
            .timeout(RUNNER_HEALTHZ_TIMEOUT)
            .send()
            .await
            .map_err(|e| format!("Browser runner health check failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Browser runner health check returned HTTP {}",
                resp.status().as_u16()
            ));
        }
        let body = resp
            .bytes()
            .await
            .map_err(|e| format!("Failed reading browser runner health response: {e}"))?;
        Ok(parse_healthz_concurrency(&body))
    }

    async fn fetch_healthz_concurrency_unix(
        &self,
        socket_path: &PathBuf,
    ) -> Result<Option<usize>, String> {
        let mut req = Request::new(Full::new(Bytes::new()));
        *req.method_mut() = Method::GET;
        *req.uri_mut() = Uri::from_static("/healthz");
        req.headers_mut()
            .insert(header::HOST, HeaderValue::from_static("localhost"));

        let fut = async move {
            let stream = UnixStream::connect(socket_path)
                .await
                .map_err(|e| format!("Browser runner Unix socket connect failed: {e}"))?;
            let (mut sender, conn) = http1::handshake(TokioIo::new(stream))
                .await
                .map_err(|e| format!("Browser runner Unix socket HTTP handshake failed: {e}"))?;
            tokio::spawn(conn);
            let resp = sender
                .send_request(req)
                .await
                .map_err(|e| format!("Browser runner Unix socket health request failed: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!(
                    "Browser runner health check returned HTTP {}",
                    resp.status().as_u16()
                ));
            }
            let bytes = resp
                .into_body()
                .collect()
                .await
                .map_err(|e| format!("Failed reading browser runner health body: {e}"))?
                .to_bytes();
            Ok(parse_healthz_concurrency(&bytes))
        };
        tokio::time::timeout(RUNNER_HEALTHZ_TIMEOUT, fut)
            .await
            .map_err(|_| "Browser runner Unix socket health check timed out".to_string())?
    }

    /// Makes the runs of `check`, one after the other. A run that fails is made again as its
    /// [`Retry`] says and the check's time allows, with fresh TOTP codes, and keeps its attempt
    /// history; only the attempt that is kept is charged against the check's screenshot budget.
    pub(crate) async fn run_synthetic_check(
        &self,
        check: SyntheticCheck<'_>,
    ) -> Vec<SyntheticMonitorResponse> {
        let runs = &check.runs.0;
        let mut budget = CheckScreenshotBudget::new(
            self.screenshot_bytes_per_check,
            u64::try_from(runs.len()).unwrap_or(u64::MAX),
        );
        let mut time = TimeOfRuns {
            limit: check.limit,
            to_come: u32::try_from(runs.len()).unwrap_or(u32::MAX),
            longest: Duration::ZERO,
            runner_return_wait: self.runner_return_wait,
        };
        let mut results = Vec::with_capacity(runs.len());
        for &(browser_type, screen_size_type) in runs {
            time.to_come = time.to_come.saturating_sub(1);
            let target = SyntheticRunTarget {
                check,
                browser_type,
                screen_size_type,
                max_screenshot_bytes: budget.allowance(),
            };
            let res = self.run_single_with_retries(target, &mut time).await;
            budget.take(
                res.screenshots
                    .iter()
                    .flat_map(BTreeMap::values)
                    .map(|encoded| screenshot_bytes(encoded))
                    .sum(),
            );
            results.push(res);
        }
        results
    }

    async fn run_single_with_retries(
        &self,
        target: SyntheticRunTarget<'_>,
        time: &mut TimeOfRuns,
    ) -> SyntheticMonitorResponse {
        let SyntheticRunTarget {
            check,
            browser_type,
            screen_size_type,
            ..
        } = target;
        let max_retries = check
            .retry_count_on_error
            .min(MAX_SYNTHETIC_RETRY_COUNT_ON_ERROR);
        if self.endpoint.is_none() {
            return error_synthetic_response(
                browser_type,
                screen_size_type,
                "Synthetic browser runner sidecar is not configured (set PROBE_BROWSER_RUNNER_URL)"
                    .to_string(),
                0.0,
            );
        }

        let mut totp = TotpCodeIssuer::new(check.totp_secrets.clone());
        let mut attempt_history: Vec<RetryAttempt> = Vec::new();
        let (mut failed_runs, mut runner_failures) = (0, 0);

        loop {
            let attempt_number = u32::try_from(attempt_history.len() + 1).unwrap_or(u32::MAX);
            let started = Instant::now();
            let attempt = self.run_single_attempt(target, &mut totp);
            let attempt = unreadable::attempt("The probe's browser runner", attempt);
            let ended = match check.limit {
                Some(limit) => {
                    let ended = limit.wait_for(attempt).await;
                    ended.ok_or_else(|| limit.exceeded())
                }
                None => Ok(attempt.await),
            };
            let took = started.elapsed();
            time.longest = time.longest.max(took + self.retry_delay);
            let failed = |cause| {
                let took_ms = took.as_secs_f64() * 1000.0;
                error_synthetic_response(browser_type, screen_size_type, cause, took_ms)
            };
            let (mut response, retry) = match ended {
                Ok(Ok(made)) => made,
                Ok(Err(cause)) => (failed(cause), Retry::WhenTheRunnerIsBack),
                Err(cause) => (failed(cause), Retry::Never),
            };

            attempt_history.push(RetryAttempt {
                attempt_number,
                script_error: response.script_error.clone(),
                execution_time_in_ms: response.execution_time_in_ms,
            });

            let may_be_made_again = match retry {
                Retry::Never => false,
                Retry::AsSet => {
                    failed_runs += 1;
                    response.script_error.is_some() && failed_runs <= max_retries
                }
                Retry::WhenTheRunnerIsBack => {
                    runner_failures += 1;
                    runner_failures <= max_retries.max(1)
                        && time.holds_another_run()
                        && self.runner_is_back(time).await
                }
            };
            if may_be_made_again && time.holds_another_run() {
                if !self.retry_delay.is_zero() {
                    tokio::time::sleep(self.retry_delay).await;
                }
                continue;
            }

            // Redact every TOTP code issued across all attempts from the final response
            // and attempt history.
            response.result = response.result.map(|v| totp.redact_value(&v));
            response.script_error = response.script_error.map(|e| totp.redact_str(&e));
            response.log_messages = response
                .log_messages
                .iter()
                .map(|m| totp.redact_str(m))
                .collect();
            for attempt in &mut attempt_history {
                attempt.script_error = attempt.script_error.as_ref().map(|e| totp.redact_str(e));
            }
            response.total_attempts = Some(attempt_number);
            if attempt_history.len() > 1 {
                response.retry_attempts = Some(attempt_history);
            } else {
                response.retry_attempts = None;
            }
            return response;
        }
    }

    /// Waits until the runner answers, for as much of the check's time as is left for that.
    async fn runner_is_back(&self, time: &mut TimeOfRuns) -> bool {
        let started = tokio::time::Instant::now();
        let back = async {
            while !self.runner_answers().await {
                tokio::time::sleep(self.retry_delay).await;
            }
        };
        let left = time.limit.map_or(Duration::MAX, |limit| limit.left());
        let wait = time.runner_return_wait.min(left);
        let is_back = tokio::time::timeout(wait, back).await.is_ok();
        time.runner_return_wait = time.runner_return_wait.saturating_sub(started.elapsed());
        is_back
    }

    async fn run_single_attempt(
        &self,
        target: SyntheticRunTarget<'_>,
        totp: &mut TotpCodeIssuer,
    ) -> Result<(SyntheticMonitorResponse, Retry), String> {
        let SyntheticRunTarget {
            check,
            browser_type,
            screen_size_type,
            max_screenshot_bytes,
        } = target;
        let timeout = check.timeout;
        let Some(ref endpoint) = self.endpoint else {
            return Ok((
                error_synthetic_response(
                    browser_type,
                    screen_size_type,
                    "Synthetic browser runner sidecar is not configured (set PROBE_BROWSER_RUNNER_URL)"
                        .to_string(),
                    0.0,
                ),
                Retry::Never,
            ));
        };

        self.maybe_sync_runner_concurrency().await;

        // That others run is no fault of what the script checks: a check with an end of its own
        // waits for its turn until then.
        let at_most = check.limit.is_none().then_some(timeout);
        let slot_wait_start = Instant::now();
        let Some(_permit) = self.limiter.acquire(at_most).await else {
            return Ok((
                error_synthetic_response(
                    browser_type,
                    screen_size_type,
                    "Timed out waiting for synthetic monitor concurrency slot".to_string(),
                    slot_wait_start.elapsed().as_secs_f64() * 1000.0,
                ),
                Retry::AsSet,
            ));
        };

        // Fill TOTP codes AFTER acquiring our concurrency slot (and waiting for minimum
        // remaining validity) so queued checks never send an expired code.
        let filled_script = match totp.fill(check.script).await {
            Ok(s) => s,
            Err(e) => {
                return Ok((
                    error_synthetic_response(
                        browser_type,
                        screen_size_type,
                        totp.redact_str(&e.to_string()),
                        0.0,
                    ),
                    Retry::Never,
                ));
            }
        };

        // Execution timer begins after slot acquisition and TOTP rollover wait.
        let start = Instant::now();
        let (viewport_width, viewport_height) = screen_size_type.viewport();
        let req_body = BrowserRunnerJobRequest {
            script: filled_script,
            browser_type,
            screen_size_type,
            viewport_width,
            viewport_height,
            timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(60_000),
            allow_private_networks: self.allow_private_networks,
            private_network_hint: self.private_network_hint.clone(),
            max_screenshot_bytes: Some(max_screenshot_bytes),
            totp_secrets: totp.secrets().clone(),
        };

        let transport_timeout = timeout + RUNNER_TIME_ALLOWANCE;
        let answer = self.dispatch(endpoint, &req_body, transport_timeout).await;
        let runner_resp = answer.map_err(|failure| {
            let details = totp.redact_str(&failure.details);
            unreadable::note(&format!("the browser runner made no run: {details}"));
            totp.redact_str(&failure.cause)
        })?;

        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        if !runner_resp.issued_totp_codes.is_empty() {
            totp.record_issued_codes(&runner_resp.issued_totp_codes);
        }
        // The runner keeps a run to its share; one that kept more keeps no more here.
        let screenshots = runner_resp.screenshots.map(|map| {
            let mut kept = BTreeMap::new();
            let mut total = 0u64;
            for (name, encoded) in map {
                let bytes = screenshot_bytes(&encoded);
                if total.saturating_add(bytes) <= max_screenshot_bytes {
                    total = total.saturating_add(bytes);
                    kept.insert(name, encoded);
                }
            }
            kept
        });
        let captured_metrics = runner_resp
            .captured_metrics
            .into_iter()
            .map(|mut m| {
                m.name = totp.redact_str(&m.name);
                if let Some(attrs) = m.attributes.take() {
                    let mut clean = serde_json::Map::new();
                    for (k, v) in attrs {
                        clean.insert(totp.redact_str(&k), totp.redact_value(&v));
                    }
                    m.attributes = Some(clean);
                }
                m
            })
            .collect();
        let response = SyntheticMonitorResponse {
            result: runner_resp.result.map(|v| totp.redact_value(&v)),
            script_error: runner_resp.script_error.map(|e| totp.redact_str(&e)),
            log_messages: runner_resp
                .log_messages
                .iter()
                .map(|m| totp.redact_str(m))
                .collect(),
            captured_metrics,
            execution_time_in_ms: if runner_resp.execution_time_in_ms > 0.0 {
                runner_resp.execution_time_in_ms
            } else {
                elapsed_ms
            },
            screenshots,
            browser_type,
            screen_size_type,
            retry_attempts: None,
            total_attempts: Some(1),
        };
        Ok((response, Retry::AsSet))
    }

    /// Sends the runner a run, with the key it wants.
    async fn dispatch(
        &self,
        endpoint: &BrowserRunnerEndpoint,
        req_body: &BrowserRunnerJobRequest,
        timeout: Duration,
    ) -> Result<BrowserRunnerJobResponse, RunnerFailure> {
        let key = self.key.current().map_err(|error| {
            RunnerFailure::new(
                "The probe could not read the key of its browser runner.",
                error,
            )
        })?;
        match endpoint {
            BrowserRunnerEndpoint::Http(base_url) => {
                self.dispatch_http(base_url, req_body, key.as_deref(), timeout)
                    .await
            }
            BrowserRunnerEndpoint::UnixSocket(sock_path) => {
                self.dispatch_unix_socket(sock_path, req_body, key.as_deref(), timeout)
                    .await
            }
        }
    }

    async fn dispatch_http(
        &self,
        base_url: &str,
        job: &BrowserRunnerJobRequest,
        key: Option<&str>,
        timeout: Duration,
    ) -> Result<BrowserRunnerJobResponse, RunnerFailure> {
        let lost = |error: reqwest::Error| RunnerFailure::no_answer(error_chain(&error));
        let url = format!("{base_url}/run");
        let mut request = self.http.post(&url).timeout(timeout).json(job);
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        let resp = request.send().await.map_err(lost)?;
        if let Some(c) = resp
            .headers()
            .get(HEADER_RUNNER_CONCURRENCY)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|&n| n >= 1)
        {
            self.limiter.mark_synced(Some(c), true, None);
        }
        let status = resp.status();
        let body = resp.bytes().await.map_err(lost)?;
        if !status.is_success() {
            return Err(RunnerFailure::refused(status, &body));
        }
        serde_json::from_slice(&body).map_err(|error| RunnerFailure::no_result(&error))
    }

    async fn dispatch_unix_socket(
        &self,
        socket_path: &PathBuf,
        job: &BrowserRunnerJobRequest,
        key: Option<&str>,
        timeout: Duration,
    ) -> Result<BrowserRunnerJobResponse, RunnerFailure> {
        // A plain struct of strings, numbers and enums always serializes.
        let payload = serde_json::to_vec(job).unwrap_or_default();
        let mut req = Request::new(Full::new(Bytes::from(payload)));
        *req.method_mut() = Method::POST;
        *req.uri_mut() = Uri::from_static("/run");
        req.headers_mut()
            .insert(header::HOST, HeaderValue::from_static("localhost"));
        req.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        if let Some(value) =
            key.and_then(|key| HeaderValue::from_str(&format!("Bearer {key}")).ok())
        {
            req.headers_mut().insert(header::AUTHORIZATION, value);
        }

        let fut = async move {
            let lost = |error: hyper::Error| RunnerFailure::no_answer(error_chain(&error));
            let stream = UnixStream::connect(socket_path).await.map_err(|error| {
                let socket = socket_path.display();
                RunnerFailure::no_answer(format!("the socket {socket}: {error}"))
            })?;
            let resp = async {
                let (mut sender, conn) = http1::handshake(TokioIo::new(stream)).await?;
                tokio::spawn(conn);
                sender.send_request(req).await
            }
            .await
            .map_err(lost)?;
            if let Some(c) = resp
                .headers()
                .get(HEADER_RUNNER_CONCURRENCY)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<usize>().ok())
                .filter(|&n| n >= 1)
            {
                self.limiter.mark_synced(Some(c), true, None);
            }
            let status = resp.status();
            let bytes = resp.into_body().collect().await.map_err(lost)?.to_bytes();

            if !status.is_success() {
                return Err(RunnerFailure::refused(status, &bytes));
            }
            serde_json::from_slice(&bytes).map_err(|error| RunnerFailure::no_result(&error))
        };

        let in_time = tokio::time::timeout(timeout, fut).await;
        in_time.map_err(|_| {
            let seconds = timeout.as_secs_f64();
            RunnerFailure::no_answer(format!("nothing came within {seconds} seconds"))
        })?
    }
}

fn parse_healthz_concurrency(body: &[u8]) -> Option<usize> {
    let val: Value = serde_json::from_slice(body).ok()?;
    val.get("concurrency")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n >= 1)
}

fn error_synthetic_response(
    browser_type: BrowserType,
    screen_size_type: ScreenSizeType,
    err: String,
    execution_time_in_ms: f64,
) -> SyntheticMonitorResponse {
    SyntheticMonitorResponse {
        result: None,
        script_error: Some(err),
        log_messages: Vec::new(),
        captured_metrics: Vec::new(),
        execution_time_in_ms,
        screenshots: None,
        browser_type,
        screen_size_type,
        retry_attempts: None,
        total_attempts: Some(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{capture_logs, joined, serve, serve_raw_http};
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use ou_runtime::app_metrics::probe;
    use serde_json::json;
    use std::net::SocketAddr;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    impl BrowserRunnerClient {
        /// Executes `script` across every `(browser, screen_size)` combination with full
        /// fault isolation: sidecar crashes, OOMs, disconnects, or timeouts produce clean
        /// `SyntheticMonitorResponse` error entries and NEVER stall or crash the probe.
        async fn run_synthetic_monitor(
            &self,
            script: &str,
            browsers: &[BrowserType],
            screen_sizes: &[ScreenSizeType],
            timeout: Duration,
            totp_secrets: &BTreeMap<String, TotpSecretSpec>,
        ) -> Vec<SyntheticMonitorResponse> {
            self.run_synthetic_check(SyntheticCheck {
                script,
                runs: &SyntheticRuns::new(browsers, screen_sizes),
                timeout,
                totp_secrets,
                retry_count_on_error: 0,
                limit: None,
            })
            .await
        }
    }

    const NO_ANSWER: &str = "The probe's browser runner did not answer. The probe's log says why.";
    const NO_RESULT: &str = "The probe's browser runner sent an answer that the probe could not \
                             read. The probe's log says why.";
    const NO_KEY: &str = "The probe could not read the key of its browser runner. The probe's log \
                          says why.";
    const HTTP_500: &str =
        "The probe's browser runner did not make the run: it answered with HTTP \
                            500 Internal Server Error.";

    /// Answers one connection on a Unix socket at `path` with the raw bytes in
    /// `response`, then closes it.
    fn serve_raw_unix(path: &Path, response: &'static [u8]) -> std::io::Result<()> {
        tokio::spawn(answer_raw_unix_once(UnixListener::bind(path)?, response));
        Ok(())
    }

    async fn answer_raw_unix_once(
        listener: UnixListener,
        response: &'static [u8],
    ) -> std::io::Result<()> {
        let (mut stream, _) = listener.accept().await?;
        let mut request = [0u8; 8192];
        let _ = stream.read(&mut request).await?;
        stream.write_all(response).await?;
        Ok(())
    }

    fn job() -> BrowserRunnerJobRequest {
        BrowserRunnerJobRequest {
            script: "return 1;".to_string(),
            browser_type: BrowserType::Chromium,
            screen_size_type: ScreenSizeType::Desktop,
            viewport_width: 1920,
            viewport_height: 1080,
            timeout_ms: 1_000,
            allow_private_networks: false,
            private_network_hint: None,
            max_screenshot_bytes: None,
            totp_secrets: BTreeMap::new(),
        }
    }

    /// The key a check carried to a runner that wants `Bearer secret-key`, or why it carried
    /// none it took.
    async fn carried_key(key: BrowserRunnerKey) -> Result<String, crate::test_support::BoxError> {
        let app = Router::new().route(
            "/run",
            post(|headers: axum::http::HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                if auth == "Bearer secret-key" {
                    (StatusCode::OK, json!({ "result": auth }).to_string())
                } else {
                    (StatusCode::UNAUTHORIZED, "no key".to_string())
                }
            }),
        );
        let addr = serve(app).await?;
        let client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{addr}"))),
            1,
            false,
        )
        .with_runner_return_wait(Duration::ZERO)
        .with_key(key);
        let res = run_once(&client, "return 1;").await;
        Ok(match res.result {
            Some(Value::String(auth)) => auth,
            _ => res.script_error.unwrap_or_default(),
        })
    }

    #[tokio::test]
    async fn the_runner_is_not_reached_through_a_proxy_the_environment_names(
    ) -> Result<(), crate::test_support::BoxError> {
        use crate::proxy_tunnel::tests::{FakeProxy, ProxyAnswer};
        let app = Router::new().route("/run", post(|| async { Json(json!({ "result": "ran" })) }));
        let addr = serve(app).await?;
        let proxy = FakeProxy::start(
            addr,
            ProxyAnswer::Answers("HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\n\r\n"),
            None,
        )
        .await?;
        // A proxy in the probe's environment, as a host or a cluster may set for every container:
        // the client is made while it is set, as the probe makes its own at start.
        std::env::set_var("http_proxy", proxy.url.as_str());
        let client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{addr}"))),
            1,
            false,
        );
        std::env::remove_var("http_proxy");

        let res = run_once(&client, "return 1;").await;

        assert_eq!(res.result, Some(json!("ran")), "{:?}", res.script_error);
        assert!(proxy.requests().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn each_check_carries_the_runner_key() -> Result<(), crate::test_support::BoxError> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("key");
        std::fs::write(&file, "secret-key\n")?;
        let empty = dir.path().join("empty");
        std::fs::write(&empty, " \n")?;
        let missing = dir.path().join("missing");

        assert_eq!(
            BrowserRunnerKey::from_settings(Some("k"), Some("/f")),
            BrowserRunnerKey::Value("k".to_string())
        );
        assert_eq!(
            BrowserRunnerKey::from_settings(None, Some("/f")),
            BrowserRunnerKey::File(PathBuf::from("/f"))
        );
        assert_eq!(
            BrowserRunnerKey::from_settings(None, None),
            BrowserRunnerKey::Unset
        );

        // The key, set or read from its file for each check.
        assert_eq!(
            carried_key(BrowserRunnerKey::Value("secret-key".to_string())).await?,
            "Bearer secret-key"
        );
        assert_eq!(
            carried_key(BrowserRunnerKey::File(file)).await?,
            "Bearer secret-key"
        );
        // No key: the runner refuses the check.
        assert_eq!(
            carried_key(BrowserRunnerKey::Unset).await?,
            "The probe's browser runner did not make the run: it answered with HTTP 401 \
             Unauthorized."
        );
        // A key file that cannot be read, or holds nothing: the check is not sent. Which file it
        // is, the probe's log says.
        for (file, why) in [
            (
                missing.clone(),
                format!(
                    "Could not read the browser runner's key from {} (No such file or directory (os error 2))",
                    missing.display()
                ),
            ),
            (
                empty.clone(),
                format!("The browser runner's key file {} is empty", empty.display()),
            ),
        ] {
            let (logs, _guard) = capture_logs();
            assert_eq!(carried_key(BrowserRunnerKey::File(file)).await?, NO_KEY);
            assert_eq!(logs.count(&why), 1, "{why}: {logs:?}");
        }

        // Over a Unix socket too.
        let sock_path = dir.path().join("runner.sock");
        let listener = UnixListener::bind(&sock_path)?;
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let mut request = vec![0u8; 8192];
            let read = stream.read(&mut request).await?;
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\
                      Connection: close\r\n\r\n{}",
                )
                .await?;
            Ok::<_, std::io::Error>(String::from_utf8_lossy(&request[..read]).to_lowercase())
        });
        let unix_client =
            BrowserRunnerClient::new(Some(BrowserRunnerEndpoint::UnixSocket(sock_path)), 1, false)
                .with_key(BrowserRunnerKey::Value("secret-key".to_string()));
        let res = run_once(&unix_client, "return 1;").await;
        assert_eq!(res.script_error, None);
        assert!(joined(server)
            .await??
            .contains("authorization: bearer secret-key"));
        Ok(())
    }

    async fn run_once(client: &BrowserRunnerClient, script: &str) -> SyntheticMonitorResponse {
        let mut results = client
            .run_synthetic_monitor(script, &[], &[], Duration::from_secs(2), &BTreeMap::new())
            .await;
        results.remove(0)
    }

    #[tokio::test]
    async fn synthetic_client_dispatches_over_http_unix_and_isolates_faults(
    ) -> Result<(), crate::test_support::BoxError> {
        // Endpoint parsing
        assert!(matches!(
            BrowserRunnerEndpoint::parse("http://127.0.0.1:4100")?,
            BrowserRunnerEndpoint::Http(_)
        ));
        assert!(matches!(
            BrowserRunnerEndpoint::parse("unix:///tmp/runner.sock")?,
            BrowserRunnerEndpoint::UnixSocket(_)
        ));
        assert!(BrowserRunnerEndpoint::parse("unix://").is_err());
        assert!(BrowserRunnerEndpoint::parse("ftp://bad").is_err());

        // 1. Unconfigured client returns clean error without crashing
        let uncfg = BrowserRunnerClient::new(None, 2, false);
        assert!(!uncfg.is_configured());
        let uncfg_res = uncfg
            .run_synthetic_monitor(
                "return 1;",
                &[],
                &[],
                Duration::from_secs(1),
                &BTreeMap::new(),
            )
            .await;
        assert_eq!(uncfg_res.len(), 1);
        assert!(uncfg_res[0]
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("not configured")));

        // 2. HTTP mock sidecar success
        let app = Router::new().route(
            "/run",
            post(|Json(job): Json<BrowserRunnerJobRequest>| async move {
                if job.script.contains("CRASH_SIDECAR") {
                    return (StatusCode::INTERNAL_SERVER_ERROR, "OOM killed".to_string());
                }
                let body = json!({
                    "result": { "title": "OneUptime", "width": job.viewport_width },
                    "logMessages": ["visited page"],
                    "capturedMetrics": [{ "name": "lcp", "value": 320.0 }],
                    "screenshots": { "home": "iVBORw0KGgo=" },
                    "executionTimeInMS": 145.5
                });
                (StatusCode::OK, body.to_string())
            }),
        );
        let addr = serve(app).await?;

        let http_client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{addr}"))),
            2,
            false,
        )
        .with_runner_return_wait(Duration::ZERO);
        let ok = http_client
            .run_synthetic_monitor(
                "await page.goto('https://example.com');",
                &[BrowserType::Chromium],
                &[ScreenSizeType::Desktop, ScreenSizeType::Mobile],
                Duration::from_secs(3),
                &BTreeMap::new(),
            )
            .await;
        assert_eq!(ok.len(), 2);
        assert!(ok[0].script_error.is_none());
        // The viewports the TS probe gave each screen size.
        assert_eq!(
            ok[0].result,
            Some(json!({ "title": "OneUptime", "width": 1920 }))
        );
        assert_eq!(
            ok[1].result,
            Some(json!({ "title": "OneUptime", "width": 360 }))
        );

        // Sidecar 500/OOM fault isolation
        let crashed = http_client
            .run_synthetic_monitor(
                "CRASH_SIDECAR",
                &[BrowserType::Chromium],
                &[ScreenSizeType::Desktop],
                Duration::from_secs(2),
                &BTreeMap::new(),
            )
            .await;
        assert_eq!(crashed[0].script_error.as_deref(), Some(HTTP_500));

        // 3. Unix domain socket sidecar dispatch
        let dir = tempfile::tempdir()?;
        let sock_path = dir.path().join("browser-runner.sock");
        serve_raw_unix(
            &sock_path,
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 96\r\n\
              Connection: close\r\n\r\n{\"result\":{\"unix\":true},\"logMessages\":[\"unix ok\"],\
              \"capturedMetrics\":[],\"executionTimeInMS\":22.0}",
        )?;
        let unix_client =
            BrowserRunnerClient::new(Some(BrowserRunnerEndpoint::UnixSocket(sock_path)), 2, false);
        let ures = unix_client
            .run_synthetic_monitor(
                "return 1;",
                &[BrowserType::Firefox],
                &[ScreenSizeType::Tablet],
                Duration::from_secs(2),
                &BTreeMap::new(),
            )
            .await;
        assert!(ures[0].script_error.is_none());
        assert_eq!(ures[0].result, Some(json!({ "unix": true })));

        // 4. Error branches: bad TOTP secret, HTTP unreachable, HTTP bad JSON, zero executionTime fallback,
        //    Unix missing socket, Unix 500, Unix bad JSON, Unix timeout, concurrency slot timeout
        let mut bad_secrets = BTreeMap::new();
        bad_secrets.insert(
            "BAD".to_string(),
            TotpSecretSpec {
                secret: "!!!".to_string(),
                algorithm: crate::monitors::totp::TotpAlgorithm::Sha1,
                digits: 6,
                period: 30,
            },
        );
        let totp_err = http_client
            .run_synthetic_monitor(
                "const c = '{{monitorSecrets.BAD}}';",
                &[BrowserType::Chromium],
                &[ScreenSizeType::Desktop],
                Duration::from_secs(1),
                &bad_secrets,
            )
            .await;
        assert!(totp_err[0].script_error.is_some());

        let dead_http = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(
                "http://127.0.0.1:1".to_string(),
            )),
            1,
            false,
        )
        .with_runner_return_wait(Duration::ZERO);
        let dead_res = dead_http
            .run_synthetic_monitor(
                "return 1;",
                &[],
                &[],
                Duration::from_millis(500),
                &BTreeMap::new(),
            )
            .await;
        assert_eq!(dead_res[0].script_error.as_deref(), Some(NO_ANSWER));

        let bad_json_app = Router::new().route(
            "/run",
            post(|Json(job): Json<BrowserRunnerJobRequest>| async move {
                if job.script.contains("ZERO_MS") {
                    return (
                        StatusCode::OK,
                        r#"{"result":1,"logMessages":[],"capturedMetrics":[],"executionTimeInMS":0.0}"#
                            .to_string(),
                    );
                }
                (StatusCode::OK, "not-json".to_string())
            }),
        );
        let bj_addr = serve(bad_json_app).await?;
        let bj_client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{bj_addr}"))),
            1,
            false,
        )
        .with_runner_return_wait(Duration::ZERO);
        let bj_res = bj_client
            .run_synthetic_monitor("BAD", &[], &[], Duration::from_secs(1), &BTreeMap::new())
            .await;
        assert_eq!(bj_res[0].script_error.as_deref(), Some(NO_RESULT));
        let zero_ms_res = bj_client
            .run_synthetic_monitor(
                "ZERO_MS",
                &[],
                &[],
                Duration::from_secs(1),
                &BTreeMap::new(),
            )
            .await;
        assert!(zero_ms_res[0].script_error.is_none());
        assert!(zero_ms_res[0].execution_time_in_ms >= 0.0);

        // Concurrency slot timeout: hold the single permit while running with 10ms timeout
        let held = bj_client
            .limiter
            .acquire(Some(Duration::from_secs(1)))
            .await
            .ok_or("acquire permit")?;
        let slot_to = bj_client
            .run_synthetic_monitor(
                "ZERO_MS",
                &[],
                &[],
                Duration::from_millis(10),
                &BTreeMap::new(),
            )
            .await;
        assert!(slot_to[0]
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("concurrency slot")));
        // A run that waited all its time fails; it is no check the lane turned away
        // (`probe.synthetic.rejected.count`), as the TS probe's runtime never counted one.
        assert!(probe::SYNTHETIC_REJECTED_COUNT
            .recorded_attribute_keys()
            .is_empty());
        drop(held);

        // Unix missing socket + Unix HTTP 500 + Unix bad JSON
        let missing_unix = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::UnixSocket(
                dir.path().join("nope.sock"),
            )),
            1,
            false,
        )
        .with_runner_return_wait(Duration::ZERO);
        let mu_res = missing_unix
            .run_synthetic_monitor(
                "return 1;",
                &[],
                &[],
                Duration::from_millis(200),
                &BTreeMap::new(),
            )
            .await;
        assert_eq!(mu_res[0].script_error.as_deref(), Some(NO_ANSWER));

        let err_sock = dir.path().join("err.sock");
        serve_raw_unix(
            &err_sock,
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfail",
        )?;
        let err_uc =
            BrowserRunnerClient::new(Some(BrowserRunnerEndpoint::UnixSocket(err_sock)), 1, false)
                .with_runner_return_wait(Duration::ZERO);
        let u500 = err_uc
            .run_synthetic_monitor(
                "return 1;",
                &[],
                &[],
                Duration::from_secs(1),
                &BTreeMap::new(),
            )
            .await;
        assert_eq!(u500[0].script_error.as_deref(), Some(HTTP_500));
        let bad_sock = dir.path().join("bad.sock");
        serve_raw_unix(
            &bad_sock,
            b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nbad",
        )?;
        let bad_uc =
            BrowserRunnerClient::new(Some(BrowserRunnerEndpoint::UnixSocket(bad_sock)), 1, false)
                .with_runner_return_wait(Duration::ZERO);
        let ubad = bad_uc
            .run_synthetic_monitor(
                "return 1;",
                &[],
                &[],
                Duration::from_secs(1),
                &BTreeMap::new(),
            )
            .await;
        assert_eq!(ubad[0].script_error.as_deref(), Some(NO_RESULT));
        Ok(())
    }

    #[test]
    fn screenshot_bytes_are_counted_as_base64_holds_them() {
        assert_eq!(screenshot_bytes(""), 0);
        assert_eq!(screenshot_bytes("QUJD"), 3);
        assert_eq!(screenshot_bytes("QUI="), 2);
        assert_eq!(screenshot_bytes("QQ=="), 1);
        assert_eq!(screenshot_bytes("="), 0);
    }

    #[test]
    fn each_run_gets_an_equal_share_of_what_the_check_has_left() {
        let mut budget = CheckScreenshotBudget::new(900, 3);
        assert_eq!(budget.allowance(), 300);
        // What a run does not keep is left to the runs after it.
        budget.take(100);
        assert_eq!(budget.allowance(), 400);
        budget.take(400);
        assert_eq!(budget.allowance(), 400);
        budget.take(400);
        assert_eq!(budget.allowance(), 0);
        budget.take(1);
        assert_eq!(budget, CheckScreenshotBudget::new(0, 0));
    }

    #[tokio::test]
    async fn runner_script_errors_are_redacted_and_the_check_keeps_its_screenshot_budget(
    ) -> Result<(), crate::test_support::BoxError> {
        // Each run keeps what it was given, as its share; the second's runner keeps too much.
        let asked = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        let app = Router::new().route(
            "/run",
            post(move |Json(job): Json<Value>| {
                let seen = Arc::clone(&seen);
                async move {
                    let share = job["maxScreenshotBytes"].as_u64().unwrap_or_default();
                    seen.lock().push(share);
                    let first = if job["screenSizeType"] == "Desktop" {
                        // 300 bytes, within its share.
                        "A".repeat(400)
                    } else {
                        // More than its share: kept within it.
                        "A".repeat(4_000)
                    };
                    json!({
                        "scriptError": "assertion failed",
                        "screenshots": { "a-first": first, "b-second": "QUJD" },
                        "executionTimeInMS": 5.0
                    })
                    .to_string()
                }
            }),
        );
        let addr = serve(app).await?;
        let client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{addr}"))),
            1,
            false,
        )
        .with_screenshot_bytes_per_check(1_000);
        let res = client
            .run_synthetic_monitor(
                "return 1;",
                &[BrowserType::Chromium],
                &[ScreenSizeType::Desktop, ScreenSizeType::Mobile],
                Duration::from_secs(2),
                &BTreeMap::new(),
            )
            .await;
        assert_eq!(res[0].script_error.as_deref(), Some("assertion failed"));
        let kept = |i: usize| -> Vec<String> {
            res[i]
                .screenshots
                .clone()
                .unwrap_or_default()
                .into_keys()
                .collect()
        };
        assert_eq!(kept(0), vec!["a-first".to_string(), "b-second".to_string()]);
        // 3,000 bytes are past the 697 the first run left it; the small one still fits.
        assert_eq!(kept(1), vec!["b-second".to_string()]);
        // Half of 1,000 for the first run, and what it left for the second.
        assert_eq!(asked.lock().clone(), vec![500, 697]);
        Ok(())
    }

    #[tokio::test]
    async fn a_truncated_http_response_from_the_runner_is_an_error(
    ) -> Result<(), crate::test_support::BoxError> {
        let (addr, server) =
            serve_raw_http(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{\"result\"").await?;
        let client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{addr}"))),
            1,
            false,
        )
        .with_runner_return_wait(Duration::ZERO);
        let res = run_once(&client, "return 1;").await;
        assert_eq!(res.script_error.as_deref(), Some(NO_ANSWER));
        drop(client);
        assert!(joined(server)
            .await??
            .starts_with(b"POST /run HTTP/1.1\r\n"));
        Ok(())
    }

    #[tokio::test]
    async fn unix_runner_that_hangs_up_or_truncates_is_an_error(
    ) -> Result<(), crate::test_support::BoxError> {
        let dir = tempfile::tempdir()?;
        let hang_up = dir.path().join("hang-up.sock");
        serve_raw_unix(&hang_up, b"")?;
        let client =
            BrowserRunnerClient::new(Some(BrowserRunnerEndpoint::UnixSocket(hang_up)), 1, false)
                .with_runner_return_wait(Duration::ZERO);
        let res = run_once(&client, "return 1;").await;
        assert_eq!(res.script_error.as_deref(), Some(NO_ANSWER));

        let truncated = dir.path().join("truncated.sock");
        serve_raw_unix(
            &truncated,
            b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{\"res",
        )?;
        let client =
            BrowserRunnerClient::new(Some(BrowserRunnerEndpoint::UnixSocket(truncated)), 1, false)
                .with_runner_return_wait(Duration::ZERO);
        let res = run_once(&client, "return 1;").await;
        assert_eq!(res.script_error.as_deref(), Some(NO_ANSWER));
        Ok(())
    }

    #[tokio::test]
    async fn unix_runner_that_never_answers_times_out() -> Result<(), crate::test_support::BoxError>
    {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("silent.sock");
        // Bound but never accepted: the connection queues in the backlog unanswered.
        let _silent = UnixListener::bind(&path)?;
        let client = BrowserRunnerClient::new(None, 1, false);
        let failure = client
            .dispatch_unix_socket(&path, &job(), None, Duration::from_millis(50))
            .await
            .err()
            .ok_or("answered")?;
        assert_eq!(failure.cause, NO_ANSWER);
        assert_eq!(failure.details, "nothing came within 0.05 seconds");
        Ok(())
    }

    /// What became of each attempt at the only run of a check, which is tried again `retries`
    /// times after a failure of the script.
    async fn attempts(
        client: &BrowserRunnerClient,
        retries: u32,
    ) -> Result<Vec<Option<String>>, crate::test_support::BoxError> {
        let check = SyntheticCheck {
            script: "return 1;",
            runs: &SyntheticRuns::new(&[], &[ScreenSizeType::Desktop]),
            timeout: Duration::from_secs(2),
            totp_secrets: &BTreeMap::new(),
            retry_count_on_error: retries,
            limit: None,
        };
        let mut results = client.run_synthetic_check(check).await;
        let result = results.pop().ok_or("no result")?;
        Ok(result.retry_attempts.map_or_else(
            || vec![result.script_error],
            |attempts| {
                attempts
                    .into_iter()
                    .map(|attempt| attempt.script_error)
                    .collect()
            },
        ))
    }

    /// Issue #17784: a browser runner restarts when it is updated and when it runs out of memory.
    /// Each run that it was making then failed, and with it the check of a website that was up.
    #[tokio::test]
    async fn a_run_is_made_again_when_the_runner_that_hung_up_is_back(
    ) -> Result<(), crate::test_support::BoxError> {
        let dir = tempfile::tempdir()?;
        let (socket, key) = (dir.path().join("runner.sock"), dir.path().join("key"));
        std::fs::write(&key, "old")?;
        let first = UnixListener::bind(&socket)?;
        let (its_socket, its_key) = (socket.clone(), key.clone());
        let runner = tokio::spawn(async move {
            let hung_up_on = first.accept().await?;
            drop((hung_up_on, first));
            std::fs::remove_file(&its_socket)?;
            tokio::time::sleep(Duration::from_millis(50)).await;
            // It writes a new key each time it starts.
            std::fs::write(&its_key, "new")?;
            let run = |headers: axum::http::HeaderMap| async move {
                let has_new_key = headers
                    .get("authorization")
                    .is_some_and(|key| key == "Bearer new");
                Json(json!({ "result": has_new_key }))
            };
            let app = Router::new()
                .route(
                    "/healthz",
                    get(|| async { Json(json!({ "concurrency": 2 })) }),
                )
                .route("/run", post(run));
            axum::serve(UnixListener::bind(&its_socket)?, app).await
        });
        let endpoint = BrowserRunnerEndpoint::UnixSocket(socket);
        let client = BrowserRunnerClient::new(Some(endpoint), 1, false)
            .with_key(BrowserRunnerKey::File(key))
            .with_retry_delay(Duration::from_millis(1));

        // The monitor's own setting is not to try again.
        let attempts = attempts(&client, 0).await?;

        assert_eq!(attempts, [Some(NO_ANSWER.to_string()), None]);
        assert_eq!(client.playwright_status(), (true, None));
        assert_eq!(
            run_once(&client, "return 1;").await.result,
            Some(json!(true))
        );
        runner.abort();
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_check_waits_a_minute_for_its_runner_and_fails_without_saying_where_it_runs(
    ) -> Result<(), crate::test_support::BoxError> {
        let dir = tempfile::tempdir()?;
        let socket = dir.path().join("runner.sock");
        let (logs, _guard) = capture_logs();
        let endpoint = BrowserRunnerEndpoint::UnixSocket(socket.clone());
        let client = BrowserRunnerClient::new(Some(endpoint), 1, false);
        let sizes = [
            ScreenSizeType::Desktop,
            ScreenSizeType::Tablet,
            ScreenSizeType::Mobile,
        ];
        let started = tokio::time::Instant::now();
        let check = SyntheticCheck {
            script: "return 1;",
            runs: &SyntheticRuns::new(&[], &sizes),
            timeout: Duration::from_secs(60),
            totp_secrets: &BTreeMap::new(),
            retry_count_on_error: 5,
            limit: None,
        };

        let results = client.run_synthetic_check(check).await;

        // All its runs together, not each of them.
        assert_eq!(started.elapsed().as_secs(), 60);
        assert_eq!(results.len(), 3);
        for result in &results {
            assert_eq!(result.script_error.as_deref(), Some(NO_ANSWER));
            assert_eq!(result.total_attempts, Some(1));
        }
        assert_eq!(logs.count(&socket.display().to_string()), 3, "{logs:?}");
        assert!(!client.playwright_status().0);
        Ok(())
    }

    #[tokio::test]
    async fn failures_of_the_script_and_of_the_runner_are_counted_apart(
    ) -> Result<(), crate::test_support::BoxError> {
        const BUSY: &str = "The probe's browser runner did not make the run: The browser runner \
                            failed to run it.";
        const FAILED: &str = "The button is not there.";
        // How the runner answers, how often the monitor tries again, and what each attempt says.
        let cases = [
            ("busy failed ok", 0, vec![Some(BUSY), Some(FAILED)]),
            ("busy failed ok", 1, vec![Some(BUSY), Some(FAILED), None]),
            ("busy busy ok", 1, vec![Some(BUSY), Some(BUSY)]),
            ("busy busy ok", 2, vec![Some(BUSY), Some(BUSY), None]),
            ("failed ok", 0, vec![Some(FAILED)]),
        ];
        for (answers, retries, expected) in cases {
            let left = Arc::new(Mutex::new(answers.rsplit(' ').collect::<Vec<_>>()));
            let run = move || {
                let answer = left.lock().pop();
                async move {
                    match answer {
                        Some("busy") => {
                            let error = json!({ "error": "The browser runner failed to run it." });
                            (StatusCode::INTERNAL_SERVER_ERROR, Json(error))
                        }
                        Some("failed") => (StatusCode::OK, Json(json!({ "scriptError": FAILED }))),
                        _ => (StatusCode::OK, Json(json!({ "result": 1 }))),
                    }
                }
            };
            let app = Router::new()
                .route(
                    "/healthz",
                    get(|| async { Json(json!({ "status": "ok" })) }),
                )
                .route("/run", post(run));
            let endpoint = BrowserRunnerEndpoint::Http(format!("http://{}", serve(app).await?));
            let client = BrowserRunnerClient::new(Some(endpoint), 1, false)
                .with_retry_delay(Duration::from_millis(1));

            let attempts = attempts(&client, retries).await?;

            let attempts: Vec<_> = attempts.iter().map(Option::as_deref).collect();
            assert_eq!(attempts, expected, "{answers}, {retries} times again");
        }
        Ok(())
    }

    /// A check of three screen sizes, each run of which may be made again five times, that must
    /// end within `limit`.
    async fn check_within(
        limit: Duration,
        runner: SocketAddr,
    ) -> (Vec<(Option<String>, Option<u32>)>, bool) {
        let client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{runner}"))),
            1,
            false,
        )
        .with_retry_delay(Duration::from_millis(1));
        let sizes = [
            ScreenSizeType::Desktop,
            ScreenSizeType::Tablet,
            ScreenSizeType::Mobile,
        ];
        let limit = CheckLimit::starting_now(limit);
        let results = client
            .run_synthetic_check(SyntheticCheck {
                script: "return 1;",
                runs: &SyntheticRuns::new(&[], &sizes),
                timeout: Duration::from_secs(60),
                totp_secrets: &BTreeMap::new(),
                retry_count_on_error: 5,
                limit: Some(limit),
            })
            .await;
        let ended = !limit.left().is_zero();
        let results = results.into_iter();
        let results = results.map(|result| (result.script_error, result.total_attempts));
        (results.collect(), ended)
    }

    /// Issue #17783: a synthetic monitor whose website hung was never reported, because its runs and
    /// their retries took longer than the probe gives a check.
    #[tokio::test]
    async fn a_failed_run_is_made_again_only_while_every_run_has_its_turn(
    ) -> Result<(), crate::test_support::BoxError> {
        let app = Router::new().route(
            "/run",
            post(|| async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                Json(json!({ "scriptError": "The page did not load.", "executionTimeInMS": 200 }))
            }),
        );
        // 18 runs would take 3.6 seconds.
        let runner = serve(app).await?;
        let (results, ended) = check_within(Duration::from_secs(2), runner).await;
        assert!(ended);
        assert_eq!(results.len(), 3);
        for (error, _) in &results {
            assert_eq!(
                error.as_deref(),
                Some("The page did not load."),
                "{results:?}"
            );
        }
        let attempts: u32 = results.iter().filter_map(|(_, attempts)| *attempts).sum();
        assert!((4..18).contains(&attempts), "{results:?}");
        Ok(())
    }

    /// Issue #18336: a run whose turn at the runner came later than its script may take had failed.
    #[tokio::test]
    async fn a_run_waits_for_its_turn_as_long_as_its_check_may_take(
    ) -> Result<(), crate::test_support::BoxError> {
        let app = Router::new().route("/run", post(|| async { Json(json!({ "result": "ok" })) }));
        let runner = BrowserRunnerEndpoint::Http(format!("http://{}", serve(app).await?));
        let client = BrowserRunnerClient::new(Some(runner), 1, false);
        let (one_run, no_secrets) = (SyntheticRuns::new(&[], &[]), BTreeMap::new());
        let check = |limit| SyntheticCheck {
            script: "return 1;",
            runs: &one_run,
            timeout: Duration::from_millis(10),
            totp_secrets: &no_secrets,
            retry_count_on_error: 0,
            limit: Some(CheckLimit::starting_now(limit)),
        };
        let run_of_another = client.limiter.acquire(None).await;
        // It ends at last, but not before the check must have ended.
        let late = client.run_synthetic_check(check(Duration::from_millis(50)));
        let late = late.await.remove(0).script_error.unwrap_or_default();
        assert!(late.starts_with("The check did not end within"), "{late}");

        let results = tokio::join!(
            client.run_synthetic_check(check(Duration::from_secs(20))),
            async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                drop(run_of_another);
            }
        );
        assert_eq!(results.0[0].script_error, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_run_that_has_not_ended_when_the_check_must_end_has_failed(
    ) -> Result<(), crate::test_support::BoxError> {
        // The first run ends, and the second one never does.
        let runs = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route(
            "/run",
            post(move || {
                let is_first = runs.fetch_add(1, Ordering::SeqCst) == 0;
                async move {
                    if !is_first {
                        std::future::pending::<()>().await;
                    }
                    Json(json!({ "result": "ok", "executionTimeInMS": 5 }))
                }
            }),
        );
        let (results, _) = check_within(Duration::from_secs(1), serve(app).await?).await;
        let late = "The check did not end within 1 second, the time that the probe gives it.";
        let late = (Some(late.to_string()), Some(1));
        assert_eq!(results, [(None, Some(1)), late.clone(), late]);
        Ok(())
    }

    /// The criteria of a synthetic monitor ask for the error of its script.
    #[test]
    fn a_step_that_failed_as_a_whole_has_an_error_for_each_browser_and_screen_size() {
        let step = json!({
            "browserTypes": ["Chromium", "Firefox", "Netscape"],
            "screenSizeTypes": ["Mobile"],
        });
        let failed = SyntheticRuns::of_step(&step).all_failed("It hung.");
        let failed: Vec<_> = failed
            .into_iter()
            .map(|run| (run.browser_type, run.screen_size_type, run.script_error))
            .collect();
        let error = Some("It hung.".to_string());
        assert_eq!(
            failed,
            [
                (BrowserType::Chromium, ScreenSizeType::Mobile, error.clone()),
                (BrowserType::Firefox, ScreenSizeType::Mobile, error),
            ]
        );
        let unnamed = SyntheticRuns::of_step(&json!({}));
        let one = SyntheticRuns(vec![(BrowserType::Chromium, ScreenSizeType::Desktop)]);
        assert_eq!(unnamed, one);
    }

    /// A probe of every project would run out of memory on the runs of one monitor: each of some
    /// thousand names of a browser at each of some thousand names of a screen size.
    #[test]
    fn a_browser_or_a_screen_size_that_is_named_again_and_again_is_run_once() {
        let browsers = ["Firefox", "Chromium", "Netscape"].repeat(100);
        let screens = ["Tablet", "Desktop", "Mobile"].repeat(100);
        let step = json!({ "browserTypes": browsers, "screenSizeTypes": screens });
        let runs = SyntheticRuns::of_step(&step);
        assert_eq!(runs.0.len(), 6);
        let at_each_size = |browser| {
            let sizes = [
                ScreenSizeType::Tablet,
                ScreenSizeType::Desktop,
                ScreenSizeType::Mobile,
            ];
            sizes.map(|size| (browser, size))
        };
        let in_each_browser = [BrowserType::Firefox, BrowserType::Chromium].map(at_each_size);
        assert_eq!(runs.0, in_each_browser.concat());
    }

    #[tokio::test]
    async fn failing_script_retries_retry_count_on_error_times_and_keeps_attempt_history(
    ) -> Result<(), crate::test_support::BoxError> {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);
        let app = Router::new().route(
            "/run",
            post(move |Json(job): Json<BrowserRunnerJobRequest>| {
                let calls = Arc::clone(&calls_ref);
                async move {
                    let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                    if n <= 2 {
                        Json(json!({
                            "scriptError": format!("attempt {n} failed"),
                            "screenshots": { "fail": "A".repeat(400) },
                            "executionTimeInMS": 10.0 * (n as f64),
                        }))
                    } else {
                        Json(json!({
                            "result": { "ok": true, "budget": job.max_screenshot_bytes },
                            "screenshots": { "ok": "QUJD" },
                            "executionTimeInMS": 30.0,
                        }))
                    }
                }
            }),
        );
        let addr = serve(app).await?;
        let client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{addr}"))),
            2,
            false,
        )
        .with_retry_delay(Duration::from_millis(1))
        .with_screenshot_bytes_per_check(1_000);

        let results = client
            .run_synthetic_check(SyntheticCheck {
                script: "return 1;",
                runs: &SyntheticRuns::new(
                    &[BrowserType::Chromium],
                    &[ScreenSizeType::Desktop, ScreenSizeType::Mobile],
                ),
                timeout: Duration::from_secs(2),
                totp_secrets: &BTreeMap::new(),
                retry_count_on_error: 2,
                limit: None,
            })
            .await;

        assert_eq!(results.len(), 2);
        // Desktop failed twice then passed on attempt 3.
        assert_eq!(results[0].script_error, None);
        assert_eq!(results[0].total_attempts, Some(3));
        let history = results[0]
            .retry_attempts
            .as_ref()
            .ok_or("expected retry_attempts on Desktop")?;
        assert_eq!(history.len(), 3);
        assert_eq!(history[0].attempt_number, 1);
        assert_eq!(history[0].script_error.as_deref(), Some("attempt 1 failed"));
        assert_eq!(history[1].attempt_number, 2);
        assert_eq!(history[1].script_error.as_deref(), Some("attempt 2 failed"));
        assert_eq!(history[2].attempt_number, 3);
        assert_eq!(history[2].script_error, None);
        // Failed retried attempts did not consume Desktop's screenshot budget:
        // Mobile gets 1000 - 3 ("QUJD") = 997 bytes!
        assert_eq!(
            results[1].result,
            Some(json!({ "ok": true, "budget": 997 }))
        );
        // Clean single-attempt run omits retry_attempts.
        assert_eq!(results[1].total_attempts, Some(1));
        assert_eq!(results[1].retry_attempts, None);
        Ok(())
    }

    #[tokio::test]
    async fn totp_is_filled_after_acquiring_concurrency_slot(
    ) -> Result<(), crate::test_support::BoxError> {
        let received = Arc::new(Mutex::new(Vec::<String>::new()));
        let rec_ref = Arc::clone(&received);
        let app = Router::new().route(
            "/run",
            post(move |Json(job): Json<BrowserRunnerJobRequest>| {
                let rec = Arc::clone(&rec_ref);
                async move {
                    rec.lock().push(job.script);
                    Json(json!({ "result": "ok", "executionTimeInMS": 5.0 }))
                }
            }),
        );
        let addr = serve(app).await?;
        let client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{addr}"))),
            1,
            false,
        );
        // Hold the sole concurrency slot so a queued check with an INVALID TOTP secret
        // times out waiting for the slot BEFORE touching TOTP (proving TOTP fill runs
        // after slot acquisition, not before).
        let held = client
            .limiter
            .acquire(Some(Duration::from_secs(1)))
            .await
            .ok_or("acquire")?;
        let bad_secrets = BTreeMap::from([(
            "BAD".to_string(),
            TotpSecretSpec {
                secret: "!!!INVALID!!!".to_string(),
                algorithm: crate::monitors::totp::TotpAlgorithm::Sha1,
                digits: 6,
                period: 30,
            },
        )]);
        let res = client
            .run_synthetic_monitor(
                "const code = '{{monitorSecrets.BAD}}';",
                &[BrowserType::Chromium],
                &[ScreenSizeType::Desktop],
                Duration::from_millis(25),
                &bad_secrets,
            )
            .await;
        assert!(
            res[0]
                .script_error
                .as_deref()
                .is_some_and(|e| e.contains("concurrency slot")),
            "expected slot timeout before TOTP fill, got {:?}",
            res[0].script_error
        );
        drop(held);
        assert!(received.lock().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn runner_healthz_concurrency_caps_probe_in_flight_checks(
    ) -> Result<(), crate::test_support::BoxError> {
        let active = Arc::new(AtomicUsize::new(0));
        let max_seen = Arc::new(AtomicUsize::new(0));
        let active_ref = Arc::clone(&active);
        let max_ref = Arc::clone(&max_seen);
        let app = Router::new()
            .route(
                "/healthz",
                get(|| async { Json(json!({ "status": "ok", "concurrency": 1 })) }),
            )
            .route(
                "/run",
                post(move || {
                    let active = Arc::clone(&active_ref);
                    let max_seen = Arc::clone(&max_ref);
                    async move {
                        let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                        max_seen.fetch_max(now, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        active.fetch_sub(1, Ordering::SeqCst);
                        Json(json!({ "result": "ok", "executionTimeInMS": 40.0 }))
                    }
                }),
            );
        let addr = serve(app).await?;

        // Probe configured for 4 concurrent checks, but runner reports concurrency=1 on /healthz.
        let client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{addr}"))),
            4,
            false,
        )
        .with_runner_concurrency_discovery(true);

        let empty = BTreeMap::new();
        let (r1, r2, r3) = tokio::join!(
            client.run_synthetic_monitor("return 1;", &[], &[], Duration::from_secs(2), &empty),
            client.run_synthetic_monitor("return 2;", &[], &[], Duration::from_secs(2), &empty),
            client.run_synthetic_monitor("return 3;", &[], &[], Duration::from_secs(2), &empty),
        );
        assert!(r1[0].script_error.is_none());
        assert!(r2[0].script_error.is_none());
        assert!(r3[0].script_error.is_none());
        assert_eq!(client.effective_concurrency(), 1);
        assert_eq!(max_seen.load(Ordering::SeqCst), 1);

        // If runner reports higher concurrency (8) than probe limit (2), probe limit still wins.
        let high_app = Router::new().route(
            "/healthz",
            get(|| async { Json(json!({ "status": "ok", "concurrency": 8 })) }),
        );
        let high_addr = serve(high_app).await?;
        let capped = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{high_addr}"))),
            2,
            false,
        );
        assert_eq!(capped.sync_runner_concurrency().await, Some(8));
        assert_eq!(capped.effective_concurrency(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn unix_socket_healthz_concurrency_covers_200_500_and_connect_error(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("ou-probe-syn-uds-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir)?;
        let sock_path = dir.join("runner.sock");
        let listener = tokio::net::UnixListener::bind(&sock_path)?;
        let srv = tokio::spawn(async move {
            for i in 0..2 {
                if let Ok((mut s, _)) = listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let _ = tokio::io::AsyncReadExt::read(&mut s, &mut buf).await;
                    let resp = if i == 0 {
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 31\r\nConnection: close\r\n\r\n{\"status\":\"ok\",\"concurrency\":3}"
                    } else {
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 2\r\nConnection: close\r\n\r\nno"
                    };
                    let _ = tokio::io::AsyncWriteExt::write_all(&mut s, resp.as_bytes()).await;
                    let _ = tokio::io::AsyncWriteExt::shutdown(&mut s).await;
                }
            }
        });

        let client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::UnixSocket(sock_path.clone())),
            8,
            false,
        );
        assert_eq!(
            client.fetch_healthz_concurrency_unix(&sock_path).await?,
            Some(3)
        );
        assert!(client
            .fetch_healthz_concurrency_unix(&sock_path)
            .await
            .is_err());
        let missing = dir.join("missing.sock");
        assert!(client
            .fetch_healthz_concurrency_unix(&missing)
            .await
            .is_err());

        let _ = srv.await;
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[tokio::test]
    async fn run_single_attempt_without_endpoint_returns_configuration_error(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let client = BrowserRunnerClient::new(None, 2, false);
        let runs = SyntheticRuns::new(&[BrowserType::Chromium], &[ScreenSizeType::Desktop]);
        let secrets = BTreeMap::new();
        let check = SyntheticCheck {
            script: "return {};",
            runs: &runs,
            timeout: Duration::from_secs(5),
            totp_secrets: &secrets,
            retry_count_on_error: 0,
            limit: None,
        };
        let mut totp = TotpCodeIssuer::new(BTreeMap::new());
        let (resp, retry) = client
            .run_single_attempt(
                SyntheticRunTarget {
                    check,
                    browser_type: BrowserType::Chromium,
                    screen_size_type: ScreenSizeType::Desktop,
                    max_screenshot_bytes: 1_000_000,
                },
                &mut totp,
            )
            .await?;
        assert!(matches!(retry, Retry::Never));
        assert!(resp
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("PROBE_BROWSER_RUNNER_URL")));
        Ok(())
    }
}
