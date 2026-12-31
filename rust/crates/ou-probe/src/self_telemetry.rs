//! Probe self-telemetry: OTLP/HTTP export of OneUptime Probe's own traces, metrics, and logs,
//! plus dynamic global-probe self-monitoring from `/alive` answers (`#12833`, `#14225`).
//!
//! Matches Node's `Telemetry.init({ serviceName: "probe", selfMonitoring: true })`,
//! `Utils/ProbeSelfMonitoring.ts`, `Telemetry/SelfMonitoringExport.ts`,
//! and `Telemetry/OtlpExporterHeaders.ts`:
//!
//! - When `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` is set (and `DISABLE_TELEMETRY` is false),
//!   exports traces (`/v1/traces`), metrics (`/v1/metrics`), and logs (`/v1/logs`) as
//!   gzip-compressed OTLP/HTTP JSON with per-signal headers (`OPENTELEMETRY_EXPORTER_OTLP_HEADERS`
//!   over `OTEL_EXPORTER_OTLP_<SIGNAL>_HEADERS` over `OTEL_EXPORTER_OTLP_HEADERS`, or no headers
//!   when `OPENTELEMETRY_EXPORTER_OTLP_HEADERS=none`). The environment endpoint always wins and
//!   dynamic self-monitoring is never activated.
//! - When `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` is unset, dynamic global-probe self-monitoring
//!   is available even when `DISABLE_TELEMETRY=true`: whenever `/alive` returns
//!   `selfMonitoring.ingestionKey`, the probe starts (or rotates) exporting its own metrics (delta
//!   for monotonic counters/histograms), traces, and `INFO`+ logs to `<baseUrl>/otlp` with headers
//!   `x-oneuptime-token` + `x-oneuptime-self-telemetry: true` and resource attribute
//!   `oneuptime.self = true`. When `/alive` omits the key, export stops without a restart.

use crate::config::ProbeConfig;
use chrono::Utc;
use flate2::write::GzEncoder;
use flate2::Compression;
use http::{header, HeaderMap, HeaderName, HeaderValue};
use ou_runtime::own_telemetry::{
    exports_otlp_signal, mark_as_self_telemetry, otlp_logs_request,
    otlp_metrics_request_with_attributes, otlp_spans_request, probe_self_monitoring_endpoint,
    read_self_monitoring_from_answer, DeltaTemporality, OtlpResourceAttribute, OtlpSignal,
    OwnTelemetryCollector, SelfMonitoringFailureReporter, SelfMonitoringTarget, TracesSampler,
    OWN_TELEMETRY_INTERNAL_TARGET,
};
use ou_runtime::{read_process_rss_bytes, ShutdownSignal};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{watch, Mutex as AsyncMutex};

/// Service name reported in OTLP resource attributes (matching `Telemetry.init({ serviceName: "probe" })`).
pub const PROBE_TELEMETRY_SERVICE_NAME: &str = "probe";

#[cfg(test)]
#[path = "self_telemetry_coverage_tests.rs"]
mod coverage_tests;
/// OTLP instrumentation scope name for probe self-telemetry.
pub const PROBE_TELEMETRY_SCOPE: &str = "ou-probe";

const LOG_SPAN_FLUSH_INTERVAL: Duration = Duration::from_secs(2);
const MAX_BATCH_SIZE: usize = 256;
const MAX_SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

/// Outcome of applying a `/alive` answer's `selfMonitoring` payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelfMonitoringChange {
    /// `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` is set in the environment, so dynamic
    /// self-monitoring is never activated.
    IgnoredEnvEndpointWins,
    /// Target did not change from the active self-monitoring state.
    Unchanged,
    /// Self-monitoring started for the first time with this target.
    Started(SelfMonitoringTarget),
    /// Self-monitoring updated its endpoint or ingestion key while already active.
    Updated(SelfMonitoringTarget),
    /// Self-monitoring stopped because `/alive` carried no ingestion key.
    Stopped,
}

/// Static OTLP settings extracted from [`ProbeConfig`].
#[derive(Clone)]
pub struct ProbeSelfTelemetryConfig {
    /// Probe version (`service.version`).
    pub probe_version: String,
    /// Base OneUptime URL used to derive `<base>/otlp` for dynamic self-monitoring.
    pub oneuptime_base_url: String,
    /// Whether `DISABLE_TELEMETRY=true` was set.
    pub disable_telemetry: bool,
    /// Configured `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` (trimmed, no trailing `/`).
    pub otlp_endpoint: Option<String>,
    /// Resolved headers for `/v1/traces`.
    pub traces_headers: BTreeMap<String, String>,
    /// Resolved headers for `/v1/metrics`.
    pub metrics_headers: BTreeMap<String, String>,
    /// Resolved headers for `/v1/logs`.
    pub logs_headers: BTreeMap<String, String>,
    /// Whether env-configured trace export is active.
    pub export_traces: bool,
    /// Whether env-configured metric export is active.
    pub export_metrics: bool,
    /// Whether env-configured log export is active.
    pub export_logs: bool,
    /// Whether dynamic `/alive` self-monitoring is allowed (true iff no env OTLP endpoint).
    pub self_monitoring_available: bool,
    /// Periodic metrics export interval (`OTEL_METRIC_EXPORT_INTERVAL`, default 60s).
    pub metric_export_interval: Duration,
    /// Per-request export timeout (`OTEL_METRIC_EXPORT_TIMEOUT`, default 30s, <= interval).
    pub export_timeout: Duration,
    /// Whether env metrics export uses delta temporality.
    pub delta_metrics: bool,
    /// Trace sampling ratio (`OPENTELEMETRY_TRACES_SAMPLE_RATIO`, default 1.0).
    pub trace_sample_ratio: f64,
    /// The sampler that decides in its place (`OTEL_TRACES_SAMPLER`).
    pub traces_sampler: Option<TracesSampler>,
    /// Base resource attributes (service + Kubernetes/host identity).
    pub resource: Vec<OtlpResourceAttribute>,
}

