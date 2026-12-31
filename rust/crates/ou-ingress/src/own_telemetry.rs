//! The ingress's own telemetry: the sidecar's log lines, its certificate
//! jobs' runs and its process's metrics, sent over OTLP as the service
//! `ingress`, as `OPENTELEMETRY_EXPORTER_OTLP_*` and `DISABLE_TELEMETRY` say
//! (`Telemetry.init` in the Node.js sidecar's `Index.ts`). What nginx itself
//! logs stays in the container's log.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ou_config::EnvSource;
use ou_runtime::app_metrics::cron::{record_run, Outcome, Runner};
use ou_runtime::app_metrics::{health, process};
use ou_runtime::own_telemetry::{
    describe_signals_exported_without_a_header, describe_unreadable_otlp_headers,
    exports_otlp_signal, otlp_logs_request, otlp_metrics_request_with_attributes, read_bounded_ms,
    read_k8s_service_account_namespace, read_otlp_headers, resolve_otlp_signal_headers,
    service_resource_attributes, DeltaTemporality, ExportLimits, OtlpLogRecord,
    OtlpResourceAttribute, OtlpSignal, OwnTelemetryCollector, METRIC_EXPORT_INTERVAL_SETTING,
    METRIC_EXPORT_TIMEOUT_SETTING, OTEL_HEADERS_SETTING, OTLP_ENDPOINT_SETTING,
    OTLP_HEADERS_SETTING, OTLP_SIGNALS,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::Value;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};

use crate::{Clock, Env, Log, LogLevel};

/// The service the ingress's telemetry is of.
const SERVICE: &str = "ingress";

/// The OpenTelemetry scope of OneUptime's own telemetry, as the app's.
const SCOPE: &str = "oneuptime";

/// How long the last lines and metrics may take, as the sidecar ends.
const LAST_SENDING: Duration = Duration::from_secs(3);

/// Counts one run of the scheduled job `job`, begun at `began`, by whether it
/// copied, as `BasicCron` counted the Node.js sidecar's.
pub(crate) fn count_run(job: &str, clock: &dyn Clock, began: Instant, copied: bool) {
    let outcome = if copied {
        Outcome::Success
    } else {
        Outcome::Error
    };
    let took = clock.now().saturating_duration_since(began);
    record_run(job, Runner::Timer, outcome, took);
}

/// Where one signal is sent.
struct Destination {
    signal: OtlpSignal,
    url: String,
    headers: HeaderMap,
    timeout: Duration,
    /// Whether the last sending failed, which is said once.
    failing: bool,
}

impl Destination {
    /// Sends `body`: whether it was taken. Says when that begins to fail, and
    /// when it goes through again.
    async fn send(&mut self, client: &reqwest::Client, body: &Value, log: &dyn Log) -> bool {
        let sent = self.post(client, body).await;
        let what = self.signal.as_str();
        match &sent {
            Err(why) if !self.failing => log.say(
                LogLevel::Warn,
                &format!("OneUptime's own {what} could not be sent: {why}."),
            ),
            Ok(()) if self.failing => log.say(
                LogLevel::Info,
                &format!("OneUptime's own {what} are sent again."),
            ),
            _ => {}
        }
        self.failing = sent.is_err();
        sent.is_ok()
    }

    async fn post(&self, client: &reqwest::Client, body: &Value) -> Result<(), String> {
        let answer = client
            .post(&self.url)
            .timeout(self.timeout)
            .headers(self.headers.clone())
            .json(body)
            .send()
            .await
            .map_err(|error| {
                ou_http_kit::unanswered_code(&error)
                    .unwrap_or_else(|| error.without_url().to_string())
            })?;
        if !answer.status().is_success() {
            return Err(format!(
                "{OTLP_ENDPOINT_SETTING} answered HTTP {}",
                answer.status().as_u16()
            ));
        }
        Ok(())
    }
}

/// What the settings have the ingress send, and why it is less than they ask
/// for.
struct Settings {
    logs: Option<Destination>,
    metrics: Option<Destination>,
    resource: Vec<OtlpResourceAttribute>,
    version: String,
    metrics_every: Duration,
    /// Counters and histograms as what is new, not as running totals.
    as_deltas: bool,
    log_limits: ExportLimits,
    problems: Vec<String>,
}

