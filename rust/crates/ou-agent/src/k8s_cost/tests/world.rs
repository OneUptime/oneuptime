//! A cluster with the Services that the cost engines' own charts create, its Kubernetes API and
//! OneUptime.

use super::super::engines::CostEngines;
use super::super::prometheus::MemoryPeaks;
use super::super::*;
use super::serve;
use crate::config::{AgentRuntimeConfig, CollectorKind};
use crate::framework::{agent_http_builder, CollectorContext};
use crate::health::HealthState;
use crate::k8s_logs::api::KubernetesApi;
use crate::otlp::{OtlpExporter, OtlpExporterConfig};
use crate::test_support::joined;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};
use axum::{Json, Router};
use flate2::read::GzDecoder;
use parking_lot::Mutex;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde_json::json;
use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;

pub(super) type Failure = Box<dyn std::error::Error>;

pub(super) const KUBECOST_2: &str = "Kubecost 2.8.4 (chart cost-analyzer)";
pub(super) const KUBECOST_3: &str = "Kubecost 3.3.2 (chart kubecost)";
pub(super) const OPENCOST: &str = "OpenCost (chart opencost 2.5.37)";

/// What stands behind the one address that every name leads to.
#[derive(Default)]
pub(super) struct Cluster {
    /// The port that every program answers at.
    pub(super) port: u16,
    pub(super) services: Vec<Value>,
    pub(super) pods: Vec<Value>,
    pub(super) config_maps: Vec<Value>,
    pub(super) is_api_down: bool,
    /// The Prometheus servers by their hosts, with the labels of the series of the containers'
    /// memory, and the bytes of each.
    pub(super) prometheus: Vec<(&'static str, Vec<Value>)>,
    /// The programs that answer about costs: their Service, what stands before their paths, and
    /// the cluster that each of their rows names. The rows are parts of one container's costs.
    pub(super) engines: Vec<(&'static str, &'static str, Vec<&'static str>)>,
    /// Whether there are costs of idle nodes. An OpenCost tells them when it is asked to, and a
    /// Kubecost always.
    pub(super) has_idle: bool,
    /// How many minutes of an hour they have figures of, when not all of it.
    pub(super) minutes: Option<i64>,
    /// What they answer about anything else: the path and the question, below what stands before.
    pub(super) answers: HashMap<&'static str, Value>,
    /// The metrics that programs serve: their Service, the path and the text.
    pub(super) metrics: Vec<(&'static str, &'static str, &'static str)>,
    /// The Services and the paths that were asked.
    pub(super) asked: Vec<String>,
    pub(super) are_engines_down: bool,
    pub(super) shipped: Vec<KubernetesCostIngestPayload>,
    /// How many of the next corrections OneUptime does not take, and the hours that it did not.
    pub(super) corrections_to_refuse: usize,
    pub(super) refused: Vec<String>,
}

impl Cluster {
    /// Installs what the chart or the manifest creates.
    fn install(&mut self, what: &str) -> Result<(), Failure> {
        let sets: Vec<Value> = serde_json::from_str(include_str!(
            "../../../tests/fixtures/cost_engine_services.json"
        ))?;
        let set = sets.iter().find(|set| set["of"] == what).ok_or("no set")?;
        for service in set["services"].as_array().ok_or("no Services")? {
            let mut service = service.clone();
            for port in service["spec"]["ports"].as_array_mut().ok_or("no ports")? {
                port["port"] = json!(self.port);
            }
            self.services.push(service);
        }
        for (kind, installed) in [
            ("pods", &mut self.pods),
            ("configMaps", &mut self.config_maps),
        ] {
            for item in set[kind].as_array().into_iter().flatten() {
                let mut item = item.clone();
                move_addresses(&mut item, self.port);
                installed.push(item);
            }
        }
        Ok(())
    }

    /// What the Kubernetes API answers at `path` to `query`.
    fn listed(&self, path: &str, query: &str) -> Response {
        if self.is_api_down {
            return (StatusCode::SERVICE_UNAVAILABLE, "etcd has no leader").into_response();
        }
        let path: Vec<&str> = path.trim_start_matches("/api/v1/").split('/').collect();
        let (namespace, kind, name) = match path[..] {
            ["namespaces", namespace, kind] => (Some(namespace), kind, None),
            ["namespaces", namespace, kind, name] => (Some(namespace), kind, Some(name)),
            [kind] => (None, kind, None),
            _ => return StatusCode::NOT_FOUND.into_response(),
        };
        let items = match kind {
            "services" => &self.services,
            "pods" => &self.pods,
            "configmaps" => &self.config_maps,
            _ => return StatusCode::NOT_FOUND.into_response(),
        };
        let is_there =
            |item: &&Value| namespace.is_none_or(|here| item["metadata"]["namespace"] == here);
        let mut items = items.iter().filter(is_there);
        if let Some(name) = name {
            let item = items.find(|item| item["metadata"]["name"] == name);
            return item.map_or(StatusCode::NOT_FOUND.into_response(), |item| {
                Json(item).into_response()
            });
        }
        let query: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        let is_meant = |item: &&Value| {
            let labels = &item["metadata"]["labels"];
            let is_labelled = query.get("labelSelector").is_none_or(|selector| {
                if let Some((label, names)) = selector.split_once(" in (") {
                    let mut names = names.trim_end_matches(')').split(',');
                    return names.any(|name| labels[label] == name);
                }
                let mut pairs = selector.split(',').map(|pair| pair.split_once('='));
                pairs.all(|pair| pair.is_some_and(|(label, value)| labels[label] == value))
            });
            let is_named = query.get("fieldSelector").is_none_or(|selector| {
                selector.split(',').all(|field| {
                    field.split_once('=').is_some_and(|(field, value)| {
                        item["metadata"][field.trim_start_matches("metadata.")] == value
                    })
                })
            });
            is_labelled && is_named
        };
        let items: Vec<&Value> = items.filter(is_meant).collect();
        Json(json!({ "kind": "List", "items": items })).into_response()
    }

    /// What the program behind the Service `host` answers.
    fn answer(&mut self, host: &str, uri: &Uri) -> Response {
        self.asked.push(format!("{host}{}", uri.path()));
        if let Some((_, series)) = self.prometheus.iter().find(|(name, _)| *name == host) {
            return Json(memory_of(series, uri)).into_response();
        }
        let is_host = |service: &str| {
            let (namespace, name) = service.split_once('/').unwrap_or_default();
            host == format!("{name}.{namespace}.svc")
        };
        let mut metrics = self.metrics.iter();
        let metrics = metrics.find(|(service, path, _)| is_host(service) && *path == uri.path());
        if let Some((.., text)) = metrics.filter(|_| !self.are_engines_down) {
            return text.into_response();
        }
        let engine = self.engines.iter().find(|(service, ..)| is_host(service));
        let Some((_, before, clusters)) = engine else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if self.are_engines_down {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        let path = uri.path();
        let below = path.strip_prefix(before).unwrap_or_default();
        if below != "/allocation" {
            let question = uri
                .query()
                .map_or(String::new(), |query| format!("?{query}"));
            if let Some(data) = self.answers.get(format!("{below}{question}").as_str()) {
                return Json(json!({ "code": 200, "data": data })).into_response();
            }
            // A front answers with its page to whatever it does not know.
            return if before.is_empty() {
                StatusCode::NOT_FOUND.into_response()
            } else {
                Html(format!("<html>{path}</html>")).into_response()
            };
        }
        let query = uri.query().unwrap_or_default();
        let is_per_container = before.is_empty() || query.contains("container");
        let window = url::form_urlencoded::parse(query.as_bytes())
            .find(|(name, _)| name == "window")
            .map(|(_, window)| window.into_owned())
            .unwrap_or_default();
        let (start, end) = window.split_once(',').unwrap_or_default();
        let reach = self.minutes.and_then(|minutes| {
            let start = DateTime::parse_from_rfc3339(start).ok()?;
            Some((start + chrono::Duration::minutes(minutes)).to_rfc3339())
        });
        let mut rows: BTreeMap<String, Value> = clusters
            .iter()
            .enumerate()
            .map(|(at, cluster)| {
                let mut properties = json!({ "cluster": cluster, "namespace": "shop" });
                if is_per_container {
                    properties["controllerKind"] = json!("deployment");
                    properties["controller"] = json!("cart");
                    properties["pod"] = json!("cart-7d9");
                    properties["container"] = json!("app");
                }
                let row = json!({
                    "name": format!("{cluster}/shop"),
                    "properties": properties,
                    "window": { "start": start, "end": end },
                    "start": start,
                    "end": reach.as_deref().unwrap_or(end),
                    "cpuCost": 1.5
                });
                (format!("{cluster}/shop/{at}"), row)
            })
            .collect();
        let is_opencost = before.is_empty();
        if self.has_idle && (!is_opencost || query.contains("includeIdle=true")) {
            let properties = if is_opencost {
                json!({ "cluster": clusters.first() })
            } else {
                json!({ "cluster": IDLE, "namespace": IDLE, "pod": IDLE, "container": IDLE })
            };
            let window = json!({ "start": start, "end": end });
            let row = json!({ "name": IDLE, "properties": properties, "window": window, "end": end, "cpuCost": 4.0 });
            rows.insert(IDLE.to_string(), row);
        }
        Json(json!({ "code": 200, "data": [rows] })).into_response()
    }
}

/// Gives the addresses that a chart wrote into `item` the port that every program answers at.
fn move_addresses(item: &mut Value, port: u16) {
    match item {
        Value::String(text) if text.starts_with("http://") => {
            if let Ok(mut url) = Url::parse(text) {
                let _ = url.set_port(Some(port));
                *text = url.to_string();
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| move_addresses(item, port)),
        Value::Object(items) => items
            .values_mut()
            .for_each(|item| move_addresses(item, port)),
        _ => {}
    }
}

/// What a Prometheus with these series of containers' memory answers: how many there are, or, at
/// the end of an hour, the most bytes, by the labels that the question names.
fn memory_of(series: &[Value], uri: &Uri) -> Value {
    let query = uri.query().unwrap_or_default();
    let query: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let question = query.get("query").map(String::as_str).unwrap_or_default();
    let time: Option<i64> = query.get("time").and_then(|time| time.parse().ok());
    let is_count = question.starts_with("count");
    let is_answered = is_count || time.is_some_and(|time| time % 3600 == 0);
    let labels = question.split_once(" by (").map(|(_, rest)| rest);
    let labels = labels.and_then(|rest| rest.split_once(") ("));
    let (labels, of) = labels.unwrap_or_default();
    let labels: Vec<&str> = labels.split(", ").collect();
    let matchers = of
        .split_once('{')
        .and_then(|(_, rest)| rest.split_once('}'));
    let (matchers, _) = matchers.unwrap_or_default();
    let is_meant = |series: &&Value| {
        is_answered
            && matchers.split(',').all(|matcher| {
                let (label, value) = matcher.split_once('=').unwrap_or_default();
                let value = value.trim_matches('"');
                match label.strip_suffix('!') {
                    Some(label) => series[label] != value,
                    None => series[label] == value,
                }
            })
    };
    let mut groups: BTreeMap<String, (Value, f64)> = BTreeMap::new();
    for series in series.iter().filter(is_meant) {
        let metric = labels.iter().filter_map(|label| {
            let value = series.get(*label)?;
            Some(((*label).to_string(), value.clone()))
        });
        let metric = Value::Object(metric.collect());
        let (_, number) = groups.entry(metric.to_string()).or_insert((metric, 0.0));
        let bytes = series["bytes"].as_f64().unwrap_or_default();
        *number = if is_count {
            *number + 1.0
        } else {
            f64::max(*number, bytes)
        };
    }
    let result: Vec<Value> = groups
        .into_values()
        .map(|(metric, number)| json!({ "metric": metric, "value": [0, number.to_string()] }))
        .collect();
    json!({ "status": "success", "data": { "resultType": "vector", "result": result } })
}

/// Leads every name to one address.
struct OneAddress(SocketAddr);

impl Resolve for OneAddress {
    fn resolve(&self, _name: Name) -> Resolving {
        let addresses: Addrs = Box::new(std::iter::once(self.0));
        Box::pin(std::future::ready(Ok(addresses)))
    }
}

/// A running cluster.
pub(super) struct World {
    pub(super) cluster: Arc<Mutex<Cluster>>,
    /// Where the Kubernetes API and OneUptime answer.
    pub(super) url: String,
    port: u16,
    /// Reaches every program by its name.
    pub(super) http: Client,
    /// Settings beside the usual ones, or in place of them.
    pub(super) more_settings: Vec<(&'static str, String)>,
}

async fn answer(
    State(cluster): State<Arc<Mutex<Cluster>>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let host = headers.get("host").and_then(|host| host.to_str().ok());
    let host = host
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default();
    let mut cluster = cluster.lock();
    match uri.path() {
        "/api/v1/query" => cluster.answer(host, &uri),
        path if path.starts_with("/api/v1/") => {
            cluster.listed(path, uri.query().unwrap_or_default())
        }
        "/telemetry/kubernetes-cost/ingest" => {
            let mut text = String::new();
            let _ = GzDecoder::new(&body[..]).read_to_string(&mut text);
            let payload = serde_json::from_str::<KubernetesCostIngestPayload>(&text);
            let Ok(payload) = payload else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            if payload.correction == Some(true) && cluster.corrections_to_refuse > 0 {
                cluster.corrections_to_refuse -= 1;
                let hour = payload
                    .allocations
                    .first()
                    .map(|row| row.window_start.clone());
                cluster.refused.extend(hour);
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            cluster.shipped.push(payload);
            StatusCode::OK.into_response()
        }
        _ => cluster.answer(host, &uri),
    }
}

impl World {
    /// A cluster that runs what `installed` names, with these programs answering about costs.
    pub(super) async fn with(
        installed: &[&str],
        engines: Vec<(&'static str, &'static str, Vec<&'static str>)>,
    ) -> Result<Self, Failure> {
        let cluster = Arc::new(Mutex::new(Cluster::default()));
        let at = serve(Router::new().fallback(answer).with_state(cluster.clone())).await?;
        {
            let mut cluster = cluster.lock();
            cluster.port = at.port();
            cluster.engines = engines;
            for what in installed {
                cluster.install(what)?;
            }
        }
        let http = agent_http_builder().no_proxy();
        let http = http.dns_resolver(Arc::new(OneAddress(at))).build()?;
        Ok(Self {
            cluster,
            url: format!("http://{at}"),
            port: at.port(),
            http,
            more_settings: Vec::new(),
        })
    }

    pub(super) fn settings(&self, cost_engine_url: &str, prefer_existing: bool) -> EnvSource {
        let usual = [
            ("ONEUPTIME_URL", self.url.as_str()),
            ("ONEUPTIME_INGESTION_KEY", "cost-token"),
            ("CLUSTER_NAME", "prod"),
            ("KUBERNETES_API_URL", self.url.as_str()),
            ("COST_ENGINE_URL", cost_engine_url),
            (
                "COST_PREFER_EXISTING_ENGINE",
                if prefer_existing { "true" } else { "false" },
            ),
            ("LOOKBACK_WINDOWS", "1"),
        ];
        let more = self.more_settings.iter();
        let more = more.map(|(name, value)| (*name, value.as_str()));
        EnvSource::from_pairs(usual.into_iter().chain(more))
    }

    /// The choice of the engine with these settings. It looks again each time it is asked.
    pub(super) fn engines(
        &self,
        cost_engine_url: &str,
        prefer_existing: bool,
    ) -> Result<CostEngines, Failure> {
        let mut cfg = K8sCostConfig::from_env(&self.settings(cost_engine_url, prefer_existing))?;
        cfg.rediscovery_seconds = 0;
        Ok(CostEngines::new(&cfg, self.http.clone(), Ok(self.api()?)))
    }

    /// The choice of the Prometheus with these settings. It looks again each time it is asked.
    pub(super) fn memory_peaks(&self, settings: &EnvSource) -> Result<MemoryPeaks, Failure> {
        let cfg = K8sCostConfig::from_env(settings)?;
        let mut peaks = MemoryPeaks::new(&cfg, self.http.clone(), Ok(self.api()?));
        peaks.good_for = Duration::ZERO;
        peaks.look_again_after = Duration::ZERO;
        Ok(peaks)
    }

    pub(super) fn api(&self) -> Result<Arc<KubernetesApi>, Failure> {
        let api = KubernetesApi::new(self.url.clone(), "/nonexistent", "/nonexistent".to_string())?;
        Ok(Arc::new(api))
    }

    /// Runs the collector with these settings, a look every 20 milliseconds, until `done` says so,
    /// which may change the cluster meanwhile.
    pub(super) async fn collect_until(
        &self,
        env: EnvSource,
        mut done: impl FnMut(&mut Cluster) -> bool,
    ) -> Result<Arc<HealthState>, Failure> {
        self.collect_until_told(env, |cluster, _| done(cluster))
            .await
    }

    /// The same, for a `done` that also sees what the health page is told.
    pub(super) async fn collect_until_told(
        &self,
        env: EnvSource,
        mut done: impl FnMut(&mut Cluster, &HealthState) -> bool,
    ) -> Result<Arc<HealthState>, Failure> {
        let env = Arc::new(env);
        let health = Arc::new(HealthState::new("test"));
        let exporter = OtlpExporterConfig::new(&self.url, "cost-token");
        let ctx = CollectorContext {
            config: Arc::new(AgentRuntimeConfig::from_env(
                vec![CollectorKind::K8sCost],
                &env,
            )?),
            env,
            otlp: Arc::new(OtlpExporter::new(exporter)?),
            health: health.clone(),
            http: self.http.clone(),
        };
        let (stop, stopped) = watch::channel(false);
        let http = self.http.clone();
        let collector = K8sCostCollector::new().with_interval(Duration::from_millis(20));
        let collecting = tokio::spawn(async move { collector.collect(http, ctx, stopped).await });
        for _ in 0..3000 {
            if done(&mut self.cluster.lock(), &health) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        stop.send(true)?;
        joined(collecting).await??;
        Ok(health)
    }

    /// The address of the Service `name.namespace` in this cluster.
    pub(super) fn address(&self, service: &str) -> String {
        format!("http://{service}.svc:{}", self.port)
    }
}