impl std::fmt::Debug for ProbeSelfTelemetryConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeSelfTelemetryConfig")
            .field("probe_version", &self.probe_version)
            .field("oneuptime_base_url", &self.oneuptime_base_url)
            .field("disable_telemetry", &self.disable_telemetry)
            .field("otlp_endpoint", &self.otlp_endpoint)
            .field("export_traces", &self.export_traces)
            .field("export_metrics", &self.export_metrics)
            .field("export_logs", &self.export_logs)
            .field("self_monitoring_available", &self.self_monitoring_available)
            .field("metric_export_interval", &self.metric_export_interval)
            .field("export_timeout", &self.export_timeout)
            .field("delta_metrics", &self.delta_metrics)
            .field("trace_sample_ratio", &self.trace_sample_ratio)
            .field("traces_sampler", &self.traces_sampler)
            .finish_non_exhaustive()
    }
}

impl ProbeSelfTelemetryConfig {
    /// Derives self-telemetry settings from a parsed [`ProbeConfig`].
    pub fn from_probe_config(config: &ProbeConfig) -> Self {
        let has_endpoint = config.otlp_endpoint.is_some();
        let env_active = !config.disable_telemetry && has_endpoint;
        let own = ou_runtime::own_telemetry::OtlpHeaders {
            headers: config.otlp_headers.clone(),
            written: config.otlp_headers.len(),
            unreadable: Vec::new(),
            without_headers: config.otlp_without_headers,
        };
        let export_traces = env_active && exports_otlp_signal(&own, &config.otlp_traces_headers);
        let export_metrics = env_active && exports_otlp_signal(&own, &config.otlp_metrics_headers);
        let export_logs = env_active && exports_otlp_signal(&own, &config.otlp_logs_headers);
        let delta_metrics = config
            .otlp_metrics_temporality
            .as_deref()
            .is_some_and(|pref| pref.trim().eq_ignore_ascii_case("delta"));

        Self {
            probe_version: config.probe_version.clone(),
            oneuptime_base_url: config.oneuptime_base_url.clone(),
            disable_telemetry: config.disable_telemetry,
            otlp_endpoint: config.otlp_endpoint.clone(),
            traces_headers: config.otlp_traces_headers.clone(),
            metrics_headers: config.otlp_metrics_headers.clone(),
            logs_headers: config.otlp_logs_headers.clone(),
            export_traces,
            export_metrics,
            export_logs,
            // Env endpoint always wins; without one, global-probe self-monitoring is available
            // even when DISABLE_TELEMETRY=true (#12833).
            self_monitoring_available: !has_endpoint,
            metric_export_interval: Duration::from_millis(config.otlp_metric_export_interval_ms),
            export_timeout: Duration::from_millis(config.otlp_metric_export_timeout_ms),
            delta_metrics,
            trace_sample_ratio: config.otlp_traces_sample_ratio.unwrap_or(1.0),
            traces_sampler: config.otlp_traces_sampler,
            resource: config.telemetry_resource.clone(),
        }
    }

    fn env_signal_url(&self, signal: OtlpSignal) -> Option<String> {
        let endpoint = self.otlp_endpoint.as_deref()?.trim().trim_end_matches('/');
        if endpoint.is_empty() {
            return None;
        }
        let suffix = signal.path_suffix();
        if endpoint.ends_with(suffix) {
            Some(endpoint.to_string())
        } else {
            Some(format!("{endpoint}{suffix}"))
        }
    }
}

/// Active destination resolved for one OTLP signal export.
#[derive(Clone)]
struct SignalDestination {
    url: String,
    headers: BTreeMap<String, String>,
    resource: Vec<OtlpResourceAttribute>,
    is_self_monitoring: bool,
    use_delta_metrics: bool,
}

type QueueSizeReader = Arc<dyn Fn() -> usize + Send + Sync>;

