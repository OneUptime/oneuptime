//! Runner ingest HTTP client, OTLP exporter, heartbeat/claim/result delivery, and backoff helpers.

use super::*;
use crate::code_agent::{is_same_server_redirect, request_failure_text};
use crate::governance::{redact_secrets, RunbookStepType, RunnerJobOrigin, RunnerJobResult};
use crate::server_api::RunnerCapabilitySet;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ou_http_kit::{
    node_tls_config_with, parse_retry_after, program_user_agent, through_the_outbound_proxy,
    CertificateCheck, TrustRoots,
};
use ou_runtime::fleet_logs::CHECK_IN_LINES_FIELD;
use ou_runtime::log_level::RaisedLogLevel;
use ou_runtime::own_telemetry::{
    otlp_logs_request, otlp_spans_request, DeltaTemporality, OtlpLogRecord, OtlpResourceAttribute,
    OtlpSignal, OwnTelemetryCollector, TracesSampler,
};
use parking_lot::RwLock;
use reqwest::header::{
    HeaderMap as ReqwestHeaderMap, HeaderName as ReqwestHeaderName,
    HeaderValue as ReqwestHeaderValue, CONTENT_TYPE as REQWEST_CONTENT_TYPE,
    RETRY_AFTER as REQWEST_RETRY_AFTER,
};
use reqwest::redirect::Policy as RedirectPolicy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use url::Url;
use uuid::Uuid;

// ============================================================================
// Runner Wire Types & HTTP Ingest Client
// ============================================================================

/// A job payload received from `POST /runner-ingest/claim-next-job`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimedRunnerJob {
    /// Unique job ID.
    pub job_id: Uuid,
    /// Optional parent runbook execution ID.
    pub runbook_execution_id: Option<Uuid>,
    /// Job origin (`Runbook`, `AiRemediation`, `AiInvestigation`).
    #[serde(default = "default_origin_runbook")]
    pub origin: RunnerJobOrigin,
    /// Step ID.
    pub step_id: String,
    /// Step type.
    pub step_type: RunbookStepType,
    /// Script body.
    #[serde(default)]
    pub script: String,
    /// Structured step payload.
    #[serde(default)]
    pub payload: Value,
    /// Optional server-injected credential (e.g. ExternalMcpServer).
    #[serde(default)]
    pub credential: Option<Value>,
    /// Runbook inputs handed strictly as data (`ONEUPTIME_INPUT_*` / `args.inputs`).
    #[serde(default)]
    pub inputs: Value,
    /// Trigger label handed as `ONEUPTIME_TRIGGER` / `args.trigger`.
    #[serde(default)]
    pub trigger: Option<String>,
    /// Step execution timeout in milliseconds.
    #[serde(default = "default_job_timeout_ms")]
    pub timeout_in_ms: u64,
    /// Initial lease expiry timestamp.
    #[serde(default)]
    pub lease_expires_at: Option<DateTime<Utc>>,
    /// Secret values resolved by server for Runner-side redaction.
    #[serde(default)]
    pub secret_values: Vec<String>,
}

fn default_origin_runbook() -> RunnerJobOrigin {
    RunnerJobOrigin::Runbook
}

/// What the step runs and is handed (its script, payload, credential, inputs
/// and the secrets' values) can hold secrets: only what names the job is
/// printed.
impl fmt::Debug for ClaimedRunnerJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClaimedRunnerJob")
            .field("job_id", &self.job_id)
            .field("runbook_execution_id", &self.runbook_execution_id)
            .field("origin", &self.origin)
            .field("step_id", &self.step_id)
            .field("step_type", &self.step_type)
            .field("trigger", &self.trigger)
            .field("timeout_in_ms", &self.timeout_in_ms)
            .field("lease_expires_at", &self.lease_expires_at)
            .finish_non_exhaustive()
    }
}

fn default_job_timeout_ms() -> u64 {
    300_000
}

/// Answer returned from `POST /runner-ingest/heartbeat`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerHeartbeatReply {
    /// Server-granted capabilities; `None` when the answer gives none, and
    /// the Runner keeps the ones it has.
    #[serde(default)]
    pub capabilities: Option<RunnerCapabilitySet>,
    /// Whether the server classifies this Runner as a Global Runner; `None`
    /// when the answer does not say, and the Runner keeps what it was told.
    #[serde(default)]
    pub is_global_runner: Option<bool>,
    /// The log level a master admin raised for the global Runner, while it
    /// holds (`readRaisedLogLevelFromAnswer`): `None` logs at `LOG_LEVEL`.
    #[serde(default)]
    pub raised_log_level: Option<RaisedLogLevel>,
}

impl RunnerHeartbeatReply {
    /// Reads a heartbeat answer as Node's `AgentClient.heartbeat`: each
    /// capability on its own (runbooks unless `false`, the others only if
    /// `true`), an answer that is not JSON as an empty one.
    fn from_answer(answer: &Value) -> Self {
        let capabilities = answer
            .get("capabilities")
            .filter(|granted| granted.is_object())
            .map(|granted| RunnerCapabilitySet {
                can_run_runbooks: granted.get("canRunRunbooks") != Some(&Value::Bool(false)),
                can_run_code_fix_tasks: granted.get("canRunCodeFixTasks")
                    == Some(&Value::Bool(true)),
                can_run_ai_commands: granted.get("canRunAiCommands") == Some(&Value::Bool(true)),
            });
        Self {
            capabilities,
            is_global_runner: answer.get("isGlobalRunner").and_then(Value::as_bool),
            raised_log_level: RaisedLogLevel::from_answer(answer),
        }
    }
}

/// Outcome of `POST /runner-ingest/job/:jobId/heartbeat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobHeartbeatOutcome {
    /// Lease renewed cleanly.
    Renewed,
    /// Server requested immediate stop (`stop: true`, e.g., kill switch or cancelled execution).
    Stop(String),
    /// Server refused the heartbeat (any 4xx but 408/429: lease lapsed, job
    /// ended or reassigned): the job is no longer this Runner's.
    LeaseLost,
}

/// Computes the capped exponential backoff delay for result submission attempt `attempt` (0-indexed: 0..6).
/// Produces 500ms, 1000ms, 2000ms, 4000ms, 8000ms, 8000ms.
pub fn result_submit_backoff(attempt: usize, base_ms: u64, max_ms: u64) -> Duration {
    let shift = u32::try_from(attempt).unwrap_or(6).min(10);
    let ms = base_ms.saturating_mul(1u64 << shift).min(max_ms);
    Duration::from_millis(ms)
}

