//! Which cost engine is read, over HTTP: a cluster with the Services that the engines' own charts
//! create, its Kubernetes API and OneUptime.

use super::super::engines::CostEngines;
use super::super::*;
use super::{serve, TestResult};
use crate::config::{AgentRuntimeConfig, CollectorKind};
use crate::framework::{agent_http_builder, CollectorContext};
use crate::health::HealthState;
use crate::k8s_logs::api::KubernetesApi;
use crate::otlp::{OtlpExporter, OtlpExporterConfig};
use crate::test_support::{joined, LogCapture};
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

type Failure = Box<dyn std::error::Error>;

const KUBECOST_2: &str = "Kubecost 2.8.4 (chart cost-analyzer)";
const KUBECOST_3: &str = "Kubecost 3.3.2 (chart kubecost)";
const OPENCOST: &str = "OpenCost (chart opencost 2.5.37)";

/// What stands behind the one address that every name leads to.
#[derive(Default)]
struct Cluster {
    /// The port that every program answers at.
    port: u16,
    services: Vec<Value>,
    is_api_down: bool,
    /// The programs that answer about costs: their Service, what stands before their paths, and
    /// the clusters they name.
    engines: Vec<(&'static str, &'static str, Vec<&'static str>)>,
    /// The Services and the paths that were asked.
    asked: Vec<String>,
    shipped: Vec<KubernetesCostIngestPayload>,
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
        let path = uri.path();
        if path.strip_prefix(before) != Some("/allocation") {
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
        let rows: BTreeMap<String, Value> = clusters
            .iter()
            .map(|cluster| {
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
                    "end": end,
                    "cpuCost": 1.5
                });
                (format!("{cluster}/shop"), row)
            })
            .collect();
        Json(json!({ "code": 200, "data": [rows] })).into_response()
    }
}

/// A running cluster.
struct World {
    cluster: Arc<Mutex<Cluster>>,
    /// Where the Kubernetes API and OneUptime answer.
    url: String,
    port: u16,
    /// Knows the names of the cluster's Services.
    http: Client,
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
            cluster.shipped.extend(payload.ok());
            StatusCode::OK.into_response()
        }
        _ => cluster.answer(host, &uri),
    }
}

impl World {
    /// A cluster that runs what `installed` names, with these programs answering about costs.
    async fn with(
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
        })
    }

    fn settings(&self, cost_engine_url: &str, prefer_existing: bool) -> EnvSource {
        EnvSource::from_pairs([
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
        ])
    }

    /// The choice of the engine with these settings. It looks again each time it is asked.
    fn engines(
        &self,
        cost_engine_url: &str,
        prefer_existing: bool,
    ) -> Result<CostEngines, Failure> {
        let mut cfg = K8sCostConfig::from_env(&self.settings(cost_engine_url, prefer_existing))?;
        cfg.rediscovery_seconds = 0;
        let api = KubernetesApi::new(self.url.clone(), "/nonexistent", "/nonexistent".to_string())?;
        Ok(CostEngines::new(&cfg, self.http.clone(), Ok(api)))
    }

    /// The address of the Service `name.namespace` in this cluster.
    fn address(&self, service: &str) -> String {
        format!("http://{service}.svc:{}", self.port)
    }
}

/// The name and the Service of the engine that is read now, or why there is none.
async fn read_now(engines: &mut CostEngines) -> Result<(String, String), String> {
    let engine = engines.engine_to_read().await?;
    let told = engine.told(None);
    Ok((told.engine, told.service))
}

fn engine(name: &str, service: &str) -> Result<(String, String), String> {
    Ok((name.to_string(), service.to_string()))
}

#[tokio::test]
async fn the_costs_of_a_cluster_with_kubecost_name_its_workloads() -> TestResult {
    let world = World::with(
        &[KUBECOST_2, OPENCOST],
        vec![
            // Kubecost's own API stands behind its front, without what the front puts before it.
            ("kubecost/kubecost-aggregator", "", vec!["prod"]),
            ("kubecost/kubecost-cost-analyzer", "/model", vec!["prod"]),
            ("opencost/opencost", "", vec!["prod"]),
        ],
    )
    .await?;
    let env = Arc::new(world.settings(&world.address("oneuptime-opencost.oneuptime"), true));
    let health = Arc::new(HealthState::new("test"));
    let exporter = OtlpExporterConfig::new(&world.url, "cost-token");
    let ctx = CollectorContext {
        config: Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::K8sCost],
            &env,
        )?),
        env,
        otlp: Arc::new(OtlpExporter::new(exporter)?),
        health: health.clone(),
        http: world.http.clone(),
    };
    let log = LogCapture::start()?;
    let (stop, stopped) = watch::channel(false);
    let http = world.http.clone();
    let collecting =
        tokio::spawn(async move { K8sCostCollector::new().collect(http, ctx, stopped).await });
    for _ in 0..500 {
        if !world.cluster.lock().shipped.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    stop.send(true)?;
    joined(collecting).await??;

    let cluster = world.cluster.lock();
    let shipped = cluster.shipped.first().ok_or("nothing shipped")?;
    let told = shipped.cost_engine.as_ref().ok_or("no engine")?;
    assert_eq!(
        (
            told.engine.as_str(),
            told.service.as_str(),
            told.bundled_engine_unused
        ),
        ("Kubecost", "kubecost/kubecost-cost-analyzer", true)
    );
    let row = shipped.allocations.first().ok_or("no row")?;
    assert_eq!(
        (
            row.controller_name.as_str(),
            row.pod_name.as_str(),
            row.container_name.as_str()
        ),
        ("cart", "cart-7d9", "app")
    );
    // Nothing beside the front was asked, and the OpenCost was not needed.
    let front = "kubecost-cost-analyzer.kubecost.svc/";
    let others: Vec<&String> = cluster
        .asked
        .iter()
        .filter(|at| !at.starts_with(front))
        .collect();
    assert!(others.is_empty(), "{others:?}");
    let log = log.text()?;
    assert!(log.contains("reading cost from this engine"), "{log}");
    assert!(
        log.contains("service=\"kubecost/kubecost-cost-analyzer\""),
        "{log}"
    );
    Ok(())
}