/// Manages probe self-telemetry (OTLP traces, metrics, and logs) for both env-configured
/// OTLP endpoints and dynamic `/alive`-driven global-probe self-monitoring.
#[derive(Clone)]
pub struct ProbeSelfTelemetry {
    config: ProbeSelfTelemetryConfig,
    collector: OwnTelemetryCollector,
    http: reqwest::Client,
    self_monitoring_state: Arc<Mutex<Option<SelfMonitoringTarget>>>,
    self_monitoring_tx: watch::Sender<Option<SelfMonitoringTarget>>,
    failure_reporter: Arc<SelfMonitoringFailureReporter>,
    delta: Arc<AsyncMutex<DeltaTemporality>>,
    started_at: Instant,
    batcher_queue_size: QueueSizeReader,
    log_span_flush_interval: Duration,
}

impl std::fmt::Debug for ProbeSelfTelemetry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeSelfTelemetry")
            .field("config", &self.config)
            .field(
                "self_monitoring_active",
                &self.active_self_monitoring_target().is_some(),
            )
            .finish_non_exhaustive()
    }
}

impl ProbeSelfTelemetry {
    /// Creates a new probe self-telemetry controller from `probe_config`.
    pub fn new(
        probe_config: &ProbeConfig,
        started_at: Instant,
        batcher_queue_size: QueueSizeReader,
    ) -> Result<Self, String> {
        let config = ProbeSelfTelemetryConfig::from_probe_config(probe_config);
        let http = probe_config
            .client_for_oneuptime()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(config.export_timeout)
            .build()
            .map_err(|err| format!("failed to build probe OTLP HTTP client: {err}"))?;
        let collector = OwnTelemetryCollector::new();
        collector.set_traces_sampler(config.traces_sampler);
        if config.export_logs || config.export_traces {
            collector.configure(
                config.export_logs,
                config.export_traces,
                false,
                config.trace_sample_ratio,
            );
        }
        let (self_monitoring_tx, _) = watch::channel(None);
        Ok(Self {
            config,
            collector,
            http,
            self_monitoring_state: Arc::new(Mutex::new(None)),
            self_monitoring_tx,
            failure_reporter: Arc::new(SelfMonitoringFailureReporter::default()),
            delta: Arc::new(AsyncMutex::new(DeltaTemporality::default())),
            started_at,
            batcher_queue_size,
            log_span_flush_interval: LOG_SPAN_FLUSH_INTERVAL,
        })
    }

    /// Overrides the periodic log/span flush interval (for fast tests).
    #[cfg(test)]
    pub fn with_flush_intervals(
        mut self,
        metric_interval: Duration,
        log_span_interval: Duration,
    ) -> Self {
        self.config.metric_export_interval = metric_interval;
        self.log_span_flush_interval = log_span_interval;
        self
    }

    /// Returns the static telemetry configuration.
    #[cfg(any(test, feature = "testkit"))]
    pub fn config(&self) -> &ProbeSelfTelemetryConfig {
        &self.config
    }

    /// Returns the shared tracing log/span collector.
    pub fn collector(&self) -> &OwnTelemetryCollector {
        &self.collector
    }

    /// Returns the active dynamic self-monitoring target, if currently turned on.
    pub fn active_self_monitoring_target(&self) -> Option<SelfMonitoringTarget> {
        self.self_monitoring_state.lock().clone()
    }

    /// Applies the `selfMonitoring` field of a `/alive` response (`ProbeSelfMonitoring.applyAliveAnswer`).
    /// Never blocks the heartbeat and never panics.
    pub fn apply_alive_answer(&self, answer: &Value) -> SelfMonitoringChange {
        if !self.config.self_monitoring_available {
            return SelfMonitoringChange::IgnoredEnvEndpointWins;
        }
        let next =
            read_self_monitoring_from_answer(answer).map(|ingestion_key| SelfMonitoringTarget {
                endpoint: probe_self_monitoring_endpoint(&self.config.oneuptime_base_url),
                ingestion_key,
            });
        let previous = {
            let mut guard = self.self_monitoring_state.lock();
            if *guard == next {
                return SelfMonitoringChange::Unchanged;
            }
            let prev = guard.clone();
            *guard = next.clone();
            prev
        };

        // Self-monitoring always caps logs to INFO+ to prevent DEBUG ingest feedback loops.
        self.collector.configure(
            next.is_some(),
            next.is_some(),
            true,
            self.config.trace_sample_ratio,
        );
        let _ = self.self_monitoring_tx.send(next.clone());

        match (previous, next) {
            (Some(_), None) => {
                tracing::info!(
                    target: OWN_TELEMETRY_INTERNAL_TARGET,
                    "OneUptime stopped sending its own metrics, traces and logs to the project \
                     that watches it (Admin Dashboard > Settings > Monitor This OneUptime)."
                );
                SelfMonitoringChange::Stopped
            }
            (None, Some(target)) => {
                tracing::info!(
                    target: OWN_TELEMETRY_INTERNAL_TARGET,
                    "OneUptime now sends its own metrics, traces and logs (INFO and above) to the \
                     project that watches it, at {} (Admin Dashboard > Settings > Monitor This OneUptime).",
                    target.endpoint
                );
                SelfMonitoringChange::Started(target)
            }
            (Some(_), Some(target)) => {
                tracing::info!(
                    target: OWN_TELEMETRY_INTERNAL_TARGET,
                    "OneUptime now sends its own metrics, traces and logs to {}, with the \
                     project's current ingestion key.",
                    target.endpoint
                );
                SelfMonitoringChange::Updated(target)
            }
            (None, None) => SelfMonitoringChange::Unchanged,
        }
    }

