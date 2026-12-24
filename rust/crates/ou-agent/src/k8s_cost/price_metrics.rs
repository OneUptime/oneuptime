//! Where the cost engine serves its price metrics. The metrics collector asks the agent for that
//! address and reads the prices of the Kubernetes Cost dashboard there.

use super::engine_pods::shown;
use super::engines::addresses_in;
use crate::health::{HealthState, ScrapeTargetGroup};
use crate::k8s_logs::api::KubernetesApi;
use crate::trust::told;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::Client;
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tracing::{info, warn};
use url::Url;

/// The prices that the collector takes from an engine (`cost.metrics.metricsAllowlist`).
const PRICES: [&str; 10] = [
    "node_cpu_hourly_cost",
    "node_gpu_hourly_cost",
    "node_ram_hourly_cost",
    "node_total_hourly_cost",
    "pv_hourly_cost",
    "kubecost_cluster_management_cost",
    "kubecost_load_balancer_cost",
    "kubecost_network_zone_egress_cost",
    "kubecost_network_region_egress_cost",
    "kubecost_network_internet_egress_cost",
];

/// How the chart of the FinOps agent labels its Service. In Kubecost 3 that one has the prices.
const FINOPS_AGENT: &str = "app.kubernetes.io/part-of=finops-agent";

/// How long an address may be silent, and how much of its answer is looked through.
const SILENT_FOR: Duration = Duration::from_secs(30);
const LOOKED_THROUGH_MIB: usize = 64;

/// The engine whose prices are wanted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PricedEngine {
    /// What its API is read under.
    pub(super) url: String,
    /// The namespace that may have a FinOps agent of its own.
    pub(super) namespace: Option<String>,
}

/// Says that `engine` is the one in use now.
pub(super) fn tell(in_use: &watch::Sender<Option<PricedEngine>>, engine: Option<PricedEngine>) {
    in_use.send_if_modified(|told| {
        let is_another = *told != engine;
        *told = engine;
        is_another
    });
}

/// What is known of the engine in use.
#[derive(Debug, Default)]
pub(super) struct Known {
    engine_url: String,
    /// Where its prices are.
    prices_url: Option<String>,
    /// Why the last look did not find them.
    reasons: String,
}

/// Keeps the answer for the metrics collector up to date.
#[derive(Debug)]
pub(super) struct PriceMetrics {
    http: Client,
    api: Result<Arc<KubernetesApi>, String>,
    health: Arc<HealthState>,
    /// How long it is until the next look, after one that found the prices and after another.
    good_for: Duration,
    pub(super) look_again_after: Duration,
}

impl PriceMetrics {
    pub(super) fn new(
        http: Client,
        api: Result<Arc<KubernetesApi>, String>,
        health: Arc<HealthState>,
    ) -> Self {
        Self {
            http,
            api,
            health,
            good_for: Duration::from_secs(60 * 60),
            look_again_after: Duration::from_secs(60),
        }
    }

    /// Looks for the prices of the engine in use, at once for another one and from time to time
    /// for the same one, for as long as somebody tells which one that is.
    pub(super) async fn keep_looking(&self, mut in_use: watch::Receiver<Option<PricedEngine>>) {
        let mut known = Known::default();
        loop {
            let engine = in_use.borrow_and_update().clone();
            let look = async {
                let next_look_after = self.look(engine, &mut known).await;
                tokio::time::sleep(next_look_after).await;
            };
            tokio::select! {
                changed = in_use.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                () = look => {}
            }
        }
    }

    /// Looks for the prices of `engine` once, and returns how long that is good for.
    pub(super) async fn look(&self, engine: Option<PricedEngine>, known: &mut Known) -> Duration {
        let engine_url = engine.as_ref().map(|engine| engine.url.clone());
        let engine_url = engine_url.unwrap_or_default();
        if known.engine_url != engine_url {
            // The dashboard never shows the prices of another engine than the costs do.
            *known = Known {
                engine_url,
                ..Known::default()
            };
        }
        self.tell_health(known);
        let Some(engine) = engine else {
            return self.good_for;
        };
        let good_for = match self.find(&engine).await {
            Ok(url) => {
                if known.prices_url.as_ref() != Some(&url) {
                    let (engine, url) = (shown(&engine.url), shown(&url));
                    info!(engine, url, "the cost engine serves its price metrics here");
                }
                known.prices_url = Some(url);
                known.reasons.clear();
                self.good_for
            }
            // An engine that is away for a moment is a scrape that fails, and stays the target.
            Err(reasons) => {
                let reasons = reasons.join("; ");
                if known.reasons != reasons {
                    let engine = shown(&engine.url);
                    warn!(engine, reasons, "found no price metrics of the cost engine; the Kubernetes Cost dashboard has no new prices until they are found; cost.metrics.endpoint names them");
                }
                known.reasons = reasons;
                self.look_again_after
            }
        };
        self.tell_health(known);
        good_for
    }

