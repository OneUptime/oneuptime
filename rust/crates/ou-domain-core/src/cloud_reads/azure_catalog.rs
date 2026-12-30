//! What a read of an Azure connection reads of each resource type (Node's `AZURE_KEY_METRICS`,
//! `Types/Cloud/CloudKeyMetrics.ts`, written down by
//! `Scripts/RustCodegen/GenerateCloudReadCatalog.js` as `azure_catalog.json`): its key metrics,
//! each with the grain the catalog marks it with and the dimension it alone is split by, the
//! deprecated ones still read for the monitors built on them, and the dimension every metric of
//! the type is split by.

use serde::Deserialize;
use std::sync::LazyLock;

/// The grain a key metric is marked with when Azure Monitor keeps it at five minutes at its
/// finest: read in a five-minute call of its own every [`AZURE_FIVE_MINUTE_READ_MINUTES`].
pub const AZURE_FIVE_MINUTE_GRAIN: &str = "PT5M";
/// How often the five-minute call is made.
pub const AZURE_FIVE_MINUTE_READ_MINUTES: i64 = 15;
/// The grain a key metric is marked with when Azure Monitor keeps it at an hour at its finest
/// (`AZURE_HOURLY_GRAIN`).
pub const AZURE_HOURLY_GRAIN: &str = "PT1H";
/// The grain a key metric is marked with when Azure Monitor keeps it at six hours at its finest
/// (`AZURE_SIX_HOURLY_GRAIN`).
pub const AZURE_SIX_HOURLY_GRAIN: &str = "PT6H";
/// The prefix of a split series' dimension attribute (`metadata_entityname`).
pub const AZURE_DIMENSION_ATTRIBUTE_PREFIX: &str = "metadata_";

/// One key metric (`AzureKeyMetric`).
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct AzureKeyMetric {
    /// Azure Monitor's name.
    pub name: String,
    /// What it is about, for a resource's Metrics card (`CloudKeyMetricGroup`).
    #[serde(default)]
    pub group: String,
    /// The grain the catalog marks it with, when it does.
    #[serde(default)]
    pub grain: Option<String>,
    /// Only some resources of the type report it (`CloudKeyMetricCondition`).
    #[serde(default, rename = "onlyWhen")]
    pub only_when: Option<String>,
    /// The dimension it alone is read split by.
    #[serde(default, rename = "splitBy")]
    pub split_by: Option<String>,
}

/// A type's key metrics (`AzureTypeKeyMetrics`).
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct AzureTypeKeyMetrics {
    /// The ARM type, as the catalog spells it.
    #[serde(rename = "type")]
    pub resource_type: String,
    /// Its key metrics, in order.
    pub metrics: Vec<AzureKeyMetric>,
    /// Deprecated metrics still read.
    #[serde(default)]
    pub retired: Vec<String>,
    /// The dimension every metric of the type is split by.
    #[serde(default, rename = "splitByDimension")]
    pub split_by_dimension: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    max_metrics_per_resource: usize,
    key_metric_split_top: usize,
    max_split_series_per_metric: usize,
    types: Vec<AzureTypeKeyMetrics>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!("azure_catalog.json")).unwrap_or_else(|error| {
        tracing::error!(%error, "The Azure key metric catalog could not be read.");
        Catalog {
            max_metrics_per_resource: 20,
            key_metric_split_top: 10,
            max_split_series_per_metric: 1000,
            types: Vec::new(),
        }
    })
});

/// The most metrics read of one resource (`AZURE_MAX_METRICS_PER_RESOURCE`): Azure Monitor's
/// limit for one call.
pub fn max_metrics_per_resource() -> usize {
    CATALOG.max_metrics_per_resource
}

/// Series a key metric split alone asks for at most (`AZURE_KEY_METRIC_SPLIT_TOP`).
pub fn key_metric_split_top() -> usize {
    CATALOG.key_metric_split_top
}

/// Series a namespace's metric is split into at most (`AZURE_MAX_SPLIT_SERIES_PER_METRIC`).
pub fn max_split_series_per_metric() -> usize {
    CATALOG.max_split_series_per_metric
}

