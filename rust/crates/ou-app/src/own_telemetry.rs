//! OneUptime's own metrics, sent and served by every server role, as each Node App process's
//! `Telemetry.init` sent and served them (`packages/Common/Server/Utils/Telemetry.ts`, at
//! 9d77202ce4e):
//!
//! - over OTLP/HTTP to `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` (`/v1/metrics` added), with the
//!   headers of `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` - or none, when it is `none` - every
//!   `OTEL_METRIC_EXPORT_INTERVAL` (a minute), as running totals or, with
//!   `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE=delta`, as what happened since the
//!   last send; once more as the process stops;
//! - at `/metrics` on `OPENTELEMETRY_PROMETHEUS_PORT`, in Prometheus's text format, as the
//!   server's own port serves it.
//!
//! `DISABLE_TELEMETRY` turns both off. What is sent is what [`ou_runtime::app_metrics`]
//! records; the Monitor OneUptime page lists which of its tables this release records.

use crate::Routes;
use axum::http::{header, HeaderValue};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use ou_config::EnvSource;
use ou_http_kit::MeasuredRequestExt;
use ou_runtime::own_telemetry::{
    describe_serve_failure, describe_unreadable_otlp_headers, otlp_metrics_request,
    read_bounded_ms, read_otlp_headers, read_prometheus_port, read_standard_otlp_headers,
    DeltaTemporality, NOTHING_EXPORTED_WITHOUT_A_HEADER, NOT_SERVED_WITH_TELEMETRY_OFF,
    OTLP_ENDPOINT_SETTING, OTLP_HEADERS_SETTING, PROMETHEUS_PORT_SETTING,
};
use ou_runtime::{RuntimeState, ShutdownSignal};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::sync::watch;

/// The instrumentation scope OneUptime's own metrics are sent under.
const SCOPE: &str = "oneuptime";

/// What this process sends and serves of its own metrics, read from its environment.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnTelemetry {
    /// `DISABLE_TELEMETRY`: nothing is sent or served.
    pub disabled: bool,
    /// Where the metrics are sent (`<endpoint>/v1/metrics`); none when nothing is.
    pub metrics_url: Option<String>,
    /// The headers they are sent with.
    pub headers: Vec<(String, String)>,
    /// How often they are sent.
    pub interval: Duration,
    /// The longest one send may take.
    pub timeout: Duration,
    /// Whether they are sent as deltas rather than running totals.
    pub delta: bool,
    /// Where they are served for Prometheus: the host and the port.
    pub prometheus: Option<(String, u16)>,
    /// The resource they are sent as: the service, its version, where it runs.
    pub resource: Vec<(String, String)>,
    /// What to tell the operator at start: a setting that cannot be used, and why.
    pub problems: Vec<String>,
}

