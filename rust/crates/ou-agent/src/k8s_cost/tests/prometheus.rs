//! Which Prometheus the memory peaks come from, over HTTP: in clusters with the pods, Services and
//! ConfigMaps that the engines' own charts create.

use super::super::engine_pods::named_by_pods;
use super::super::*;
use super::world::{Cluster, Failure, World, KUBECOST_2, KUBECOST_3, OPENCOST};
use super::TestResult;
use crate::health::{HealthSnapshot, HealthState};
use crate::test_support::LogCapture;
use serde_json::json;

const OPENCOST_AT: &str = "opencost/opencost";
const KUBECOST_2_AT: &str = "kubecost/kubecost-cost-analyzer";
const KUBECOST_3_AT: &str = "kubecost/kubecost-frontend";

/// The Prometheus that OpenCost's chart names, that Kubecost 2 brings along, that this chart brings
/// along, and one that somebody names.
const OF_OPENCOST: &str = "prometheus-server.prometheus-system.svc.cluster.local";
const OF_KUBECOST: &str = "kubecost-prometheus-server.kubecost";
const BUNDLED: &str = "cost-prometheus.oneuptime.svc";
const NAMED: &str = "prometheus.monitoring.svc";

/// The memory of the shop's one container, in a series with these labels too.
fn cart(bytes: u32, labels: &Value) -> Value {
    let mut series = json!({
        "namespace": "shop",
        "pod": "cart-7d9",
        "container": "app",
        "bytes": bytes
    });
    if let (Some(series), Some(labels)) = (series.as_object_mut(), labels.as_object()) {
        series.extend(labels.clone());
    }
    series
}