/// Every Azure resource type's key metrics in catalog order (`AZURE_KEY_METRICS`).
#[cfg(test)]
pub fn all_types() -> &'static [AzureTypeKeyMetrics] {
    &CATALOG.types
}

/// A type's key metrics, whatever case it is spelled in (`getAzureKeyMetrics`).
pub fn key_metrics(resource_type: &str) -> Option<&'static AzureTypeKeyMetrics> {
    let wanted = resource_type.trim();
    CATALOG
        .types
        .iter()
        .find(|entry| entry.resource_type.eq_ignore_ascii_case(wanted))
}

/// Every metric a read asks of a resource of the type, in order: its key metrics, then the
/// deprecated ones (`getAzureReadMetricNames`).
pub fn read_metric_names(key_metrics: &AzureTypeKeyMetrics) -> Vec<&str> {
    key_metrics
        .metrics
        .iter()
        .map(|metric| metric.name.as_str())
        .chain(key_metrics.retired.iter().map(String::as_str))
        .collect()
}

/// Whether a key metric of the type is marked as read at five minutes
/// (`isAzureFiveMinuteKeyMetric`).
pub fn is_five_minute_key_metric(resource_type: &str, metric_name: &str) -> bool {
    key_metrics(resource_type).is_some_and(|entry| {
        entry.metrics.iter().any(|metric| {
            metric.grain.as_deref() == Some(AZURE_FIVE_MINUTE_GRAIN)
                && metric.name.eq_ignore_ascii_case(metric_name.trim())
        })
    })
}

/// The dimension this key metric of the type alone is read split by (`getAzureKeyMetricSplit`).
pub fn key_metric_split(resource_type: &str, metric_name: &str) -> Option<&'static str> {
    key_metrics(resource_type)?
        .metrics
        .iter()
        .find(|metric| metric.name.eq_ignore_ascii_case(metric_name.trim()))?
        .split_by
        .as_deref()
}

/// A metric's name as stored: `azure_<name, spaces as underscores>_<aggregation>`, lowercase
/// (`getAzureStoredMetricName`).
pub fn stored_metric_name(metric_name: &str, aggregation: &str) -> String {
    format!("azure_{}_{aggregation}", metric_name.replace(' ', "_")).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalog_holds_nodes_key_metrics() {
        let vm = key_metrics("microsoft.compute/VIRTUALMACHINES");
        assert!(vm.is_some_and(|entry| read_metric_names(entry).contains(&"Percentage CPU")));
        assert_eq!(max_metrics_per_resource(), 20);
        assert_eq!(
            key_metrics("Microsoft.ServiceBus/namespaces")
                .and_then(|entry| entry.split_by_dimension.as_deref()),
            Some("EntityName")
        );
        assert_eq!(
            stored_metric_name("Percentage CPU", "Average"),
            "azure_percentage_cpu_average"
        );
        assert!(key_metrics("Microsoft.Unknown/things").is_none());
    }

    #[test]
    fn azure_catalog_coverage_push_helpers() {
        assert!(key_metric_split_top() > 0);
        assert!(max_split_series_per_metric() > 0);
        assert!(!all_types().is_empty());
        assert!(!is_five_minute_key_metric(
            "Microsoft.Unknown/things",
            "Cpu"
        ));
        // Exercise both true/false paths on catalog entries
        let mut saw_five_min = false;
        let mut saw_split = false;
        for entry in all_types() {
            for metric in &entry.metrics {
                if metric.grain.as_deref() == Some(AZURE_FIVE_MINUTE_GRAIN) && !saw_five_min {
                    assert!(is_five_minute_key_metric(
                        &entry.resource_type,
                        &metric.name
                    ));
                    saw_five_min = true;
                }
                if metric.split_by.is_some() && !saw_split {
                    assert!(key_metric_split(&entry.resource_type, &metric.name).is_some());
                    saw_split = true;
                }
            }
        }
        assert!(key_metric_split("Microsoft.Unknown/things", "Cpu").is_none());
    }
}
