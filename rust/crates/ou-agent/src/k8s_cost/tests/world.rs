//! A cluster with the Services that the cost engines' own charts create, its Kubernetes API and
//! OneUptime.

use super::super::engines::CostEngines;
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
use serde_json::json;
use std::io::Read;
use std::sync::Arc;

pub(super) type Failure = Box<dyn std::error::Error>;

pub(super) const KUBECOST_2: &str = "Kubecost 2.8.4 (chart cost-analyzer)";
pub(super) const KUBECOST_3: &str = "Kubecost 3.3.2 (chart kubecost)";
pub(super) const OPENCOST: &str = "OpenCost (chart opencost 2.5.37)";

/// What stands behind the one address that every name leads to.
#[derive(Default)]
pub(super) struct Cluster {
    /// The port that every program answers at.
    port: u16,
    services: Vec<Value>,
    pub(super) is_api_down: bool,
    /// The programs that answer about costs: their Service, what stands before their paths, and
    /// the cluster that each of their rows names. The rows are parts of one container's costs.
    pub(super) engines: Vec<(&'static str, &'static str, Vec<&'static str>)>,
    /// How many minutes of an hour they have figures of, when not all of it.
    pub(super) minutes: Option<i64>,
    /// What they answer about anything else: the path and the question, below what stands before.
    pub(super) answers: HashMap<&'static str, Value>,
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
        Ok(())
    }

    /// What the Kubernetes API answers to `query`.
    fn services_for(&self, query: &str) -> Response {
        if self.is_api_down {
            return (StatusCode::SERVICE_UNAVAILABLE, "etcd has no leader").into_response();
        }
        let query: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        let is_meant = |service: &&Value| {
            let is_labelled = query.get("labelSelector").is_none_or(|selector| {
                selector.split_once(" in (").is_some_and(|(label, names)| {
                    let given = service["metadata"]["labels"][label].as_str();
                    let mut names = names.trim_end_matches(')').split(',');
                    names.any(|name| given == Some(name))
                })
            });
            let is_named = query.get("fieldSelector").is_none_or(|selector| {
                selector.split(',').all(|field| {
                    field.split_once('=').is_some_and(|(field, value)| {
                        service["metadata"][field.trim_start_matches("metadata.")] == value
                    })
                })
            });
            is_labelled && is_named
        };
        let items: Vec<&Value> = self.services.iter().filter(is_meant).collect();
        Json(json!({ "kind": "ServiceList", "items": items })).into_response()
    }

    /// What the program behind the Service `host` answers.
    fn answer(&mut self, host: &str, uri: &Uri) -> Response {
        self.asked.push(format!("{host}{}", uri.path()));
        let engine = self.engines.iter().find(|(service, ..)| {
            let (namespace, name) = service.split_once('/').unwrap_or_default();
            host == format!("{name}.{namespace}.svc")
        });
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
        let rows: BTreeMap<String, Value> = clusters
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
        Json(json!({ "code": 200, "data": [rows] })).into_response()
    }
}

/// A running cluster.
pub(super) struct World {
    pub(super) cluster: Arc<Mutex<Cluster>>,
    /// Where the Kubernetes API and OneUptime answer.
    pub(super) url: String,
    port: u16,
    /// Knows the names of the cluster's Services.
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
        "/api/v1/services" => cluster.services_for(uri.query().unwrap_or_default()),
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
        let http = cluster
            .lock()
            .services
            .iter()
            .filter_map(|service| {
                let metadata = &service["metadata"];
                let namespace = metadata["namespace"].as_str()?;
                Some(format!("{}.{namespace}.svc", metadata["name"].as_str()?))
            })
            .chain(["oneuptime-opencost.oneuptime.svc".to_string()])
            .fold(agent_http_builder().no_proxy(), |http, name| {
                http.resolve(&name, at)
            })
            .build()?;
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
        let api = KubernetesApi::new(self.url.clone(), "/nonexistent", "/nonexistent".to_string())?;
        Ok(CostEngines::new(&cfg, self.http.clone(), Ok(api)))
    }

    /// Runs the collector with these settings, a look every 20 milliseconds, until `done` says so,
    /// which may change the cluster meanwhile.
    pub(super) async fn collect_until(
        &self,
        env: EnvSource,
        mut done: impl FnMut(&mut Cluster) -> bool,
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
            if done(&mut self.cluster.lock()) {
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