/// A cluster with this engine and these Prometheus servers, whose agent has the bundled engine's
/// Prometheus as its second choice.
async fn with(
    installed: &str,
    engine: &'static str,
    prometheus: Vec<(&'static str, Vec<Value>)>,
) -> Result<World, Failure> {
    let before = if engine == OPENCOST_AT { "" } else { "/model" };
    let mut world = World::with(&[installed], vec![(engine, before, vec!["prod"])]).await?;
    world.cluster.lock().prometheus = prometheus;
    let bundled = world.address("cost-prometheus.oneuptime");
    world.more_settings = vec![
        ("COST_PROMETHEUS_URL", bundled),
        ("COST_PROMETHEUS_BUNDLED", "true".to_string()),
    ];
    Ok(world)
}

/// What came of the memory of the shop's container in the last hour.
struct Read {
    peak: Option<f64>,
    /// Whose Prometheus OneUptime is told that it is.
    origin: &'static str,
    health: HealthSnapshot,
}

impl Read {
    /// The scrape job that was read, if any was.
    fn job(&self) -> Option<&str> {
        let told = self.health.cost_prometheus.as_ref();
        told.map(|told| told.cadvisor_job.as_str())
    }

    fn note(&self) -> &str {
        let told = self.health.cost_prometheus.as_ref();
        told.and_then(|told| told.note.as_deref())
            .unwrap_or_default()
    }

    fn why_none(&self) -> &str {
        let why = self.health.cost_prometheus_error.as_deref();
        why.unwrap_or_default()
    }
}

/// Reads the last hour of `peaks` as the collector does.
async fn read_with(
    world: &World,
    engine: &mut super::super::engines::Engine,
    peaks: &mut super::super::prometheus::MemoryPeaks,
) -> Result<Read, Failure> {
    let end = floor_to_window_ms(Utc::now().timestamp_millis(), 3600);
    let end = DateTime::from_timestamp_millis(end).ok_or("no time")?;
    let start = end - chrono::Duration::hours(1);
    let health = HealthState::new("test");
    let rows = engine.allocations(start, end).await?;
    peaks.look_when_due(engine, &health).await;
    let mut rows: Vec<_> = rows
        .iter()
        .map(|row| map_allocation_to_row(row, start, end))
        .collect();
    peaks.add_to(&mut rows, start, end).await;
    assert!(world.cluster.lock().shipped.is_empty());
    Ok(Read {
        peak: rows.first().ok_or("no row")?.ram_bytes_usage_max,
        origin: peaks.origin(),
        health: health.snapshot(),
    })
}

/// Reads the last hour with an agent that prefers the cluster's own engine.
async fn read(world: &World) -> Result<Read, Failure> {
    let bundled = world.address("oneuptime-opencost.oneuptime");
    let mut engines = world.engines(&bundled, true)?;
    let mut peaks = world.memory_peaks(&world.settings(&bundled, true))?;
    read_with(world, engines.engine_to_read().await?, &mut peaks).await
}

#[tokio::test]
async fn the_peaks_of_a_clusters_own_engine_reach_oneuptime() -> TestResult {
    let kubelet = json!({ "job": "kubelet" });
    let world = with(
        OPENCOST,
        OPENCOST_AT,
        vec![(OF_OPENCOST, vec![cart(700, &kubelet)])],
    )
    .await?;
    let log = LogCapture::start()?;
    let settings = world.settings("auto", false);
    let has_shipped = |cluster: &mut Cluster| !cluster.shipped.is_empty();
    let health = world.collect_until(settings, has_shipped).await?;
    let cluster = world.cluster.lock();
    let shipped = cluster.shipped.first().ok_or("nothing shipped")?;
    let row = shipped.allocations.first().ok_or("no row")?;
    assert_eq!(row.ram_bytes_usage_max, Some(700.0));
    let told = shipped.cost_engine.as_ref().ok_or("no engine")?;
    assert_eq!(told.memory_peaks_from.as_deref(), Some("engine"));

    let told = health.snapshot();
    let url = told.cost_prometheus_url.unwrap_or_default();
    assert!(url.contains(OF_OPENCOST), "{url}");
    let told = told.cost_prometheus.ok_or("no word of the Prometheus")?;
    assert_eq!(
        told.source,
        "PROMETHEUS_SERVER_ENDPOINT of container opencost of pod opencost/opencost-0"
    );
    let log = log.text()?;
    let read = "reading memory peaks from this Prometheus";
    assert_eq!(log.matches(read).count(), 1, "{log}");
    Ok(())
}

#[tokio::test]
async fn each_engine_leads_to_its_prometheus() -> TestResult {
    let usual = json!({ "job": "kubernetes-nodes-cadvisor" });
    let kubelet = json!({ "job": "kubelet" });
    let bundled = || (BUNDLED, vec![cart(1, &usual)]);

    let own = (OF_OPENCOST, vec![cart(700, &kubelet)]);
    let world = with(OPENCOST, OPENCOST_AT, vec![own, bundled()]).await?;
    let from_opencost = read(&world).await?;
    let of = |read: &Read| (read.peak, read.origin);
    assert_eq!(of(&from_opencost), (Some(700.0), "engine"));
    assert_eq!(from_opencost.job(), Some("kubelet"));

    // The address is in a ConfigMap of Kubecost's, and without its pods behind a Service.
    let by_service = "kubecost-prometheus-server.kubecost.svc";
    let own = |host| (host, vec![cart(800, &usual)]);
    let servers = vec![own(OF_KUBECOST), own(by_service), bundled()];
    let world = with(KUBECOST_2, KUBECOST_2_AT, servers).await?;
    let from_kubecost = read(&world).await?;
    assert_eq!(of(&from_kubecost), (Some(800.0), "engine"));
    let url = from_kubecost.health.cost_prometheus_url.unwrap_or_default();
    assert!(
        url.contains(OF_KUBECOST) && !url.contains(by_service),
        "{url}"
    );
    world.cluster.lock().pods.clear();
    let from_kubecost = read(&world).await?;
    assert_eq!(of(&from_kubecost), (Some(800.0), "engine"));
    let url = from_kubecost.health.cost_prometheus_url.unwrap_or_default();
    assert!(url.contains(by_service), "{url}");

    // Kubecost 3 reads none: the one that the chart brought stands in, if there is one.
    let mut world = with(KUBECOST_3, KUBECOST_3_AT, vec![bundled()]).await?;
    let stand_in = read(&world).await?;
    assert_eq!(of(&stand_in), (Some(1.0), "bundled"));
    let note = stand_in.note();
    assert!(note.contains("Kubecost 3 reads none"), "{note}");
    world.more_settings.clear();
    let log = LogCapture::start()?;
    let without = read(&world).await?;
    assert_eq!(of(&without), (None, ""));
    let why = without.why_none();
    assert!(why.contains("Kubecost 3 reads none"), "{why}");
    let log = log.text()?;
    let none = "found no Prometheus to read memory peaks from";
    assert!(
        log.contains(none) && log.contains("Kubecost 3 reads none"),
        "{log}"
    );
    Ok(())
}

#[tokio::test]
async fn of_several_clusters_only_this_one_is_read() -> TestResult {
    let job = "kubelet";
    // What Kubecost 2 calls this cluster in its own settings.
    let by_kubecost = |id: &str| json!({ "job": job, "cluster_id": id });
    let two = vec![
        cart(900, &by_kubecost("cluster-two")),
        cart(300, &by_kubecost("cluster-one")),
    ];
    let world = with(KUBECOST_2, KUBECOST_2_AT, vec![(OF_KUBECOST, two)]).await?;
    let ours = read(&world).await?;
    assert_eq!((ours.peak, ours.origin), (Some(300.0), "engine"));
    let told = ours.health.cost_prometheus.and_then(|told| told.cluster);
    let told = told.ok_or("no cluster is told")?;
    assert_eq!(
        (told.label.as_str(), told.value.as_str()),
        ("cluster_id", "cluster-one")
    );

    // Others tell clusters apart by another label, and by the name that OneUptime has too.
    let by_name = |name: &str| json!({ "job": job, "cluster": name });
    let two = vec![cart(900, &by_name("staging")), cart(400, &by_name("prod"))];
    let mut world = with(OPENCOST, OPENCOST_AT, vec![(OF_OPENCOST, two.clone())]).await?;
    let ours = read(&world).await?;
    assert_eq!((ours.peak, ours.origin), (Some(400.0), "engine"));
    // It is the same for one that somebody named.
    world.cluster.lock().prometheus = vec![(NAMED, two)];
    let named = world.address("prometheus.monitoring");
    world.more_settings = vec![("COST_PROMETHEUS_URL", named)];
    let ours = read(&world).await?;
    assert_eq!((ours.peak, ours.origin), (Some(400.0), "configured"));

    // Nobody knows which one is this cluster, or whether it is there.
    let others = vec![
        cart(900, &by_name("staging")),
        cart(500, &json!({ "job": job })),
    ];
    world.cluster.lock().prometheus = vec![(NAMED, others.clone()), (OF_OPENCOST, others)];
    let none = read(&world).await?;
    assert_eq!((none.peak, none.origin), (None, ""));
    let why = none.why_none();
    assert!(
        why.contains("holds the containers of 2 clusters (cluster: no name, staging)"),
        "{why}"
    );
    world.more_settings.clear();
    let none = read(&world).await?;
    assert_eq!((none.peak, none.origin), (None, ""), "{}", none.why_none());
    Ok(())
}

#[tokio::test]
async fn a_prometheus_that_somebody_names_is_read_whatever_the_engine() -> TestResult {
    let series = vec![
        cart(600, &json!({ "job": "kubelet" })),
        cart(601, &json!({ "job": "kubelet", "node": "b" })),
        cart(500, &json!({ "job": "my-cadvisor" })),
    ];
    let own = (OF_OPENCOST, vec![cart(700, &json!({ "job": "kubelet" }))]);
    let mut world = with(OPENCOST, OPENCOST_AT, vec![(NAMED, series), own]).await?;
    let named = world.address("prometheus.monitoring");
    world.more_settings = vec![("COST_PROMETHEUS_URL", named)];
    // The job with the most containers, or the one that was named with it.
    let most = read(&world).await?;
    assert_eq!((most.peak, most.origin), (Some(601.0), "configured"));
    let job = ("COST_PROMETHEUS_CADVISOR_JOB", "my-cadvisor".to_string());
    world.more_settings.push(job);
    let of_job = read(&world).await?;
    assert_eq!(
        (of_job.peak, of_job.job()),
        (Some(500.0), Some("my-cadvisor"))
    );

    // It is the one to read, also while it does not answer. The costs do not wait for it.
    world.cluster.lock().prometheus.remove(0);
    let log = LogCapture::start()?;
    let silent = read(&world).await?;
    assert_eq!((silent.peak, silent.origin), (None, "configured"));
    let note = silent.note();
    assert!(note.starts_with("it answered HTTP 404"), "{note}");
    let log = log.text()?;
    let why = "the memory peaks could not be read; the hour is sent without them";
    assert!(log.contains(why), "{log}");
    Ok(())
}

#[tokio::test]
async fn a_prometheus_that_is_away_for_a_moment_stays_the_one_to_read() -> TestResult {
    let own = (OF_OPENCOST, vec![cart(700, &json!({ "job": "kubelet" }))]);
    let world = with(OPENCOST, OPENCOST_AT, vec![own.clone()]).await?;
    let settings = world.settings("auto", false);
    let mut engines = world.engines("auto", false)?;
    let mut peaks = world.memory_peaks(&settings)?;
    let engine = engines.engine_to_read().await?;
    let first = read_with(&world, engine, &mut peaks).await?;
    assert_eq!((first.peak, first.note()), (Some(700.0), ""));

    world.cluster.lock().prometheus.clear();
    let away = read_with(&world, engine, &mut peaks).await?;
    assert_eq!((away.peak, away.origin), (None, "engine"));
    assert!(
        away.note().starts_with("its last check failed"),
        "{}",
        away.note()
    );

    world.cluster.lock().prometheus.push(own);
    let back = read_with(&world, engine, &mut peaks).await?;
    assert_eq!((back.peak, back.note()), (Some(700.0), ""));

    // What another engine read is not kept for the next one.
    world.cluster.lock().prometheus.clear();
    let bundled = world.address("oneuptime-opencost.oneuptime");
    let mut others = world.engines(&bundled, false)?;
    world
        .cluster
        .lock()
        .engines
        .push(("oneuptime/oneuptime-opencost", "", vec!["prod"]));
    let other = read_with(&world, others.engine_to_read().await?, &mut peaks).await?;
    assert_eq!((other.peak, other.origin), (None, "bundled"));
    Ok(())
}

#[tokio::test]
async fn an_address_is_read_wherever_kubernetes_takes_it_from() -> TestResult {
    let world = with(KUBECOST_2, KUBECOST_2_AT, Vec::new()).await?;
    let (name, of_prometheus) = ("PROMETHEUS_SERVER_ENDPOINT", "prometheus-server-endpoint");
    let map = "kubecost-cost-analyzer";
    let key = |map: &str, key: &str| json!({ "configMapKeyRef": { "name": map, "key": key } });
    let secret = json!({ "secretKeyRef": { "name": "prometheus", "key": "url" } });
    let written = json!({ "name": name, "value": " http://a.monitoring.svc:9090/ " });
    world.cluster.lock().config_maps.push(json!({
        "metadata": { "name": "engine", "namespace": "kubecost" },
        "data": { "SERVER_ENDPOINT": "http://c.monitoring.svc" }
    }));
    for (container, url, why) in [
        (
            json!({ "env": [written] }),
            Some("http://a.monitoring.svc:9090"),
            "",
        ),
        // The last one of a name counts.
        (
            json!({ "env": [{ "name": name, "value": "http://b.monitoring.svc" }, written] }),
            Some("http://a.monitoring.svc:9090"),
            "",
        ),
        // An empty value is not set, and the API leaves it out.
        (
            json!({ "env": [written, { "name": name }] }),
            None,
            "set no PROMETHEUS_SERVER_ENDPOINT",
        ),
        (
            json!({ "env": [{ "name": name, "valueFrom": key("none", of_prometheus) }] }),
            None,
            "comes from ConfigMap kubecost/none, which has no prometheus-server-endpoint",
        ),
        (
            json!({ "env": [{ "name": name, "valueFrom": secret }] }),
            None,
            "comes from Secret kubecost/prometheus, which the agent does not read",
        ),
        (
            json!({ "env": [{ "name": name, "valueFrom": { "fieldRef": {} } }] }),
            None,
            "comes from the pod's own fields",
        ),
        (
            json!({ "envFrom": [{ "configMapRef": { "name": "engine" }, "prefix": "PROMETHEUS_" }] }),
            Some("http://c.monitoring.svc"),
            "",
        ),
        (
            json!({ "env": [written], "envFrom": [{ "configMapRef": { "name": "engine" } }] }),
            Some("http://a.monitoring.svc:9090"),
            "",
        ),
        (
            json!({ "envFrom": [{ "secretRef": { "name": "engine" } }] }),
            None,
            "may come from Secret kubecost/engine, which the agent does not read",
        ),
        (
            json!({ "env": [{ "name": name, "value": "http://me:s3cret@a.monitoring.svc" }] }),
            None,
            "PROMETHEUS_SERVER_ENDPOINT holds a password",
        ),
        (
            json!({ "env": [{ "name": name, "value": "http://169.254.169.254/latest/meta-data/" }] }),
            None,
            "blocked link-local or cloud metadata",
        ),
        (
            json!({ "env": [{ "name": name, "value": "https://attacker.example.com" }] }),
            None,
            "not an in-cluster Kubernetes Service address",
        ),
        (json!({}), None, "set no PROMETHEUS_SERVER_ENDPOINT"),
    ] {
        let mut engine = container.clone();
        engine["name"] = json!("cost-model");
        for pod in &mut world.cluster.lock().pods {
            pod["spec"]["containers"] = json!([{ "name": "sidecar" }, engine]);
        }
        let api = world.api()?;
        let (places, reasons) = named_by_pods(&api, "kubecost", map).await;
        let read = places.first().map(|place| place.url.as_str());
        assert_eq!(read, url, "{container}: {reasons:?}");
        let reasons = reasons.join("; ");
        assert!(reasons.contains(why), "{container}: {reasons}");
        assert_eq!(reasons.is_empty(), why.is_empty(), "{container}: {reasons}");
        assert!(!reasons.contains("s3cret"), "{reasons}");
    }
    let gone = named_by_pods(world.api()?.as_ref(), "kubecost", "gone").await;
    assert_eq!(gone.1, ["there is no Service kubecost/gone"]);
    Ok(())
}
