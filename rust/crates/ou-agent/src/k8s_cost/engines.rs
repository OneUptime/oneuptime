//! Which cost engine the agent reads: the one that `cost.engine.url` names, the one that the
//! cluster ran already, or the OpenCost that the chart brought.

use super::engine_pods::shown;
use super::price_metrics::PricedEngine;
use super::pricing::{prices_of, PriceSource, Prices};
use super::readings::{clusters_of, collected_through, is_whole, reach_of};
use super::services::{
    engine_kind_of, engine_service, is_trusted_engine_namespace, ports_of, service_of_url,
    EngineKind, EngineService, ENGINE_SERVICE_QUERIES,
};
use super::{
    floor_to_window_ms, map_allocation_to_row, AgentResult, CostEngineClient, EngineAllocation,
    K8sCostConfig, KubernetesCostAllocationIngestRow, KubernetesCostEngineInfo, IDLE,
};
use crate::k8s_logs::api::{answer_to, KubernetesApi};
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

/// Where the Kubernetes API has the Services of every namespace.
pub(super) const SERVICES: &str = "/api/v1/services";

/// What the cluster has at `path` that `selector` names.
pub(super) async fn listed(
    api: &KubernetesApi,
    path: &str,
    selector: (&str, &str),
) -> Result<Vec<Value>, String> {
    let request = api
        .get(path)
        // What the API server has at hand, which spares its database.
        .query(&[("resourceVersion", "0"), selector]);
    let failed = |error: String| format!("k8s list {path} failed: {error}");
    let answer = answer_to(request)
        .await
        .map_err(|error| failed(error.to_string()))?;
    let mut list: Value =
        serde_json::from_slice(&answer).map_err(|error| failed(error.to_string()))?;
    match list.get_mut("items").map(Value::take) {
        Some(Value::Array(items)) => Ok(items),
        // An empty list may come as null.
        _ => Ok(Vec::new()),
    }
}

/// The addresses of the Services in `namespace` that `labels` name, by the Services' names: at the
/// port that is called http, or else at the first.
pub(super) async fn addresses_in(
    api: &KubernetesApi,
    namespace: &str,
    labels: &str,
) -> Result<BTreeMap<String, String>, String> {
    let path = format!("/api/v1/namespaces/{namespace}/services");
    let services = listed(api, &path, ("labelSelector", labels)).await?;
    let addresses = services.iter().filter_map(|service| {
        let service_name = service["metadata"]["name"].as_str()?;
        let ports = ports_of(service);
        let called_http = ports.iter().find(|(name, _)| name == "http");
        let (_, port) = called_http.or(ports.first())?;
        let address = format!("http://{service_name}.{namespace}.svc:{port}");
        Some((service_name.to_string(), address))
    });
    Ok(addresses.collect())
}

/// The engines that the cluster runs, the first to try first, without the one at `bundled`.
async fn engines_of(
    api: &KubernetesApi,
    bundled: Option<&str>,
) -> Result<BTreeSet<EngineService>, String> {
    let bundled = bundled.and_then(service_of_url);
    let bundled_namespace = bundled.as_ref().map(|(namespace, _)| namespace.as_str());
    let mut engines = BTreeSet::new();
    for query in ENGINE_SERVICE_QUERIES {
        let services = listed(api, SERVICES, query).await?;
        engines.extend(services.iter().filter_map(engine_service).filter(|found| {
            is_trusted_engine_namespace(&found.namespace, bundled_namespace)
                && !bundled.as_ref().is_some_and(|(namespace, name)| {
                    *namespace == found.namespace && *name == found.name
                })
        }));
    }
    Ok(engines)
}

/// Where the engine to read comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    /// `cost.engine.url` names it.
    Named,
    /// The OpenCost that the chart brought, unless the cluster runs an engine of its own.
    BundledUnlessFound,
    /// An engine that the cluster runs (`cost.engine.url: auto`).
    Found,
}

/// How long the engine's word on where its prices come from is good for.
const PRICES_HOLD_FOR: Duration = Duration::from_secs(60 * 60);

/// The engine whose figures are read.
#[derive(Debug)]
pub(super) struct Engine {
    pub(super) client: CostEngineClient,
    /// The Service it was found by. None for one that is named or bundled.
    service: Option<EngineService>,
    /// Whether the OpenCost that the chart brought prices nothing because of it.
    leaves_bundled_unused: bool,
    /// What it calls this cluster, once its rows have said so.
    pub(super) cluster: String,
    /// Where its prices come from.
    prices: Prices,
    /// When it said so.
    pub(super) prices_told_at: Option<Instant>,
    /// Whether the chart gave it a rate card, when the chart brought it.
    has_rate_card: Option<bool>,
    /// How often in a row it did not answer.
    failures: u32,
}

