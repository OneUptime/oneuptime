//! Where the metrics collector is sent for an engine's prices, asked over HTTP of each engine as
//! its chart installs it.

use super::super::price_metrics::{tell, Known, PriceMetrics, PricedEngine};
use super::super::*;
use super::world::{Failure, World, KUBECOST_2, KUBECOST_3, OPENCOST};
use super::TestResult;
use crate::health::{HealthState, ScrapeTargetGroup};
use crate::test_support::LogCapture;
use serde_json::json;
use std::sync::Arc;

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);

const WITH_PRICES: &str = "# TYPE node_total_hourly_cost gauge
up 1
node_total_hourly_cost{node=\"a\"} 0.19
";
/// What Kubecost 3's aggregator says of itself.
const WITHOUT_PRICES: &str = "# HELP node_total_hourly_cost\ngo_goroutines 12\n";

/// The metrics that programs serve: their Service, the path and the text.
type Metrics = Vec<(&'static str, &'static str, &'static str)>;

/// Asks for the prices of engines, and keeps what the health page is told.
struct Asking {
    prices: PriceMetrics,
    health: Arc<HealthState>,
    known: Known,
}

impl Asking {
    fn of(world: &World) -> Result<Self, Failure> {
        let health = Arc::new(HealthState::new("test"));
        let api = Ok(world.api()?);
        Ok(Self {
            prices: PriceMetrics::new(world.http.clone(), api, health.clone()),
            health,
            known: Known::default(),
        })
    }

    /// Looks once for the prices of the engine that `cost.engine.url` names, and returns after how
    /// long it looks again.
    async fn look(&mut self, world: &World, url: &str) -> Result<Duration, Failure> {
        let engine = priced(world, url).await?;
        Ok(self.prices.look(Some(engine), &mut self.known).await)
    }

    /// The addresses that the collector is sent to.
    fn targets(&self) -> Vec<String> {
        let address = |group: ScrapeTargetGroup| {
            let path = group.labels.get("__metrics_path__");
            let path = path.map(String::as_str).unwrap_or_default();
            format!("{}{path}", group.targets.join(","))
        };
        let groups = self.health.scrape_targets();
        groups.into_iter().map(address).collect()
    }

    fn why_none(&self) -> String {
        let told = self.health.snapshot();
        told.cost_engine_metrics_error.unwrap_or_default()
    }
}

/// What the prices of the engine that `cost.engine.url` names are looked for by.
async fn priced(world: &World, url: &str) -> Result<PricedEngine, Failure> {
    let mut engines = world.engines(url, false)?;
    Ok(engines.engine_to_read().await?.priced())
}

/// Waits until it is so.
async fn until(is_so: impl Fn() -> bool) {
    while !is_so() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The address of `path` at the Service `name.namespace`, as the collector is told it.
fn target(world: &World, service: &str, path: &str) -> String {
    let address = world.address(service);
    format!("{}{path}", address.trim_start_matches("http://"))
}

#[tokio::test]
async fn each_engine_serves_its_prices_in_its_own_place() -> TestResult {
    const ANALYZER: &str = "kubecost/kubecost-cost-analyzer";
    const FRONTEND: &str = "kubecost/kubecost-frontend";
    const FINOPS_AGENT: &str = "kubecost/kubecost-finopsagent";
    const OF_OPENCOST: &str = "opencost/opencost";
    let own = "/metrics";
    // What a web page puts before the paths of the engine behind it.
    let front = "/model/metrics";
    for (installed, engine, before, metrics, expected) in [
        // Kubecost 2 by its web page, also when it runs a FinOps agent beside its cost model.
        (
            vec![KUBECOST_2],
            ANALYZER,
            "/model",
            vec![(ANALYZER, front, WITH_PRICES)],
            ("kubecost-cost-analyzer.kubecost", front),
        ),
        (
            vec![KUBECOST_2, KUBECOST_3],
            ANALYZER,
            "/model",
            vec![
                (FINOPS_AGENT, own, WITH_PRICES),
                (ANALYZER, front, WITH_PRICES),
            ],
            ("kubecost-cost-analyzer.kubecost", front),
        ),
        // Kubecost 3, whose aggregator starts and then has metrics of its own.
        (
            vec![KUBECOST_3],
            FRONTEND,
            "/model",
            vec![(FINOPS_AGENT, own, WITH_PRICES)],
            ("kubecost-finopsagent.kubecost", own),
        ),
        (
            vec![KUBECOST_3],
            FRONTEND,
            "/model",
            vec![
                (FRONTEND, front, WITHOUT_PRICES),
                (FINOPS_AGENT, own, WITH_PRICES),
            ],
            ("kubecost-finopsagent.kubecost", own),
        ),
        // OpenCost by its API and by its web page.
        (
            vec![OPENCOST],
            OF_OPENCOST,
            "",
            vec![(OF_OPENCOST, own, WITH_PRICES)],
            ("opencost.opencost", own),
        ),
        (
            vec![OPENCOST],
            OF_OPENCOST,
            "/model",
            vec![(OF_OPENCOST, front, WITH_PRICES)],
            ("opencost.opencost", front),
        ),
    ] {
        let metrics: Metrics = metrics;
        let case = format!("{installed:?} {metrics:?}");
        let world = World::with(&installed, vec![(engine, before, vec!["prod"])]).await?;
        world.cluster.lock().metrics = metrics;
        let (namespace, name) = engine.split_once('/').ok_or("no namespace")?;
        let mut asking = Asking::of(&world)?;
        let url = world.address(&format!("{name}.{namespace}"));
        assert_eq!(asking.look(&world, &url).await?, HOUR, "{case}");
        let (service, path) = expected;
        assert_eq!(asking.targets(), [target(&world, service, path)], "{case}");
        assert_eq!(asking.why_none(), "", "{case}");
        let found = asking.health.snapshot().cost_engine_metrics_url;
        assert_eq!(
            found,
            Some(format!("{}{path}", world.address(service))),
            "{case}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_engine_without_prices_says_what_was_tried() -> TestResult {
    const FRONTEND: &str = "kubecost/kubecost-frontend";
    const FINOPS_AGENT: &str = "kubecost/kubecost-finopsagent";
    let web_page = "/metrics: a web page, no metrics; ";
    for (installed, metrics, is_api_down, reasons) in [
        (
            KUBECOST_3,
            vec![(FINOPS_AGENT, "/metrics", WITHOUT_PRICES)],
            false,
            vec![web_page, "/metrics: metrics without a price"],
        ),
        (
            KUBECOST_3,
            vec![],
            false,
            vec![web_page, "/metrics: HTTP 404"],
        ),
        (
            OPENCOST,
            vec![],
            false,
            vec![
                web_page,
                "no FinOps agent of a Kubecost 3 in namespace kubecost",
            ],
        ),
        (
            KUBECOST_3,
            vec![],
            true,
            vec![
                web_page,
                "could not look for Kubecost 3's FinOps agent in namespace kubecost",
                "etcd has no leader",
            ],
        ),
    ] {
        let metrics: Metrics = metrics;
        let case = format!("{installed} {metrics:?} {is_api_down}");
        let world = World::with(&[installed], vec![(FRONTEND, "/model", vec!["prod"])]).await?;
        {
            let mut cluster = world.cluster.lock();
            cluster.metrics = metrics;
            cluster.is_api_down = is_api_down;
        }
        let mut asking = Asking::of(&world)?;
        let url = world.address("kubecost-frontend.kubecost");
        assert_eq!(asking.look(&world, &url).await?, MINUTE, "{case}");
        assert_eq!(asking.targets(), Vec::<String>::new(), "{case}");
        let why = asking.why_none();
        for reason in reasons {
            assert!(why.contains(reason), "{case}: {why}");
        }
    }

    // Behind an ingress nobody knows its namespace, and an OpenCost has no FinOps agent.
    let world = World::with(&[OPENCOST], Vec::new()).await?;
    let ingress = world.address("kubecost.example.com").replace(".svc", "");
    for url in [ingress, world.address("opencost.opencost")] {
        let mut asking = Asking::of(&world)?;
        asking.look(&world, &url).await?;
        let not_found = "HTTP 404 Not Found";
        let expected = format!("{url}/metrics: {not_found}; {url}/model/metrics: {not_found}");
        assert_eq!(asking.why_none(), expected);
    }
    Ok(())
}

#[tokio::test]
async fn the_collector_is_answered_once_the_engine_has_started() -> TestResult {
    let of_chart = "oneuptime/oneuptime-opencost";
    let world = World::with(&[], vec![(of_chart, "", vec!["prod"])]).await?;
    {
        let mut cluster = world.cluster.lock();
        cluster.are_engines_down = true;
        cluster.metrics = vec![(of_chart, "/metrics", WITH_PRICES)];
    }
    let settings = world.settings(&world.address("oneuptime-opencost.oneuptime"), false);
    let mut was_empty = false;
    let health = world
        .collect_until_told(settings, |cluster, health| {
            let looks = cluster
                .asked
                .iter()
                .filter(|at| at.ends_with("svc/metrics"));
            if cluster.are_engines_down && looks.count() >= 3 {
                was_empty = health.scrape_targets().is_empty();
                cluster.are_engines_down = false;
            }
            !health.scrape_targets().is_empty()
        })
        .await?;
    assert!(was_empty);
    let address = target(&world, "oneuptime-opencost.oneuptime", "");
    assert_eq!(
        serde_json::to_value(health.scrape_targets())?,
        json!([{
            "targets": [address],
            "labels": { "__metrics_path__": "/metrics", "__scheme__": "http" }
        }])
    );
    // Outside a test it looks each minute, however seldom it reads the costs.
    let asking = Asking::of(&world)?;
    assert_eq!(asking.prices.look_again_after, MINUTE);
    Ok(())
}

#[tokio::test]
async fn an_engine_that_is_away_for_a_moment_stays_the_target() -> TestResult {
    let engine = "opencost/opencost";
    let world = World::with(&[OPENCOST], vec![(engine, "", vec!["prod"])]).await?;
    world.cluster.lock().metrics = vec![(engine, "/metrics", WITH_PRICES)];
    let log = LogCapture::start()?;
    let mut asking = Asking::of(&world)?;
    let url = world.address("opencost.opencost");
    let there = [target(&world, "opencost.opencost", "/metrics")];
    for (is_away, next_look_after) in [(false, HOUR), (true, MINUTE), (true, MINUTE), (false, HOUR)]
    {
        world.cluster.lock().are_engines_down = is_away;
        assert_eq!(asking.look(&world, &url).await?, next_look_after);
        assert_eq!(asking.targets(), there);
        assert_eq!(asking.why_none(), "");
    }
    let log = log.text()?;
    let (found, missing) = ("serves its price metrics here", "found no price metrics");
    assert_eq!(log.matches(found).count(), 1, "{log}");
    assert_eq!(log.matches(missing).count(), 1, "{log}");
    Ok(())
}

#[tokio::test]
async fn another_engine_is_looked_at_at_once_and_never_gets_the_place_of_the_last_one() -> TestResult
{
    let (first, second) = ("opencost/opencost", "kubecost/kubecost-frontend");
    let engines = vec![(first, "", vec!["prod"]), (second, "/model", vec!["prod"])];
    let world = World::with(&[OPENCOST], engines).await?;
    world.cluster.lock().metrics = vec![(first, "/metrics", WITH_PRICES)];
    let asking = Asking::of(&world)?;
    let (in_use, engine) = watch::channel(None);
    let looking = asking.prices.keep_looking(engine);
    let watching = async {
        assert_eq!(asking.targets(), Vec::<String>::new());
        let engine = priced(&world, &world.address("opencost.opencost")).await?;
        tell(&in_use, Some(engine.clone()));
        until(|| !asking.targets().is_empty()).await;
        let other = priced(&world, &world.address("kubecost-frontend.kubecost")).await?;
        tell(&in_use, Some(other));
        until(|| asking.targets().is_empty() && !asking.why_none().is_empty()).await;
        // And nothing is scraped while there is no engine.
        tell(&in_use, Some(engine));
        until(|| !asking.targets().is_empty()).await;
        tell(&in_use, None);
        until(|| asking.targets().is_empty()).await;
        assert_eq!(asking.why_none(), "");
        Ok::<_, Failure>(())
    };
    tokio::select! {
        ended = watching => ended,
        () = looking => Err("stopped looking".into()),
    }
}