impl Settings {
    /// Reads `env` as the app reads its own: nothing is sent without an
    /// endpoint, without a header, unless the headers are `none`, or while
    /// `DISABLE_TELEMETRY` is true.
    fn from_env(env: &Env) -> Self {
        let set =
            EnvSource::from_pairs(env.iter().map(|(key, value)| (key.clone(), value.clone())));
        let read = |key: &str| set.get(key).map(str::to_string);
        let mut warnings = Vec::new();
        let disabled = set.parse_switch("DISABLE_TELEMETRY", false, false, &mut warnings);
        let mut problems: Vec<String> = warnings
            .into_iter()
            .map(|warning| warning.message)
            .collect();

        let own_headers = read_otlp_headers(set.get(OTLP_HEADERS_SETTING));
        problems.extend(describe_unreadable_otlp_headers(&own_headers));
        let headers_of = |signal: OtlpSignal| {
            resolve_otlp_signal_headers(
                &own_headers,
                set.get(OTEL_HEADERS_SETTING),
                set.get(signal.standard_headers_setting()),
            )
        };
        let endpoint = set
            .get_non_empty(OTLP_ENDPOINT_SETTING)
            .filter(|_| !disabled);
        if endpoint.is_some() {
            let without_a_header: Vec<OtlpSignal> = OTLP_SIGNALS
                .into_iter()
                .filter(|signal| !exports_otlp_signal(&own_headers, &headers_of(*signal)))
                .collect();
            // The ingress has no traces to send.
            if without_a_header != [OtlpSignal::Traces] {
                problems.extend(describe_signals_exported_without_a_header(
                    &without_a_header,
                ));
            }
        }
        let destination = |signal: OtlpSignal, timeout: Duration| {
            let headers = headers_of(signal);
            let endpoint = endpoint
                .as_deref()
                .filter(|_| exports_otlp_signal(&own_headers, &headers))?;
            Some(Destination {
                signal,
                url: format!("{}{}", endpoint.trim_end_matches('/'), signal.path_suffix()),
                headers: header_map(&headers),
                timeout,
                failing: false,
            })
        };

        let metrics_every = read_bounded_ms(
            set.get(METRIC_EXPORT_INTERVAL_SETTING),
            60_000,
            1_000,
            600_000,
        );
        let metrics_timeout = read_bounded_ms(
            set.get(METRIC_EXPORT_TIMEOUT_SETTING),
            30_000,
            1_000,
            300_000,
        )
        .min(metrics_every);
        let log_limits = ExportLimits::of_logs(&read);
        let version = set.app_version();
        Self {
            logs: destination(OtlpSignal::Logs, log_limits.export_timeout),
            metrics: destination(OtlpSignal::Metrics, metrics_timeout),
            resource: service_resource_attributes(
                SERVICE,
                &version,
                set.get("ENVIRONMENT"),
                set.get("HOSTNAME").unwrap_or_default(),
                &read,
                &read_k8s_service_account_namespace,
            ),
            version,
            metrics_every,
            as_deltas: set
                .get("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE")
                .or_else(|| set.get("OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY"))
                .is_some_and(|preference| preference.trim().eq_ignore_ascii_case("delta")),
            log_limits,
            problems,
        }
    }
}

/// `headers`, but for those no request can carry.
fn header_map(headers: &BTreeMap<String, String>) -> HeaderMap {
    headers
        .iter()
        .filter_map(|(name, value)| {
            let name = HeaderName::from_bytes(name.as_bytes()).ok()?;
            Some((name, HeaderValue::from_str(value).ok()?))
        })
        .collect()
}

/// A log whose lines are sent too.
#[derive(Debug)]
struct SentLog {
    log: Arc<dyn Log>,
    collector: OwnTelemetryCollector,
}

impl Log for SentLog {
    fn say(&self, level: LogLevel, message: &str) {
        self.log.say(level, message);
        if self.log.says(level) {
            self.collector
                .push_log(record_of(level, message, SystemTime::now()));
        }
    }

    fn says(&self, level: LogLevel) -> bool {
        self.log.says(level)
    }
}

/// The line `message`, as OpenTelemetry holds it.
fn record_of(level: LogLevel, message: &str, time: SystemTime) -> OtlpLogRecord {
    let (severity_number, severity_text) = match level {
        LogLevel::Debug => (5, "DEBUG"),
        LogLevel::Info => (9, "INFO"),
        LogLevel::Warn => (13, "WARN"),
        LogLevel::Error => (17, "ERROR"),
    };
    OtlpLogRecord {
        time_unix_nano: time
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos())
            .to_string(),
        severity_number,
        severity_text,
        body: message.to_string(),
        attributes: Vec::new(),
        trace_id: None,
        span_id: None,
    }
}

/// The sidecar's log while it runs, and what sends the ingress's telemetry
/// meanwhile.
pub(crate) struct OwnTelemetry {
    log: Arc<dyn Log>,
    sending: Option<(oneshot::Sender<()>, JoinHandle<()>)>,
}

