//! Where the prices of a cost engine come from, as the engine itself says. OneUptime shows it under
//! the costs: at the rates that OpenCost brings, they can be far from what the hardware costs.

use super::readings::entry_of;
use super::CostEngineClient;
use serde_json::Value;

/// Where prices come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum PriceSource {
    /// The public price list of a cloud.
    ListPrices,
    /// That list, and a day and a half later what the cloud's bill says.
    BillingIntegration,
    /// Rates or a list that somebody set.
    RateCard,
    /// The rates that OpenCost brings.
    DefaultRates,
    /// The engine did not say.
    #[default]
    Unknown,
}

impl PriceSource {
    /// What OneUptime calls it.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::ListPrices => "list-prices",
            Self::BillingIntegration => "billing-integration",
            Self::RateCard => "rate-card",
            Self::DefaultRates => "default-rates",
            Self::Unknown => "unknown",
        }
    }
}

/// Where the prices of an engine come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Prices {
    pub(super) source: PriceSource,
    /// The cloud whose list it is, or nothing.
    pub(super) cloud: &'static str,
}

impl From<PriceSource> for Prices {
    fn from(source: PriceSource) -> Self {
        Self { source, cloud: "" }
    }
}

/// The clouds whose list prices OpenCost knows, by the names it gives them.
const CLOUDS: [&str; 11] = [
    "AWS",
    "GCP",
    "Azure",
    "Alibaba",
    "Scaleway",
    "Oracle",
    "OTC",
    "DigitalOcean",
    "OVH",
    "STACKIT",
    "IBM",
];

/// What OpenCost brings for a core-hour and for a GiB-hour.
const DEFAULT_RATES: Rates = Rates {
    core_hour: 0.031611,
    gib_hour: 0.004237,
};

/// How Kubecost calls the connection to a cloud's bill that works.
const CONNECTED: [&str; 5] = [
    "connection successful",
    "synced",
    "syncing",
    "rebuilding",
    "repairing",
];

/// Yesterday and today: Kubecost 3 keeps them by the day, and may not have the last hours yet.
const PERIOD: &[(&str, &str)] = &[("window", "2d")];
const NODES: &[(&str, &str)] = &[
    ("window", "2d"),
    ("accumulate", "true"),
    ("filter", "assetType:\"node\""),
];

/// Asks the engine behind `client` where its prices come from. `cluster` is what it calls this
/// cluster. `has_rate_card` is what the chart knows of the OpenCost it brought, for when that one
/// cannot say.
pub(super) async fn prices_of(
    client: &CostEngineClient,
    cluster: &str,
    has_rate_card: Option<bool>,
) -> Prices {
    let is_kubecost = client.engine_kind() == Some("Kubecost");
    let about_cluster = match client.data("clusterInfo", &[]).await {
        None if is_kubecost => return prices_of_kubecost_3(client, cluster).await,
        answer => answer.unwrap_or_default(),
    };
    let provider = provider_of(&about_cluster);
    let rates = if provider.eq_ignore_ascii_case("custom") {
        client.data("allNodePricing", &[]).await.unwrap_or_default()
    } else {
        Value::Null
    };
    let mut prices = prices_from(provider, &rates, has_rate_card);
    if is_kubecost && prices.source == PriceSource::ListPrices {
        let integrations = client.data("cloudCost/status", &[]).await;
        if reads_bill(&integrations.unwrap_or_default(), prices.cloud) {
            prices.source = PriceSource::BillingIntegration;
        }
    }
    prices
}

/// Kubecost 3 has other addresses for it than OpenCost and Kubecost 2.
async fn prices_of_kubecost_3(client: &CostEngineClient, cluster: &str) -> Prices {
    let (price_list, clusters, integrations, assets) = tokio::join!(
        client.data("pricing/status", &[]),
        client.data("clusters/status", PERIOD),
        client.data("cloudCost/status", &[]),
        client.data("assets", NODES),
    );
    let said = Kubecost3 {
        price_list: price_list.unwrap_or_default(),
        clusters: clusters.unwrap_or_default(),
        integrations: integrations.unwrap_or_default(),
        assets: assets.unwrap_or_default(),
    };
    said.prices(cluster)
}