    fn destination_for(&self, signal: OtlpSignal) -> Option<SignalDestination> {
        if let Some(ref target) = *self.self_monitoring_state.lock() {
            return Some(SignalDestination {
                url: target.signal_url(signal),
                headers: target.headers(),
                resource: mark_as_self_telemetry(&self.config.resource),
                is_self_monitoring: true,
                // Self-monitoring always uses delta temporality for monotonic sums/histograms
                // (`selectSelfMonitoringTemporality` in SelfMonitoringExport.ts).
                use_delta_metrics: true,
            });
        }
        let enabled = match signal {
            OtlpSignal::Traces => self.config.export_traces,
            OtlpSignal::Metrics => self.config.export_metrics,
            OtlpSignal::Logs => self.config.export_logs,
        };
        if !enabled {
            return None;
        }
        let url = self.config.env_signal_url(signal)?;
        let headers = match signal {
            OtlpSignal::Traces => self.config.traces_headers.clone(),
            OtlpSignal::Metrics => self.config.metrics_headers.clone(),
            OtlpSignal::Logs => self.config.logs_headers.clone(),
        };
        Some(SignalDestination {
            url,
            headers,
            resource: self.config.resource.clone(),
            is_self_monitoring: false,
            use_delta_metrics: self.config.delta_metrics,
        })
    }

    async fn post_gzipped_otlp(
        &self,
        dest: &SignalDestination,
        signal: OtlpSignal,
        payload: &Value,
    ) -> Result<(), String> {
        let json_bytes = serde_json::to_vec(payload)
            .map_err(|err| format!("failed to serialize OTLP {}: {err}", signal.as_str()))?;
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(&json_bytes)
            .map_err(|err| format!("failed to gzip OTLP {}: {err}", signal.as_str()))?;
        let compressed = encoder
            .finish()
            .map_err(|err| format!("failed to finish gzip OTLP {}: {err}", signal.as_str()))?;

        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        for (name, value) in &dest.headers {
            if let (Ok(hname), Ok(hval)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                headers.insert(hname, hval);
            }
        }

        let resp = self
            .http
            .post(&dest.url)
            .timeout(self.config.export_timeout)
            .headers(headers)
            .body(compressed)
            .send()
            .await
            .map_err(|err| err.to_string())?;
        if !resp.status().is_success() {
            return Err(format!(
                "OTLP {} endpoint answered HTTP {}",
                signal.as_str(),
                resp.status().as_u16()
            ));
        }
        Ok(())
    }

    fn report_export_error(&self, dest: &SignalDestination, signal: OtlpSignal, err: &str) {
        if dest.is_self_monitoring {
            if let Some(line) = self.failure_reporter.record(signal, err) {
                tracing::warn!(target: OWN_TELEMETRY_INTERNAL_TARGET, "{line}");
            }
        } else {
            tracing::debug!(
                target: OWN_TELEMETRY_INTERNAL_TARGET,
                signal = signal.as_str(),
                error = %err,
                "probe OTLP export failed"
            );
        }
    }

    /// Exports one OTLP metrics snapshot if either env OTLP or dynamic self-monitoring is active.
    pub async fn export_metrics_once(&self) -> Result<bool, String> {
        let Some(dest) = self.destination_for(OtlpSignal::Metrics) else {
            return Ok(false);
        };
        let now = SystemTime::now();
        let now_nanos = Utc::now().timestamp_nanos_opt().unwrap_or(0).to_string();
        let rss_bytes = read_process_rss_bytes();
        let uptime_seconds = self.started_at.elapsed().as_secs_f64();
        let batcher_queue_size = (self.batcher_queue_size)();
        let extra = vec![
            json!({
                "name": "oneuptime.probe.up",
                "gauge": { "dataPoints": [{ "timeUnixNano": now_nanos, "asInt": "1" }] }
            }),
            json!({
                "name": "oneuptime.probe.uptime_seconds",
                "gauge": { "dataPoints": [{ "timeUnixNano": now_nanos, "asDouble": uptime_seconds }] }
            }),
            json!({
                "name": "oneuptime.probe.process_rss_bytes",
                "gauge": { "dataPoints": [{ "timeUnixNano": now_nanos, "asInt": rss_bytes.to_string() }] }
            }),
            json!({
                "name": "oneuptime.probe.monitor_batcher_queue_size",
                "gauge": { "dataPoints": [{ "timeUnixNano": now_nanos, "asInt": batcher_queue_size.to_string() }] }
            }),
        ];
        let payload = if dest.use_delta_metrics {
            let mut delta = self.delta.lock().await;
            otlp_metrics_request_with_attributes(
                &dest.resource,
                PROBE_TELEMETRY_SCOPE,
                Some(&self.config.probe_version),
                extra,
                Some(&mut delta),
                now,
            )
        } else {
            otlp_metrics_request_with_attributes(
                &dest.resource,
                PROBE_TELEMETRY_SCOPE,
                Some(&self.config.probe_version),
                extra,
                None,
                now,
            )
        };
        if let Err(err) = self
            .post_gzipped_otlp(&dest, OtlpSignal::Metrics, &payload)
            .await
        {
            self.report_export_error(&dest, OtlpSignal::Metrics, &err);
            return Err(err);
        }
        Ok(true)
    }