impl OwnTelemetry {
    /// Reads it as Node's `Telemetry.init` did, for the service `service_name` listening on
    /// `bind_host`.
    pub fn from_env(env: &EnvSource, bind_host: &str, service_name: &str) -> Self {
        let mut warnings = Vec::new();
        let disabled = env.parse_switch("DISABLE_TELEMETRY", false, true, &mut warnings);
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
        let mut headers = read_standard_otlp_headers(env.get("OTEL_EXPORTER_OTLP_HEADERS"));
        headers.extend(read_standard_otlp_headers(
            env.get("OTEL_EXPORTER_OTLP_METRICS_HEADERS"),
        ));
        let sends_without_headers = read.without_headers;
        if let Some(problem) = describe_unreadable_otlp_headers(&read) {
            problems.push(problem);
        }
        headers.extend(read.headers);
        let metrics_url = match env.get_non_empty(OTLP_ENDPOINT_SETTING) {
            Some(_) if disabled => None,
            Some(endpoint) if sends_without_headers || !headers.is_empty() => Some(format!(
                "{}/v1/metrics",
                endpoint.trim().trim_end_matches('/')
            )),
            Some(_) => {
                problems.push(NOTHING_EXPORTED_WITHOUT_A_HEADER.to_string());
                None
            }
            None => None,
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
            .is_some_and(|preference| preference.trim().eq_ignore_ascii_case("delta"));

        Self {
            disabled,
            metrics_url,
            headers: headers.into_iter().collect(),
            interval,
            timeout,
            delta,
            prometheus,
            resource: resource_of(env, service_name),
            problems,
        }
    }

    /// Says at warn each setting that cannot be used, and why.
    pub fn say_problems(&self) {
        for problem in &self.problems {
            tracing::warn!("{problem}");
        }
    }

    /// The body of one send: every metric recorded so far, as deltas through `delta` when
    /// the process sends deltas.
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

    /// Sends what is recorded once (`PeriodicExportingMetricReader`'s export).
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

    /// Sends the metrics every interval, and once more as the process stops, until
    /// `shutdown`; and serves them for Prometheus meanwhile. What `runtime` and the routes
    /// `routes` hold once composed are what is served.
    pub async fn run(
        self,
        runtime: RuntimeState,
        routes: watch::Receiver<Option<Routes>>,
        shutdown: ShutdownSignal,
    ) {
        self.say_problems();
        let serving = match &self.prometheus {
            Some((host, port)) => {
                serve_prometheus(host, *port, runtime, routes, shutdown.clone()).await
            }
            None => None,
        };
        if let Some(url) = &self.metrics_url {
            tracing::info!(%url, "sending OneUptime's own metrics over OTLP");
            // Trusting what this process trusts, and through no proxy, as Node's OTLP
            // exporter sent.
            let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
                .no_proxy()
                .build()
                .unwrap_or_default();
            let mut delta = DeltaTemporality::default();
            let mut tick = tokio::time::interval_at(
                tokio::time::Instant::now() + self.interval,
                self.interval,
            );
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut stop = Box::pin(shutdown.wait());
            loop {
                tokio::select! {
                    () = &mut stop => {
                        // The last of it, as Node's shutdown flushed its metrics.
                        if let Err(err) = self.send_once(&client, &mut delta).await {
                            tracing::warn!("{err}");
                        }
                        break;
                    }
                    _ = tick.tick() => {
                        if let Err(err) = self.send_once(&client, &mut delta).await {
                            tracing::warn!("{err}");
                        }
                    }
                }
            }
        } else if serving.is_some() {
            shutdown.wait().await;
        }
        if let Some(serving) = serving {
            let _ = serving.await;
        }
    }
}

/// Serves `/metrics` on `host:port` until `shutdown`, as the server's own port serves it; or
/// says why it cannot, and serves nothing (`createPrometheusMetricReader`).
async fn serve_prometheus(
    host: &str,
    port: u16,
    runtime: RuntimeState,
    routes: watch::Receiver<Option<Routes>>,
    shutdown: ShutdownSignal,
) -> Option<tokio::task::JoinHandle<()>> {
    let listener = match TcpListener::bind((host, port)).await {
        Ok(listener) => listener,
        Err(err) => {
            tracing::warn!("{}", describe_serve_failure(port, &err));
            return None;
        }
    };
    let app = Router::new().route(
        "/metrics",
        get(move || {
            let runtime = runtime.clone();
            let routes = routes.borrow().clone();
            async move {
                let body = crate::render_metrics(&runtime, routes.as_ref()).await;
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
    tracing::info!(%host, port, "serving OneUptime's own metrics for Prometheus at /metrics");
    Some(tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(shutdown.wait())
            .await;
    }))
}

/// The resource OneUptime's own metrics are sent as: the service and its version, and the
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
    use axum::extract::State;
    use axum::http::HeaderMap;
    use axum::routing::post;
    use axum::Json;
    use ou_runtime::app_metrics::probe;
    use ou_runtime::ShutdownController;
    use parking_lot::Mutex;
    use serde_json::Value;
    use std::sync::Arc;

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

    /// An OTLP collector that keeps each request's headers and body.
    #[derive(Clone, Default)]
    struct Collector {
        received: Arc<Mutex<Vec<(HeaderMap, Value)>>>,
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
                            collector.received.lock().push((headers, body));
                            Json(serde_json::json!({}))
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
            self.received.lock().clone()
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
        ]);
        assert_eq!(
            collector.metrics_url.as_deref(),
            Some("http://collector:4318/v1/metrics")
        );
        assert!(collector.headers.is_empty());
        assert_eq!(collector.interval, Duration::from_secs(15));
        assert!(collector.delta);
        // Nothing set sends nothing, and says nothing.
        let unset = read(&[]);
        assert_eq!((unset.metrics_url, unset.prometheus), (None, None));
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
        assert_eq!(off.problems, [NOT_SERVED_WITH_TELEMETRY_OFF]);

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
        let mut scraped = String::new();
        for _ in 0..200 {
            if let Ok(answer) = scraper.get(&url).send().await {
                scraped = answer.text().await?;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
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
        // A new client, as no connection it kept open may answer for the server.
        assert!(
            app_client()?.get(&url).send().await.is_err(),
            "it stops serving too"
        );
        Ok(())
    }
}