/// Returns `true` for retryable Runner ingest HTTP statuses (5xx, 408, 429).
pub fn is_retryable_ingest_status(status: StatusCode) -> bool {
    status.is_server_error()
        || status == StatusCode::REQUEST_TIMEOUT
        || status == StatusCode::TOO_MANY_REQUESTS
}

/// Why a heartbeat was answered with `status`: what the server said in `answer`, without the
/// Runner's `key`. A 404 did not come from the Runners' part of OneUptime, which never saw the
/// key then (Node's `describeRegistrationFailure`).
fn explain_refusal(status: u16, answer: &Value, key: &str) -> String {
    let said = answer
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|said| !said.is_empty());
    let refusal = said.map_or_else(
        || format!("HTTP {status}"),
        |said| format!("HTTP {status}: {}", redact_secrets(said, &[], Some(key))),
    );
    if status != 404 {
        return refusal;
    }
    format!(
        "{}. This request did not reach the part of OneUptime that Runners talk to, so the Runner's key was not checked. Check that ONEUPTIME_URL is the address of your OneUptime server, and that the proxy in front of it sends /runner-ingest there.",
        refusal.trim_end_matches('.')
    )
}

/// A request to OneUptime that got no usable answer.
fn ingest_error(err: reqwest::Error) -> RunnerRuntimeError {
    RunnerRuntimeError::Ingest(request_failure_text(&err))
}

/// Why one attempt at delivering a result failed, and how long the server
/// asked the Runner to wait before the next.
#[derive(Debug)]
struct DeliveryFailure {
    message: String,
    retry_after: Option<Duration>,
}

impl DeliveryFailure {
    fn unanswered(err: reqwest::Error) -> Self {
        Self {
            message: request_failure_text(&err),
            retry_after: None,
        }
    }
}

/// The wait a retryable answer asks for, as Node's
/// `parseRetryAfterFromResponse`: `retryAfterSeconds` in its body, else its
/// `Retry-After` header (seconds or an HTTP date, at least one second and at
/// most an hour, as `RetryAfter.parseSeconds`; the obsolete RFC 850 and
/// asctime date forms are not read).
fn retry_after_from(body: &Value, header: Option<&str>) -> Option<Duration> {
    body.get("retryAfterSeconds")
        .and_then(Value::as_f64)
        .filter(|seconds| *seconds > 0.0)
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .or_else(|| {
            let wait = parse_retry_after(header?, Utc::now(), Duration::from_secs(3_600))?;
            Some(wait.max(Duration::from_secs(1)))
        })
}

/// Computes the next `PollRunbookWork` sleep delay, mirroring Node's
/// `PollRunbookWork.computeNextPollDelayMs`:
/// - On failures: honors server `Retry-After` (capped at `MAX_RETRY_AFTER_MS`) + up to
///   25%/5s positive jitter; otherwise retries first failure within base interval and
///   backs off exponentially up to `MAX_POLL_BACKOFF_MS` (60s) with ±25% jitter.
/// - On repeated empty polls (`>= 3`): ramps up linearly to `MAX_IDLE_POLL_INTERVAL_MS` (15s).
/// - Steady state: mild negative jitter (85%–100% of `base_interval_ms`).
pub fn compute_next_poll_delay_ms(
    base_interval_ms: u64,
    consecutive_failures: u32,
    consecutive_empty_polls: u32,
    retry_after: Option<Duration>,
    jitter_unit: f64,
) -> Duration {
    let rand = if jitter_unit.is_finite() {
        jitter_unit.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let base_ms = base_interval_ms.max(100) as f64;

    if consecutive_failures > 0 {
        let retry_after_ms = retry_after
            .map(|d| (d.as_secs_f64() * 1000.0).ceil())
            .filter(|ms| ms.is_finite() && *ms > 0.0)
            .map(|ms| ms.min(MAX_RETRY_AFTER_MS as f64))
            .unwrap_or(0.0);

        if retry_after_ms > 0.0 {
            let spread_ms = (rand * (retry_after_ms * 0.25).min(5_000.0)).round();
            let total_ms =
                (retry_after_ms + spread_ms).clamp(100.0, (MAX_RETRY_AFTER_MS + 5_000) as f64);
            return Duration::from_millis(total_ms as u64);
        }

        if consecutive_failures == 1 {
            let ms = (base_ms * (0.85 + rand * 0.15)).round().max(100.0);
            return Duration::from_millis(ms as u64);
        }

        let exp = 2.0_f64.powi(
            i32::try_from(consecutive_failures.saturating_sub(1))
                .unwrap_or(16)
                .min(16),
        );
        let exp_ms = (base_ms * exp).min(MAX_POLL_BACKOFF_MS as f64);
        let ms = (exp_ms * (0.75 + rand * 0.5)).round().max(100.0);
        return Duration::from_millis(ms as u64);
    }

    if consecutive_empty_polls >= IDLE_BACKOFF_THRESHOLD {
        let idle_step = f64::from(consecutive_empty_polls - IDLE_BACKOFF_THRESHOLD + 1);
        let idle_target_ms =
            (base_ms * (1.0 + idle_step * 0.5)).min(base_ms.max(MAX_IDLE_POLL_INTERVAL_MS as f64));
        let ms = (idle_target_ms * (0.85 + rand * 0.3)).round().max(100.0);
        return Duration::from_millis(ms as u64);
    }

    let ms = (base_ms * (0.85 + rand * 0.15)).round().max(100.0);
    Duration::from_millis(ms as u64)
}

fn encode_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[usize::from(b >> 4)] as char);
        out.push(HEX[usize::from(b & 0x0f)] as char);
    }
    out
}