#[tokio::test]
async fn an_engine_that_answers_for_several_clusters_is_read_only_on_purpose() -> TestResult {
    let world = World::with(
        &[KUBECOST_3, OPENCOST],
        vec![
            (
                "kubecost/kubecost-frontend",
                "/model",
                vec!["prod", "staging", "__idle__"],
            ),
            ("opencost/opencost", "", vec!["prod", "__unmounted__"]),
        ],
    )
    .await?;
    let log = LogCapture::start()?;
    let found = read_now(&mut world.engines("auto", false)?).await;
    assert_eq!(found, engine("OpenCost", "opencost/opencost"));
    let why = "Kubecost at kubecost/kubecost-frontend reports 2 clusters, so it is a primary that federates others; set cost.engine.url to read it on purpose";
    let log = log.text()?;
    assert!(log.contains(why), "{log}");

    let mut named = world.engines(&world.address("kubecost-frontend.kubecost"), false)?;
    assert_eq!(read_now(&mut named).await, engine("Kubecost", ""));
    let now = Utc::now();
    let rows = named.engine_to_read().await?.allocations(now, now).await?;
    assert_eq!(rows.len(), 3);
    Ok(())
}

#[tokio::test]
async fn the_engine_in_use_stays_while_the_kubernetes_api_does_not_answer() -> TestResult {
    let world = World::with(&[OPENCOST], vec![("opencost/opencost", "", vec!["prod"])]).await?;
    let bundled = world.address("oneuptime-opencost.oneuptime");
    let mut engines = world.engines(&bundled, true)?;
    let own = engine("OpenCost", "opencost/opencost");
    assert_eq!(read_now(&mut engines).await, own);

    world.cluster.lock().is_api_down = true;
    let log = LogCapture::start()?;
    assert_eq!(read_now(&mut engines).await, own);
    let said = log.text()?;
    assert!(
        said.contains("could not look for the cluster's own cost engine"),
        "{said}"
    );
    assert!(said.contains("HTTP 503"), "{said}");
    // An agent that starts now knows of no other engine than the one its chart brought, or none.
    let mut started = world.engines(&bundled, true)?;
    assert_eq!(read_now(&mut started).await, engine("OpenCost", ""));
    let why = read_now(&mut world.engines("auto", false)?)
        .await
        .err()
        .unwrap_or_default();
    assert!(why.contains("HTTP 503"), "{why}");

    // The API answers again: the first finds what it had, the second what is better.
    world.cluster.lock().is_api_down = false;
    assert_eq!(read_now(&mut engines).await, own);
    assert_eq!(read_now(&mut started).await, own);
    Ok(())
}

#[tokio::test]
async fn an_engine_that_stops_answering_makes_room_for_another() -> TestResult {
    let world = World::with(
        &[KUBECOST_3, OPENCOST],
        vec![
            ("kubecost/kubecost-frontend", "/model", vec!["prod"]),
            ("opencost/opencost", "", vec!["prod"]),
        ],
    )
    .await?;
    let mut engines = world.engines("auto", false)?;
    let kubecost = engine("Kubecost", "kubecost/kubecost-frontend");
    assert_eq!(read_now(&mut engines).await, kubecost);
    world.cluster.lock().engines.remove(0);
    assert_eq!(
        read_now(&mut engines).await,
        engine("OpenCost", "opencost/opencost")
    );

    world.cluster.lock().engines.clear();
    let why = read_now(&mut engines).await.err().unwrap_or_default();
    assert!(why.starts_with("No OpenCost or Kubecost answers in this cluster, and cost.engine.url is auto, so nothing was bundled."), "{why}");
    assert!(
        why.contains("Kubecost at kubecost/kubecost-frontend did not answer: "),
        "{why}"
    );
    assert!(
        why.contains("; OpenCost at opencost/opencost did not answer: "),
        "{why}"
    );
    Ok(())
}

#[tokio::test]
async fn an_engine_that_is_named_is_called_what_its_service_says() -> TestResult {
    let world = World::with(
        &[OPENCOST],
        // Through the port of its page, OpenCost answers where a Kubecost does.
        vec![("opencost/opencost", "/model", vec!["prod"])],
    )
    .await?;
    let now = Utc::now();
    let mut named = world.engines(&world.address("opencost.opencost"), false)?;
    let read = named.engine_to_read().await?;
    read.allocations(now, now).await?;
    assert_eq!(read.told(None).engine, "OpenCost");

    // The API may be slow to come: the name is right as soon as it answers.
    world.cluster.lock().is_api_down = true;
    let mut named = world.engines(&world.address("opencost.opencost"), false)?;
    named.engine_to_read().await?.allocations(now, now).await?;
    assert_eq!(read_now(&mut named).await, engine("Kubecost", ""));
    world.cluster.lock().is_api_down = false;
    assert_eq!(read_now(&mut named).await, engine("OpenCost", ""));
    Ok(())
}