/// Where prices come from when the engine found `provider` in the nodes and has the `rates` for
/// nodes of no cloud. A cloud's known machines have its list prices also beside a rate card.
fn prices_from(provider: &str, rates: &Value, has_rate_card: Option<bool>) -> Prices {
    if let Some(prices) = prices_by_name(provider) {
        return prices;
    }
    let is_custom = provider.eq_ignore_ascii_case("custom");
    if is_custom {
        if let Some(rates) = Rates::for_no_cloud(rates) {
            return rates.source(1e-7).into();
        }
    }
    match has_rate_card {
        Some(true) => PriceSource::RateCard,
        Some(false) if is_custom || provider.is_empty() => PriceSource::DefaultRates,
        _ => PriceSource::Unknown,
    }
    .into()
}

/// A provider whose name alone says where the prices come from.
fn prices_by_name(provider: &str) -> Option<Prices> {
    if provider.eq_ignore_ascii_case("CSV") {
        return Some(PriceSource::RateCard.into());
    }
    let source = PriceSource::ListPrices;
    let mut clouds = CLOUDS.into_iter();
    let cloud = clouds.find(|cloud| cloud.eq_ignore_ascii_case(provider))?;
    Some(Prices { source, cloud })
}

fn provider_of(entry: &Value) -> &str {
    entry["provider"].as_str().unwrap_or_default().trim()
}

/// What a Kubecost 3 answers about its prices.
struct Kubecost3 {
    /// Whether somebody gave it a price list.
    price_list: Value,
    clusters: Value,
    /// The bills it reads.
    integrations: Value,
    /// What the nodes cost.
    assets: Value,
}

impl Kubecost3 {
    fn prices(&self, cluster: &str) -> Prices {
        if self.price_list["enabled"] == true {
            return PriceSource::RateCard.into();
        }
        let Some(entry) = entry_of(&self.clusters, cluster) else {
            return Prices::default();
        };
        let provider = provider_of(entry);
        if let Some(mut prices) = prices_by_name(provider) {
            if reads_bill(&self.integrations, prices.cloud) {
                prices.source = PriceSource::BillingIntegration;
            }
            return prices;
        }
        if !provider.eq_ignore_ascii_case("custom") {
            return Prices::default();
        }
        let cluster = entry["id"].as_str().unwrap_or(cluster);
        let rates = Rates::paid_for_nodes(&self.assets, cluster);
        // What it cost, divided by how long it ran, is not exact.
        rates.map_or_else(Prices::default, |rates| rates.source(1e-3).into())
    }
}

/// Whether one of the `integrations` of a Kubecost reads the bill of `cloud`.
fn reads_bill(integrations: &Value, cloud: &str) -> bool {
    let does = |integration: &Value| {
        let text = |name: &str| integration[name].as_str().unwrap_or_default().trim();
        let connection = text("connectionStatus").to_ascii_lowercase();
        integration["active"] == true
            && text("provider").eq_ignore_ascii_case(cloud)
            && CONNECTED.contains(&connection.as_str())
    };
    let integrations = integrations.as_array().filter(|_| !cloud.is_empty());
    integrations.is_some_and(|integrations| integrations.iter().any(does))
}

/// What an hour of a core and of a GiB costs.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rates {
    core_hour: f64,
    gib_hour: f64,
}

impl Rates {
    /// The rates for nodes of no cloud, from what an OpenCost or a Kubecost 2 says of all of its.
    fn for_no_cloud(all: &Value) -> Option<Self> {
        let rates = all.get("default")?;
        let (cpu, ram) = (&rates["CPU"], &rates["RAM"]);
        (!cpu.is_null() || !ram.is_null()).then(|| Self {
            core_hour: number(cpu),
            gib_hour: number(ram),
        })
    }

