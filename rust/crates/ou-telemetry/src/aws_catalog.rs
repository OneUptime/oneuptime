//! What a read or metric stream of an AWS account handles from CloudWatch (Node's
//! `Types/Cloud/CloudKeyMetrics.ts`, AWS part): per namespace, its key metrics - the one
//! statistic read (GetMetricData is charged per metric and statistic), the period, the unit,
//! which stream template carries it, and the series it is read from.
//!
//! The catalog is `aws_catalog.json`, written from the TypeScript the Dashboard reads by
//! `Scripts/RustCodegen/GenerateCloudReadCatalog.js`. Shared by the AWS Firehose stream ingest
//! (`ou-ingest`) and AWS connection reads (`ou-domain-core`).

use ou_model_hooks::js;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

/// The period most key metrics are read at, in seconds (`AWS_DEFAULT_PERIOD_SECONDS`).
pub const DEFAULT_PERIOD_SECONDS: i64 = 300;
/// Period in seconds of an AWS key metric published a few times a day (`HOURLY_PERIOD_SECONDS`).
pub const HOURLY_PERIOD_SECONDS: i64 = 3600;
/// Period in seconds of a daily AWS storage key metric (`DAILY_PERIOD_SECONDS`).
pub const DAILY_PERIOD_SECONDS: i64 = 86400;
/// The template version an unversioned AWS stream stack is held to
/// (`AWS_STREAM_TEMPLATE_UNVERSIONED`).
pub const AWS_STREAM_TEMPLATE_UNVERSIONED: i64 = 1;
/// The current AWS stream template version (`AWS_STREAM_TEMPLATE_VERSION`).
pub const AWS_STREAM_TEMPLATE_VERSION: i64 = 3;

/// The Regions a connection reads when it names none (`AWS_ALL_COMMERCIAL_REGIONS`): every
/// commercial Region, those every account has and those an account opts in to. A Region the
/// account has not opted in to answers as an unknown credential and is skipped.
pub const ALL_COMMERCIAL_REGIONS: [&str; 34] = [
    "us-east-1",
    "us-east-2",
    "us-west-1",
    "us-west-2",
    "ca-central-1",
    "sa-east-1",
    "eu-west-1",
    "eu-west-2",
    "eu-west-3",
    "eu-central-1",
    "eu-north-1",
    "ap-south-1",
    "ap-northeast-1",
    "ap-northeast-2",
    "ap-northeast-3",
    "ap-southeast-1",
    "ap-southeast-2",
    "af-south-1",
    "ap-east-1",
    "ap-east-2",
    "ap-south-2",
    "ap-southeast-3",
    "ap-southeast-4",
    "ap-southeast-5",
    "ap-southeast-6",
    "ap-southeast-7",
    "ca-west-1",
    "eu-central-2",
    "eu-south-1",
    "eu-south-2",
    "il-central-1",
    "me-central-1",
    "me-south-1",
    "mx-central-1",
];

/// One key metric of a namespace (`AwsKeyMetric`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwsKeyMetric {
    /// CloudWatch's name for it.
    pub metric_name: String,
    /// The one statistic it is read with ("Average", "Sum", "Maximum", "Minimum",
    /// "SampleCount").
    pub statistic: String,
    /// CloudWatch's unit, as the stored metric carries it.
    pub unit: String,
    /// What it is about, for a resource's Metrics card.
    pub group: String,
    /// Seconds per datapoint, and how often it is read: each period has a cursor of its own.
    pub period_seconds: i64,
    /// The first stream template whose filters carry it; none for a metric no stream writes.
    pub streamed_since: Option<i64>,
    /// Only the series whose named dimensions hold one of these values, or do not carry the
    /// dimension, are this metric's.
    #[serde(default)]
    pub only_dimension_values: BTreeMap<String, Vec<String>>,
    /// Only some resources report it, and this is the condition.
    #[serde(default)]
    pub only_when: Option<String>,
    /// Only resources of these types report it.
    #[serde(default)]
    pub only_types: Option<Vec<String>>,
}