/// Optional OTLP HTTP/JSON self-telemetry exporter for the Runner
/// (`OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` / `OTEL_EXPORTER_OTLP_ENDPOINT`),
/// sending periodic Runner metrics to `/v1/metrics`, `runner.job` & tracing spans
/// to `/v1/traces`, and Runner logs to `/v1/logs` under Node's exact header,
/// sampling, temporality, and resource settings (`#14100`).
#[derive(Clone)]
pub struct RunnerOtlpExporter {
    endpoint: String,
    service_name: String,
    runner_version: String,
    traces_headers: BTreeMap<String, String>,
    metrics_headers: BTreeMap<String, String>,
    logs_headers: BTreeMap<String, String>,
    export_traces: bool,
    export_metrics: bool,
    export_logs: bool,
    metric_export_interval: Duration,
    export_timeout: Duration,
    delta_metrics: bool,
    trace_sample_ratio: f64,
    resource: Vec<OtlpResourceAttribute>,
    delta: Arc<tokio::sync::Mutex<DeltaTemporality>>,
    http: reqwest::Client,
}

/// OTLP headers may contain bearer tokens / ingestion keys: never printed.
impl fmt::Debug for RunnerOtlpExporter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunnerOtlpExporter")
            .field("endpoint", &self.endpoint)
            .field("service_name", &self.service_name)
            .field("runner_version", &self.runner_version)
            .field("export_traces", &self.export_traces)
            .field("export_metrics", &self.export_metrics)
            .field("export_logs", &self.export_logs)
            .field("delta_metrics", &self.delta_metrics)
            .field("trace_sample_ratio", &self.trace_sample_ratio)
            .finish_non_exhaustive()
    }
}

impl RunnerOtlpExporter {
    /// Builds an OTLP exporter when at least one telemetry signal is enabled in
    /// `config`, or `None` when `DISABLE_TELEMETRY=true`, no OTLP endpoint is
    /// configured, or no signal has a header (nor `OPENTELEMETRY_EXPORTER_OTLP_HEADERS=none`).
    pub fn from_config(config: &RunnerConfig, roots: &TrustRoots) -> Option<Self> {
        if !config.otlp_telemetry_enabled() {
            return None;
        }
        let endpoint = config.otlp_endpoint.clone()?;
        let export_timeout = Duration::from_millis(config.otlp_metric_export_timeout_ms);
        let http = client_for_oneuptime(Some(roots), &config.runner_version)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(export_timeout)
            .build()
            .ok()?;
        let resource = if config.telemetry_resource.is_empty() {
            vec![
                OtlpResourceAttribute::string("service.name", &config.otlp_service_name),
                OtlpResourceAttribute::string("service.version", &config.runner_version),
            ]
        } else {
            config.telemetry_resource.clone()
        };
        Some(Self {
            endpoint,
            service_name: config.otlp_service_name.clone(),
            runner_version: config.runner_version.clone(),
            traces_headers: config.otlp_traces_headers.clone(),
            metrics_headers: config.otlp_metrics_headers.clone(),
            logs_headers: config.otlp_logs_headers.clone(),
            export_traces: config.otlp_export_traces,
            export_metrics: config.otlp_export_metrics,
            export_logs: config.otlp_export_logs,
            metric_export_interval: Duration::from_millis(config.otlp_metric_export_interval_ms),
            export_timeout,
            delta_metrics: config.otlp_metrics_delta,
            // What the Runner sends here begins with it: a sampler's share is all it decides by.
            trace_sample_ratio: config
                .otlp_traces_sampler
                .map_or(config.otlp_traces_sample_ratio, TracesSampler::ratio),
            resource,
            delta: Arc::new(tokio::sync::Mutex::new(DeltaTemporality::default())),
            http,
        })
    }

    /// Periodic metrics export interval (`OTEL_METRIC_EXPORT_INTERVAL`).
    pub fn metric_export_interval(&self) -> Duration {
        self.metric_export_interval
    }

    /// Whether `/v1/traces` export is enabled.
    #[cfg(any(test, feature = "testkit"))]
    pub fn exports_traces(&self) -> bool {
        self.export_traces
    }

    /// Whether `/v1/metrics` export is enabled.
    #[cfg(any(test, feature = "testkit"))]
    pub fn exports_metrics(&self) -> bool {
        self.export_metrics
    }

    /// Whether `/v1/logs` export is enabled.
    #[cfg(any(test, feature = "testkit"))]
    pub fn exports_logs(&self) -> bool {
        self.export_logs
    }

    fn signal_url(&self, signal: OtlpSignal) -> String {
        let suffix = signal.path_suffix();
        if self.endpoint.ends_with(suffix) {
            self.endpoint.clone()
        } else {
            format!("{}{suffix}", self.endpoint.trim_end_matches('/'))
        }
    }

    /// Resolved OTLP metrics ingest URL (`{endpoint}/v1/metrics`).
    pub fn metrics_url(&self) -> String {
        self.signal_url(OtlpSignal::Metrics)
    }

    /// Resolved OTLP traces ingest URL (`{endpoint}/v1/traces`).
    pub fn traces_url(&self) -> String {
        self.signal_url(OtlpSignal::Traces)
    }

    /// Resolved OTLP logs ingest URL (`{endpoint}/v1/logs`).
    pub fn logs_url(&self) -> String {
        self.signal_url(OtlpSignal::Logs)
    }

    fn build_headers_for(&self, map: &BTreeMap<String, String>) -> ReqwestHeaderMap {
        let mut headers = ReqwestHeaderMap::new();
        headers.insert(
            REQWEST_CONTENT_TYPE,
            ReqwestHeaderValue::from_static("application/json"),
        );
        for (k, v) in map {
            if let (Ok(name), Ok(val)) = (
                ReqwestHeaderName::from_bytes(k.as_bytes()),
                ReqwestHeaderValue::from_str(v),
            ) {
                headers.insert(name, val);
            }
        }
        headers
    }

    fn resource_attributes_json(&self) -> Vec<Value> {
        self.resource
            .iter()
            .map(OtlpResourceAttribute::to_otlp_json)
            .collect()
    }

    fn should_sample_trace(&self) -> bool {
        if self.trace_sample_ratio <= 0.0 {
            false
        } else if self.trace_sample_ratio >= 1.0 {
            true
        } else {
            rand::thread_rng().gen::<f64>() < self.trace_sample_ratio
        }
    }