    /// What a Kubecost 3 charged for the nodes of `cluster`. Spot nodes have rates of their own.
    fn paid_for_nodes(assets: &Value, cluster: &str) -> Option<Self> {
        let sets = assets.as_array()?.iter().filter_map(Value::as_object);
        let [mut cpu, mut core_hours, mut ram, mut gib_hours] = [0.0; 4];
        for asset in sets.flat_map(|set| set.values()) {
            let is_here = cluster.is_empty() || asset["properties"]["cluster"] == cluster;
            if asset["type"] == "Node" && is_here && number(&asset["preemptible"]) <= 0.0 {
                cpu += number(&asset["cpuCost"]);
                core_hours += number(&asset["cpuCoreHours"]);
                ram += number(&asset["ramCost"]);
                gib_hours += number(&asset["ramByteHours"]) / f64::from(1 << 30);
            }
        }
        let has_run = core_hours > 0.0 && gib_hours > 0.0;
        has_run.then_some(Self {
            core_hour: cpu / core_hours,
            gib_hour: ram / gib_hours,
        })
    }

    /// Whether they are the ones that OpenCost brings, up to this part of them, or somebody's own.
    fn source(self, tolerance: f64) -> PriceSource {
        let is_near = |rate: f64, brought: f64| (rate - brought).abs() <= brought * tolerance;
        let are_brought = is_near(self.core_hour, DEFAULT_RATES.core_hour)
            && is_near(self.gib_hour, DEFAULT_RATES.gib_hour);
        if are_brought {
            PriceSource::DefaultRates
        } else {
            PriceSource::RateCard
        }
    }
}