    fn tell_health(&self, known: &Known) {
        let url = known.prices_url.as_deref();
        let is_missing = url.is_none() && !known.reasons.is_empty();
        self.health.set_cost_engine_metrics(
            url.map(shown),
            is_missing.then(|| known.reasons.replace('"', "'")),
        );
        let target = url.and_then(scrape_target);
        self.health.set_scrape_targets(target.into_iter().collect());
    }

    /// The first address with the prices of `engine`, or why each one has none.
    async fn find(&self, engine: &PricedEngine) -> Result<String, Vec<String>> {
        let mut reasons = Vec::new();
        for url in own_places(&engine.url) {
            match read_price(&self.http, &url).await {
                Ok(()) => return Ok(url),
                Err(why) => reasons.push(format!("{}: {why}", shown(&url))),
            }
        }
        let Some(namespace) = &engine.namespace else {
            return Err(reasons);
        };
        let agents = match &self.api {
            Ok(api) => addresses_in(api, namespace, FINOPS_AGENT).await,
            Err(why) => Err(why.clone()),
        };
        let agents = match agents {
            Ok(agents) => agents,
            Err(why) => {
                reasons.push(format!(
                    "could not look for Kubecost 3's FinOps agent in namespace {namespace}: {why}"
                ));
                return Err(reasons);
            }
        };
        if agents.is_empty() {
            reasons.push(format!(
                "no FinOps agent of a Kubecost 3 in namespace {namespace}"
            ));
        }
        for address in agents.into_values() {
            let url = format!("{address}/metrics");
            match read_price(&self.http, &url).await {
                Ok(()) => return Ok(url),
                Err(why) => reasons.push(format!("{url}: {why}")),
            }
        }
        Err(reasons)
    }
}

/// Where the engine at `url` may serve its prices itself: OpenCost and the cost model of Kubecost 2
/// at `/metrics`, the web page in front of either at `/model/metrics`.
fn own_places(url: &str) -> [String; 2] {
    let base = url.trim().trim_end_matches('/');
    let base = base.strip_suffix("/metrics").unwrap_or(base);
    [format!("{base}/metrics"), format!("{base}/model/metrics")]
}

/// Reads on at `url` until the first price of an engine, or says why it has none.
pub(super) async fn read_price(http: &Client, url: &str) -> Result<(), String> {
    let failed = |error: reqwest::Error| told(&error.without_url());
    let request = http
        .get(url)
        .header(ACCEPT, "text/plain;version=0.0.4;q=1,*/*;q=0.1");
    let mut answer = unless_silent(request.send()).await?.map_err(failed)?;
    if !answer.status().is_success() {
        return Err(format!("HTTP {}", answer.status()));
    }
    let kind = answer.headers().get(CONTENT_TYPE);
    let kind = kind.and_then(|kind| kind.to_str().ok()).unwrap_or_default();
    if kind.to_ascii_lowercase().contains("html") {
        return Err("a web page, no metrics".to_string());
    }
    let mut line_start = Vec::new();
    let mut looked_through = 0;
    while let Some(part) = unless_silent(answer.chunk()).await?.map_err(failed)? {
        if has_price(&mut line_start, &part) {
            return Ok(());
        }
        looked_through += part.len();
        if looked_through > LOOKED_THROUGH_MIB * 1024 * 1024 {
            return Err(format!("no price in its first {LOOKED_THROUGH_MIB} MiB"));
        }
    }
    Err("metrics without a price".to_string())
}

/// What comes of `answer`, unless it takes too long.
async fn unless_silent<T>(answer: impl Future<Output = T>) -> Result<T, String> {
    let answer = tokio::time::timeout(SILENT_FOR, answer).await;
    answer.map_err(|_| format!("no answer within {} seconds", SILENT_FOR.as_secs()))
}