impl Engine {
    fn new(client: CostEngineClient) -> Self {
        Self {
            client,
            service: None,
            leaves_bundled_unused: false,
            cluster: String::new(),
            prices: Prices::default(),
            prices_told_at: None,
            has_rate_card: None,
            failures: 0,
        }
    }

    /// What the hour from `start` to `end` cost. Counts how often in a row no answer came.
    pub(super) async fn allocations(
        &mut self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AgentResult<Vec<EngineAllocation>> {
        let answer = self.client.fetch_allocations(start, end).await;
        match &answer {
            Ok(rows) => {
                self.failures = 0;
                if let Some(cluster) = only_cluster_of(rows) {
                    self.cluster = cluster;
                }
                self.ask_about_prices().await;
            }
            Err(_) => self.failures = self.failures.saturating_add(1),
        }
        answer
    }

    /// The rows that OneUptime gets of `answer`, the costs from `start` to `end`. A Kubecost tells
    /// the idle costs also when nobody asks for them.
    pub(super) fn rows(
        &self,
        answer: &[EngineAllocation],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Vec<KubernetesCostAllocationIngestRow> {
        answer
            .iter()
            .map(|allocation| map_allocation_to_row(allocation, start, end))
            .filter(|row| self.client.include_idle || row.namespace != IDLE)
            .collect()
    }

    /// Asks the engine where its prices come from, once an hour, or with every hour's costs until
    /// it has said so: a Kubecost 3 cannot in its first twenty minutes.
    async fn ask_about_prices(&mut self) {
        if self
            .prices_told_at
            .is_some_and(|at| at.elapsed() < PRICES_HOLD_FOR)
        {
            return;
        }
        let prices = prices_of(&self.client, &self.cluster, self.has_rate_card).await;
        // When it is silent for a moment, what it said before still holds.
        if prices.source != PriceSource::Unknown {
            self.prices = prices;
            self.prices_told_at = Some(Instant::now());
        }
    }

    /// Whether the engine has collected the whole hour that ended at `end`, for which it gave
    /// `rows`. A Kubecost collects in batches, some way behind the clock.
    pub(super) async fn has_collected(
        &self,
        rows: &[EngineAllocation],
        end: DateTime<Utc>,
    ) -> bool {
        let reach = match reach_of(rows) {
            None if self.client.engine_kind() == Some("Kubecost") => {
                // Yesterday and today: without a period it does not answer.
                let clusters = self.client.data("clusters/status", &[("window", "2d")]);
                let clusters = clusters.await.unwrap_or_default();
                collected_through(&clusters, &self.cluster)
            }
            reach => reach,
        };
        let is_whole = is_whole(end.timestamp_millis(), Utc::now().timestamp_millis(), reach);
        if !is_whole {
            let collected = reach.and_then(DateTime::from_timestamp_millis);
            info!(hour_end = %end, ?collected, "the cost engine has not collected all of this hour yet; it is read again at the next look");
        }
        is_whole
    }

    /// Whether the cluster ran it already, and the chart did not bring it.
    pub(super) fn is_clusters_own(&self) -> bool {
        self.service.is_some()
    }

    /// The namespace and the name of its Service, if it is behind one of this cluster.
    pub(super) fn place(&self) -> Option<(String, String)> {
        match &self.service {
            Some(service) => Some((service.namespace.clone(), service.name.clone())),
            None => service_of_url(&self.client.base_url),
        }
    }

    /// Whether it corrects its prices later with what the cloud's bill says.
    pub(super) fn reconciles(&self) -> bool {
        self.prices.source == PriceSource::BillingIntegration
    }

    /// `namespace/name` of the Service it was found by, or nothing.
    fn service_name(&self) -> String {
        self.service.as_ref().map_or_else(String::new, |service| {
            format!("{}/{}", service.namespace, service.name)
        })
    }

    /// What OneUptime is told of the engine that priced its rows.
    pub(super) fn told(&self) -> KubernetesCostEngineInfo {
        KubernetesCostEngineInfo {
            engine: self.client.engine_kind().unwrap_or_default().to_string(),
            service: self.service_name(),
            bundled_engine_unused: self.leaves_bundled_unused,
            pricing_source: self.prices.source.name().to_string(),
            pricing_provider: self.prices.cloud.to_string(),
            memory_peaks_from: None,
        }
    }

    /// What its price metrics are looked for by. An OpenCost has no FinOps agent.
    pub(super) fn priced(&self) -> PricedEngine {
        let is_opencost = self.client.engine_kind() == Some("OpenCost");
        let place = self.place().filter(|_| !is_opencost);
        PricedEngine {
            url: self.client.base_url.clone(),
            namespace: place.map(|(namespace, _)| namespace),
        }
    }
}

/// Chooses the engine to read, and looks again from time to time.
#[derive(Debug)]
pub(super) struct CostEngines {
    source: Source,
    /// The address of the engine that is named or bundled.
    own_url: String,
    /// Whether the chart gave the OpenCost it brought a rate card. It says so of no other engine.
    has_rate_card: Option<bool>,
    allocation_path: Option<String>,
    include_idle: bool,
    window_seconds: i64,
    look_again_after: Duration,
    failures_before_looking_again: u32,
    http: Client,
    api: Result<Arc<KubernetesApi>, String>,
    in_use: Option<Engine>,
    looked_at: Option<Instant>,
    /// Whether the kind of the engine that is named was asked for at the Kubernetes API.
    knows_kind_of_named: bool,
}

impl CostEngines {
    /// `http` asks the engines, `api` the Kubernetes API, or says why it cannot be asked.
    pub(super) fn new(
        cfg: &K8sCostConfig,
        http: Client,
        api: Result<Arc<KubernetesApi>, String>,
    ) -> Self {
        Self {
            source: if cfg.is_auto_engine() {
                Source::Found
            } else if cfg.prefer_existing_engine {
                Source::BundledUnlessFound
            } else {
                Source::Named
            },
            own_url: cfg.cost_engine_url.clone(),
            has_rate_card: cfg.rate_card.as_ref().and_then(|said| said.parse().ok()),
            allocation_path: cfg.cost_allocation_path.clone(),
            include_idle: cfg.include_idle,
            window_seconds: cfg.window_seconds,
            look_again_after: Duration::from_secs(cfg.rediscovery_seconds),
            failures_before_looking_again: cfg.failures_before_rediscovery,
            http,
            api,
            in_use: None,
            looked_at: None,
            knows_kind_of_named: false,
        }
    }

    /// The engine to read now, or why there is none. Looks for one when it is time to.
    pub(super) async fn engine_to_read(&mut self) -> Result<&mut Engine, String> {
        let why_none = if self.source == Source::Named {
            self.read_the_named_one().await;
            String::new()
        } else {
            self.look_when_due().await
        };
        self.in_use.as_mut().ok_or(why_none)
    }

    async fn read_the_named_one(&mut self) {
        if self.in_use.is_none() {
            let named = self.own_engine();
            self.start_reading(named);
        }
        if self.knows_kind_of_named {
            return;
        }
        let kind = match (&self.api, service_of_url(&self.own_url)) {
            (Ok(api), Some((namespace, name))) => {
                let selector = format!("metadata.name={name},metadata.namespace={namespace}");
                listed(api, SERVICES, ("fieldSelector", &selector)).await
            }
            // Its answers will say which one it is.
            _ => Ok(Vec::new()),
        };
        match kind {
            Ok(services) => {
                self.knows_kind_of_named = true;
                if let Some(engine) = &mut self.in_use {
                    engine.client.kind = services.first().and_then(engine_kind_of);
                }
            }
            Err(error) => debug!(error, "could not read which engine cost.engine.url names"),
        }
    }

    /// Looks for an engine of the cluster's own at the start, from time to time, when the one in
    /// use does not answer any more, and while there is none. Says why there is none.
    async fn look_when_due(&mut self) -> String {
        let has_failed = self
            .in_use
            .as_ref()
            .is_some_and(|engine| engine.failures >= self.failures_before_looking_again);
        let was_found = self
            .in_use
            .as_ref()
            .is_some_and(|engine| engine.service.is_some());
        if has_failed && was_found {
            self.in_use = None;
        }
        let is_recent = self
            .looked_at
            .is_some_and(|at| at.elapsed() < self.look_again_after);
        if is_recent && self.in_use.is_some() && !has_failed {
            return String::new();
        }
        self.looked_at = Some(Instant::now());
        let is_bundled = self.source == Source::BundledUnlessFound;
        let mut reasons = Vec::new();
        match self.look().await {
            Ok((Some(found), _)) => self.start_reading(found),
            Ok((None, passed_over)) => {
                reasons = passed_over;
                self.in_use.take_if(|engine| engine.service.is_some());
            }
            // Nobody knows whether anything changed: the one in use stays.
            Err(error) => {
                warn!(error, "could not look for the cluster's own cost engine");
                reasons.push(error);
            }
        }
        if self.in_use.is_none() && is_bundled {
            let bundled = self.own_engine();
            self.start_reading(bundled);
        }
        let mut why_none = "No OpenCost or Kubecost answers in this cluster, and cost.engine.url is auto, so nothing was bundled. Install one, set cost.engine.url to an engine's URL, or leave cost.engine.url empty to bundle OpenCost.".to_string();
        if !reasons.is_empty() {
            why_none.push_str(&format!(" ({})", reasons.join("; ")));
        }
        why_none
    }

    /// The first engine of the cluster's own that answers, for this cluster alone, and why the
    /// ones before it were passed over.
    async fn look(&self) -> Result<(Option<Engine>, Vec<String>), String> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let is_bundled = self.source == Source::BundledUnlessFound;
        let bundled = is_bundled.then_some(self.own_url.as_str());
        let mut passed_over = Vec::new();
        for service in engines_of(api, bundled).await? {
            let mut client = self.client(&service.url);
            client.kind = Some(service.kind);
            let answer = self.last_hour(&mut client).await;
            let why = match &answer {
                Ok(rows) => {
                    let clusters = clusters_of(rows).len();
                    (clusters > 1).then(|| format!("reports {clusters} clusters, so it is a primary that federates others; set cost.engine.url to read it on purpose"))
                }
                Err(error) => Some(format!("did not answer: {error}")),
            };
            let Some(why) = why else {
                let engine = Engine {
                    cluster: answer
                        .ok()
                        .and_then(|rows| only_cluster_of(&rows))
                        .unwrap_or_default(),
                    service: Some(service),
                    leaves_bundled_unused: is_bundled,
                    ..Engine::new(client)
                };
                return Ok((Some(engine), passed_over));
            };
            let (kind, namespace, name) = (service.kind.name(), &service.namespace, &service.name);
            let reason = format!("{kind} at {namespace}/{name} {why}");
            warn!(reason, "passed over a cost engine the cluster runs");
            passed_over.push(reason);
        }
        Ok((None, passed_over))
    }

    /// What the engine behind `client` says of the last hour that has ended.
    async fn last_hour(&self, client: &mut CostEngineClient) -> AgentResult<Vec<EngineAllocation>> {
        let end = floor_to_window_ms(Utc::now().timestamp_millis(), self.window_seconds);
        let end = DateTime::from_timestamp_millis(end).unwrap_or_default();
        let start = end - chrono::Duration::seconds(self.window_seconds);
        client.fetch_allocations(start, end).await
    }

    /// Reads `engine` from now on, unless it is the one in use.
    fn start_reading(&mut self, engine: Engine) {
        let is_in_use = self.in_use.as_ref().is_some_and(|in_use| {
            in_use.service == engine.service && in_use.client.base_url == engine.client.base_url
        });
        if is_in_use {
            return;
        }
        info!(
            engine = engine.client.engine_kind().unwrap_or_default(),
            service = engine.service_name(),
            url = shown(&engine.client.base_url),
            leaves_bundled_unused = engine.leaves_bundled_unused,
            "reading cost from this engine"
        );
        self.in_use = Some(engine);
    }

    /// The engine that is named or bundled.
    fn own_engine(&self) -> Engine {
        let mut client = self.client(&self.own_url);
        if self.source == Source::BundledUnlessFound {
            client.kind = Some(EngineKind::OpenCost);
        }
        Engine {
            has_rate_card: self.has_rate_card,
            ..Engine::new(client)
        }
    }

    fn client(&self, url: &str) -> CostEngineClient {
        CostEngineClient::new(
            url,
            self.allocation_path.clone(),
            self.include_idle,
            self.http.clone(),
        )
    }
}

/// What rows call their cluster, if they name one and no other.
fn only_cluster_of(rows: &[EngineAllocation]) -> Option<String> {
    let clusters = clusters_of(rows);
    let only = clusters.first().filter(|_| clusters.len() == 1);
    only.map(ToString::to_string)
}