impl OwnTelemetry {
    /// Begins to send what `env` asks for. `log` says why it is less, and
    /// when it cannot be sent.
    pub(crate) fn start(env: &Env, log: Arc<dyn Log>) -> Self {
        let settings = Settings::from_env(env);
        for problem in &settings.problems {
            log.say(LogLevel::Warn, problem);
        }
        if settings.logs.is_none() && settings.metrics.is_none() {
            return Self { log, sending: None };
        }
        // Trusting what this process trusts, and through no proxy, as the app
        // sends its own.
        let client = match ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
        {
            Ok(client) => client,
            Err(error) => {
                log.say(
                    LogLevel::Error,
                    &format!("The ingress sends none of its own telemetry: {error}."),
                );
                return Self { log, sending: None };
            }
        };
        log.say(
            LogLevel::Info,
            &format!("Sending the ingress's own telemetry to {OTLP_ENDPOINT_SETTING}."),
        );
        let collector = OwnTelemetryCollector::new();
        collector.set_log_queue_capacity(settings.log_limits.max_queue_size);
        let sent_too: Arc<dyn Log> = if settings.logs.is_some() {
            Arc::new(SentLog {
                log: Arc::clone(&log),
                collector: collector.clone(),
            })
        } else {
            Arc::clone(&log)
        };
        let sender = Sender {
            settings,
            client,
            collector,
            log,
            last_sent: DeltaTemporality::default(),
        };
        let (stop, stopped) = oneshot::channel();
        Self {
            log: sent_too,
            sending: Some((stop, tokio::spawn(sender.run(stopped)))),
        }
    }

    /// The log the sidecar says its lines in.
    pub(crate) fn log(&self) -> Arc<dyn Log> {
        Arc::clone(&self.log)
    }

    /// Sends what still waits, for [`LAST_SENDING`] at most.
    pub(crate) async fn finish(self) {
        let Some((stop, mut sending)) = self.sending else {
            return;
        };
        let _ = stop.send(());
        if tokio::time::timeout(LAST_SENDING, &mut sending)
            .await
            .is_err()
        {
            sending.abort();
        }
    }
}

/// What sends the ingress's telemetry, for as long as the sidecar runs.
struct Sender {
    settings: Settings,
    client: reqwest::Client,
    collector: OwnTelemetryCollector,
    /// Says what cannot be sent: its lines are not sent themselves.
    log: Arc<dyn Log>,
    last_sent: DeltaTemporality,
}

impl Sender {
    async fn run(mut self, mut stop: oneshot::Receiver<()>) {
        let _measuring = process::measure();
        let every = self.settings.metrics_every;
        let mut metrics_due = tokio::time::interval_at(Instant::now() + every, every);
        metrics_due.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut logs_due = tokio::time::interval(self.settings.log_limits.scheduled_delay);
        logs_due.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let many_lines = self.collector.notify_handle();
        loop {
            tokio::select! {
                _ = &mut stop => break,
                _ = metrics_due.tick() => self.send_metrics().await,
                _ = logs_due.tick() => self.send_logs().await,
                () = many_lines.notified() => self.send_logs().await,
            }
        }
        self.send_logs().await;
        self.send_metrics().await;
    }

    /// Sends every line that waits.
    async fn send_logs(&mut self) {
        let Some(destination) = self.settings.logs.as_mut() else {
            return;
        };
        loop {
            let lines = self
                .collector
                .drain_logs(self.settings.log_limits.max_export_batch_size);
            if lines.is_empty() {
                return;
            }
            let body = otlp_logs_request(
                &self.settings.resource,
                SCOPE,
                Some(&self.settings.version),
                &lines,
            );
            let sent = destination
                .send(&self.client, &body, self.log.as_ref())
                .await;
            health::record_log_processed(lines.len(), (!sent).then_some("export_failed"));
            if !sent {
                return;
            }
        }
    }

    /// Sends every metric this process has recorded.
    async fn send_metrics(&mut self) {
        let Some(destination) = self.settings.metrics.as_mut() else {
            return;
        };
        let body = otlp_metrics_request_with_attributes(
            &self.settings.resource,
            SCOPE,
            Some(&self.settings.version),
            Vec::new(),
            self.settings.as_deltas.then_some(&mut self.last_sent),
            SystemTime::now(),
        );
        destination
            .send(&self.client, &body, self.log.as_ref())
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MemoryLog, ServiceLog};
    use ou_runtime::own_telemetry::NOTHING_EXPORTED_WITHOUT_A_HEADER;