/// A number, which may be written as text. Nothing is zero.
fn number(value: &Value) -> f64 {
    let written = || value.as_str()?.trim().parse().ok();
    let number = value.as_f64().or_else(written);
    number
        .filter(|number: &f64| number.is_finite())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::PriceSource::{DefaultRates, RateCard, Unknown};
    use super::*;
    use serde_json::json;

    fn list_prices(cloud: &'static str) -> Prices {
        let source = PriceSource::ListPrices;
        Prices { source, cloud }
    }

    #[test]
    fn an_open_cost_says_it_by_the_provider_and_the_rates_it_found() {
        let brought = json!({ "default": { "CPU": "0.031611", "RAM": 0.0042370 } });
        let own = json!({ "default": { "CPU": "0.02", "RAM": "0.003" } });
        let near = json!({ "default": { "CPU": "0.0316", "RAM": "0.004237" } });
        let half = json!({ "default": { "CPU": "0.031611" } });
        let none = json!({ "spot": { "CPU": "0.006655" } });
        for (provider, rates, has_rate_card, expected) in [
            ("AWS", &Value::Null, None, list_prices("AWS")),
            ("azure", &Value::Null, None, list_prices("Azure")),
            ("STACKIT", &Value::Null, None, list_prices("STACKIT")),
            // A rate card prices what the cloud's list does not have.
            ("GCP", &own, Some(true), list_prices("GCP")),
            ("csv", &Value::Null, None, RateCard.into()),
            ("custom", &brought, None, DefaultRates.into()),
            ("custom", &own, None, RateCard.into()),
            ("custom", &near, None, RateCard.into()),
            ("custom", &half, None, RateCard.into()),
            // The engine knows better than the chart.
            ("custom", &brought, Some(true), DefaultRates.into()),
            ("custom", &own, Some(false), RateCard.into()),
            ("custom", &none, Some(false), DefaultRates.into()),
            ("custom", &none, None, Unknown.into()),
            ("", &Value::Null, Some(true), RateCard.into()),
            ("", &Value::Null, Some(false), DefaultRates.into()),
            ("", &Value::Null, None, Unknown.into()),
            // A cloud whose prices OpenCost does not know.
            ("SomeNewCloud", &Value::Null, Some(false), Unknown.into()),
        ] {
            let prices = prices_from(provider, rates, has_rate_card);
            assert_eq!(prices, expected, "{provider} {rates} {has_rate_card:?}");
        }
    }

    /// The node of a kind cluster, as Kubecost 3.3.2 priced it.
    fn node(change: &Value) -> Value {
        let mut node = json!({
            "type": "Node",
            "properties": { "provider": "custom", "cluster": "prod-eu" },
            "cpuCoreHours": 4.595556,
            "ramByteHours": 19_395_354_429.44,
            "preemptible": 0,
            "cpuCost": 0.14527,
            "ramCost": 0.076534
        });
        if let (Some(node), Some(change)) = (node.as_object_mut(), change.as_object()) {
            node.extend(change.clone());
        }
        node
    }

    /// What a Kubecost 3 says of this cluster and another one.
    fn kubecost_3(provider: &str) -> Kubecost3 {
        Kubecost3 {
            price_list: json!({ "enabled": false, "authorized": false, "source": "" }),
            clusters: json!([
                { "id": "prod-us", "provider": "Oracle" },
                { "id": "prod-eu", "provider": provider }
            ]),
            integrations: Value::Null,
            assets: json!([null, {
                "node": node(&Value::Null),
                "management": { "type": "ClusterManagement", "totalCost": 0 }
            }]),
        }
    }

    #[test]
    fn a_kubecost_3_says_it_by_its_clusters_its_bills_and_its_nodes() {
        for (provider, expected) in [
            ("AWS", list_prices("AWS")),
            ("azure", list_prices("Azure")),
            ("CSV", RateCard.into()),
            ("custom", DefaultRates.into()),
            ("SomeNewCloud", Unknown.into()),
            ("", Unknown.into()),
        ] {
            assert_eq!(
                kubecost_3(provider).prices("prod-eu"),
                expected,
                "{provider}"
            );
            // Of which of its two clusters it is asked is not known.
            assert_eq!(kubecost_3(provider).prices(""), Prices::default());
        }

        let mut with_price_list = kubecost_3("AWS");
        with_price_list.price_list = json!({ "enabled": true, "source": "configmap" });
        assert_eq!(with_price_list.prices("prod-eu"), Prices::from(RateCard));
    }

    #[test]
    fn a_kubecost_3_is_at_the_rates_that_the_nodes_of_this_cluster_cost() {
        let own = json!({ "cpuCost": 0.0919, "ramCost": 0.0542 });
        let spot = json!({ "preemptible": 1, "cpuCost": 0.03 });
        let elsewhere = json!({ "properties": { "cluster": "prod-us" }, "cpuCost": 99 });
        for (nodes, expected) in [
            (vec![&own], RateCard),
            (vec![&Value::Null, &spot, &elsewhere], DefaultRates),
            (vec![&spot, &elsewhere], Unknown),
            // It has not collected anything yet.
            (vec![], Unknown),
        ] {
            let mut said = kubecost_3("custom");
            let nodes = nodes.into_iter().enumerate();
            let nodes: serde_json::Map<String, Value> = nodes
                .map(|(at, change)| (at.to_string(), node(change)))
                .collect();
            said.assets = json!([nodes]);
            assert_eq!(
                said.prices("prod-eu"),
                Prices::from(expected),
                "{}",
                said.assets
            );
        }
    }

    #[test]
    fn a_bill_counts_when_it_is_this_clouds_and_connected() {
        let bill = |active: bool, provider: &str, connection: &str| {
            json!([null, "AWS", {
                "active": active,
                "key": "aws-cur",
                "provider": provider,
                "connectionStatus": connection
            }])
        };
        for (integrations, is_read) in [
            (bill(true, "AWS", "Connection Successful"), true),
            (bill(true, "aws", "synced"), true),
            (bill(false, "AWS", "Connection Successful"), false),
            (bill(true, "AWS", "Failed Connection"), false),
            (bill(true, "AWS", "No Connection"), false),
            (bill(true, "AWS", "Data Missing"), false),
            (bill(true, "GCP", "Connection Successful"), false),
            (json!([]), false),
            (json!({ "data": [] }), false),
            (Value::Null, false),
        ] {
            let mut said = kubecost_3("AWS");
            said.integrations = integrations;
            let mut expected = list_prices("AWS");
            if is_read {
                expected.source = PriceSource::BillingIntegration;
            }
            assert_eq!(said.prices("prod-eu"), expected, "{}", said.integrations);
        }
        assert!(!reads_bill(&bill(true, "", "synced"), ""));
    }
}