/// A namespace's key metrics (`AwsNamespaceKeyMetrics`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwsNamespaceKeyMetrics {
    /// The namespace, as CloudWatch spells it: "AWS/EC2".
    pub namespace: String,
    /// Read only in this Region (CloudFront and Route 53 health checks publish to us-east-1).
    #[serde(default)]
    pub only_region: Option<String>,
    /// Listed without `RecentlyActive`: every series of the last two weeks, for a namespace
    /// whose metrics are published a few times a day.
    #[serde(default)]
    pub is_listed_when_quiet: bool,
    /// The metrics a sweep asks for, in turn, when its first metric is not one every resource
    /// of it reports.
    #[serde(default)]
    pub probe_metric_names: Vec<String>,
    /// Its key metrics, in order.
    pub metrics: Vec<AwsKeyMetric>,
}

/// An AWS key metric alongside the CloudWatch namespace it belongs to
/// (`getAwsKeyMetricOfStoredName`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StoredAwsKeyMetric {
    /// The namespace as CloudWatch spells it ("AWS/EC2").
    pub namespace: &'static str,
    /// The key metric entry.
    pub metric: &'static AwsKeyMetric,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    key_metrics: Vec<AwsNamespaceKeyMetrics>,
    /// The unit AWS documents for each metric, by namespace and metric name
    /// (`AWS_DOCUMENTED_METRIC_UNITS`).
    #[serde(default)]
    documented_units: BTreeMap<String, BTreeMap<String, String>>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!("aws_catalog.json")).unwrap_or_else(|error| {
        tracing::error!("The AWS read catalog could not be read: {error}");
        Catalog::default()
    })
});

static BY_STORED_NAME: LazyLock<HashMap<String, StoredAwsKeyMetric>> = LazyLock::new(|| {
    let mut index = HashMap::new();
    for entry in key_metrics() {
        for metric in &entry.metrics {
            let name = stored_metric_name(&entry.namespace, &metric.metric_name).to_lowercase();
            index.entry(name).or_insert(StoredAwsKeyMetric {
                namespace: entry.namespace.as_str(),
                metric,
            });
        }
    }
    index
});

/// Every namespace a read reads, in order (`AWS_KEY_METRICS`).
pub fn key_metrics() -> &'static [AwsNamespaceKeyMetrics] {
    &CATALOG.key_metrics
}

/// A namespace's key metrics, whatever its case (`getAwsKeyMetrics`).
pub fn namespace_key_metrics(namespace: &str) -> Option<&'static AwsNamespaceKeyMetrics> {
    let wanted = js::trim(namespace).to_lowercase();
    key_metrics()
        .iter()
        .find(|entry| entry.namespace.to_lowercase() == wanted)
}

/// The unit AWS documents for a metric of a namespace (`getAwsDocumentedMetricUnit`): the
/// catalog's for a key metric, else its service page's; "" when neither says. A name as
/// CloudWatch matches it: exactly.
pub fn documented_metric_unit(namespace: &str, metric_name: &str) -> String {
    if let Some(unit) = key_metric(namespace, metric_name)
        .map(|metric| metric.unit.as_str())
        .filter(|unit| !unit.is_empty())
    {
        return unit.to_string();
    }
    CATALOG
        .documented_units
        .get(namespace)
        .and_then(|units| units.get(metric_name))
        .cloned()
        .unwrap_or_default()
}

/// The metrics a sweep asks for, in order, whether the namespace has resources in a Region:
/// its probe metrics, else its first metric (`getAwsProbeMetricNames`).
pub fn probe_metric_names(entry: &AwsNamespaceKeyMetrics) -> Vec<&str> {
    if entry.probe_metric_names.is_empty() {
        entry
            .metrics
            .first()
            .map(|metric| vec![metric.metric_name.as_str()])
            .unwrap_or_default()
    } else {
        entry
            .probe_metric_names
            .iter()
            .map(String::as_str)
            .collect()
    }
}

/// The stored name of a CloudWatch metric, as the receivers write it
/// (`getAwsStoredMetricName`): "amazonaws.com/AWS/EC2/CPUUtilization".
pub fn stored_metric_name(namespace: &str, metric_name: &str) -> String {
    format!("amazonaws.com/{namespace}/{metric_name}")
}

/// A namespace's key metric by its name, whatever its case (`getAwsKeyMetric`).
pub fn key_metric(namespace: &str, metric_name: &str) -> Option<&'static AwsKeyMetric> {
    let wanted = js::trim(metric_name).to_lowercase();
    namespace_key_metrics(namespace)?
        .metrics
        .iter()
        .find(|metric| metric.metric_name.to_lowercase() == wanted)
}

