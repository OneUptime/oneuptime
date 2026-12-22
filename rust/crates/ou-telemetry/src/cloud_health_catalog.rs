//! Which readings a cloud resource type keeps for health, headlines, and recommended monitors
//! (Node's `Types/Cloud/CloudReadingKeys.ts` and `getCloudReadingKey` from
//! `Types/Cloud/CloudResourceHealth.ts`).
//!
//! Backed by `cloud_health_catalog.json`, written by
//! `Scripts/RustCodegen/GenerateCloudHealthCatalog.js`. Shared by AWS Firehose stream readings
//! (`ou-telemetry` / `ou-ingest`) and full health rule evaluation (`ou-domain-core`).

use serde::Deserialize;
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

/// Raw JSON catalog consumed by both this lightweight index and `ou-domain-core`'s full health
/// rule evaluator.
pub const HEALTH_CATALOG_JSON: &str = include_str!("cloud_health_catalog.json");

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadingCatalog {
    #[serde(default)]
    highest_of_their_series: Vec<(String, String)>,
    #[serde(default)]
    types: Vec<ReadingTypeEntry>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadingTypeEntry {
    provider: String,
    #[serde(rename = "type")]
    resource_type: String,
    #[serde(default)]
    reading_keys: BTreeSet<String>,
}

static READING_CATALOG: LazyLock<(ReadingCatalog, HashMap<String, usize>)> = LazyLock::new(|| {
    let catalog: ReadingCatalog =
        serde_json::from_str(HEALTH_CATALOG_JSON).unwrap_or_else(|error| {
            tracing::error!("The cloud health reading catalog could not be read: {error}");
            ReadingCatalog::default()
        });
    let index = catalog
        .types
        .iter()
        .enumerate()
        .map(|(at, entry)| (type_key(&entry.provider, &entry.resource_type), at))
        .collect();
    (catalog, index)
});

fn type_key(provider: &str, resource_type: &str) -> String {
    format!(
        "{}|{}",
        provider.trim().to_lowercase(),
        resource_type.trim().to_lowercase()
    )
}

/// The key a metric's readings are kept and judged under, from the name its metrics are stored
/// with (`getCloudReadingKey`): AWS's without `"amazonaws.com/"`, Azure's without `"azure_"` and
/// its aggregation, Google Cloud's metric type itself; lower case. `None` for a name of another
/// cloud.
pub fn reading_key(provider: &str, stored_metric_name: &str) -> Option<String> {
    let name = stored_metric_name.trim().to_lowercase();
    if name.is_empty() {
        return None;
    }
    match provider.trim().to_lowercase().as_str() {
        "aws" => name.strip_prefix("amazonaws.com/").map(str::to_string),
        "azure" => {
            let rest = name.strip_prefix("azure_")?;
            for suffix in ["_average", "_total", "_maximum", "_minimum", "_count"] {
                if rest.len() > suffix.len() {
                    if let Some(key) = rest.strip_suffix(suffix) {
                        return Some(key.to_string());
                    }
                }
            }
            Some(rest.to_string())
        }
        "gcp" => name.contains(".googleapis.com/").then_some(name),
        _ => None,
    }
}

/// Whether a resource of the type keeps the reading (`isCloudReadingKeyOfType`): one its rules
/// judge, its page leads with, or a recommended monitor of its type reads.
pub fn is_reading_key_of_type(provider: &str, resource_type: &str, key: &str) -> bool {
    let (catalog, index) = &*READING_CATALOG;
    index
        .get(&type_key(provider, resource_type))
        .and_then(|at| catalog.types.get(*at))
        .is_some_and(|entry| entry.reading_keys.contains(key))
}

/// Whether a resource of the type keeps the reading for `stored_metric_name`
/// (`isCloudReadingOfType`).
pub fn is_reading_of_type(provider: &str, resource_type: &str, stored_metric_name: &str) -> bool {
    reading_key(provider, stored_metric_name)
        .is_some_and(|key| is_reading_key_of_type(provider, resource_type, &key))
}

/// Whether a metric a resource reports as several series of one time reads as the highest of
/// them (`isCloudReadingTheHighestOfItsSeries`): the Ops Agent's disk use, a series per disk.
pub fn is_highest_of_its_series(provider: &str, key: &str) -> bool {
    let provider = provider.trim().to_lowercase();
    let key = key.trim().to_lowercase();
    READING_CATALOG
        .0
        .highest_of_their_series
        .iter()
        .any(|(of, kept)| *of == provider && *kept == key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_keys_match_aws_health_catalog() {
        assert_eq!(
            reading_key("aws", "amazonaws.com/AWS/EC2/CPUUtilization").as_deref(),
            Some("aws/ec2/cpuutilization")
        );
        assert!(is_reading_of_type(
            "aws",
            "AWS::EC2::Instance",
            "amazonaws.com/AWS/EC2/CPUUtilization"
        ));
        assert!(is_reading_of_type(
            "aws",
            "AWS::ElasticLoadBalancingV2::LoadBalancer",
            "amazonaws.com/AWS/ApplicationELB/RequestCount"
        ));
        assert!(!is_reading_of_type(
            "aws",
            "AWS::ElasticLoadBalancingV2::LoadBalancer",
            "amazonaws.com/AWS/ApplicationELB/NewConnectionCount"
        ));
    }
}
