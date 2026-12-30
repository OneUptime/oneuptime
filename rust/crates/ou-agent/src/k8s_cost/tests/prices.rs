//! Where OneUptime is told that the prices come from, asked of each engine as its chart installs it.

use super::super::*;
use super::world::{Failure, World, KUBECOST_2, KUBECOST_3, OPENCOST};
use super::TestResult;
use serde_json::json;
use std::time::Instant;

const BUNDLED: &str = "oneuptime/oneuptime-opencost";
const OWN_OPENCOST: &str = "opencost/opencost";
const KUBECOST_2_AT: &str = "kubecost/kubecost-cost-analyzer";
const KUBECOST_3_AT: &str = "kubecost/kubecost-frontend";
const KUBECOST_3_NODES: &str = "/assets?window=2d&accumulate=true&filter=assetType%3A%22node%22";

/// What the engine `at` tells of its prices with the costs of the last hour, when it gives these
/// answers and the chart this word about its own OpenCost.
async fn told(
    installed: Option<&str>,
    at: &'static str,
    answers: &[(&'static str, Value)],
    rate_card: &str,
) -> Result<(String, String), Failure> {
    let before = if at == BUNDLED || at == OWN_OPENCOST {
        ""
    } else {
        "/model"
    };
    let mut world = World::with(installed.as_slice(), vec![(at, before, vec!["prod"])]).await?;
    world.cluster.lock().answers.extend(answers.iter().cloned());
    world
        .more_settings
        .push(("COST_ENGINE_RATE_CARD", rate_card.to_string()));
    let bundled = world.address("oneuptime-opencost.oneuptime");
    let mut engines = world.engines(&bundled, true)?;
    let engine = engines.engine_to_read().await?;
    let now = Utc::now();
    engine.allocations(now, now).await?;
    let told = engine.told();
    assert_eq!(told.bundled_engine_unused, at != BUNDLED, "{told:?}");
    Ok((told.pricing_source, told.pricing_provider))
}

#[tokio::test]
async fn each_engine_says_whose_prices_it_has() -> TestResult {
    let provider = |name: &str| ("/clusterInfo", json!({ "provider": name }));
    let bill = |cloud: &str| {
        let bill = json!({ "active": true, "provider": cloud, "connectionStatus": "synced" });
        ("/cloudCost/status", json!([bill]))
    };
    // OpenCost and Kubecost 2 on machines of no cloud, at this rate for a core.
    let at_rate = |cpu: &str| {
        let rates = json!({ "default": { "CPU": cpu, "RAM": "0.004237" } });
        vec![provider("custom"), ("/allNodePricing", rates)]
    };
    let cluster = |provider: &str| {
        let clusters = json!([
            { "id": "staging", "provider": "GCP" },
            { "id": "prod", "provider": provider }
        ]);
        ("/clusters/status?window=2d", clusters)
    };
    // Kubecost 3 on such a machine, with what ten hours of a core came to.
    let ten_hours_at = |cpu_cost: f64| {
        let node = json!({
            "type": "Node",
            "properties": { "cluster": "prod" },
            "cpuCoreHours": 10,
            "ramByteHours": 10_737_418_240_u64,
            "cpuCost": cpu_cost,
            "ramCost": 0.04237
        });
        let nodes = (KUBECOST_3_NODES, json!([{ "node-1": node }]));
        vec![cluster("custom"), nodes]
    };
    let price_list = ("/pricing/status", json!({ "enabled": true }));

    let of_the_bundled_one = vec![
        (vec![provider("AWS"), bill("AWS")], "list-prices", "AWS"),
        (at_rate("0.031611"), "default-rates", ""),
        (at_rate("0.02"), "rate-card", ""),
        // The chart's word about it, when it is silent.
        (vec![], "rate-card", ""),
    ];
    let of_opencost = vec![
        (vec![provider("Azure")], "list-prices", "Azure"),
        (vec![provider("CSV")], "rate-card", ""),
        (at_rate("0.031611"), "default-rates", ""),
        // That word is not about an engine of the cluster's own.
        (vec![], "unknown", ""),
    ];
    let with_bill = "billing-integration";
    let of_kubecost_2 = vec![
        (vec![provider("AWS"), bill("GCP")], "list-prices", "AWS"),
        (vec![provider("AWS"), bill("AWS")], with_bill, "AWS"),
        (at_rate("0.031611"), "default-rates", ""),
        (at_rate("0.02"), "rate-card", ""),
    ];
    let of_kubecost_3 = vec![
        (vec![cluster("AWS")], "list-prices", "AWS"),
        (vec![cluster("AWS"), bill("AWS")], with_bill, "AWS"),
        (vec![cluster("AWS"), price_list], "rate-card", ""),
        (ten_hours_at(0.31611), "default-rates", ""),
        (ten_hours_at(0.2), "rate-card", ""),
        (vec![], "unknown", ""),
    ];
    for (installed, at, cases) in [
        (None, BUNDLED, of_the_bundled_one),
        (Some(OPENCOST), OWN_OPENCOST, of_opencost),
        (Some(KUBECOST_2), KUBECOST_2_AT, of_kubecost_2),
        (Some(KUBECOST_3), KUBECOST_3_AT, of_kubecost_3),
    ] {
        for (answers, source, cloud) in cases {
            let told = told(installed, at, &answers, "true").await?;
            let expected = (source.to_string(), cloud.to_string());
            assert_eq!(told, expected, "{at} {answers:?}");
        }
    }
    let told = told(None, BUNDLED, &[], "false").await?;
    assert_eq!(told.0, "default-rates");
    Ok(())
}

#[tokio::test]
async fn an_engine_is_asked_again_hourly_and_at_every_hour_until_it_can_say() -> TestResult {
    let engines = vec![(KUBECOST_3_AT, "/model", vec!["prod"])];
    let world = World::with(&[KUBECOST_3], engines).await?;
    let mut engines = world.engines("auto", false)?;
    let engine = engines.engine_to_read().await?;
    let now = Utc::now();
    let clusters = "/clusters/status?window=2d";
    let has_provider = |provider: &str| json!([{ "id": "prod", "provider": provider }]);
    let hour = Duration::from_secs(60 * 60);

    // Its aggregator has not collected the cluster yet.
    engine.allocations(now, now).await?;
    assert_eq!(engine.told().pricing_source, "unknown");
    let answer = (clusters, has_provider("AWS"));
    world.cluster.lock().answers.extend([answer]);
    engine.allocations(now, now).await?;
    assert_eq!(engine.told().pricing_provider, "AWS");

    // Once it has said it, it is asked an hour later.
    let answer = (clusters, has_provider("GCP"));
    world.cluster.lock().answers.extend([answer]);
    engine.allocations(now, now).await?;
    assert_eq!(engine.told().pricing_provider, "AWS");
    engine.prices_told_at = Instant::now().checked_sub(hour);
    engine.allocations(now, now).await?;
    assert_eq!(engine.told().pricing_provider, "GCP");

    // Its silence takes nothing back.
    world.cluster.lock().answers.clear();
    engine.prices_told_at = Instant::now().checked_sub(hour);
    engine.allocations(now, now).await?;
    let told = engine.told();
    assert_eq!(
        (told.pricing_source.as_str(), told.pricing_provider.as_str()),
        ("list-prices", "GCP")
    );
    Ok(())
}