    /// Exports a single OTLP HTTP/JSON metrics snapshot for Runner self-telemetry.
    pub async fn export_metrics_once(
        &self,
        metrics: &RunnerMetricsState,
        uptime_seconds: f64,
    ) -> Result<(), String> {
        if !self.export_metrics {
            return Ok(());
        }
        let now_nanos = Utc::now().timestamp_nanos_opt().unwrap_or(0).to_string();
        let active = metrics.active_jobs.load(Ordering::Relaxed);
        let completed = metrics.completed_jobs.load(Ordering::Relaxed);
        let failed = metrics.failed_jobs.load(Ordering::Relaxed);
        let mut raw_metrics = vec![
            json!({
                "name": "oneuptime.runner.up",
                "gauge": { "dataPoints": [{ "timeUnixNano": now_nanos, "asInt": "1" }] }
            }),
            json!({
                "name": "oneuptime.runner.uptime_seconds",
                "gauge": { "dataPoints": [{ "timeUnixNano": now_nanos, "asDouble": uptime_seconds }] }
            }),
            json!({
                "name": "oneuptime.runner.jobs.active",
                "gauge": { "dataPoints": [{ "timeUnixNano": now_nanos, "asInt": active.to_string() }] }
            }),
            json!({
                "name": "oneuptime.runner.jobs.completed",
                "sum": {
                    "isMonotonic": true,
                    "aggregationTemporality": 2,
                    "dataPoints": [{ "timeUnixNano": now_nanos, "asInt": completed.to_string() }]
                }
            }),
            json!({
                "name": "oneuptime.runner.jobs.failed",
                "sum": {
                    "isMonotonic": true,
                    "aggregationTemporality": 2,
                    "dataPoints": [{ "timeUnixNano": now_nanos, "asInt": failed.to_string() }]
                }
            }),
        ];
        raw_metrics.extend(ou_runtime::app_metrics::otlp_metrics(SystemTime::now()));
        let metric_list = if self.delta_metrics {
            let mut delta = self.delta.lock().await;
            delta.deltas(raw_metrics, &now_nanos)
        } else {
            raw_metrics
        };
        let payload = json!({
            "resourceMetrics": [{
                "resource": { "attributes": self.resource_attributes_json() },
                "scopeMetrics": [{
                    "scope": { "name": "ou-runbook", "version": self.runner_version },
                    "metrics": metric_list
                }]
            }]
        });
        let resp = self
            .http
            .post(self.metrics_url())
            .timeout(self.export_timeout)
            .headers(self.build_headers_for(&self.metrics_headers))
            .json(&payload)
            .send()
            .await
            .map_err(|e| request_failure_text(&e))?;
        if !resp.status().is_success() {
            return Err(format!(
                "OTLP metrics endpoint answered HTTP {}",
                resp.status().as_u16()
            ));
        }
        Ok(())
    }

    /// Exports a single `runner.job` span to `/v1/traces` (`runner.job {job_kind}/{job_subtype}`),
    /// respecting `OPENTELEMETRY_TRACES_SAMPLE_RATIO` and per-signal headers.
    #[allow(clippy::too_many_arguments)]
    pub async fn export_job_span(
        &self,
        job_kind: &str,
        job_subtype: &str,
        job_id: &str,
        outcome: &str,
        error_message: Option<&str>,
        start_time: DateTime<Utc>,
        end_time: DateTime<Utc>,
    ) -> Result<(), String> {
        if !self.export_traces || !self.should_sample_trace() {
            return Ok(());
        }
        let trace_id = {
            let bytes: [u8; 16] = rand::thread_rng().gen();
            encode_lower_hex(&bytes)
        };
        let span_id = {
            let bytes: [u8; 8] = rand::thread_rng().gen();
            encode_lower_hex(&bytes)
        };
        let start_nanos = start_time.timestamp_nanos_opt().unwrap_or(0).to_string();
        let end_nanos = end_time.timestamp_nanos_opt().unwrap_or(0).to_string();
        let status = if outcome == "success" {
            json!({ "code": 1 })
        } else {
            json!({
                "code": 2,
                "message": error_message.unwrap_or("Runner job failed"),
            })
        };
        let payload = json!({
            "resourceSpans": [{
                "resource": { "attributes": self.resource_attributes_json() },
                "scopeSpans": [{
                    "scope": { "name": "ou-runbook", "version": self.runner_version },
                    "spans": [{
                        "traceId": trace_id,
                        "spanId": span_id,
                        "name": format!("runner.job {job_kind}/{job_subtype}"),
                        "kind": 1,
                        "startTimeUnixNano": start_nanos,
                        "endTimeUnixNano": end_nanos,
                        "attributes": [
                            { "key": "job.kind", "value": { "stringValue": job_kind } },
                            { "key": "job.subtype", "value": { "stringValue": job_subtype } },
                            { "key": "runner.job.id", "value": { "stringValue": job_id } },
                            { "key": "runner.job.outcome", "value": { "stringValue": outcome } },
                        ],
                        "status": status,
                    }]
                }]
            }]
        });
        let resp = self
            .http
            .post(self.traces_url())
            .timeout(self.export_timeout)
            .headers(self.build_headers_for(&self.traces_headers))
            .json(&payload)
            .send()
            .await
            .map_err(|e| request_failure_text(&e))?;
        if !resp.status().is_success() {
            return Err(format!(
                "OTLP traces endpoint answered HTTP {}",
                resp.status().as_u16()
            ));
        }
        Ok(())
    }

    /// Exports a batch of [`OtlpLogRecord`] entries to `/v1/logs`.
    pub async fn export_log_records(&self, records: &[OtlpLogRecord]) -> Result<(), String> {
        if !self.export_logs || records.is_empty() {
            return Ok(());
        }
        let payload = otlp_logs_request(
            &self.resource,
            "ou-runbook",
            Some(env!("CARGO_PKG_VERSION")),
            records,
        );
        let resp = self
            .http
            .post(self.logs_url())
            .timeout(self.export_timeout)
            .headers(self.build_headers_for(&self.logs_headers))
            .json(&payload)
            .send()
            .await
            .map_err(|e| request_failure_text(&e))?;
        if !resp.status().is_success() {
            return Err(format!(
                "OTLP logs endpoint answered HTTP {}",
                resp.status().as_u16()
            ));
        }
        Ok(())
    }

    /// Exports one structured Runner log record to `/v1/logs`.
    pub async fn export_log_event(
        &self,
        severity_number: u8,
        severity_text: &'static str,
        body: &str,
        attributes: &[(&str, &str)],
    ) -> Result<(), String> {
        if !self.export_logs {
            return Ok(());
        }
        let now_nanos = u128::try_from(Utc::now().timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0);
        let record = OtlpLogRecord {
            time_unix_nano: now_nanos.to_string(),
            severity_number,
            severity_text,
            body: body.to_string(),
            attributes: attributes
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            trace_id: None,
            span_id: None,
        };
        self.export_log_records(&[record]).await
    }