    /// Flushes up to `MAX_BATCH_SIZE` queued log records to `/v1/logs` when active.
    pub async fn flush_logs_once(&self) -> Result<usize, String> {
        let Some(dest) = self.destination_for(OtlpSignal::Logs) else {
            return Ok(0);
        };
        let records = self.collector.drain_logs(MAX_BATCH_SIZE);
        if records.is_empty() {
            return Ok(0);
        }
        let count = records.len();
        let payload = otlp_logs_request(
            &dest.resource,
            PROBE_TELEMETRY_SCOPE,
            Some(&self.config.probe_version),
            &records,
        );
        if let Err(err) = self
            .post_gzipped_otlp(&dest, OtlpSignal::Logs, &payload)
            .await
        {
            self.report_export_error(&dest, OtlpSignal::Logs, &err);
            return Err(err);
        }
        Ok(count)
    }

    /// Flushes up to `MAX_BATCH_SIZE` queued trace spans to `/v1/traces` when active.
    pub async fn flush_traces_once(&self) -> Result<usize, String> {
        let Some(dest) = self.destination_for(OtlpSignal::Traces) else {
            return Ok(0);
        };
        let spans = self.collector.drain_spans(MAX_BATCH_SIZE);
        if spans.is_empty() {
            return Ok(0);
        }
        let count = spans.len();
        let payload = otlp_spans_request(
            &dest.resource,
            PROBE_TELEMETRY_SCOPE,
            Some(&self.config.probe_version),
            &spans,
        );
        if let Err(err) = self
            .post_gzipped_otlp(&dest, OtlpSignal::Traces, &payload)
            .await
        {
            self.report_export_error(&dest, OtlpSignal::Traces, &err);
            return Err(err);
        }
        Ok(count)
    }