    const ENDPOINT: (&str, &str) = (OTLP_ENDPOINT_SETTING, "https://otlp.example.com/otlp/");
    const HEADERS: (&str, &str) = (OTLP_HEADERS_SETTING, "x-oneuptime-token=an-ingestion-key");

    fn env_of(pairs: &[(&str, &str)]) -> Env {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect()
    }

    /// Where `pairs` have the logs and the metrics sent, and what is said.
    fn sent_to(pairs: &[(&str, &str)]) -> (Option<String>, Option<String>, Vec<String>) {
        let settings = Settings::from_env(&env_of(pairs));
        (
            settings.logs.map(|logs| logs.url),
            settings.metrics.map(|metrics| metrics.url),
            settings.problems,
        )
    }

    #[test]
    fn logs_and_metrics_are_sent_with_an_endpoint_and_a_header_until_the_switch_is_true() {
        let both = (
            Some("https://otlp.example.com/otlp/v1/logs".to_string()),
            Some("https://otlp.example.com/otlp/v1/metrics".to_string()),
            Vec::new(),
        );
        assert_eq!(sent_to(&[ENDPOINT, HEADERS]), both);
        let switched = |switch| sent_to(&[ENDPOINT, HEADERS, ("DISABLE_TELEMETRY", switch)]);
        assert_eq!(switched("false"), both);
        assert_eq!(switched("true"), (None, None, Vec::new()));
        // A collector that asks for no header.
        assert_eq!(sent_to(&[ENDPOINT, (OTLP_HEADERS_SETTING, "none")]), both);
        assert_eq!(sent_to(&[HEADERS]), (None, None, Vec::new()));
        // A header for each of the two, and none for the traces it has not.
        assert_eq!(
            sent_to(&[
                ENDPOINT,
                ("OTEL_EXPORTER_OTLP_LOGS_HEADERS", "api-key=one"),
                ("OTEL_EXPORTER_OTLP_METRICS_HEADERS", "api-key=two"),
            ]),
            both
        );
    }

    #[test]
    fn each_request_carries_the_headers_that_the_settings_name() {
        let settings = Settings::from_env(&env_of(&[ENDPOINT, HEADERS]));
        let sent: Vec<_> = [settings.logs, settings.metrics]
            .into_iter()
            .flatten()
            .map(|destination| destination.headers.get("x-oneuptime-token").cloned())
            .collect();
        let key = Some(HeaderValue::from_static("an-ingestion-key"));
        assert_eq!(sent, [key.clone(), key]);
    }

    #[tokio::test]
    async fn the_log_says_at_the_start_why_nothing_is_sent() {
        for (pairs, says) in [
            (vec![ENDPOINT], NOTHING_EXPORTED_WITHOUT_A_HEADER),
            (
                vec![ENDPOINT, ("OTEL_EXPORTER_OTLP_LOGS_HEADERS", "api-key=one")],
                "OneUptime sends none of its own traces or metrics:",
            ),
            (vec![("DISABLE_TELEMETRY", "no")], "DISABLE_TELEMETRY"),
        ] {
            let log = MemoryLog::new();
            let telemetry = OwnTelemetry::start(&env_of(&pairs), Arc::new(log.clone()));
            let warned = log.at(LogLevel::Warn);
            assert_eq!(warned.len(), 1, "{warned:?}");
            assert!(warned[0].contains(says), "{warned:?}");
            drop(telemetry);
        }
        let log = MemoryLog::new();
        let telemetry = OwnTelemetry::start(&env_of(&[]), Arc::new(log.clone()));
        telemetry.log().say(LogLevel::Info, "Copied.");
        telemetry.finish().await;
        assert_eq!(log.lines(), [(LogLevel::Info, "Copied.".to_string())]);
    }

    #[test]
    fn the_lines_that_the_container_logs_are_sent_and_no_others() {
        let collector = OwnTelemetryCollector::new();
        let log = SentLog {
            log: Arc::new(ServiceLog::from_env(&env_of(&[("LOG_LEVEL", "WARN")]))),
            collector: collector.clone(),
        };
        log.say(LogLevel::Info, "Not said.");
        log.say(LogLevel::Warn, "One.");
        log.say(LogLevel::Error, "Two.");
        let sent: Vec<_> = collector
            .drain_logs(10)
            .into_iter()
            .map(|line| (line.severity_number, line.severity_text, line.body))
            .collect();
        assert_eq!(
            sent,
            [
                (13, "WARN", "One.".to_string()),
                (17, "ERROR", "Two.".to_string())
            ]
        );
    }
}