    /// Drains and exports buffered tracing log records and spans captured by `collector`.
    pub async fn flush_collector(&self, collector: &OwnTelemetryCollector) -> Result<(), String> {
        if self.export_logs {
            loop {
                let batch = collector.drain_logs(OTLP_MAX_BATCH_SIZE);
                if batch.is_empty() {
                    break;
                }
                self.export_log_records(&batch).await?;
            }
        }
        if self.export_traces {
            loop {
                let batch = collector.drain_spans(OTLP_MAX_BATCH_SIZE);
                if batch.is_empty() {
                    break;
                }
                let payload = otlp_spans_request(
                    &self.resource,
                    "ou-runbook",
                    Some(env!("CARGO_PKG_VERSION")),
                    &batch,
                );
                let resp = self
                    .http
                    .post(self.traces_url())
                    .timeout(self.export_timeout)
                    .headers(self.build_headers_for(&self.traces_headers))
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| request_failure_text(&e))?;
                if !resp.status().is_success() {
                    return Err(format!(
                        "OTLP traces endpoint answered HTTP {}",
                        resp.status().as_u16()
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Identity returned by `POST /runner-ingest/register-kubernetes-agent` for legacy
/// kubernetes-agent Helm charts 14.0.2–14.0.8.
#[derive(Clone)]
pub struct RegisteredKubernetesAgentIdentity {
    /// Server-issued Runner UUID.
    pub runner_id: Uuid,
    /// Server-issued Runner secret key (rotated on every registration).
    pub runner_key: String,
    /// Server-granted capabilities.
    pub capabilities: Option<RunnerCapabilitySet>,
    /// Cluster binding state (`first_bind` / `already_bound`).
    pub binding_state: Option<String>,
}

/// Its server-issued key is a secret: never printed.
impl fmt::Debug for RegisteredKubernetesAgentIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisteredKubernetesAgentIdentity")
            .field("runner_id", &self.runner_id)
            .field("capabilities", &self.capabilities)
            .field("binding_state", &self.binding_state)
            .finish_non_exhaustive()
    }
}

/// Failure returned by `POST /runner-ingest/register-kubernetes-agent`.
#[derive(Debug, Clone)]
pub struct KubernetesAgentRegistrationError {
    /// Human-readable reason (with ingestion key redacted).
    pub message: String,
    /// Optional HTTP status returned by the server.
    pub status: Option<u16>,
    /// Optional machine-readable server refusal reason (e.g. `previous_instance_online`).
    pub reason: Option<String>,
    /// Optional server-requested retry delay (`retryAfterSeconds` / `Retry-After`).
    pub retry_after: Option<Duration>,
}

/// Internal claim failure carrying `Retry-After` and retryability for the poll loop.
#[derive(Debug)]
pub(super) struct ClaimFailure {
    pub(super) message: String,
    pub(super) retry_after: Option<Duration>,
    pub(super) non_retryable: bool,
}

/// Starts a client for the requests a Runner sends to OneUptime: they trust `roots`, go through
/// the outbound proxy, and say what sends them, with its `version`.
pub(crate) fn client_for_oneuptime(
    roots: Option<&TrustRoots>,
    version: &str,
) -> reqwest::ClientBuilder {
    // reqwest's own TLS if the Runner's could not be set up.
    let check = CertificateCheck::of_process();
    let tls = roots.and_then(|roots| node_tls_config_with(check, roots).ok());
    let builder = tls
        .into_iter()
        .fold(reqwest::Client::builder(), |builder, tls| tls.onto(builder));
    through_the_outbound_proxy(builder).user_agent(program_user_agent("OneUptime-Runner", version))
}

pub(super) fn build_runner_http_client(
    oneuptime_url: &str,
    roots: Option<&TrustRoots>,
    version: &str,
) -> Result<(Url, reqwest::Client), RunnerRuntimeError> {
    let parsed = Url::parse(oneuptime_url)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .ok_or_else(|| {
            RunnerRuntimeError::Config(format!(
                "invalid ONEUPTIME_URL `{oneuptime_url}`: expected an http or https address"
            ))
        })?;
    let origin = parsed.clone();
    let redirect_policy = RedirectPolicy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            attempt.error("too many redirects")
        } else if is_same_server_redirect(&origin, attempt.url()) {
            attempt.follow()
        } else {
            attempt.error("refused cross-server redirect")
        }
    });
    let http = client_for_oneuptime(roots, version)
        .redirect(redirect_policy)
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(ingest_error)?;
    Ok((parsed, http))
}

pub(super) fn runner_ingest_endpoint(base_url: &Url, route: &str) -> Url {
    let mut url = base_url.clone();
    let path = format!(
        "{}/runner-ingest{route}",
        base_url.path().trim_end_matches('/')
    );
    url.set_path(&path);
    url
}

/// Who a Runner is to OneUptime.
#[derive(Clone)]
struct RunnerIdentity {
    id: Uuid,
    key: String,
}

/// HTTP client talking to `/runner-ingest/*` with same-server redirect protection.
#[derive(Clone)]
pub struct RunnerIngestClient {
    base_url: Url,
    /// Shared by the client's clones: an in-cluster Runner that registers again gets another
    /// key, and a job it is running is reported with that one.
    identity: Arc<RwLock<RunnerIdentity>>,
    http: reqwest::Client,
    result_base_delay_ms: u64,
    result_max_delay_ms: u64,
}

/// Its key is a secret: it is not printed.
impl fmt::Debug for RunnerIngestClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunnerIngestClient")
            .field("base_url", &self.base_url.as_str())
            .field("runner_id", &self.identity.read().id)
            .finish_non_exhaustive()
    }
}

