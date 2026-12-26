//! OneUptime's own metrics, traces and logs, sent and served by every server role, as each Node
//! App process's `Telemetry.init` and `SelfMonitoringWatcher` sent and served them
//! (`packages/Common/Server/Utils/Telemetry.ts`, `Telemetry/SelfMonitoringExport.ts`,
//! `SelfMonitoring/SelfMonitoringWatcher.ts`, at 9d77202ce4e):
//!
//! - over OTLP/HTTP to `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` (`/v1/metrics`, `/v1/traces` and
//!   `/v1/logs` added), with per-signal headers (`OPENTELEMETRY_EXPORTER_OTLP_HEADERS` over
//!   `OTEL_EXPORTER_OTLP_<SIGNAL>_HEADERS` over `OTEL_EXPORTER_OTLP_HEADERS`, or none when it is
//!   `none`), metrics every `OTEL_METRIC_EXPORT_INTERVAL` (a minute) as running totals or deltas,
//!   logs and traces in batches as `OTEL_BLRP_*` and `OTEL_BSP_*` say, and a final flush on
//!   shutdown;
//! - dynamically to the installation's own Monitor This OneUptime project (`#12833`) when
//!   `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` is unset (even when `DISABLE_TELEMETRY=true`):
//!   watches `"GlobalConfig"."selfMonitoring"` and `"TelemetryIngestionKey"` in PostgreSQL every
//!   minute (and immediately on local toggle), sends delta metrics, traces, and `INFO`+ logs with
//!   `oneuptime.self = true` and `x-oneuptime-self-telemetry: true`, and stops without a restart;
//! - at `/metrics` on `OPENTELEMETRY_PROMETHEUS_PORT`, in Prometheus's text format, as the
//!   server's own port serves it.

use crate::Routes;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_http_kit::MeasuredRequestExt;
use ou_runtime::app_metrics::{health as health_metrics, process};
use ou_runtime::listen::listen;
use ou_runtime::own_telemetry::{
    configure_trace_propagation_hosts, describe_serve_failure,
    describe_signals_exported_without_a_header, describe_unreadable_otlp_headers,
    exports_otlp_signal, mark_as_self_telemetry, otlp_logs_request, otlp_metrics_request,
    otlp_metrics_request_with_attributes, otlp_spans_request, own_telemetry_collector,
    read_bounded_ms, read_otlp_headers, read_prometheus_port, read_trace_sample_ratio,
    resolve_otlp_signal_headers, resolve_trace_propagation_hosts, self_monitoring_change_notify,
    DeltaTemporality, ExportLimits, OtlpResourceAttribute, OtlpSignal, OwnTelemetryCollector,
    SelfMonitoringFailureReporter, SelfMonitoringTarget, TracesSampler,
    DEFAULT_INGEST_TRACES_SAMPLE_RATIO, INGEST_TRACES_SAMPLE_RATIO_SETTING,
    NOTHING_EXPORTED_WITHOUT_A_HEADER, NOT_SERVED_WITH_TELEMETRY_OFF, OTLP_ENDPOINT_SETTING,
    OTLP_HEADERS_SETTING, OWN_TELEMETRY_INTERNAL_TARGET, PROMETHEUS_PORT_SETTING,
    TRACES_SAMPLE_RATIO_SETTING,
};
use ou_runtime::{RuntimeState, ShutdownSignal};
use ou_telemetry::ingestion_keys::KeySecrets;
use sqlx::{PgPool, Row as _};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;
use uuid::Uuid;

/// The instrumentation scope OneUptime's own telemetry is sent under.
const SCOPE: &str = "oneuptime";

/// How often each App process checks `"GlobalConfig"."selfMonitoring"` (`SELF_MONITORING_READ_INTERVAL_IN_MS`).
const SELF_MONITORING_POLL_INTERVAL: Duration = Duration::from_secs(60);

/// Short delay before the first metrics snapshot goes out after Monitor This OneUptime turns on
/// (commit `2d3ed09e9ab`: seconds after a process takes the switch up, not a whole minute later).
const INITIAL_SELF_MONITORING_METRICS_DELAY: Duration = Duration::from_secs(2);

/// Maximum time spent draining pending OTLP logs and spans on shutdown.
const SHUTDOWN_DRAIN_BUDGET: Duration = Duration::from_secs(5);

/// PostgreSQL source polled by [`OwnTelemetry::run`] for Admin Dashboard > Settings > Monitor
/// This OneUptime (`#12833`, matching Node's `SelfMonitoringWatcher`).
#[derive(Clone)]
pub struct SelfMonitoringDbSource {
    pool: PgPool,
    secrets: KeySecrets,
    endpoint: String,
}