    /// Flushes all currently buffered logs and traces (draining batches until empty).
    pub async fn flush_pending_logs_and_traces(&self) {
        while self.collector.pending_logs() > 0 {
            match self.flush_logs_once().await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
        while self.collector.pending_spans() > 0 {
            match self.flush_traces_once().await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }

    /// Runs the background OTLP export loop (metrics on `metric_export_interval`, logs & spans
    /// on `log_span_flush_interval` or batch wakeup) until `shutdown`, performing a final bounded
    /// flush on exit.
    pub async fn run(self, shutdown: ShutdownSignal) {
        let has_any_static =
            self.config.export_metrics || self.config.export_logs || self.config.export_traces;
        if !has_any_static && !self.config.self_monitoring_available {
            shutdown.wait().await;
            return;
        }

        let mut metric_tick = tokio::time::interval_at(
            tokio::time::Instant::now() + self.config.metric_export_interval,
            self.config.metric_export_interval,
        );
        metric_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        let mut flush_tick = tokio::time::interval(self.log_span_flush_interval);
        flush_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        flush_tick.tick().await;

        let notify = self.collector.notify_handle();
        let mut target_rx = self.self_monitoring_tx.subscribe();
        let mut stop = Box::pin(shutdown.wait());

        loop {
            tokio::select! {
                () = &mut stop => {
                    let flush_limit = self.config.export_timeout.min(MAX_SHUTDOWN_FLUSH_TIMEOUT);
                    let _ = tokio::time::timeout(flush_limit, async {
                        self.flush_pending_logs_and_traces().await;
                        let _ = self.export_metrics_once().await;
                    }).await;
                    break;
                }
                _ = metric_tick.tick() => {
                    let _ = self.export_metrics_once().await;
                }
                _ = flush_tick.tick() => {
                    self.flush_pending_logs_and_traces().await;
                }
                () = notify.notified() => {
                    self.flush_pending_logs_and_traces().await;
                }
                changed = target_rx.changed() => {
                    if changed.is_ok() {
                        // Reset delta baseline whenever self-monitoring turns on or rotates target.
                        *self.delta.lock().await = DeltaTemporality::default();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::serve;
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use flate2::read::GzDecoder;
    use ou_config::EnvSource;
    use ou_runtime::app_metrics::process;
    use ou_runtime::ShutdownController;
    use std::io::Read as _;
    use tracing::Dispatch;

    impl ProbeSelfTelemetry {
        /// Returns `true` when dynamic `/alive`-driven self-monitoring can be turned on.
        fn is_self_monitoring_available(&self) -> bool {
            self.config.self_monitoring_available
        }
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[derive(Clone, Default)]
    struct MockOtlpCollector {
        traces: Arc<Mutex<Vec<(HeaderMap, Value)>>>,
        metrics: Arc<Mutex<Vec<(HeaderMap, Value)>>>,
        logs: Arc<Mutex<Vec<(HeaderMap, Value)>>>,
    }

    fn decode_otlp_body(headers: &HeaderMap, body: &Bytes) -> Result<Value, String> {
        let is_gzip = headers
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("gzip"));
        let raw = if is_gzip {
            let mut decoder = GzDecoder::new(body.as_ref());
            let mut out = Vec::new();
            decoder.read_to_end(&mut out).map_err(|e| e.to_string())?;
            out
        } else {
            body.to_vec()
        };
        serde_json::from_slice(&raw).map_err(|e| e.to_string())
    }

    impl MockOtlpCollector {
        async fn serve_under(&self, prefix: &str) -> Result<String, Box<dyn std::error::Error>> {
            let p = prefix.trim_end_matches('/');
            let app =
                Router::new()
                    .route(
                        &format!("{p}/v1/traces"),
                        post(
                            |State(c): State<MockOtlpCollector>,
                             headers: HeaderMap,
                             body: Bytes| async move {
                                match decode_otlp_body(&headers, &body) {
                                    Ok(val) => {
                                        c.traces.lock().push((headers, val));
                                        StatusCode::OK
                                    }
                                    Err(_) => StatusCode::BAD_REQUEST,
                                }
                            },
                        ),
                    )
                    .route(
                        &format!("{p}/v1/metrics"),
                        post(
                            |State(c): State<MockOtlpCollector>,
                             headers: HeaderMap,
                             body: Bytes| async move {
                                match decode_otlp_body(&headers, &body) {
                                    Ok(val) => {
                                        c.metrics.lock().push((headers, val));
                                        StatusCode::OK
                                    }
                                    Err(_) => StatusCode::BAD_REQUEST,
                                }
                            },
                        ),
                    )
                    .route(
                        &format!("{p}/v1/logs"),
                        post(
                            |State(c): State<MockOtlpCollector>,
                             headers: HeaderMap,
                             body: Bytes| async move {
                                match decode_otlp_body(&headers, &body) {
                                    Ok(val) => {
                                        c.logs.lock().push((headers, val));
                                        StatusCode::OK
                                    }
                                    Err(_) => StatusCode::BAD_REQUEST,
                                }
                            },
                        ),
                    )
                    .with_state(self.clone());
            let addr = serve(app).await?;
            Ok(format!("http://{addr}"))
        }
    }

    fn probe_cfg(pairs: &[(&str, &str)]) -> Result<ProbeConfig, Box<dyn std::error::Error>> {
        let mut base = vec![
            ("ONEUPTIME_URL", "https://oneuptime.example.com"),
            ("PROBE_ID", "probe-self-tel"),
            ("PROBE_KEY", "a-strong-random-probe-key-12345"),
        ];
        base.extend_from_slice(pairs);
        let env = EnvSource::from_pairs(base);
        Ok(ProbeConfig::from_env(&env, None)?)
    }

    #[tokio::test]
    async fn env_otlp_exports_gzipped_traces_metrics_and_logs_and_ignores_alive_self_monitoring(
    ) -> TestResult {
        let collector = MockOtlpCollector::default();
        let base_addr = collector.serve_under("/otlp").await?;
        let endpoint = format!("{base_addr}/otlp/");
        let cfg = probe_cfg(&[
            ("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", endpoint.as_str()),
            (
                "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
                "x-oneuptime-token=env-key==;x-custom=hello",
            ),
            ("OTEL_EXPORTER_OTLP_LOGS_HEADERS", "x-logs-only=yes"),
            ("HOSTNAME", "probe-host-1"),
        ])?;

        let telemetry = ProbeSelfTelemetry::new(&cfg, Instant::now(), Arc::new(|| 7))?;
        assert!(!telemetry.is_self_monitoring_available());
        // Env endpoint wins over /alive selfMonitoring.
        assert_eq!(
            telemetry.apply_alive_answer(&json!({
                "selfMonitoring": { "ingestionKey": "ignored-key" }
            })),
            SelfMonitoringChange::IgnoredEnvEndpointWins
        );

        let sub = telemetry.collector().tee_subscriber(Dispatch::none());
        tracing::subscriber::with_default(sub, || {
            let span = tracing::info_span!("probe.check.test", target = "example.com");
            let _g = span.entered();
            tracing::debug!("debug allowed for env OTLP");
            tracing::info!("info line for env OTLP");
        });

        assert_eq!(telemetry.flush_traces_once().await?, 1);
        assert_eq!(telemetry.flush_logs_once().await?, 2);
        ou_runtime::app_metrics::probe::MONITOR_CHECK_COUNT
            .add(1.0, &[("monitor.type", "Ping"), ("outcome", "online")]);
        ou_runtime::app_metrics::probe::INGEST_QUEUE_SIZE.observe(|| vec![(0.0, Vec::new())]);
        assert!(telemetry.export_metrics_once().await?);

        let traces = collector.traces.lock().clone();
        assert_eq!(traces.len(), 1);
        assert_eq!(
            traces[0]
                .0
                .get("content-encoding")
                .and_then(|v| v.to_str().ok()),
            Some("gzip")
        );
        assert_eq!(
            traces[0]
                .0
                .get("x-oneuptime-token")
                .and_then(|v| v.to_str().ok()),
            Some("env-key==")
        );
        assert_eq!(
            traces[0].0.get("x-custom").and_then(|v| v.to_str().ok()),
            Some("hello")
        );
        assert!(traces[0].0.get("x-oneuptime-self-telemetry").is_none());
        assert_eq!(
            traces[0].1["resourceSpans"][0]["scopeSpans"][0]["spans"][0]["name"],
            "probe.check.test"
        );

        let logs = collector.logs.lock().clone();
        assert_eq!(logs.len(), 1);
        assert_eq!(
            logs[0].0.get("x-logs-only").and_then(|v| v.to_str().ok()),
            Some("yes")
        );
        assert_eq!(
            logs[0].1["resourceLogs"][0]["scopeLogs"][0]["logRecords"]
                .as_array()
                .map(Vec::len),
            Some(2)
        );

        let metrics = collector.metrics.lock().clone();
        assert_eq!(metrics.len(), 1);
        let metric_list = metrics[0].1["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            metric_list[3]["name"],
            "oneuptime.probe.monitor_batcher_queue_size"
        );
        assert_eq!(metric_list[3]["gauge"]["dataPoints"][0]["asInt"], "7");
        // With them those the probe recorded, and those it reads now.
        let named = |name: &str| {
            metric_list
                .iter()
                .find(|metric| metric["name"] == name)
                .cloned()
                .unwrap_or_default()
        };
        let checks = named("probe.monitor.check.count");
        assert_eq!(checks["sum"]["isMonotonic"], true);
        assert!(checks["sum"]["dataPoints"][0]["asDouble"]
            .as_f64()
            .is_some_and(|count| count >= 1.0));
        assert_eq!(
            named("probe.ingest.queue.size")["gauge"]["dataPoints"][0]["asDouble"],
            0.0
        );
        Ok(())
    }

    #[tokio::test]
    async fn disable_telemetry_stops_env_export_but_allows_dynamic_global_probe_self_monitoring(
    ) -> TestResult {
        // 1. DISABLE_TELEMETRY=true with env endpoint sends nothing at all.
        let collector = MockOtlpCollector::default();
        let base_addr = collector.serve_under("/otlp").await?;
        let env_endpoint = format!("{base_addr}/otlp");
        let disabled_env_cfg = probe_cfg(&[
            ("DISABLE_TELEMETRY", "true"),
            (
                "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
                env_endpoint.as_str(),
            ),
            ("OPENTELEMETRY_EXPORTER_OTLP_HEADERS", "none"),
        ])?;
        let disabled_env_tel =
            ProbeSelfTelemetry::new(&disabled_env_cfg, Instant::now(), Arc::new(|| 0))?;
        assert!(!disabled_env_tel.export_metrics_once().await?);
        assert_eq!(disabled_env_tel.flush_logs_once().await?, 0);
        assert_eq!(disabled_env_tel.flush_traces_once().await?, 0);
        assert!(!disabled_env_tel.is_self_monitoring_available());

        // 2. DISABLE_TELEMETRY=true WITHOUT env endpoint still supports /alive selfMonitoring (#12833).
        let base_with_ingest = format!("{base_addr}/probe-ingest");
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", base_with_ingest.as_str()),
            ("PROBE_ID", "probe-global-self"),
            ("PROBE_KEY", "a-strong-random-probe-key-12345"),
            ("REGISTER_PROBE_KEY", "a-strong-random-register-key-12345"),
            ("DISABLE_TELEMETRY", "true"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let telemetry = ProbeSelfTelemetry::new(&cfg, Instant::now(), Arc::new(|| 2))?;
        assert!(telemetry.is_self_monitoring_available());
        // Before /alive enables it, nothing exports.
        assert!(!telemetry.export_metrics_once().await?);

        // /alive turns self-monitoring ON -> derives <base>/otlp, sends x-oneuptime-token +
        // x-oneuptime-self-telemetry: true, marks oneuptime.self = true, caps logs at INFO+.
        let started = telemetry.apply_alive_answer(&json!({
            "selfMonitoring": { "ingestionKey": "watch-key-1" }
        }));
        assert!(matches!(started, SelfMonitoringChange::Started(_)));
        assert_eq!(
            telemetry.apply_alive_answer(&json!({
                "selfMonitoring": { "ingestionKey": "watch-key-1" }
            })),
            SelfMonitoringChange::Unchanged
        );

        let sub = telemetry.collector().tee_subscriber(Dispatch::none());
        tracing::subscriber::with_default(sub.clone(), || {
            let span = tracing::info_span!("probe.self.mon.span");
            let _g = span.entered();
            tracing::debug!("dropped debug in self-monitoring");
            tracing::info!("kept info in self-monitoring");
        });

        assert_eq!(telemetry.flush_logs_once().await?, 1);
        assert_eq!(telemetry.flush_traces_once().await?, 1);
        assert!(telemetry.export_metrics_once().await?);

        {
            let logs = collector.logs.lock();
            assert_eq!(logs.len(), 1);
            assert_eq!(
                logs[0]
                    .0
                    .get("x-oneuptime-token")
                    .and_then(|v| v.to_str().ok()),
                Some("watch-key-1")
            );
            assert_eq!(
                logs[0]
                    .0
                    .get("x-oneuptime-self-telemetry")
                    .and_then(|v| v.to_str().ok()),
                Some("true")
            );
            let res_attrs = logs[0].1["resourceLogs"][0]["resource"]["attributes"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            assert!(res_attrs.contains(&json!({
                "key": "oneuptime.self",
                "value": { "boolValue": true }
            })));
            let records = logs[0].1["resourceLogs"][0]["scopeLogs"][0]["logRecords"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            assert_eq!(records.len(), 1);
            assert_eq!(
                records[0]["body"]["stringValue"],
                "kept info in self-monitoring"
            );
        }

        // Key rotation updates token without restart.
        let updated = telemetry.apply_alive_answer(&json!({
            "selfMonitoring": { "ingestionKey": "watch-key-2" }
        }));
        assert!(matches!(updated, SelfMonitoringChange::Updated(_)));
        assert!(telemetry.export_metrics_once().await?);
        assert_eq!(
            collector
                .metrics
                .lock()
                .last()
                .and_then(|(h, _)| h.get("x-oneuptime-token"))
                .and_then(|v| v.to_str().ok()),
            Some("watch-key-2")
        );

        // /alive without selfMonitoring stops export immediately without restart.
        assert_eq!(
            telemetry.apply_alive_answer(&json!({ "pendingWork": {} })),
            SelfMonitoringChange::Stopped
        );
        assert!(!telemetry.export_metrics_once().await?);
        assert_eq!(telemetry.flush_logs_once().await?, 0);
        assert_eq!(telemetry.flush_traces_once().await?, 0);
        Ok(())
    }

    #[tokio::test]
    async fn endpoint_without_headers_sends_nothing_while_none_sends_without_headers() -> TestResult
    {
        let collector = MockOtlpCollector::default();
        let base_addr = collector.serve_under("/otlp").await?;
        let endpoint = format!("{base_addr}/otlp");

        let no_hdr_cfg = probe_cfg(&[("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", endpoint.as_str())])?;
        let no_hdr_tel = ProbeSelfTelemetry::new(&no_hdr_cfg, Instant::now(), Arc::new(|| 0))?;
        assert!(!no_hdr_tel.export_metrics_once().await?);
        assert!(collector.metrics.lock().is_empty());

        let explicit_none_cfg = probe_cfg(&[
            ("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", endpoint.as_str()),
            ("OPENTELEMETRY_EXPORTER_OTLP_HEADERS", "none"),
        ])?;
        let explicit_none_tel =
            ProbeSelfTelemetry::new(&explicit_none_cfg, Instant::now(), Arc::new(|| 1))?;
        assert!(explicit_none_tel.export_metrics_once().await?);
        assert_eq!(collector.metrics.lock().len(), 1);
        assert!(collector.metrics.lock()[0]
            .0
            .get("x-oneuptime-token")
            .is_none());
        Ok(())
    }

    #[tokio::test]
    async fn shutdown_flushes_pending_logs_traces_and_final_metrics() -> TestResult {
        let collector = MockOtlpCollector::default();
        let base_addr = collector.serve_under("/otlp").await?;
        let endpoint = format!("{base_addr}/otlp");
        let cfg = probe_cfg(&[
            ("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", endpoint.as_str()),
            ("OPENTELEMETRY_EXPORTER_OTLP_HEADERS", "none"),
        ])?;
        let telemetry = ProbeSelfTelemetry::new(&cfg, Instant::now(), Arc::new(|| 4))?
            .with_flush_intervals(Duration::from_secs(3600), Duration::from_secs(3600));
        let sub = telemetry.collector().tee_subscriber(Dispatch::none());
        tracing::subscriber::with_default(sub, || {
            let _g = tracing::info_span!("probe.shutdown.span").entered();
            tracing::info!("final log before shutdown");
        });

        let _measuring = process::measure();
        for _ in 0..200 {
            if ou_runtime::app_metrics::prometheus_text().contains("eventloop_lag") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let shutdown = ShutdownController::new();
        let gate = ou_runtime::StartupGate::new("OneUptime", "ready");
        let runner = tokio::spawn(telemetry.run(shutdown.subscribe()));
        shutdown.trigger(&gate);
        tokio::time::timeout(Duration::from_secs(5), runner).await??;

        assert_eq!(collector.logs.lock().len(), 1);
        assert_eq!(collector.traces.lock().len(), 1);
        assert_eq!(collector.metrics.lock().len(), 1);
        let sent = collector.metrics.lock()[0].1.to_string();
        for metric in process::ALL {
            let name = format!("\"{}\"", metric.name);
            assert!(sent.contains(&name), "{name}: {sent}");
        }
        Ok(())
    }
}