/// Whether `part` of some metrics has a sample of a price at the start of a line. What was
/// declared without one does not count. `line_start` is how the line began in the parts before.
fn has_price(line_start: &mut Vec<u8>, part: &[u8]) -> bool {
    /// More than any price's name has.
    const NAME_BYTES: usize = 64;
    for line in part.split_inclusive(|byte| *byte == b'\n') {
        let missing = NAME_BYTES.saturating_sub(line_start.len());
        line_start.extend(line.iter().take(missing));
        let is_price = |name: &&str| {
            let rest = line_start.strip_prefix(name.as_bytes());
            rest.is_some_and(|rest| matches!(rest.first(), Some(b'{' | b' ')))
        };
        if PRICES.iter().any(is_price) {
            return true;
        }
        if line.ends_with(b"\n") {
            line_start.clear();
        }
    }
    false
}

/// What Prometheus' `http_sd` is told to scrape the metrics at `url`.
pub(super) fn scrape_target(url: &str) -> Option<ScrapeTargetGroup> {
    let url = Url::parse(url).ok()?;
    let (host, port) = (url.host_str()?, url.port_or_known_default()?);
    Some(ScrapeTargetGroup {
        targets: vec![format!("{host}:{port}")],
        labels: BTreeMap::from([
            ("__scheme__".to_string(), url.scheme().to_string()),
            ("__metrics_path__".to_string(), url.path().to_string()),
        ]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_price_is_a_sample_at_the_start_of_a_line() {
        let has = |text: &str| has_price(&mut Vec::new(), text.as_bytes());
        for price in PRICES {
            assert!(has(&format!("up 1\n{price} 0.5\n")), "{price}");
            assert!(has(&format!("{price}{{node=\"a\"}} 0.5")), "{price}");
            // Declared, with no sample yet.
            let declared = format!("# HELP {price} Its price\n# TYPE {price} gauge\n");
            assert!(!has(&declared), "{price}");
        }
        for text in [
            "",
            "go_goroutines 12\nprocess_cpu_seconds_total 3\n",
            "node_total_hourly_cost_total 1\n",
            "not node_total_hourly_cost 1\n",
            "<html>\n<p>kubecost_ node_total_hourly_cost 1</p>\n",
        ] {
            assert!(!has(text), "{text}");
        }
        // Wherever the answer is cut into parts, also within a long line before it.
        let text = format!(
            "a{{b=\"{}\"}} 1\npv_hourly_cost{{pv=\"c\"}} 0.1\n",
            "x".repeat(200)
        );
        for cut in 0..text.len() {
            let (first, second) = text.as_bytes().split_at(cut);
            let mut line_start = Vec::new();
            let is_found = has_price(&mut line_start, first) || has_price(&mut line_start, second);
            assert!(is_found, "{cut}");
        }
    }

    #[test]
    fn the_collector_is_told_the_host_the_scheme_and_the_path() {
        for (url, target, scheme, path) in [
            (
                "http://opencost.opencost.svc:9003/metrics",
                "opencost.opencost.svc:9003",
                "http",
                "/metrics",
            ),
            // The scheme's own port is written too.
            (
                "https://kubecost.example.com/model/metrics",
                "kubecost.example.com:443",
                "https",
                "/model/metrics",
            ),
            (
                "http://reader:s3cret@10.0.0.7:80/metrics",
                "10.0.0.7:80",
                "http",
                "/metrics",
            ),
            (
                "http://[fd00::7]:9003/metrics",
                "[fd00::7]:9003",
                "http",
                "/metrics",
            ),
        ] {
            let labels = [("__metrics_path__", path), ("__scheme__", scheme)];
            let labels = labels.map(|(label, value)| (label.to_string(), value.to_string()));
            let expected = ScrapeTargetGroup {
                targets: vec![target.to_string()],
                labels: BTreeMap::from(labels),
            };
            assert_eq!(scrape_target(url), Some(expected), "{url}");
        }
        assert_eq!(scrape_target("opencost"), None);
        assert_eq!(
            own_places("http://opencost.example.com/costs/metrics/"),
            [
                "http://opencost.example.com/costs/metrics",
                "http://opencost.example.com/costs/model/metrics"
            ]
        );
    }
}