impl std::fmt::Debug for SelfMonitoringDbSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelfMonitoringDbSource")
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl SelfMonitoringDbSource {
    /// Creates a self-monitoring DB source pointing at `endpoint` (e.g. `http://127.0.0.1:3002/otlp`).
    pub fn new(pool: PgPool, secrets: KeySecrets, endpoint: impl Into<String>) -> Self {
        Self {
            pool,
            secrets,
            endpoint: endpoint.into().trim().trim_end_matches('/').to_string(),
        }
    }

    /// Creates a self-monitoring DB source using `env`'s encryption secret and internal App OTLP
    /// endpoint (`SERVER_APP_HOSTNAME` + `APP_PORT`, falling back to `127.0.0.1:<listen_port>`).
    pub fn from_env(pool: PgPool, env: &EnvSource, listen_port: u16) -> Self {
        let secrets = KeySecrets::new(
            crate::keys::encryption_secret(env),
            env.previous_encryption_secret(),
        );
        let endpoint = self_monitoring_app_endpoint(env, listen_port);
        Self::new(pool, secrets, endpoint)
    }

    /// Returns the internal OTLP base endpoint (`.../otlp`) this process sends self-monitoring to.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Reads `"GlobalConfig"."selfMonitoring"` and decrypts its active `"TelemetryIngestionKey"`
    /// (`SelfMonitoringSettingsReader.readSendingKey`). Returns `Err` only on a PostgreSQL read
    /// failure so the watcher keeps its previous target and warns once.
    pub async fn load_target(&self) -> Result<Option<SelfMonitoringTarget>, String> {
        let raw_settings: Option<Option<serde_json::Value>> = sqlx::query_scalar(
            r#"SELECT "selfMonitoring"
               FROM "GlobalConfig"
               WHERE "deletedAt" IS NULL
               ORDER BY "createdAt" ASC
               LIMIT 1"#,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| format!("failed to read GlobalConfig.selfMonitoring: {err}"))?;

        let Some(Some(serde_json::Value::Object(obj))) = raw_settings else {
            return Ok(None);
        };
        if obj.get("enabled").and_then(serde_json::Value::as_bool) != Some(true) {
            return Ok(None);
        }
        let Some(key_id) = obj
            .get("telemetryIngestionKeyId")
            .and_then(serde_json::Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
        else {
            return Ok(None);
        };
        let Some(project_id) = obj
            .get("projectId")
            .and_then(serde_json::Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
        else {
            return Ok(None);
        };

        let row = sqlx::query(
            r#"SELECT "secretKey", "isEnabled", "expiresAt"
               FROM "TelemetryIngestionKey"
               WHERE "_id" = $1
                 AND "projectId" = $2
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(key_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| format!("failed to read self-monitoring TelemetryIngestionKey: {err}"))?;

        let Some(row) = row else {
            return Ok(None);
        };
        let is_enabled: bool = row
            .try_get::<Option<bool>, _>("isEnabled")
            .ok()
            .flatten()
            .unwrap_or(true);
        if !is_enabled {
            return Ok(None);
        }
        let expires_at: Option<DateTime<Utc>> = row.try_get("expiresAt").ok().flatten();
        if expires_at.is_some_and(|exp| exp <= Utc::now()) {
            return Ok(None);
        }
        let Some(raw_secret) = row.try_get::<Option<String>, _>("secretKey").ok().flatten() else {
            return Ok(None);
        };
        let Some(ingestion_key) = self
            .secrets
            .reveal(&raw_secret)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        Ok(Some(SelfMonitoringTarget {
            endpoint: self.endpoint.clone(),
            ingestion_key,
        }))
    }
}

/// Resolves the internal OTLP endpoint used by App processes when Monitor This OneUptime is on
/// (`SelfMonitoringWatcher.getAppEndpoint`: `http://${SERVER_APP_HOSTNAME}:${APP_PORT}/otlp`).
pub fn self_monitoring_app_endpoint(env: &EnvSource, listen_port: u16) -> String {
    let port = env
        .get_non_empty("APP_PORT")
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(listen_port);
    let raw_host = env
        .get_non_empty("SERVER_APP_HOSTNAME")
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let trimmed = raw_host
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/');
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("localhost") {
        format!("http://127.0.0.1:{port}/otlp")
    } else if trimmed.contains(':') {
        format!("http://{trimmed}/otlp")
    } else {
        format!("http://{trimmed}:{port}/otlp")
    }
}

/// Resolved destination for one OTLP signal export.
#[derive(Clone)]
struct SignalDestination {
    url: String,
    headers: BTreeMap<String, String>,
    resource: Vec<OtlpResourceAttribute>,
    is_self_monitoring: bool,
    use_delta_metrics: bool,
}

/// What this process sends and serves of its own telemetry, read from its environment.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnTelemetry {
    /// `DISABLE_TELEMETRY`: static OTLP export and Prometheus serving are off.
    /// Dynamic Monitor This OneUptime remains available when no env OTLP endpoint is set.
    pub disabled: bool,
    /// Where metrics are sent (`<endpoint>/v1/metrics`); none when static metrics export is off.
    pub metrics_url: Option<String>,
    /// Where traces are sent (`<endpoint>/v1/traces`); none when static trace export is off.
    pub traces_url: Option<String>,
    /// Where logs are sent (`<endpoint>/v1/logs`); none when static log export is off.
    pub logs_url: Option<String>,
    /// Headers metrics are sent with (kept as `headers` for compatibility).
    pub headers: Vec<(String, String)>,
    /// Headers traces are sent with.
    pub traces_headers: Vec<(String, String)>,
    /// Headers logs are sent with.
    pub logs_headers: Vec<(String, String)>,
    /// How often metrics are sent.
    pub interval: Duration,
    /// The longest sending the metrics may take.
    pub timeout: Duration,
    /// Whether static metrics are sent as deltas rather than running totals.
    pub delta: bool,
    /// Trace sampling ratio for non-ingest requests (`OPENTELEMETRY_TRACES_SAMPLE_RATIO`).
    pub trace_sample_ratio: f64,
    /// Trace sampling ratio for telemetry-ingest requests (`OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO`).
    pub ingest_trace_sample_ratio: f64,
    /// The sampler that decides in place of the two (`OTEL_TRACES_SAMPLER`).
    pub traces_sampler: Option<TracesSampler>,
    /// How logs wait to be sent (`OTEL_BLRP_*`).
    pub log_limits: ExportLimits,
    /// How the spans of traces wait to be sent (`OTEL_BSP_*`).
    pub span_limits: ExportLimits,
    /// Whether dynamic Monitor This OneUptime (`#12833`) is available (true iff no env endpoint).
    pub self_monitoring_available: bool,
    /// Internal hostnames allowed to receive W3C `traceparent` headers.
    pub propagation_hosts: BTreeSet<String>,
    /// Where metrics are served for Prometheus: the host and the port.
    pub prometheus: Option<(String, u16)>,
    /// The resource telemetry is sent as: the service, its version, where it runs.
    pub resource: Vec<(String, String)>,
    /// What to tell the operator at start: a setting that cannot be used, and why.
    pub problems: Vec<String>,
}

impl OwnTelemetry {
    /// Reads it as Node's `Telemetry.init` did, for the service `service_name` listening on
    /// `bind_host`.
    pub fn from_env(env: &EnvSource, bind_host: &str, service_name: &str) -> Self {
        let mut warnings = Vec::new();
        let disabled = env.parse_switch("DISABLE_TELEMETRY", false, false, &mut warnings);
        let traces_sampler = TracesSampler::from_env(env, &mut warnings);
        let mut problems: Vec<String> = warnings.into_iter().map(|w| w.message).collect();

        let prometheus = match read_prometheus_port(env.get(PROMETHEUS_PORT_SETTING)) {
            Ok(Some(_)) if disabled => {
                problems.push(NOT_SERVED_WITH_TELEMETRY_OFF.to_string());
                None
            }
            Ok(port) => port.map(|port| {
                let host = env
                    .get_non_empty("OTEL_EXPORTER_PROMETHEUS_HOST")
                    .unwrap_or_else(|| bind_host.to_string());
                (host, port)
            }),
            Err(problem) => {
                problems.push(problem);
                None
            }
        };

        // OneUptime's own headers win by name over the standard's, and a signal's own over
        // the standard's for every signal (#8884).
        let read = read_otlp_headers(env.get(OTLP_HEADERS_SETTING));
        if let Some(problem) = describe_unreadable_otlp_headers(&read) {
            problems.push(problem);
        }
        let standard_all = env.get("OTEL_EXPORTER_OTLP_HEADERS");
        let traces_map = resolve_otlp_signal_headers(
            &read,
            standard_all,
            env.get("OTEL_EXPORTER_OTLP_TRACES_HEADERS"),
        );
        let metrics_map = resolve_otlp_signal_headers(
            &read,
            standard_all,
            env.get("OTEL_EXPORTER_OTLP_METRICS_HEADERS"),
        );
        let logs_map = resolve_otlp_signal_headers(
            &read,
            standard_all,
            env.get("OTEL_EXPORTER_OTLP_LOGS_HEADERS"),
        );

        let raw_endpoint = env.get_non_empty(OTLP_ENDPOINT_SETTING);
        let self_monitoring_available = raw_endpoint.is_none();

        let (traces_url, metrics_url, logs_url) = match raw_endpoint {
            Some(_) if disabled => (None, None, None),
            Some(endpoint) => {
                let base = endpoint.trim().trim_end_matches('/');
                let has_traces = exports_otlp_signal(&read, &traces_map);
                let has_metrics = exports_otlp_signal(&read, &metrics_map);
                let has_logs = exports_otlp_signal(&read, &logs_map);
                let mut unexported = Vec::new();
                if !has_traces {
                    unexported.push(OtlpSignal::Traces);
                }
                if !has_metrics {
                    unexported.push(OtlpSignal::Metrics);
                }
                if !has_logs {
                    unexported.push(OtlpSignal::Logs);
                }
                if unexported.len() == 3 {
                    problems.push(NOTHING_EXPORTED_WITHOUT_A_HEADER.to_string());
                } else if let Some(msg) = describe_signals_exported_without_a_header(&unexported) {
                    problems.push(msg);
                }
                (
                    has_traces.then(|| format!("{base}/v1/traces")),
                    has_metrics.then(|| format!("{base}/v1/metrics")),
                    has_logs.then(|| format!("{base}/v1/logs")),
                )
            }
            None => (None, None, None),
        };

        let interval = read_bounded_ms(
            env.get("OTEL_METRIC_EXPORT_INTERVAL"),
            60_000,
            1_000,
            600_000,
        );
        let timeout = read_bounded_ms(
            env.get("OTEL_METRIC_EXPORT_TIMEOUT"),
            30_000,
            1_000,
            300_000,
        )
        .min(interval);
        let delta = env
            .get("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE")
            .or_else(|| env.get("OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY"))
            .is_some_and(|preference| preference.trim().eq_ignore_ascii_case("delta"));

        let trace_sample_ratio = read_trace_sample_ratio(env.get(TRACES_SAMPLE_RATIO_SETTING), 1.0);
        let ingest_trace_sample_ratio = read_trace_sample_ratio(
            env.get(INGEST_TRACES_SAMPLE_RATIO_SETTING),
            DEFAULT_INGEST_TRACES_SAMPLE_RATIO,
        );
        let value_of = |name: &str| env.get(name).map(str::to_string);
        let log_limits = ExportLimits::of_logs(&value_of);
        let span_limits = ExportLimits::of_spans(&value_of);
        let propagation_hosts = resolve_trace_propagation_hosts(&value_of);

        Self {
            disabled,
            metrics_url,
            traces_url,
            logs_url,
            headers: metrics_map.into_iter().collect(),
            traces_headers: traces_map.into_iter().collect(),
            logs_headers: logs_map.into_iter().collect(),
            interval,
            timeout,
            delta,
            trace_sample_ratio,
            ingest_trace_sample_ratio,
            traces_sampler,
            log_limits,
            span_limits,
            self_monitoring_available,
            propagation_hosts,
            prometheus,
            resource: resource_of(env, service_name),
            problems,
        }
    }

    /// Says at warn each setting that cannot be used, and why.
    pub fn say_problems(&self) {
        for problem in &self.problems {
            tracing::warn!(target: OWN_TELEMETRY_INTERNAL_TARGET, "{problem}");
        }
    }

    fn resource_attributes(&self) -> Vec<OtlpResourceAttribute> {
        self.resource
            .iter()
            .map(|(k, v)| OtlpResourceAttribute::string(k.clone(), v.clone()))
            .collect()
    }

    fn service_version(&self) -> Option<&str> {
        self.resource
            .iter()
            .find(|(k, _)| k == "service.version")
            .map(|(_, v)| v.as_str())
    }

    fn destination_for(
        &self,
        signal: OtlpSignal,
        self_monitoring: Option<&SelfMonitoringTarget>,
    ) -> Option<SignalDestination> {
        if let Some(target) = self_monitoring {
            return Some(SignalDestination {
                url: target.signal_url(signal),
                headers: target.headers(),
                resource: mark_as_self_telemetry(&self.resource_attributes()),
                is_self_monitoring: true,
                // Self-monitoring always uses delta temporality for monotonic sums/histograms.
                use_delta_metrics: true,
            });
        }
        let (url, headers) = match signal {
            OtlpSignal::Traces => (
                self.traces_url.as_ref()?,
                self.traces_headers.iter().cloned().collect(),
            ),
            OtlpSignal::Metrics => (
                self.metrics_url.as_ref()?,
                self.headers.iter().cloned().collect(),
            ),
            OtlpSignal::Logs => (
                self.logs_url.as_ref()?,
                self.logs_headers.iter().cloned().collect(),
            ),
        };
        Some(SignalDestination {
            url: url.clone(),
            headers,
            resource: self.resource_attributes(),
            is_self_monitoring: false,
            use_delta_metrics: self.delta,
        })
    }

    /// The body of one static metrics send: every metric recorded so far, as deltas through
    /// `delta` when the process sends deltas.
    fn request(&self, delta: &mut DeltaTemporality, now: SystemTime) -> serde_json::Value {
        let resource: Vec<(&str, &str)> = self
            .resource
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let mut request = otlp_metrics_request(&resource, SCOPE, now);
        if self.delta {
            let now_nanos = now
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_nanos())
                .to_string();
            if let Some(metrics) = request.pointer_mut("/resourceMetrics/0/scopeMetrics/0/metrics")
            {
                let recorded = std::mem::take(metrics);
                *metrics = serde_json::Value::Array(
                    delta.deltas(recorded.as_array().cloned().unwrap_or_default(), &now_nanos),
                );
            }
        }
        request
    }

    /// Sends what is recorded once (`PeriodicExportingMetricReader`'s export) to the static env
    /// metrics endpoint.
    pub async fn send_once(
        &self,
        client: &reqwest::Client,
        delta: &mut DeltaTemporality,
    ) -> Result<(), String> {
        let Some(url) = &self.metrics_url else {
            return Ok(());
        };
        let mut request = client
            .post(url)
            .timeout(self.timeout)
            .header(header::CONTENT_TYPE, "application/json");
        for (name, value) in &self.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let answer = request
            .json(&self.request(delta, SystemTime::now()))
            .send_measured()
            .await
            .map_err(|err| format!("OneUptime's own metrics could not be sent: {err}"))?;
        if !answer.status().is_success() {
            return Err(format!(
                "OneUptime's own metrics were refused: {} answered HTTP {}",
                OTLP_ENDPOINT_SETTING,
                answer.status().as_u16()
            ));
        }
        Ok(())
    }

    async fn post_otlp_json(
        client: &reqwest::Client,
        dest: &SignalDestination,
        signal: OtlpSignal,
        timeout: Duration,
        payload: &serde_json::Value,
    ) -> Result<(), String> {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        for (name, value) in &dest.headers {
            if let (Ok(hname), Ok(hval)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                headers.insert(hname, hval);
            }
        }
        let answer = client
            .post(&dest.url)
            .timeout(timeout)
            .headers(headers)
            .json(payload)
            .send()
            .await
            .map_err(|err| {
                format!(
                    "OneUptime's own {} could not be sent: {err}",
                    signal.as_str()
                )
            })?;
        if !answer.status().is_success() {
            return Err(format!(
                "OneUptime's own {} were refused: HTTP {}",
                signal.as_str(),
                answer.status().as_u16()
            ));
        }
        Ok(())
    }

    async fn export_metrics(
        &self,
        client: &reqwest::Client,
        delta: &mut DeltaTemporality,
        self_monitoring: Option<&SelfMonitoringTarget>,
        failure_reporter: &SelfMonitoringFailureReporter,
    ) {
        let Some(dest) = self.destination_for(OtlpSignal::Metrics, self_monitoring) else {
            return;
        };
        let now = SystemTime::now();
        let payload = if dest.use_delta_metrics {
            otlp_metrics_request_with_attributes(
                &dest.resource,
                SCOPE,
                self.service_version(),
                Vec::new(),
                Some(delta),
                now,
            )
        } else {
            otlp_metrics_request_with_attributes(
                &dest.resource,
                SCOPE,
                self.service_version(),
                Vec::new(),
                None,
                now,
            )
        };
        if let Err(err) =
            Self::post_otlp_json(client, &dest, OtlpSignal::Metrics, self.timeout, &payload).await
        {
            report_export_error(&dest, OtlpSignal::Metrics, &err, failure_reporter);
        }
    }

    /// Flushes up to `self.log_limits.max_export_batch_size` queued log records to `/v1/logs`,
    /// recording `otel.sdk.processor.log.processed` (with `error.type="export_failed"` on error).
    pub async fn flush_logs_once(
        &self,
        client: &reqwest::Client,
        collector: &OwnTelemetryCollector,
        self_monitoring: Option<&SelfMonitoringTarget>,
        failure_reporter: &SelfMonitoringFailureReporter,
    ) -> Result<usize, String> {
        let Some(dest) = self.destination_for(OtlpSignal::Logs, self_monitoring) else {
            return Ok(0);
        };
        let records = collector.drain_logs(self.log_limits.max_export_batch_size);
        if records.is_empty() {
            return Ok(0);
        }
        let count = records.len();
        let payload = otlp_logs_request(&dest.resource, SCOPE, self.service_version(), &records);
        match Self::post_otlp_json(
            client,
            &dest,
            OtlpSignal::Logs,
            self.log_limits.export_timeout,
            &payload,
        )
        .await
        {
            Ok(()) => {
                health_metrics::record_log_processed(count, None);
                Ok(count)
            }
            Err(err) => {
                health_metrics::record_log_processed(count, Some("export_failed"));
                report_export_error(&dest, OtlpSignal::Logs, &err, failure_reporter);
                Err(err)
            }
        }
    }

    /// Flushes up to `self.span_limits.max_export_batch_size` queued trace spans to `/v1/traces`.
    pub async fn flush_traces_once(
        &self,
        client: &reqwest::Client,
        collector: &OwnTelemetryCollector,
        self_monitoring: Option<&SelfMonitoringTarget>,
        failure_reporter: &SelfMonitoringFailureReporter,
    ) -> Result<usize, String> {
        let Some(dest) = self.destination_for(OtlpSignal::Traces, self_monitoring) else {
            return Ok(0);
        };
        let spans = collector.drain_spans(self.span_limits.max_export_batch_size);
        if spans.is_empty() {
            return Ok(0);
        }
        let count = spans.len();
        let payload = otlp_spans_request(&dest.resource, SCOPE, self.service_version(), &spans);
        let longest = self.span_limits.export_timeout;
        match Self::post_otlp_json(client, &dest, OtlpSignal::Traces, longest, &payload).await {
            Ok(()) => Ok(count),
            Err(err) => {
                report_export_error(&dest, OtlpSignal::Traces, &err, failure_reporter);
                Err(err)
            }
        }
    }

    async fn flush_all_pending(
        &self,
        client: &reqwest::Client,
        collector: &OwnTelemetryCollector,
        self_monitoring: Option<&SelfMonitoringTarget>,
        failure_reporter: &SelfMonitoringFailureReporter,
    ) {
        let deadline = tokio::time::Instant::now() + SHUTDOWN_DRAIN_BUDGET;
        while collector.pending_logs() > 0 && tokio::time::Instant::now() < deadline {
            match self
                .flush_logs_once(client, collector, self_monitoring, failure_reporter)
                .await
            {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
        while collector.pending_spans() > 0 && tokio::time::Instant::now() < deadline {
            match self
                .flush_traces_once(client, collector, self_monitoring, failure_reporter)
                .await
            {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }

    /// Sends metrics, traces and logs over OTLP (from static env settings or dynamically via
    /// Monitor This OneUptime once `routes` mounts PostgreSQL) and serves Prometheus `/metrics`
    /// until `shutdown`, performing a final flush on exit.
    pub async fn run(
        self,
        runtime: RuntimeState,
        routes: watch::Receiver<Option<Routes>>,
        shutdown: ShutdownSignal,
    ) {
        self.run_with_collector(
            runtime,
            routes,
            shutdown,
            own_telemetry_collector().clone(),
            SELF_MONITORING_POLL_INTERVAL,
            INITIAL_SELF_MONITORING_METRICS_DELAY,
        )
        .await;
    }

    async fn flush_logs_and_traces_once(
        &self,
        client: &reqwest::Client,
        collector: &OwnTelemetryCollector,
        active_self_monitoring: Option<&SelfMonitoringTarget>,
        failure_reporter: &SelfMonitoringFailureReporter,
    ) {
        let _ = self
            .flush_logs_once(client, collector, active_self_monitoring, failure_reporter)
            .await;
        let _ = self
            .flush_traces_once(client, collector, active_self_monitoring, failure_reporter)
            .await;
    }

    async fn poll_self_monitoring_source(
        &self,
        db_source: Option<&SelfMonitoringDbSource>,
        active_self_monitoring: &mut Option<SelfMonitoringTarget>,
        read_failing: &mut bool,
        collector: &OwnTelemetryCollector,
        initial_self_metrics_delay: Duration,
        pending_initial_metrics: &mut Option<tokio::time::Instant>,
    ) {
        let Some(db) = db_source else {
            return;
        };
        if apply_self_monitoring_poll(
            db,
            active_self_monitoring,
            read_failing,
            collector,
            self.trace_sample_ratio,
            self.ingest_trace_sample_ratio,
        )
        .await
        {
            *pending_initial_metrics =
                Some(tokio::time::Instant::now() + initial_self_metrics_delay);
        }
    }

    /// Internal runner parameterized by collector and watcher intervals (used by production `run`
    /// and deterministic integration tests).
    async fn run_with_collector(
        self,
        runtime: RuntimeState,
        mut routes: watch::Receiver<Option<Routes>>,
        shutdown: ShutdownSignal,
        collector: OwnTelemetryCollector,
        poll_interval: Duration,
        initial_self_metrics_delay: Duration,
    ) {
        self.say_problems();
        let _measuring = process::measure();
        configure_trace_propagation_hosts(self.propagation_hosts.clone());
        collector.set_log_queue_capacity(self.log_limits.max_queue_size);
        collector.set_span_queue_size(self.span_limits.max_queue_size);
        collector.set_traces_sampler(self.traces_sampler);

        let has_static_otlp =
            self.metrics_url.is_some() || self.traces_url.is_some() || self.logs_url.is_some();
        if self.logs_url.is_some() || self.traces_url.is_some() {
            collector.configure_with_ingest_ratio(
                self.logs_url.is_some(),
                self.traces_url.is_some(),
                false,
                self.trace_sample_ratio,
                self.ingest_trace_sample_ratio,
            );
        }

        let serving = match &self.prometheus {
            Some((host, port)) => {
                serve_prometheus(host, *port, runtime, routes.clone(), shutdown.clone()).await
            }
            None => None,
        };

        if !has_static_otlp && !self.self_monitoring_available {
            if serving.is_some() {
                shutdown.wait().await;
            }
            if let Some(serving) = serving {
                let _ = serving.await;
            }
            return;
        }

        if let Some(url) = &self.metrics_url {
            tracing::info!(target: OWN_TELEMETRY_INTERNAL_TARGET, %url, "sending OneUptime's own metrics over OTLP");
        }
        if let Some(url) = &self.traces_url {
            tracing::info!(target: OWN_TELEMETRY_INTERNAL_TARGET, %url, "sending OneUptime's own traces over OTLP");
        }
        if let Some(url) = &self.logs_url {
            tracing::info!(target: OWN_TELEMETRY_INTERNAL_TARGET, %url, "sending OneUptime's own logs over OTLP");
        }

        // Trusting what this process trusts, and through no proxy, as Node's OTLP exporter sent.
        let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .no_proxy()
            .build()
            .unwrap_or_default();
        let mut delta = DeltaTemporality::default();
        let failure_reporter = SelfMonitoringFailureReporter::default();

        let mut metric_tick =
            tokio::time::interval_at(tokio::time::Instant::now() + self.interval, self.interval);
        metric_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        let mut logs_tick = tokio::time::interval(self.log_limits.scheduled_delay);
        logs_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        logs_tick.tick().await;

        let mut spans_tick = tokio::time::interval(self.span_limits.scheduled_delay);
        spans_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        spans_tick.tick().await;

        let mut poll_tick = tokio::time::interval(poll_interval);
        poll_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        poll_tick.tick().await;

        let collector_notify = collector.notify_handle();
        let change_notify = self_monitoring_change_notify();

        let mut db_rx: Option<watch::Receiver<Option<SelfMonitoringDbSource>>> = routes
            .borrow()
            .as_ref()
            .map(Routes::subscribe_self_monitoring_db);
        let mut db_source: Option<SelfMonitoringDbSource> =
            db_rx.as_ref().and_then(|rx| rx.borrow().clone());
        let mut active_self_monitoring: Option<SelfMonitoringTarget> = None;
        let mut read_failing = false;
        let mut pending_initial_metrics: Option<tokio::time::Instant> = None;

        // Immediate initial read if DB source is already available at start.
        if self.self_monitoring_available {
            self.poll_self_monitoring_source(
                db_source.as_ref(),
                &mut active_self_monitoring,
                &mut read_failing,
                &collector,
                initial_self_metrics_delay,
                &mut pending_initial_metrics,
            )
            .await;
        }

        let mut stop = Box::pin(shutdown.wait());
        loop {
            let initial_metrics_sleep = async {
                match pending_initial_metrics {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };
            let waiting_for_routes = self.self_monitoring_available && db_rx.is_none();
            let waiting_for_db = self.self_monitoring_available && db_source.is_none();
            let wait_routes = async {
                if waiting_for_routes {
                    let _ = routes.changed().await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            let wait_db = async {
                if waiting_for_db {
                    if let Some(ref mut rx) = db_rx {
                        let _ = rx.changed().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } else {
                    std::future::pending::<()>().await;
                }
            };
            let wait_poll = async {
                if self.self_monitoring_available && db_source.is_some() {
                    poll_tick.tick().await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            let wait_change = async {
                if self.self_monitoring_available && db_source.is_some() {
                    change_notify.notified().await;
                } else {
                    std::future::pending::<()>().await;
                }
            };

            tokio::select! {
                () = &mut stop => {
                    // Final metrics + remaining buffered logs and spans on graceful shutdown.
                    self.export_metrics(
                        &client,
                        &mut delta,
                        active_self_monitoring.as_ref(),
                        &failure_reporter,
                    )
                    .await;
                    self.flush_all_pending(
                        &client,
                        &collector,
                        active_self_monitoring.as_ref(),
                        &failure_reporter,
                    )
                    .await;
                    collector.configure(false, false, false, 1.0);
                    break;
                }
                _ = metric_tick.tick() => {
                    pending_initial_metrics = None;
                    self.export_metrics(
                        &client,
                        &mut delta,
                        active_self_monitoring.as_ref(),
                        &failure_reporter,
                    )
                    .await;
                }
                () = initial_metrics_sleep => {
                    pending_initial_metrics = None;
                    self.export_metrics(
                        &client,
                        &mut delta,
                        active_self_monitoring.as_ref(),
                        &failure_reporter,
                    )
                    .await;
                }
                _ = logs_tick.tick() => {
                    let to = active_self_monitoring.as_ref();
                    // A failure is told and counted there.
                    let _ = self
                        .flush_logs_once(&client, &collector, to, &failure_reporter)
                        .await;
                }
                _ = spans_tick.tick() => {
                    let to = active_self_monitoring.as_ref();
                    let _ = self
                        .flush_traces_once(&client, &collector, to, &failure_reporter)
                        .await;
                }
                () = collector_notify.notified() => {
                    self.flush_logs_and_traces_once(
                        &client,
                        &collector,
                        active_self_monitoring.as_ref(),
                        &failure_reporter,
                    )
                    .await;
                }
                () = wait_routes => {
                    let next_rx = routes
                        .borrow()
                        .as_ref()
                        .map(Routes::subscribe_self_monitoring_db);
                    if let Some(rx) = next_rx {
                        db_source = rx.borrow().clone();
                        db_rx = Some(rx);
                        self.poll_self_monitoring_source(
                            db_source.as_ref(),
                            &mut active_self_monitoring,
                            &mut read_failing,
                            &collector,
                            initial_self_metrics_delay,
                            &mut pending_initial_metrics,
                        )
                        .await;
                    }
                }
                () = wait_db => {
                    if let Some(ref rx) = db_rx {
                        db_source = rx.borrow().clone();
                        self.poll_self_monitoring_source(
                            db_source.as_ref(),
                            &mut active_self_monitoring,
                            &mut read_failing,
                            &collector,
                            initial_self_metrics_delay,
                            &mut pending_initial_metrics,
                        )
                        .await;
                    }
                }
                () = wait_poll => {
                    self.poll_self_monitoring_source(
                        db_source.as_ref(),
                        &mut active_self_monitoring,
                        &mut read_failing,
                        &collector,
                        initial_self_metrics_delay,
                        &mut pending_initial_metrics,
                    )
                    .await;
                }
                () = wait_change => {
                    self.poll_self_monitoring_source(
                        db_source.as_ref(),
                        &mut active_self_monitoring,
                        &mut read_failing,
                        &collector,
                        initial_self_metrics_delay,
                        &mut pending_initial_metrics,
                    )
                    .await;
                }
            }
        }
        if let Some(serving) = serving {
            let _ = serving.await;
        }
    }
}

/// Polls `db` and updates `active` + `collector`. Returns `true` when self-monitoring was just
/// turned on or rotated to a new key/endpoint (so an initial metrics push should run shortly).
async fn apply_self_monitoring_poll(
    db: &SelfMonitoringDbSource,
    active: &mut Option<SelfMonitoringTarget>,
    read_failing: &mut bool,
    collector: &OwnTelemetryCollector,
    trace_sample_ratio: f64,
    ingest_trace_sample_ratio: f64,
) -> bool {
    let next = match db.load_target().await {
        Ok(target) => {
            *read_failing = false;
            target
        }
        Err(err) => {
            if !*read_failing {
                tracing::warn!(
                    target: OWN_TELEMETRY_INTERNAL_TARGET,
                    error = %err,
                    "Could not read whether OneUptime monitors itself (Admin Dashboard > Settings > Monitor This OneUptime): this process goes on as it was, and reads it again every minute."
                );
                *read_failing = true;
            }
            return false;
        }
    };

    if *active == next {
        return false;
    }

    let previous = std::mem::replace(active, next.clone());
    // Self-monitoring always caps logs to INFO+ to prevent DEBUG ingest feedback loops.
    collector.configure_with_ingest_ratio(
        next.is_some(),
        next.is_some(),
        true,
        trace_sample_ratio,
        ingest_trace_sample_ratio,
    );

    match (previous, next) {
        (Some(_), None) => {
            tracing::info!(
                target: OWN_TELEMETRY_INTERNAL_TARGET,
                "OneUptime stopped sending its own metrics, traces and logs to the project \
                 that watches it (Admin Dashboard > Settings > Monitor This OneUptime)."
            );
            false
        }
        (None, Some(target)) => {
            tracing::info!(
                target: OWN_TELEMETRY_INTERNAL_TARGET,
                "OneUptime now sends its own metrics, traces and logs (INFO and above) to the \
                 project that watches it, at {} (Admin Dashboard > Settings > Monitor This OneUptime).",
                target.endpoint
            );
            true
        }
        (Some(_), Some(target)) => {
            tracing::info!(
                target: OWN_TELEMETRY_INTERNAL_TARGET,
                "OneUptime now sends its own metrics, traces and logs to {}, with the \
                 project's current ingestion key.",
                target.endpoint
            );
            true
        }
        (None, None) => false,
    }
}

fn report_export_error(
    dest: &SignalDestination,
    signal: OtlpSignal,
    err: &str,
    failure_reporter: &SelfMonitoringFailureReporter,
) {
    if dest.is_self_monitoring {
        if let Some(line) = failure_reporter.record(signal, err) {
            tracing::warn!(target: OWN_TELEMETRY_INTERNAL_TARGET, "{line}");
        }
    } else {
        tracing::warn!(target: OWN_TELEMETRY_INTERNAL_TARGET, "{err}");
    }
}

/// What Prometheus scrapes: the runtime's metrics and OneUptime's own
/// ([`ou_runtime::app_metrics`]), and the telemetry local-disk WAL writer's when Telemetry is
/// mounted (`#14434`).
async fn render_metrics(runtime: &RuntimeState, routes: Option<&Routes>) -> String {
    let mut body = runtime.render_prometheus_metrics_async().await;
    if let Some(otlp) = routes.and_then(Routes::otlp_service) {
        body.push_str(&otlp.wal_writer.render_prometheus_metrics());
    }
    body
}

/// Serves `/metrics` on `host:port` until `shutdown`, for the installation's own Prometheus:
/// the server's main port, which anybody reaches, never does (#17174). Or says why it cannot,
/// and serves nothing (`createPrometheusMetricReader`).
async fn serve_prometheus(
    host: &str,
    port: u16,
    runtime: RuntimeState,
    routes: watch::Receiver<Option<Routes>>,
    shutdown: ShutdownSignal,
) -> Option<tokio::task::JoinHandle<()>> {
    let listener = match listen(host, port).await {
        Ok(listener) => listener,
        Err(err) => {
            tracing::warn!(
                target: OWN_TELEMETRY_INTERNAL_TARGET,
                "{}",
                describe_serve_failure(port, &err)
            );
            return None;
        }
    };
    let app = Router::new().route(
        "/metrics",
        get(move || {
            let runtime = runtime.clone();
            let routes = routes.borrow().clone();
            async move {
                let body = render_metrics(&runtime, routes.as_ref()).await;
                (
                    [
                        (
                            header::CONTENT_TYPE,
                            HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
                        ),
                        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
                    ],
                    body,
                )
                    .into_response()
            }
        }),
    );
    tracing::info!(
        target: OWN_TELEMETRY_INTERNAL_TARGET,
        %host,
        port,
        "serving OneUptime's own metrics for Prometheus at /metrics"
    );
    Some(tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(shutdown.wait())
            .await;
    }))
}

/// The resource OneUptime's own telemetry is sent as: the service and its version, and the
/// pod it runs in on Kubernetes, else the host (`Telemetry.getResource`,
/// `KubernetesResourceAttributes`: a pod must not look like a host).
fn resource_of(env: &EnvSource, service_name: &str) -> Vec<(String, String)> {
    let mut resource = vec![
        ("service.name".to_string(), service_name.to_string()),
        ("service.version".to_string(), env.app_version()),
    ];
    let pod_name = env.get_non_empty("POD_NAME");
    let in_kubernetes =
        pod_name.is_some() || env.get_non_empty("KUBERNETES_SERVICE_HOST").is_some();
    let hostname = env.get_non_empty("HOSTNAME");
    if in_kubernetes {
        if let Some(pod) = pod_name.or(hostname) {
            resource.push(("k8s.pod.name".to_string(), pod));
        }
        if let Some(namespace) = env.get_non_empty("POD_NAMESPACE") {
            resource.push(("k8s.namespace.name".to_string(), namespace));
        }
    } else if let Some(host) = hostname {
        resource.push(("host.name".to_string(), host));
    }
    resource
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{Method, Request, StatusCode};
    use axum::routing::post;
    use axum::Json;
    use http_body_util::BodyExt as _;
    use ou_admin::certificates::EncryptionSecrets;
    use ou_admin::health_findings::HealthThresholds;
    use ou_admin::{build_admin_router, AdminServices, AdminSettings, AdminState};
    use ou_base_api::{AuthResolver, InMemoryAuthResolver, UserSessionClaims};
    use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_model_hooks::{register_model_hooks, ModelHookDeps};
    use ou_runtime::app_metrics::{health, probe};
    use ou_runtime::own_telemetry::{OtlpLogRecord, OtlpSpanRecord, OtlpSpanStatus};
    use ou_runtime::ShutdownController;
    use ou_security::{
        ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
    };
    use parking_lot::Mutex;
    use serde_json::{json, Value};
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use tower::ServiceExt as _;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A client made as the app makes its own, trusting this process's roots:
    /// ou-http-kit's `app_clients_trust_process_roots` reads tests too.
    fn app_client() -> Result<reqwest::Client, reqwest::Error> {
        ou_http_kit::trusting_process_roots(reqwest::Client::builder()).build()
    }

    fn env(pairs: &[(&str, &str)]) -> EnvSource {
        EnvSource::from_pairs(pairs.iter().copied())
    }

    fn read(pairs: &[(&str, &str)]) -> OwnTelemetry {
        OwnTelemetry::from_env(&env(pairs), "127.0.0.1", "api")
    }

    /// An OTLP collector that keeps each signal's headers and body.
    #[derive(Clone, Default)]
    struct Collector {
        metrics: Arc<Mutex<Vec<(HeaderMap, Value)>>>,
        logs: Arc<Mutex<Vec<(HeaderMap, Value)>>>,
        traces: Arc<Mutex<Vec<(HeaderMap, Value)>>>,
        fail_logs: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Collector {
        async fn serve(&self) -> Result<String, Box<dyn std::error::Error>> {
            let app = Router::new()
                .route(
                    "/otlp/v1/metrics",
                    post(
                        |State(collector): State<Collector>,
                         headers: HeaderMap,
                         Json(body): Json<Value>| async move {
                            collector.metrics.lock().push((headers, body));
                            (StatusCode::OK, Json(json!({})))
                        },
                    ),
                )
                .route(
                    "/otlp/v1/logs",
                    post(
                        |State(collector): State<Collector>,
                         headers: HeaderMap,
                         Json(body): Json<Value>| async move {
                            if collector
                                .fail_logs
                                .load(std::sync::atomic::Ordering::Acquire)
                            {
                                return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
                            }
                            collector.logs.lock().push((headers, body));
                            (StatusCode::OK, Json(json!({})))
                        },
                    ),
                )
                .route(
                    "/otlp/v1/traces",
                    post(
                        |State(collector): State<Collector>,
                         headers: HeaderMap,
                         Json(body): Json<Value>| async move {
                            collector.traces.lock().push((headers, body));
                            (StatusCode::OK, Json(json!({})))
                        },
                    ),
                )
                .with_state(self.clone());
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let address = listener.local_addr()?;
            tokio::spawn(std::future::IntoFuture::into_future(axum::serve(
                listener, app,
            )));
            Ok(format!("http://{address}/otlp/"))
        }

        fn requests(&self) -> Vec<(HeaderMap, Value)> {
            self.metrics.lock().clone()
        }

        fn log_requests(&self) -> Vec<(HeaderMap, Value)> {
            self.logs.lock().clone()
        }

        fn trace_requests(&self) -> Vec<(HeaderMap, Value)> {
            self.traces.lock().clone()
        }
    }

    /// The data points of `name` in `request`.
    fn points_of(request: &Value, name: &str) -> Vec<Value> {
        request["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|metric| metric["name"] == name)
            .flat_map(|metric| {
                ["sum", "histogram", "gauge"]
                    .iter()
                    .filter_map(|kind| metric[*kind]["dataPoints"].as_array().cloned())
                    .flatten()
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn attribute(point: &Value, key: &str) -> Option<String> {
        point["attributes"]
            .as_array()?
            .iter()
            .find(|attribute| attribute["key"] == key)
            .and_then(|attribute| attribute["value"]["stringValue"].as_str())
            .map(str::to_string)
    }

    #[test]
    fn it_sends_to_the_endpoint_with_its_headers_and_only_with_one() {
        let sending = read(&[
            (
                "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
                "https://oneuptime.example.com/otlp/",
            ),
            (
                "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
                "x-oneuptime-token=key;x-b=2",
            ),
            ("OTEL_EXPORTER_OTLP_HEADERS", "x-b=1,x-c=3"),
        ]);
        assert_eq!(
            sending.metrics_url.as_deref(),
            Some("https://oneuptime.example.com/otlp/v1/metrics")
        );
        assert_eq!(
            sending.traces_url.as_deref(),
            Some("https://oneuptime.example.com/otlp/v1/traces")
        );
        assert_eq!(
            sending.logs_url.as_deref(),
            Some("https://oneuptime.example.com/otlp/v1/logs")
        );
        assert!(!sending.self_monitoring_available);
        // OneUptime's own headers win by name over the standard's.
        assert_eq!(
            sending.headers,
            [("x-b", "2"), ("x-c", "3"), ("x-oneuptime-token", "key")]
                .map(|(name, value)| (name.to_string(), value.to_string()))
        );
        assert!(sending.problems.is_empty(), "{:?}", sending.problems);
        assert_eq!(sending.interval, Duration::from_secs(60));
        assert!(!sending.delta);

        // An endpoint and no header sends nothing, and says why.
        let silent = read(&[(
            "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
            "http://collector:4318",
        )]);
        assert_eq!(silent.metrics_url, None);
        assert_eq!(silent.traces_url, None);
        assert_eq!(silent.logs_url, None);
        assert_eq!(silent.problems, [NOTHING_EXPORTED_WITHOUT_A_HEADER]);
        // none sends without one.
        let collector = read(&[
            (
                "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
                "http://collector:4318",
            ),
            ("OPENTELEMETRY_EXPORTER_OTLP_HEADERS", "none"),
            ("OTEL_METRIC_EXPORT_INTERVAL", "15000"),
            ("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE", "Delta"),
            ("OTEL_TRACES_SAMPLER", "always_off"),
        ]);
        assert_eq!(
            collector.traces_sampler.map(TracesSampler::ratio),
            Some(0.0)
        );
        // A sampler OneUptime has not is named, and the two shares decide.
        let unknown = read(&[("OTEL_TRACES_SAMPLER", "xray")]);
        assert_eq!(unknown.traces_sampler, None);
        assert!(
            unknown.problems[0].contains("OTEL_TRACES_SAMPLER"),
            "{:?}",
            unknown.problems
        );
        assert_eq!(
            collector.metrics_url.as_deref(),
            Some("http://collector:4318/v1/metrics")
        );
        assert!(collector.headers.is_empty());
        assert_eq!(collector.interval, Duration::from_secs(15));
        assert!(collector.delta);
        // Nothing set sends nothing, and says nothing, while leaving self-monitoring available.
        let unset = read(&[]);
        assert_eq!((unset.metrics_url, unset.prometheus), (None, None));
        assert!(unset.self_monitoring_available);
        assert!(unset.problems.is_empty());
    }

    #[test]
    fn telemetry_turned_off_sends_and_serves_nothing_and_says_why() {
        let off = read(&[
            ("DISABLE_TELEMETRY", "true"),
            (
                "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
                "http://collector:4318",
            ),
            ("OPENTELEMETRY_EXPORTER_OTLP_HEADERS", "none"),
            ("OPENTELEMETRY_PROMETHEUS_PORT", "9464"),
        ]);
        assert!(off.disabled);
        assert_eq!((off.metrics_url, off.prometheus), (None, None));
        assert!(!off.self_monitoring_available);
        assert_eq!(off.problems, [NOT_SERVED_WITH_TELEMETRY_OFF]);

        // Without an env endpoint, DISABLE_TELEMETRY=true still allows Monitor This OneUptime.
        let disabled_no_env_endpoint = read(&[("DISABLE_TELEMETRY", "true")]);
        assert!(disabled_no_env_endpoint.self_monitoring_available);

        let served = read(&[("OPENTELEMETRY_PROMETHEUS_PORT", "9464")]);
        assert_eq!(served.prometheus, Some(("127.0.0.1".to_string(), 9464)));
        let wrong = read(&[("OPENTELEMETRY_PROMETHEUS_PORT", "metrics")]);
        assert_eq!(wrong.prometheus, None);
        assert!(wrong.problems[0].contains("is not a port from 1 to 65535"));
        // A header OneUptime cannot read is said by its place only.
        let unreadable = read(&[
            (
                "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
                "http://collector:4318",
            ),
            (
                "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
                "x-a=1;a-secret-token",
            ),
        ]);
        assert_eq!(unreadable.problems.len(), 1);
        assert!(!unreadable.problems[0].contains("a-secret-token"));
        assert!(unreadable.metrics_url.is_some());
    }

    #[test]
    fn it_is_sent_as_the_service_and_where_it_runs() {
        let on_a_host = read(&[("HOSTNAME", "server-1"), ("APP_VERSION", "18.9.0")]);
        assert_eq!(
            on_a_host.resource,
            [
                ("service.name", "api"),
                ("service.version", "18.9.0"),
                ("host.name", "server-1"),
            ]
            .map(|(key, value)| (key.to_string(), value.to_string()))
        );
        let in_a_pod = read(&[
            ("HOSTNAME", "oneuptime-app-7d9f8b6c5d-x2k4q"),
            ("KUBERNETES_SERVICE_HOST", "10.0.0.1"),
            ("POD_NAMESPACE", "oneuptime"),
        ]);
        assert!(in_a_pod.resource.contains(&(
            "k8s.pod.name".to_string(),
            "oneuptime-app-7d9f8b6c5d-x2k4q".to_string()
        )));
        assert!(in_a_pod
            .resource
            .contains(&("k8s.namespace.name".to_string(), "oneuptime".to_string())));
        assert!(!in_a_pod.resource.iter().any(|(key, _)| key == "host.name"));
    }

    #[tokio::test]
    async fn the_probe_metrics_reach_the_collector_with_their_attributes() -> TestResult {
        let collector = Collector::default();
        let endpoint = collector.serve().await?;
        let telemetry = read(&[
            ("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", endpoint.as_str()),
            (
                "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
                "x-oneuptime-token=the-key",
            ),
        ]);
        probe::SCHEDULING_REFUSED_COUNT.add(1.0, &[("lane", "work"), ("reason", "queue-full")]);
        let client = app_client()?;
        telemetry
            .send_once(&client, &mut DeltaTemporality::default())
            .await?;

        let requests = collector.requests();
        let (headers, request) = requests.first().ok_or("nothing reached the collector")?;
        assert_eq!(
            headers
                .get("x-oneuptime-token")
                .and_then(|v| v.to_str().ok()),
            Some("the-key")
        );
        assert_eq!(
            request["resourceMetrics"][0]["resource"]["attributes"][0]["value"]["stringValue"],
            "api"
        );
        let refused = points_of(request, "probe.scheduling.refused.count");
        let point = refused
            .iter()
            .find(|point| attribute(point, "reason").as_deref() == Some("queue-full"))
            .ok_or("no queue-full refusal sent")?;
        assert_eq!(attribute(point, "lane").as_deref(), Some("work"));
        assert!(point["asDouble"].as_f64().unwrap_or_default() >= 1.0);
        Ok(())
    }

    #[tokio::test]
    async fn deltas_are_sent_when_asked_for_and_nothing_new_is_not_sent() -> TestResult {
        let collector = Collector::default();
        let endpoint = collector.serve().await?;
        let telemetry = read(&[
            ("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", endpoint.as_str()),
            ("OPENTELEMETRY_EXPORTER_OTLP_HEADERS", "none"),
            ("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE", "delta"),
        ]);
        let reconnects = [("lane", "monitor-tests")];
        let client = app_client()?;
        let mut delta = DeltaTemporality::default();
        probe::SCHEDULING_RECONNECT_COUNT.add(2.0, &reconnects);
        telemetry.send_once(&client, &mut delta).await?;
        probe::SCHEDULING_RECONNECT_COUNT.add(3.0, &reconnects);
        telemetry.send_once(&client, &mut delta).await?;
        telemetry.send_once(&client, &mut delta).await?;

        let sent: Vec<Vec<Value>> = collector
            .requests()
            .iter()
            .map(|(_, request)| points_of(request, "probe.scheduling.reconnect.count"))
            .collect();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0][0]["asDouble"], 2.0);
        assert_eq!(
            sent[1][0]["asDouble"], 3.0,
            "what happened since the last send"
        );
        assert!(sent[2].is_empty(), "nothing new: nothing sent");
        Ok(())
    }

    #[tokio::test]
    async fn logs_and_traces_export_over_otlp_and_record_log_processor_metrics() -> TestResult {
        let mock = Collector::default();
        let endpoint = mock.serve().await?;
        let telemetry = read(&[
            ("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", endpoint.as_str()),
            (
                "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
                "x-oneuptime-token=log-trace-key",
            ),
        ]);
        let collector = OwnTelemetryCollector::new();
        collector.configure(true, true, false, 1.0);
        collector.push_log(OtlpLogRecord {
            time_unix_nano: "1700000000000000000".to_string(),
            severity_number: 9,
            severity_text: "INFO",
            body: "server booted".to_string(),
            attributes: vec![("log.target".to_string(), "ou_app".to_string())],
            trace_id: Some("abcdef0123456789abcdef0123456789".to_string()),
            span_id: Some("0123456789abcdef".to_string()),
        });
        collector.push_span(OtlpSpanRecord {
            trace_id: "abcdef0123456789abcdef0123456789".to_string(),
            span_id: "0123456789abcdef".to_string(),
            parent_span_id: None,
            name: "GET /api/monitor/:id".to_string(),
            kind: 2,
            start_time_unix_nano: "1700000000000000000".to_string(),
            end_time_unix_nano: "1700000000005000000".to_string(),
            attributes: vec![(
                "http.request.method".to_string(),
                ou_runtime::own_telemetry::OtlpAttributeValue::String("GET".to_string()),
            )],
            links: Vec::new(),
            events: Vec::new(),
            status: OtlpSpanStatus::Unset,
        });

        let client = app_client()?;
        let reporter = SelfMonitoringFailureReporter::default();
        let ok_before = health::LOG_PROCESSED.sum_of(&[]);
        let sent_logs = telemetry
            .flush_logs_once(&client, &collector, None, &reporter)
            .await?;
        assert_eq!(sent_logs, 1);
        assert_eq!(health::LOG_PROCESSED.sum_of(&[]), ok_before + 1.0);

        let sent_traces = telemetry
            .flush_traces_once(&client, &collector, None, &reporter)
            .await?;
        assert_eq!(sent_traces, 1);

        let log_reqs = mock.log_requests();
        assert_eq!(log_reqs.len(), 1);
        assert_eq!(
            log_reqs[0]
                .0
                .get("x-oneuptime-token")
                .and_then(|v| v.to_str().ok()),
            Some("log-trace-key")
        );
        assert_eq!(
            log_reqs[0].1["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0]["body"]
                ["stringValue"],
            "server booted"
        );

        let trace_reqs = mock.trace_requests();
        assert_eq!(trace_reqs.len(), 1);
        assert_eq!(
            trace_reqs[0].1["resourceSpans"][0]["scopeSpans"][0]["spans"][0]["name"],
            "GET /api/monitor/:id"
        );

        // Failing OTLP /v1/logs export increments otel.sdk.processor.log.processed{error.type="export_failed"}.
        mock.fail_logs
            .store(true, std::sync::atomic::Ordering::Release);
        collector.push_log(OtlpLogRecord {
            time_unix_nano: "1700000001000000000".to_string(),
            severity_number: 13,
            severity_text: "WARN",
            body: "transient outage".to_string(),
            attributes: Vec::new(),
            trace_id: None,
            span_id: None,
        });
        let fail_before = health::LOG_PROCESSED.sum_of(&[("error.type", "export_failed")]);
        assert!(telemetry
            .flush_logs_once(&client, &collector, None, &reporter)
            .await
            .is_err());
        assert_eq!(
            health::LOG_PROCESSED.sum_of(&[("error.type", "export_failed")]),
            fail_before + 1.0
        );
        Ok(())
    }

    /// OpenTelemetry's settings of a span exporter say how the spans wait, not those of the logs.
    #[tokio::test]
    async fn spans_wait_to_be_sent_as_their_own_settings_say() -> TestResult {
        let mock = Collector::default();
        let endpoint = mock.serve().await?;
        let telemetry = read(&[
            ("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", endpoint.as_str()),
            ("OPENTELEMETRY_EXPORTER_OTLP_HEADERS", "none"),
            ("OTEL_BLRP_SCHEDULE_DELAY", "60000"),
            ("OTEL_BSP_SCHEDULE_DELAY", "100"),
            ("OTEL_BSP_MAX_QUEUE_SIZE", "2048"),
            ("OTEL_BSP_MAX_EXPORT_BATCH_SIZE", "64"),
        ]);
        let collector = OwnTelemetryCollector::new();
        let end_a_span = || {
            collector.push_span(OtlpSpanRecord {
                trace_id: "77777777777777777777777777777777".into(),
                span_id: "8888888888888888".into(),
                parent_span_id: None,
                name: "a job".into(),
                kind: 1,
                start_time_unix_nano: "1700000005000000000".into(),
                end_time_unix_nano: "1700000005001000000".into(),
                attributes: Vec::new(),
                links: Vec::new(),
                events: Vec::new(),
                status: OtlpSpanStatus::Unset,
            });
        };
        let runtime = RuntimeState::new("api", "OneUptime", "18.8.0", "dev");
        let (_routes_tx, routes) = watch::channel(None);
        let shutdown = ShutdownController::new();
        let running = tokio::spawn(telemetry.run_with_collector(
            runtime.clone(),
            routes,
            shutdown.subscribe(),
            collector.clone(),
            SELF_MONITORING_POLL_INTERVAL,
            INITIAL_SELF_MONITORING_METRICS_DELAY,
        ));

        // One alone is sent once it has waited that long.
        end_a_span();
        for _ in 0..2_000 {
            if !mock.trace_requests().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(mock.trace_requests().len(), 1);

        for _ in 0..3_000 {
            end_a_span();
        }
        assert_eq!(collector.pending_spans(), 2_048);
        shutdown.trigger(runtime.gate());
        tokio::time::timeout(Duration::from_secs(20), running).await??;
        let sent = mock.trace_requests();
        assert!(sent.len() > 2, "{}", sent.len());
        for (_, request) in sent {
            let spans = request["resourceSpans"][0]["scopeSpans"][0]["spans"].as_array();
            assert!(spans.is_some_and(|spans| (1..=64).contains(&spans.len())));
        }
        Ok(())
    }

    #[tokio::test]
    async fn monitor_this_oneuptime_switches_on_and_off_dynamically_from_postgres() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let mock = Collector::default();
        let endpoint = mock.serve().await?;
        let endpoint_trimmed = endpoint.trim_end_matches('/').to_string();

        // Seed GlobalConfig + Project + TelemetryIngestionKey (initially disabled).
        let project_id = Uuid::new_v4();
        let key_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug)
               VALUES ($1, 1, 'OneUptime (this instance)', 'oneuptime-self')"#,
        )
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TelemetryIngestionKey" (_id, version, "projectId", name, "secretKey", "isEnabled")
               VALUES ($1, 1, $2, 'Self Monitoring Key', 'self-secret-key-123', true)"#,
        )
        .bind(key_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" (_id, version, "selfMonitoring")
               VALUES ('00000000-0000-0000-0000-000000000000', 1, $1)
               ON CONFLICT (_id) DO UPDATE SET "selfMonitoring" = EXCLUDED."selfMonitoring""#,
        )
        .bind(json!({
            "enabled": false,
            "projectId": project_id.to_string(),
            "telemetryIngestionKeyId": key_id.to_string(),
        }))
        .execute(&pool)
        .await?;

        let source = SelfMonitoringDbSource::new(
            pool.clone(),
            KeySecrets::new("test-secret", None),
            &endpoint_trimmed,
        );
        assert_eq!(source.load_target().await?, None);

        // Toggle Monitor This OneUptime ON in PostgreSQL.
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "selfMonitoring" = $1
               WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
        )
        .bind(json!({
            "enabled": true,
            "projectId": project_id.to_string(),
            "telemetryIngestionKeyId": key_id.to_string(),
        }))
        .execute(&pool)
        .await?;
        let loaded = source
            .load_target()
            .await?
            .ok_or("expected self-monitoring target when enabled")?;
        assert_eq!(loaded.endpoint, endpoint_trimmed);
        assert_eq!(loaded.ingestion_key, "self-secret-key-123");

        // Even with DISABLE_TELEMETRY=true, an app without an env endpoint sends self-monitoring!
        let telemetry = read(&[("DISABLE_TELEMETRY", "true")]);
        assert!(telemetry.self_monitoring_available);
        let collector = OwnTelemetryCollector::new();
        let mut active: Option<SelfMonitoringTarget> = None;
        let mut read_failing = false;
        assert!(
            apply_self_monitoring_poll(
                &source,
                &mut active,
                &mut read_failing,
                &collector,
                1.0,
                0.1
            )
            .await
        );
        assert!(collector.logs_enabled());
        assert!(collector.traces_enabled());
        assert!(
            collector.logs_info_only(),
            "self-monitoring must cap logs at INFO+"
        );

        // Push a log + span and export metrics/logs/traces to the self-monitoring target.
        collector.push_log(OtlpLogRecord {
            time_unix_nano: "1700000002000000000".to_string(),
            severity_number: 9,
            severity_text: "INFO",
            body: "self-monitored log".to_string(),
            attributes: Vec::new(),
            trace_id: None,
            span_id: None,
        });
        collector.push_span(OtlpSpanRecord {
            trace_id: "11111111111111111111111111111111".to_string(),
            span_id: "2222222222222222".to_string(),
            parent_span_id: None,
            name: "GET /api/incident".to_string(),
            kind: 2,
            start_time_unix_nano: "1700000002000000000".to_string(),
            end_time_unix_nano: "1700000002001000000".to_string(),
            attributes: Vec::new(),
            links: Vec::new(),
            events: Vec::new(),
            status: OtlpSpanStatus::Unset,
        });

        let client = app_client()?;
        let mut delta = DeltaTemporality::default();
        let reporter = SelfMonitoringFailureReporter::default();
        telemetry
            .export_metrics(&client, &mut delta, active.as_ref(), &reporter)
            .await;
        assert_eq!(
            telemetry
                .flush_logs_once(&client, &collector, active.as_ref(), &reporter)
                .await?,
            1
        );
        assert_eq!(
            telemetry
                .flush_traces_once(&client, &collector, active.as_ref(), &reporter)
                .await?,
            1
        );

        // Verify x-oneuptime-token, x-oneuptime-self-telemetry: true, and oneuptime.self = true!
        let m_reqs = mock.requests();
        assert_eq!(m_reqs.len(), 1);
        assert_eq!(
            m_reqs[0]
                .0
                .get("x-oneuptime-token")
                .and_then(|v| v.to_str().ok()),
            Some("self-secret-key-123")
        );
        assert_eq!(
            m_reqs[0]
                .0
                .get(ou_runtime::own_telemetry::SELF_TELEMETRY_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("true")
        );
        assert!(m_reqs[0].1["resourceMetrics"][0]["resource"]["attributes"]
            .as_array()
            .is_some_and(|attrs| attrs.iter().any(|a| {
                a["key"] == ou_runtime::own_telemetry::SELF_TELEMETRY_RESOURCE_ATTRIBUTE
                    && a["value"]["boolValue"] == true
            })));
        assert_eq!(mock.log_requests().len(), 1);
        assert_eq!(mock.trace_requests().len(), 1);

        // Toggle OFF -> stops without restart and disables collector.
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "selfMonitoring" = $1
               WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
        )
        .bind(json!({
            "enabled": false,
            "projectId": project_id.to_string(),
            "telemetryIngestionKeyId": key_id.to_string(),
        }))
        .execute(&pool)
        .await?;
        assert!(
            !apply_self_monitoring_poll(
                &source,
                &mut active,
                &mut read_failing,
                &collector,
                1.0,
                0.1
            )
            .await
        );
        assert!(active.is_none());
        assert!(!collector.logs_enabled());
        assert!(!collector.traces_enabled());
        Ok(())
    }

    #[tokio::test]
    async fn the_metrics_are_served_for_prometheus_and_sent_once_more_as_it_stops() -> TestResult {
        let collector = Collector::default();
        let endpoint = collector.serve().await?;
        let port = {
            let free = std::net::TcpListener::bind("127.0.0.1:0")?;
            free.local_addr()?.port()
        };
        let port_setting = port.to_string();
        let telemetry = read(&[
            ("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", endpoint.as_str()),
            ("OPENTELEMETRY_EXPORTER_OTLP_HEADERS", "none"),
            ("OPENTELEMETRY_PROMETHEUS_PORT", port_setting.as_str()),
        ]);
        probe::SCHEDULING_REFUSED_COUNT.add(
            1.0,
            &[("lane", "network-devices"), ("reason", "waited-too-long")],
        );
        let runtime = RuntimeState::new("api", "OneUptime", "18.8.0", "dev");
        let (_routes_tx, routes) = watch::channel(None);
        let shutdown = ShutdownController::new();
        let running = tokio::spawn(telemetry.run(runtime.clone(), routes, shutdown.subscribe()));

        let url = format!("http://127.0.0.1:{port}/metrics");
        let scraper = app_client()?;
        // What it uses of its machine is told once it has run for a moment.
        let of_the_process = process::ALL.map(|metric| metric.name.replace('.', "_"));
        let mut scraped = String::new();
        for _ in 0..200 {
            if let Ok(answer) = scraper.get(&url).send().await {
                scraped = answer.text().await?;
                if of_the_process
                    .iter()
                    .all(|name| scraped.contains(&format!("\n{name}")))
                {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        for name in of_the_process {
            assert!(scraped.contains(&format!("\n{name}")), "{name}: {scraped}");
        }
        assert!(scraped.contains("oneuptime_up{app=\"api\"} 1"), "{scraped}");
        assert!(
            scraped.contains(
                "probe_scheduling_refused_count_total{lane=\"network-devices\",reason=\"waited-too-long\"} 1"
            ),
            "{scraped}"
        );

        // Nothing sent within the minute; the last of it goes as the process stops.
        assert!(collector.requests().is_empty());
        shutdown.trigger(runtime.gate());
        tokio::time::timeout(Duration::from_secs(10), running).await??;
        let requests = collector.requests();
        assert_eq!(requests.len(), 1);
        assert!(!points_of(&requests[0].1, "probe.scheduling.refused.count").is_empty());
        for metric in process::ALL {
            assert!(
                !points_of(&requests[0].1, metric.name).is_empty(),
                "{}",
                metric.name
            );
        }
        // A new client, as no connection it kept open may answer for the server.
        assert!(
            app_client()?.get(&url).send().await.is_err(),
            "it stops serving too"
        );
        Ok(())
    }

    #[tokio::test]
    async fn own_telemetry_covers_endpoint_parsing_self_monitoring_edge_cases_and_dynamic_loop(
    ) -> TestResult {
        crate::test_logged();
        // 1. self_monitoring_app_endpoint variants
        assert_eq!(
            self_monitoring_app_endpoint(&env(&[]), 3002),
            "http://127.0.0.1:3002/otlp"
        );
        assert_eq!(
            self_monitoring_app_endpoint(
                &env(&[("SERVER_APP_HOSTNAME", "localhost"), ("APP_PORT", "4000")]),
                3002
            ),
            "http://127.0.0.1:4000/otlp"
        );
        assert_eq!(
            self_monitoring_app_endpoint(
                &env(&[("SERVER_APP_HOSTNAME", "http://app.internal:8080/")]),
                3002
            ),
            "http://app.internal:8080/otlp"
        );
        assert_eq!(
            self_monitoring_app_endpoint(
                &env(&[
                    ("SERVER_APP_HOSTNAME", "https://app.internal"),
                    ("APP_PORT", "3005")
                ]),
                3002
            ),
            "http://app.internal:3005/otlp"
        );

        // 2. Partial signal headers warning + empty send_once when metrics_url is None
        let partial = read(&[
            (
                "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
                "http://collector:4318",
            ),
            ("OTEL_EXPORTER_OTLP_METRICS_HEADERS", "x-key=1"),
        ]);
        assert!(partial.metrics_url.is_some());
        assert!(partial.traces_url.is_none());
        assert!(!partial.problems.is_empty());

        let no_url = read(&[]);
        let client = app_client()?;
        no_url
            .send_once(&client, &mut DeltaTemporality::default())
            .await?;

        // 3. SelfMonitoringDbSource error path (unreachable PG) + apply_self_monitoring_poll failure
        let bad_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let bad_src = SelfMonitoringDbSource::from_env(bad_pool, &env(&[]), 3002);
        assert_eq!(bad_src.endpoint(), "http://127.0.0.1:3002/otlp");
        assert!(format!("{bad_src:?}").contains("SelfMonitoringDbSource"));
        assert!(bad_src.load_target().await.is_err());

        let collector = OwnTelemetryCollector::new();
        let mut active = None;
        let mut read_failing = false;
        assert!(
            !apply_self_monitoring_poll(
                &bad_src,
                &mut active,
                &mut read_failing,
                &collector,
                1.0,
                0.1
            )
            .await
        );
        assert!(read_failing);
        // Second consecutive error stays quiet
        assert!(
            !apply_self_monitoring_poll(
                &bad_src,
                &mut active,
                &mut read_failing,
                &collector,
                1.0,
                0.1
            )
            .await
        );

        // 4. serve_prometheus bind failure returns None cleanly
        let busy = TcpListener::bind("127.0.0.1:0").await?;
        let busy_port = busy.local_addr()?.port();
        let rt = RuntimeState::new("api", "OneUptime", "1.0.0", "dev");
        let (_tx, rx) = watch::channel(None);
        let sc = ShutdownController::new();
        assert!(serve_prometheus(
            "127.0.0.1",
            busy_port,
            rt.clone(),
            rx.clone(),
            sc.subscribe()
        )
        .await
        .is_none());
        drop(busy);

        // 5. Disabled telemetry with env endpoint exits run_with_collector immediately
        let off = read(&[
            ("DISABLE_TELEMETRY", "true"),
            ("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:1"),
        ]);
        off.run_with_collector(
            rt.clone(),
            rx,
            sc.subscribe(),
            OwnTelemetryCollector::new(),
            Duration::from_millis(50),
            Duration::from_millis(10),
        )
        .await;

        // 6. Dynamic run_with_collector loop with live PG + self-monitoring key rotation + flush_all_pending + error reporting
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let mock = Collector::default();
        let endpoint = mock.serve().await?;
        let ep_trimmed = endpoint.trim_end_matches('/').to_string();
        let project_id = Uuid::new_v4();
        let key_1 = Uuid::new_v4();
        let key_2 = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug)
               VALUES ($1, 1, 'Self Mon 2', 'self-mon-2')"#,
        )
        .bind(project_id)
        .execute(&pool)
        .await?;
        // Disabled key & expired key & active keys
        sqlx::query(
            r#"INSERT INTO "TelemetryIngestionKey" (_id, version, "projectId", name, "secretKey", "isEnabled", "expiresAt")
               VALUES
                 ($1, 1, $3, 'Key 1', 'sec-key-1', true, NULL),
                 ($2, 1, $3, 'Key 2', 'sec-key-2', true, NULL)"#,
        )
        .bind(key_1)
        .bind(key_2)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(r#"UPDATE "GlobalConfig" SET "selfMonitoring" = $1"#)
            .bind(json!({
                "enabled": true,
                "projectId": project_id.to_string(),
                "telemetryIngestionKeyId": key_1.to_string(),
            }))
            .execute(&pool)
            .await?;

        let routes_obj = Routes::default();
        let (routes_tx, routes_rx) = watch::channel(None);
        let dyn_collector = OwnTelemetryCollector::new();
        let dyn_shutdown = ShutdownController::new();
        let dyn_tel = read(&[
            ("OTEL_METRIC_EXPORT_INTERVAL", "1000"),
            ("OTEL_BLRP_SCHEDULE_DELAY", "50"),
        ]);
        let handle = tokio::spawn(dyn_tel.run_with_collector(
            rt.clone(),
            routes_rx,
            dyn_shutdown.subscribe(),
            dyn_collector.clone(),
            Duration::from_millis(80),
            Duration::from_millis(20),
        ));

        // Publish Routes AFTER loop enters select! -> hits wait_routes, then publish DB source ->
        // hits wait_db & initial_metrics_sleep, then push log batch -> hits collector_notify!
        tokio::time::sleep(Duration::from_millis(25)).await;
        let _ = routes_tx.send(Some(routes_obj.clone()));
        tokio::time::sleep(Duration::from_millis(30)).await;
        let db_src = SelfMonitoringDbSource::new(
            pool.clone(),
            KeySecrets::new("test-secret", None),
            &ep_trimmed,
        );
        routes_obj.set_self_monitoring_db(db_src.clone());
        tokio::time::sleep(Duration::from_millis(80)).await;
        for i in 0..100 {
            dyn_collector.push_log(OtlpLogRecord {
                time_unix_nano: format!("1700000002000000{i:03}"),
                severity_number: 9,
                severity_text: "INFO",
                body: format!("batch log {i}"),
                attributes: Vec::new(),
                trace_id: None,
                span_id: None,
            });
        }
        tokio::time::sleep(Duration::from_millis(80)).await;

        // Rotate key and notify change_notify -> hits Some(_) -> Some(target) branch!
        sqlx::query(r#"UPDATE "GlobalConfig" SET "selfMonitoring" = $1"#)
            .bind(json!({
                "enabled": true,
                "projectId": project_id.to_string(),
                "telemetryIngestionKeyId": key_2.to_string(),
            }))
            .execute(&pool)
            .await?;
        self_monitoring_change_notify().notify_waiters();
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Push pending log + span and trigger shutdown to hit flush_all_pending!
        dyn_collector.push_log(OtlpLogRecord {
            time_unix_nano: "1700000003000000000".into(),
            severity_number: 9,
            severity_text: "INFO",
            body: "final log".into(),
            attributes: Vec::new(),
            trace_id: None,
            span_id: None,
        });
        dyn_collector.push_span(OtlpSpanRecord {
            trace_id: "33333333333333333333333333333333".into(),
            span_id: "4444444444444444".into(),
            parent_span_id: None,
            name: "shutdown span".into(),
            kind: 2,
            start_time_unix_nano: "1700000003000000000".into(),
            end_time_unix_nano: "1700000003001000000".into(),
            attributes: Vec::new(),
            links: Vec::new(),
            events: Vec::new(),
            status: OtlpSpanStatus::Unset,
        });
        dyn_shutdown.trigger(rt.gate());
        tokio::time::timeout(Duration::from_secs(5), handle).await??;
        assert!(!mock.requests().is_empty());

        // Also test load_target returning None for disabled key and expired key
        sqlx::query(r#"UPDATE "TelemetryIngestionKey" SET "isEnabled" = false WHERE "_id" = $1"#)
            .bind(key_2)
            .execute(&pool)
            .await?;
        assert_eq!(db_src.load_target().await?, None);
        sqlx::query(
            r#"UPDATE "TelemetryIngestionKey" SET "isEnabled" = true, "expiresAt" = now() - interval '1 hour' WHERE "_id" = $1"#,
        )
        .bind(key_2)
        .execute(&pool)
        .await?;
        assert_eq!(db_src.load_target().await?, None);

        // Test export_metrics & flush_traces_once error reporting on unreachable endpoint
        let fail_tel = read(&[
            ("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:1"),
            ("OPENTELEMETRY_EXPORTER_OTLP_HEADERS", "none"),
        ]);
        let reporter = SelfMonitoringFailureReporter::default();
        assert!(fail_tel
            .send_once(&client, &mut DeltaTemporality::default())
            .await
            .is_err());
        let sm_bad = SelfMonitoringTarget {
            endpoint: "http://127.0.0.1:1/otlp".into(),
            ingestion_key: "k".into(),
        };
        fail_tel
            .export_metrics(
                &client,
                &mut DeltaTemporality::default(),
                Some(&sm_bad),
                &reporter,
            )
            .await;
        fail_tel
            .export_metrics(&client, &mut DeltaTemporality::default(), None, &reporter)
            .await;
        let c2 = OwnTelemetryCollector::new();
        c2.configure(true, true, false, 1.0);
        c2.push_span(OtlpSpanRecord {
            trace_id: "55555555555555555555555555555555".into(),
            span_id: "6666666666666666".into(),
            parent_span_id: None,
            name: "err span".into(),
            kind: 2,
            start_time_unix_nano: "1700000004000000000".into(),
            end_time_unix_nano: "1700000004001000000".into(),
            attributes: Vec::new(),
            links: Vec::new(),
            events: Vec::new(),
            status: OtlpSpanStatus::Unset,
        });
        assert!(fail_tel
            .flush_traces_once(&client, &c2, Some(&sm_bad), &reporter)
            .await
            .is_err());
        Ok(())
    }

    #[tokio::test]
    async fn admin_self_monitoring_enable_provisions_target_loadable_by_own_telemetry() -> TestResult
    {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let master_id = Uuid::new_v4();
        let slug = format!("master-{}", master_id.simple());
        sqlx::query(
            r#"
            INSERT INTO "User" ("_id", "createdAt", "updatedAt", "version", "email", "name", "slug", "isMasterAdmin", "isEmailVerified")
            VALUES ($1, NOW(), NOW(), 1, $2, 'Master Admin', $3, true, true)
            "#,
        )
        .bind(master_id)
        .bind(format!("{slug}@example.test"))
        .bind(&slug)
        .execute(&pool)
        .await?;

        let enc_secret = "r3-own-telemetry-roundtrip-secret";
        let auth = Arc::new(InMemoryAuthResolver::new("own-telemetry-sm-jwt"));
        let token = auth.sign_user_jwt(&UserSessionClaims {
            user_id: master_id.to_string(),
            session_id: Some("sess-sm-e2e".to_string()),
            is_master_admin: true,
            exp: Some((Utc::now() + chrono::Duration::hours(1)).timestamp()),
        })?;

        let rl = Arc::new(InMemoryRateLimitStore::new());
        let cluster_key = Arc::new(ClusterKeyAuthorization::new(
            Some("own-telemetry-cluster-key".to_string()),
            "own-telemetry-signing-key",
            Arc::new(WrongClusterKeyLimit::new(rl)),
            ClientIpResolver::new(1),
        ));
        let mut hooks = PgHookRegistry::default();
        let hook_deps = ModelHookDeps::default().with_postgres(pool.clone());
        register_model_hooks(&mut hooks, &hook_deps)?;
        let config = PgServiceConfig {
            encryption_secret: enc_secret.to_string(),
            hooks,
            ..PgServiceConfig::without_key()
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let records = Arc::new(PgService::new(executor, config));
        let state = AdminState::new(
            pool.clone(),
            AdminSettings {
                host: "localhost".to_string(),
                encryption: EncryptionSecrets::new(enc_secret, None),
            },
            AdminServices {
                cluster_key,
                rate_limit_store: None,
                client_ip: ClientIpResolver::new(1),
                installation_health: None,
            },
        )
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
        .with_pg_installation_health(HealthThresholds::default())
        .with_record_service(records);

        let router = build_admin_router(state);
        let req = Request::builder()
            .method(Method::POST)
            .uri("/api/admin/self-monitoring")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(json!({ "enabled": true }).to_string()))?;
        let resp = router.oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await?.to_bytes();
        let body: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(body["enabled"], true);
        assert!(body["project"]["id"].is_string());
        assert!(body["ingestionKey"]["id"].is_string());

        let db_src = SelfMonitoringDbSource::new(
            pool.clone(),
            KeySecrets::new(enc_secret, None),
            "http://127.0.0.1:3002/otlp",
        );
        let target = db_src
            .load_target()
            .await?
            .ok_or("SelfMonitoringDbSource::load_target must load newly provisioned key")?;
        assert_eq!(target.endpoint, "http://127.0.0.1:3002/otlp");
        assert!(
            Uuid::parse_str(&target.ingestion_key).is_ok(),
            "decrypted self-monitoring key must be a valid UUID, got {}",
            target.ingestion_key
        );

        Ok(())
    }
}