impl RunnerIngestClient {
    /// Creates a new Runner ingest client targeting `{oneuptime_url}/runner-ingest/*`.
    ///
    /// The address must be http or https. Node's axios takes any address
    /// and fails each request; refusing it here says so once, at start-up,
    /// and leaves every endpoint built from it well-formed (`endpoint`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn new(
        oneuptime_url: &str,
        runner_id: Uuid,
        runner_key: impl Into<String>,
    ) -> Result<Self, RunnerRuntimeError> {
        Self::with_key(oneuptime_url, runner_id, runner_key.into(), None, "")
    }

    /// [`RunnerIngestClient::new`] of a Runner of this `version`, trusting
    /// `roots` rather than the web PKI's: the Runner's own (see
    /// [`RunnerConfig::trust_roots`]).
    pub fn trusting(
        oneuptime_url: &str,
        runner_id: Uuid,
        runner_key: impl Into<String>,
        roots: &TrustRoots,
        version: &str,
    ) -> Result<Self, RunnerRuntimeError> {
        let key = runner_key.into();
        Self::with_key(oneuptime_url, runner_id, key, Some(roots), version)
    }

    fn with_key(
        oneuptime_url: &str,
        runner_id: Uuid,
        runner_key: String,
        roots: Option<&TrustRoots>,
        version: &str,
    ) -> Result<Self, RunnerRuntimeError> {
        let (parsed, http) = build_runner_http_client(oneuptime_url, roots, version)?;

        Ok(Self {
            base_url: parsed,
            identity: Arc::new(RwLock::new(RunnerIdentity {
                id: runner_id,
                key: runner_key,
            })),
            http,
            result_base_delay_ms: RESULT_SUBMIT_BASE_DELAY_MS,
            result_max_delay_ms: RESULT_SUBMIT_MAX_DELAY_MS,
        })
    }

    /// Registers a legacy kubernetes-agent chart (14.0.2–14.0.8) in-cluster Runner
    /// via `POST {oneuptime_url}/runner-ingest/register-kubernetes-agent`, exchanging
    /// the project's telemetry ingestion key (`x-oneuptime-token`) and cluster name
    /// for a server-issued Runner identity and rotated key. `posture` is what the Runner
    /// may do in its cluster, as its heartbeats say it. A Runner that shows the key it has
    /// (`previous_runner_key`) need not wait until its last heartbeat is old.
    pub fn register_kubernetes_agent<'a>(
        oneuptime_url: &'a str,
        cluster_name: &'a str,
        ingestion_key: &'a str,
        runner_version: &'a str,
        posture: &'a Map<String, Value>,
        previous_runner_key: Option<&'a str>,
        roots: Option<&'a TrustRoots>,
    ) -> BoxedFuture<'a, Result<RegisteredKubernetesAgentIdentity, KubernetesAgentRegistrationError>>
    {
        Box::pin(Self::send_register_kubernetes_agent(
            oneuptime_url,
            cluster_name,
            ingestion_key,
            runner_version,
            posture,
            previous_runner_key,
            roots,
        ))
    }

    async fn send_register_kubernetes_agent(
        oneuptime_url: &str,
        cluster_name: &str,
        ingestion_key: &str,
        runner_version: &str,
        posture: &Map<String, Value>,
        previous_runner_key: Option<&str>,
        roots: Option<&TrustRoots>,
    ) -> Result<RegisteredKubernetesAgentIdentity, KubernetesAgentRegistrationError> {
        let (base_url, http) = build_runner_http_client(oneuptime_url, roots, runner_version)
            .map_err(|err| KubernetesAgentRegistrationError {
                message: err.to_string(),
                status: None,
                reason: None,
                retry_after: None,
            })?;
        let url = runner_ingest_endpoint(&base_url, "/register-kubernetes-agent");
        let token_header = ReqwestHeaderValue::from_str(ingestion_key).map_err(|_| {
            KubernetesAgentRegistrationError {
                message: "ONEUPTIME_INGESTION_KEY contains invalid HTTP header characters"
                    .to_string(),
                status: None,
                reason: None,
                retry_after: None,
            }
        })?;
        let mut payload = posture.clone();
        // Which cluster it is in, the registration itself says.
        payload.retain(|field, _| !["inCluster", "clusterIdentifier"].contains(&field.as_str()));
        payload.insert("clusterName".to_string(), json!(cluster_name));
        payload.insert("agentVersion".to_string(), json!(runner_version));
        if let Some(prev) = previous_runner_key.filter(|k| !k.is_empty()) {
            payload.insert("previousRunnerKey".to_string(), json!(prev));
        }

        let resp = http
            .post(url)
            .header("x-oneuptime-token", token_header)
            .json(&payload)
            .send()
            .await
            .map_err(|err| KubernetesAgentRegistrationError {
                message: request_failure_text(&err)
                    .replace(ingestion_key, "[redacted ingestion key]"),
                status: None,
                reason: None,
                retry_after: None,
            })?;

        let status = resp.status();
        let retry_header = resp
            .headers()
            .get(REQWEST_RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let body: Value = resp.json().await.unwrap_or(Value::Null);

        if !status.is_success() {
            let raw_msg = body
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
            let message = if ingestion_key.is_empty() {
                raw_msg
            } else {
                raw_msg.replace(ingestion_key, "[redacted ingestion key]")
            };
            let reason = body
                .get("reason")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            return Err(KubernetesAgentRegistrationError {
                message,
                status: Some(status.as_u16()),
                reason,
                retry_after: retry_after_from(&body, retry_header.as_deref()),
            });
        }

        let runner_id = body
            .get("runnerId")
            .and_then(Value::as_str)
            .and_then(|raw| Uuid::parse_str(raw.trim()).ok())
            .ok_or_else(|| KubernetesAgentRegistrationError {
                message: "register-kubernetes-agent answer omitted a valid runnerId".to_string(),
                status: Some(status.as_u16()),
                reason: None,
                retry_after: None,
            })?;
        let runner_key = body
            .get("runnerKey")
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty())
            .map(ToOwned::to_owned)
            .ok_or_else(|| KubernetesAgentRegistrationError {
                message: "register-kubernetes-agent answer omitted runnerKey".to_string(),
                status: Some(status.as_u16()),
                reason: None,
                retry_after: None,
            })?;
        let reply = RunnerHeartbeatReply::from_answer(&body);
        let binding_state = body
            .get("bindingState")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        Ok(RegisteredKubernetesAgentIdentity {
            runner_id,
            runner_key,
            capabilities: reply.capabilities,
            binding_state,
        })
    }

    /// Overrides result submission backoff delays (useful in fast tests).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_result_backoff_ms(mut self, base_ms: u64, max_ms: u64) -> Self {
        self.result_base_delay_ms = base_ms;
        self.result_max_delay_ms = max_ms;
        self
    }

    /// The key this Runner has now.
    pub fn runner_key(&self) -> String {
        self.identity.read().key.clone()
    }

    /// Goes on, with every clone of this client, as the Runner it was registered as again.
    pub(super) fn goes_on_as(&self, runner_id: Uuid, runner_key: String) {
        *self.identity.write() = RunnerIdentity {
            id: runner_id,
            key: runner_key,
        };
    }

    /// `{ONEUPTIME_URL}/runner-ingest{route}`: appended to the address's own
    /// path, as Node's `URL.addRoute` does, so a OneUptime served under a
    /// path (`https://example.com/oneuptime`) is reached there.
    fn endpoint(&self, route: &str) -> Url {
        runner_ingest_endpoint(&self.base_url, route)
    }

    fn auth_body(&self, extra: Value) -> Value {
        let RunnerIdentity { id, key } = self.identity.read().clone();
        let mut map = Map::new();
        map.insert("agentId".to_string(), json!(id.to_string()));
        map.insert("agentKey".to_string(), json!(key));
        // Every caller hands an object; its keys follow the Runner's own.
        map.extend(serde_json::from_value::<Map<String, Value>>(extra).unwrap_or_default());
        Value::Object(map)
    }

    /// `POST /runner-ingest/heartbeat`: the Runner's version as
    /// `agentVersion` (left out when empty), as Node's `AgentClient.heartbeat`, and what a global
    /// Runner logged since its last one ([`ou_runtime::fleet_logs::CheckInLines`]).
    pub fn heartbeat<'a>(
        &'a self,
        version: &'a str,
        host_info: Value,
        takes_code_fixes: bool,
        log_lines: Option<Value>,
    ) -> BoxedFuture<'a, Result<RunnerHeartbeatReply, RunnerRuntimeError>> {
        Box::pin(self.send_heartbeat(version, host_info, takes_code_fixes, log_lines))
    }

    async fn send_heartbeat(
        &self,
        version: &str,
        host_info: Value,
        takes_code_fixes: bool,
        log_lines: Option<Value>,
    ) -> Result<RunnerHeartbeatReply, RunnerRuntimeError> {
        let url = self.endpoint("/heartbeat");
        let mut body = json!({
            "hostInfo": host_info,
            "takesCodeFixes": takes_code_fixes,
        });
        if !version.is_empty() {
            body["agentVersion"] = json!(version);
        }
        if let Some(log_lines) = log_lines {
            body[CHECK_IN_LINES_FIELD] = log_lines;
        }
        let resp = self
            .http
            .post(url)
            .json(&self.auth_body(body))
            .send()
            .await
            .map_err(ingest_error)?;

        let status = resp.status();
        let answer: Value = resp.json().await.unwrap_or_default();
        if !status.is_success() {
            let status = status.as_u16();
            return Err(RunnerRuntimeError::Refused {
                status,
                reason: format!("HTTP {status}"),
                explanation: explain_refusal(status, &answer, &self.runner_key()),
            });
        }
        Ok(RunnerHeartbeatReply::from_answer(&answer))
    }

    /// `POST /runner-ingest/claim-next-job`
    #[cfg(any(test, feature = "testkit"))]
    pub fn claim_next_job<'a>(
        &'a self,
        allowed_origins: &'a [RunnerJobOrigin],
        step_types: &'a [RunbookStepType],
    ) -> BoxedFuture<'a, Result<Option<ClaimedRunnerJob>, RunnerRuntimeError>> {
        Box::pin(self.send_claim(allowed_origins, step_types))
    }

    #[cfg(any(test, feature = "testkit"))]
    async fn send_claim(
        &self,
        allowed_origins: &[RunnerJobOrigin],
        step_types: &[RunbookStepType],
    ) -> Result<Option<ClaimedRunnerJob>, RunnerRuntimeError> {
        match self.send_claim_for_loop(allowed_origins, step_types).await {
            Ok(job) => Ok(job),
            Err(failure) if failure.non_retryable => {
                tracing::warn!(error = %failure.message, "claim-next-job refused");
                Ok(None)
            }
            Err(failure) => Err(RunnerRuntimeError::Ingest(failure.message)),
        }
    }

    pub(super) async fn send_claim_for_loop(
        &self,
        allowed_origins: &[RunnerJobOrigin],
        step_types: &[RunbookStepType],
    ) -> Result<Option<ClaimedRunnerJob>, ClaimFailure> {
        let url = self.endpoint("/claim-next-job");
        let resp = self
            .http
            .post(url)
            .json(&self.auth_body(json!({
                "allowedOrigins": allowed_origins,
                "stepTypes": step_types,
                "features": RUNNER_ADVERTISED_FEATURES,
            })))
            .send()
            .await
            .map_err(|err| ClaimFailure {
                message: request_failure_text(&err),
                retry_after: None,
                non_retryable: false,
            })?;

        let status = resp.status();
        if !status.is_success() {
            let retry_header = resp
                .headers()
                .get(REQWEST_RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            let detail = body
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let message = match detail {
                Some(detail) => format!(
                    "claim-next-job returned HTTP {} ({detail})",
                    status.as_u16()
                ),
                None => format!("claim-next-job returned HTTP {}", status.as_u16()),
            };
            return Err(ClaimFailure {
                message,
                retry_after: retry_after_from(&body, retry_header.as_deref()),
                non_retryable: !is_retryable_ingest_status(status),
            });
        }
        let body: Value = resp.json().await.unwrap_or_default();
        let Some(job_val) = body.get("job").filter(|v| !v.is_null()) else {
            return Ok(None);
        };
        let job: ClaimedRunnerJob =
            serde_json::from_value(job_val.clone()).map_err(|e| ClaimFailure {
                message: format!("invalid claimed job JSON: {e}"),
                retry_after: None,
                non_retryable: false,
            })?;
        Ok(Some(job))
    }

    /// `POST /runner-ingest/job/{jobId}/heartbeat` with explicit per-call `timeout`
    /// (5s for pre-spawn check; 10s cadence for active lease renewal).
    pub fn heartbeat_job(
        &self,
        job_id: Uuid,
        timeout: Duration,
    ) -> BoxedFuture<'_, Result<JobHeartbeatOutcome, RunnerRuntimeError>> {
        Box::pin(self.send_job_heartbeat(job_id, timeout))
    }

    async fn send_job_heartbeat(
        &self,
        job_id: Uuid,
        timeout: Duration,
    ) -> Result<JobHeartbeatOutcome, RunnerRuntimeError> {
        let url = self.endpoint(&format!("/job/{job_id}/heartbeat"));

        let resp = self
            .http
            .post(url)
            .timeout(timeout)
            .json(&self.auth_body(json!({})))
            .send()
            .await
            .map_err(ingest_error)?;

        // As Node's `AgentClient.jobHeartbeat`: a status worth retrying
        // (5xx, 408, 429) says nothing about the lease; any other refusal
        // means the job is no longer this Runner's.
        if is_retryable_ingest_status(resp.status()) {
            return Err(RunnerRuntimeError::Ingest(format!(
                "job heartbeat returned HTTP {}",
                resp.status().as_u16()
            )));
        }
        if !resp.status().is_success() {
            return Ok(JobHeartbeatOutcome::LeaseLost);
        }
        // As Node's `jobHeartbeat`: an answer that is not JSON renews.
        let body: Value = resp.json().await.unwrap_or_default();
        if body.get("stop").and_then(Value::as_bool) == Some(true) {
            let reason = body
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("OneUptime said to stop this step.")
                .chars()
                .take(500)
                .collect();
            return Ok(JobHeartbeatOutcome::Stop(reason));
        }
        Ok(JobHeartbeatOutcome::Renewed)
    }

    /// `POST /runner-ingest/job/{jobId}/result`, tried up to
    /// `RESULT_SUBMIT_MAX_ATTEMPTS` times as Node's `deliverResult` tries it
    /// (`deliver_job_result`), giving up once the next attempt would fall
    /// after `lease_expires_at`. `Ok(false)`: the server will not take it.
    #[cfg(any(test, feature = "testkit"))]
    pub fn submit_job_result<'a>(
        &'a self,
        job_id: Uuid,
        result: &'a RunnerJobResult,
        lease_expires_at: Option<DateTime<Utc>>,
    ) -> BoxedFuture<'a, Result<bool, RunnerRuntimeError>> {
        Box::pin(self.deliver_job_result(
            job_id,
            result,
            Box::new(move |delay| {
                lease_expires_at.is_none_or(|end| {
                    chrono::Duration::from_std(delay)
                        .ok()
                        .and_then(|delay| Utc::now().checked_add_signed(delay))
                        .is_some_and(|next_attempt| next_attempt < end)
                })
            }),
        ))
    }

    /// Node's `deliverResult` (RunbookExecutor.ts): each failed attempt waits
    /// the backoff, or as long as the server asked (`Retry-After`, or
    /// `retryAfterSeconds` in its answer) plus up to half a second, and the
    /// result is not sent again once `may_retry_after(wait)` says the lease
    /// will not hold that long. A refusal that is not worth retrying counts
    /// as the server not taking the result, as Node's `submitJobResult` does.
    pub(super) async fn deliver_job_result(
        &self,
        job_id: Uuid,
        result: &RunnerJobResult,
        may_retry_after: Box<dyn Fn(Duration) -> bool + Send + Sync + '_>,
    ) -> Result<bool, RunnerRuntimeError> {
        let url = self.endpoint(&format!("/job/{job_id}/result"));
        let payload = self.auth_body(json!({
            "success": result.success,
            "output": result.output,
            "exitCode": result.exit_code,
            "errorMessage": result.error_message,
        }));

        let mut attempt = 0;
        loop {
            attempt += 1;
            let failure = match self.send_job_result(&url, &payload).await {
                Ok(accepted) => return Ok(accepted),
                Err(failure) => failure,
            };
            if attempt >= RESULT_SUBMIT_MAX_ATTEMPTS {
                return Err(RunnerRuntimeError::Ingest(format!(
                    "result submission exhausted {attempt} attempts: {}",
                    failure.message
                )));
            }
            let backoff = result_submit_backoff(
                attempt - 1,
                self.result_base_delay_ms,
                self.result_max_delay_ms,
            );
            let delay =
                failure.retry_after.map_or(backoff, |wait| {
                    backoff.max(wait.saturating_add(Duration::from_millis(
                        rand::thread_rng().gen_range(0..=500),
                    )))
                });
            if !may_retry_after(delay) {
                return Err(RunnerRuntimeError::Ingest(format!(
                    "result submission stopped after attempt {attempt} ({}): the lease on the job ends before another attempt",
                    failure.message
                )));
            }
            tokio::time::sleep(delay).await;
        }
    }

    /// One attempt at delivering a result: whether the server took it, or
    /// why it should be tried again.
    async fn send_job_result(&self, url: &Url, payload: &Value) -> Result<bool, DeliveryFailure> {
        let resp = self
            .http
            .post(url.clone())
            .json(payload)
            .send()
            .await
            .map_err(DeliveryFailure::unanswered)?;
        let status = resp.status();
        if status.is_success() {
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            return Ok(body.get("accepted") != Some(&Value::Bool(false)));
        }
        if !is_retryable_ingest_status(status) {
            return Ok(false);
        }
        let header = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        Err(DeliveryFailure {
            message: format!("HTTP {}", status.as_u16()),
            retry_after: retry_after_from(&body, header.as_deref()),
        })
    }

    /// `POST /runner-ingest/disconnect` on clean shutdown, waiting for its
    /// answer as long as any other request (Node's `AgentClient.disconnect`):
    /// a sign-off nobody answers holds the Runner until its shutdown deadline
    /// forces it out.
    pub fn disconnect(&self) -> BoxedFuture<'_, Result<(), RunnerRuntimeError>> {
        Box::pin(self.send_disconnect())
    }

    async fn send_disconnect(&self) -> Result<(), RunnerRuntimeError> {
        let url = self.endpoint("/disconnect");
        let resp = self
            .http
            .post(url)
            .json(&self.auth_body(json!({})))
            .send()
            .await
            .map_err(ingest_error)?;
        if !resp.status().is_success() {
            return Err(RunnerRuntimeError::Ingest(format!(
                "disconnect returned HTTP {}",
                resp.status().as_u16()
            )));
        }
        Ok(())
    }
}