/// The key metric a stored name is, whatever its case (`getAwsKeyMetricOfStoredName`).
pub fn key_metric_of_stored_name(stored_name: &str) -> Option<StoredAwsKeyMetric> {
    let wanted = js::trim(stored_name).to_lowercase();
    BY_STORED_NAME.get(&wanted).copied()
}

/// Whether any stream writes the metric: none writes a daily or hourly one
/// (`isAwsKeyMetricStreamable`).
pub fn is_key_metric_streamable(metric: &AwsKeyMetric) -> bool {
    metric.streamed_since.is_some()
}

/// Whether the key-metric filters of `template_version` carry `metric`
/// (`isAwsKeyMetricInTemplate`).
pub fn is_key_metric_in_template(metric: &AwsKeyMetric, template_version: i64) -> bool {
    metric
        .streamed_since
        .is_some_and(|since| since <= template_version)
}

/// Whether a series of the metric, on these dimensions, is one it is read from
/// (`isAwsKeyMetricSeries`): each whose named dimensions are missing or hold one of their
/// values.
pub fn is_key_metric_series(metric: &AwsKeyMetric, dimensions: &BTreeMap<String, String>) -> bool {
    metric.only_dimension_values.iter().all(|(name, values)| {
        dimensions
            .get(name)
            .filter(|value| !value.is_empty())
            .is_none_or(|value| values.contains(value))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dimensions(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect()
    }

    #[test]
    fn the_catalog_holds_every_namespace() {
        assert!(key_metrics().len() >= 40, "{}", key_metrics().len());
        let ec2 = namespace_key_metrics("aws/ec2");
        assert_eq!(
            ec2.and_then(|entry| entry.metrics.first())
                .map(|metric| (metric.metric_name.as_str(), metric.statistic.as_str())),
            Some(("CPUUtilization", "Average"))
        );
        assert_eq!(
            key_metric("AWS/EC2", "cpuutilization").map(|metric| metric.period_seconds),
            Some(DEFAULT_PERIOD_SECONDS)
        );
        assert_eq!(
            key_metric_of_stored_name("amazonaws.com/AWS/EC2/CPUUtilization")
                .map(|found| (found.namespace, found.metric.statistic.as_str())),
            Some(("AWS/EC2", "Average"))
        );
        assert_eq!(
            key_metric_of_stored_name("amazonaws.com/aws/s3/bucketsizebytes")
                .map(|found| found.metric.streamed_since),
            Some(None)
        );
        // Every period a key metric is read at is one a window knows.
        for entry in key_metrics() {
            for metric in &entry.metrics {
                assert!(
                    [300, 3600, 86400].contains(&metric.period_seconds),
                    "{} {}",
                    entry.namespace,
                    metric.metric_name
                );
            }
        }
    }

    #[test]
    fn a_sweep_asks_the_probe_metrics_in_turn() {
        let mq = namespace_key_metrics("AWS/AmazonMQ");
        assert_eq!(
            mq.map(probe_metric_names),
            Some(vec!["CpuUtilization", "SystemCpuUtilization"])
        );
        let ec2 = namespace_key_metrics("AWS/EC2");
        assert_eq!(ec2.map(probe_metric_names), Some(vec!["CPUUtilization"]));
    }

    #[test]
    fn a_series_is_a_metrics_only_where_its_named_dimensions_allow() {
        let metric = AwsKeyMetric {
            metric_name: "ReceivedPackets".to_string(),
            statistic: "Sum".to_string(),
            unit: "Count".to_string(),
            group: "Network".to_string(),
            period_seconds: 300,
            streamed_since: Some(2),
            only_dimension_values: BTreeMap::from([(
                "Engine".to_string(),
                vec!["Stateless".to_string(), "System".to_string()],
            )]),
            only_when: None,
            only_types: None,
        };
        assert!(is_key_metric_series(&metric, &dimensions(&[])));
        assert!(is_key_metric_series(
            &metric,
            &dimensions(&[("Engine", "System")])
        ));
        assert!(is_key_metric_series(
            &metric,
            &dimensions(&[("Engine", "")])
        ));
        assert!(!is_key_metric_series(
            &metric,
            &dimensions(&[("Engine", "Firewall")])
        ));
    }
}
