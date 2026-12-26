//! What a connection's read no longer writes while a stream delivers it (Node's
//! `CloudStreamedMetrics.withoutStreamedMetrics` and `CloudStream.getStreamedMetricKeys`).
//!
//! An AWS account's Firehose metric stream and an Azure connection's event hubs deliver key
//! metrics a minute at a time in the exact shape a connection's read stores them. For each
//! account/subscription, region, and namespace/type a stream delivered in the last
//! [`CLOUD_STREAM_ACTIVE_WINDOW_MS`], the read leaves out the datapoints the stream writes in
//! its place:
//!
//! - **AWS** (`aws_coverage`): key metrics the stream's stack carries (template version or
//!   `everyMetric: true`), never daily/hourly metrics (`streamed_since == None`) or metrics
//!   added in a newer template than the stack.
//! - **Azure** (`streamed_keys`): `PT1M` key metrics that a diagnostic setting exports
//!   ([`is_azure_streamed_key_metric`]), never coarser grains, metrics diagnostic settings cannot
//!   export, or Service Bus / Event Hubs per-queue metrics.
//!
//! What the read leaves out still makes the resource's readings, which are read from the read's
//! own payloads (merged with the AWS stream's `CloudStreamReadings`), so a resource's health
//! reads the same whether its account streams or not. When a stream goes quiet the read writes
//! everything again. While the event hub of an Azure region is far behind, the read writes what
//! was measured since then, and the stream leaves that out ([`OwnReads`]).

use super::aws_catalog::key_metric_of_stored_name;
use super::azure_catalog::{key_metrics, stored_metric_name};
use crate::cloud_streams::diagnostic_records::{is_azure_streamed_key_metric, STREAMED_TIME_GRAIN};
use chrono::{DateTime, Utc};
use ou_security::log_parsers::js::js_date_parse;
use ou_telemetry::aws_stream_stack::{is_aws_key_metric_left_to_stream, AwsStreamCoverage};
use ou_telemetry::cloud_stream_summary::CloudStreamOwnReads;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// How long after its last delivery a stream is taken to deliver still
/// (`CLOUD_STREAM_ACTIVE_WINDOW_MS`): a stream quiet longer is read again.
pub const CLOUD_STREAM_ACTIVE_WINDOW_MS: i64 = 15 * 60 * 1000;

/// The longest name a summary keeps (`CLOUD_STREAM_MAX_NAME_LENGTH`).
const MAX_NAME_LENGTH: usize = 512;

/// The most sources a summary is read for (`CLOUD_STREAM_MAX_SOURCES`).
const MAX_SOURCES: usize = 200;

/// The most namespaces a source is read for (`CLOUD_STREAM_MAX_NAMESPACES_PER_SOURCE`).
const MAX_NAMESPACES_PER_SOURCE: usize = 150;

/// The subscription on an Azure read's resources (`AZURE_SUBSCRIPTION_ATTRIBUTE`).
const AZURE_SUBSCRIPTION_ATTRIBUTE: &str = "azuremonitor.subscription_id";

/// The aggregations an Azure metric is stored under (`AZURE_STORED_AGGREGATIONS`).
const AZURE_STORED_AGGREGATIONS: [&str; 5] = ["average", "total", "maximum", "minimum", "count"];

/// A namespace a stream delivered, by account and region, in lower case
/// (`getStreamedMetricKey`).
pub fn streamed_metric_key(account_id: &str, region: &str, namespace: &str) -> String {
    format!(
        "{}|{}|{}",
        account_id.trim().to_lowercase(),
        region.trim().to_lowercase(),
        namespace.trim().to_lowercase()
    )
}

/// A summary's name as it is read (`readName`): trimmed, bounded.
fn read_name(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|name| name.trim().chars().take(MAX_NAME_LENGTH).collect())
        .unwrap_or_default()
}

/// The namespaces the connection's streams delivered in the last
/// [`CLOUD_STREAM_ACTIVE_WINDOW_MS`], by account and region (`getStreamedMetricKeys` of
/// `readCloudStreamSummary`): what its own reads no longer write. None for a summary that is
/// none.
pub fn streamed_metric_keys(summary: Option<&Value>, now: DateTime<Utc>) -> HashSet<String> {
    let since = now.timestamp_millis() - CLOUD_STREAM_ACTIVE_WINDOW_MS;
    let mut keys = HashSet::new();
    let sources = summary
        .and_then(|summary| summary.get("metricSources"))
        .and_then(Value::as_array);
    let mut read = 0;
    for source in sources.into_iter().flatten() {
        let Some(source) = source.as_object() else {
            continue;
        };
        let last_at = source
            .get("lastAt")
            .and_then(Value::as_str)
            .filter(|last_at| !last_at.is_empty())
            .and_then(js_date_parse);
        let account_id = read_name(source.get("accountId"));
        let (Some(last_at), false) = (last_at, account_id.is_empty()) else {
            continue;
        };
        if read >= MAX_SOURCES {
            break;
        }
        read += 1;
        if last_at.timestamp_millis() < since {
            continue;
        }
        let region = read_name(source.get("region"));
        let mut namespaces: Vec<String> = Vec::new();
        for namespace in source
            .get("namespaces")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let namespace = read_name(Some(namespace));
            if !namespace.is_empty() && !namespaces.contains(&namespace) {
                namespaces.push(namespace);
            }
            if namespaces.len() >= MAX_NAMESPACES_PER_SOURCE {
                break;
            }
        }
        for namespace in &namespaces {
            keys.insert(streamed_metric_key(&account_id, &region, namespace));
        }
    }
    keys
}

/// When a connection's own reads write the metrics of an Azure region, as its event hub is far
/// behind (`streamSummary.ownReads`). The stream leaves out what was measured then and the reads
/// leave out the rest, so each datapoint is written once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnReads {
    /// Region, in lower case -> from when until before when, in epoch milliseconds.
    times: HashMap<String, Vec<(i64, i64)>>,
}

impl OwnReads {
    /// What a connection's `streamSummary` says of them.
    pub fn of(summary: Option<&Value>) -> Self {
        let said = summary.and_then(|summary| summary.get("ownReads")).cloned();
        let said: Vec<CloudStreamOwnReads> = said
            .and_then(|said| serde_json::from_value(said).ok())
            .unwrap_or_default();
        let at = |iso: &str| js_date_parse(iso).map(|at| at.timestamp_millis());
        let mut times: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
        for own in said {
            let until = own.until.as_deref().map_or(Some(i64::MAX), at);
            if let (Some(from), Some(until)) = (at(&own.from), until) {
                let region = own.region.trim().to_lowercase();
                times.entry(region).or_default().push((from, until));
            }
        }
        Self { times }
    }

    /// Whether they write what was measured in the region at `time_ms`.
    pub fn has(&self, region: &str, time_ms: i64) -> bool {
        let times = self.times.get(&region.trim().to_lowercase());
        times
            .into_iter()
            .flatten()
            .any(|(from, until)| (*from..*until).contains(&time_ms))
    }
}

/// What the event hubs of an Azure connection write in place of its own reads.
#[derive(Debug, Clone, Default)]
pub struct StreamedMetrics {
    /// The namespaces delivered lately ([`streamed_metric_keys`]).
    keys: HashSet<String>,
    own_reads: OwnReads,
}

impl StreamedMetrics {
    /// What a connection's `streamSummary` says of it.
    pub fn of(summary: Option<&Value>, now: DateTime<Utc>) -> Self {
        Self {
            keys: streamed_metric_keys(summary, now),
            own_reads: OwnReads::of(summary),
        }
    }

    /// Whether they write what was measured of a namespace at `time_ms`.
    pub fn has(&self, account_id: &str, region: &str, namespace: &str, time_ms: i64) -> bool {
        self.keys
            .contains(&streamed_metric_key(account_id, region, namespace))
            && !self.own_reads.has(region, time_ms)
    }
}

/// When a datapoint was measured, in epoch milliseconds.
fn measured_at_ms(point: &Value) -> i64 {
    let time = point.get("timeUnixNano").and_then(Value::as_str);
    let nanoseconds: i64 = time.and_then(|time| time.parse().ok()).unwrap_or_default();
    nanoseconds / 1_000_000
}

/// The key metric of the type a stored name is, whatever aggregation it is stored under
/// (`getAzureKeyMetricOfStoredName`): the type's first metric stored under the name.
fn azure_key_metric_of_stored_name(resource_type: &str, stored_name: &str) -> Option<String> {
    let stored = stored_name.trim().to_lowercase();
    if stored.is_empty() {
        return None;
    }
    key_metrics(resource_type)?
        .metrics
        .iter()
        .find(|metric| {
            AZURE_STORED_AGGREGATIONS
                .iter()
                .any(|aggregation| stored_metric_name(&metric.name, aggregation) == stored)
        })
        .map(|metric| metric.name.clone())
}

/// Whether a stream writes this stored metric of the type in place of the read
/// (`isAzureStreamedKeyMetricStoredName`).
pub fn is_azure_streamed_key_metric_stored_name(resource_type: &str, stored_name: &str) -> bool {
    azure_key_metric_of_stored_name(resource_type, stored_name)
        .is_some_and(|metric| is_azure_streamed_key_metric(resource_type, &metric))
}

/// A string attribute of an OTLP attribute list (`readStringAttribute`): empty when it is not
/// there, or not text.
fn string_attribute(attributes: Option<&Value>, key: &str) -> String {
    attributes
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|attribute| attribute.get("key").and_then(Value::as_str) == Some(key))
        .and_then(|attribute| attribute.get("value"))
        .and_then(|value| value.get("stringValue"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// One read payload (`{ resourceMetrics: [...] }`) without the datapoints a stream writes in
/// its place, and how many it left out (`withoutStreamedMetrics`): none to write when nothing
/// is left.
///
/// - `streamed`: what the connection's event hubs write, by subscription, region, resource type
///   and time.
/// - `aws_coverage`: AWS accounts and Regions delivered lately, with what each stack carries
///   (`ou_telemetry::aws_stream_stack::aws_stream_coverage`).
pub fn without_streamed_metrics(
    payload: &Value,
    streamed: &StreamedMetrics,
    aws_coverage: &AwsStreamCoverage,
) -> (Option<Value>, usize) {
    if streamed.keys.is_empty() && aws_coverage.is_empty() {
        return (Some(payload.clone()), 0);
    }
    let mut left_out: usize = 0;
    let mut kept_resources: Vec<Value> = Vec::new();
    for resource_metrics in payload
        .get("resourceMetrics")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let resource_attributes = resource_metrics
            .get("resource")
            .and_then(|resource| resource.get("attributes"));
        let account_id = string_attribute(resource_attributes, "cloud.account.id");
        let region = string_attribute(resource_attributes, "cloud.region");
        let subscription_id = string_attribute(resource_attributes, AZURE_SUBSCRIPTION_ATTRIBUTE);
        let is_streamed = |metric_name: &str, point: &Value| -> bool {
            let attributes = point.get("attributes");
            if !subscription_id.is_empty() {
                let resource_type = string_attribute(attributes, "type");
                let grain = string_attribute(attributes, "timegrain");
                return !resource_type.is_empty()
                    && grain.to_uppercase() == STREAMED_TIME_GRAIN
                    && is_azure_streamed_key_metric_stored_name(&resource_type, metric_name)
                    && streamed.has(
                        &subscription_id,
                        &string_attribute(attributes, "location"),
                        &resource_type,
                        measured_at_ms(point),
                    );
            }
            let Some(stored) = key_metric_of_stored_name(metric_name) else {
                return false;
            };
            let point_ns = string_attribute(attributes, "Namespace");
            let namespace = if !point_ns.is_empty() {
                point_ns.as_str()
            } else {
                stored.namespace
            };
            is_aws_key_metric_left_to_stream(
                aws_coverage,
                &account_id,
                &region,
                namespace,
                stored.metric,
            )
        };
        let mut kept_scopes: Vec<Value> = Vec::new();
        for scope in resource_metrics
            .get("scopeMetrics")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let mut kept_metrics: Vec<Value> = Vec::new();
            for metric in scope
                .get("metrics")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let name = metric.get("name").and_then(Value::as_str).unwrap_or("");
                let shape = ["gauge", "sum"]
                    .into_iter()
                    .find(|shape| metric.get(*shape).is_some_and(|series| !series.is_null()));
                let Some(shape) = shape else {
                    kept_metrics.push(metric.clone());
                    continue;
                };
                let series = metric.get(shape).cloned().unwrap_or(Value::Null);
                let points: Vec<Value> = series
                    .get("dataPoints")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let total = points.len();
                let kept_points: Vec<Value> = points
                    .into_iter()
                    .filter(|point| !is_streamed(name, point))
                    .collect();
                left_out += total - kept_points.len();
                if kept_points.is_empty() {
                    continue;
                }
                let mut series = match series {
                    Value::Object(series) => series,
                    _ => Map::new(),
                };
                series.insert("dataPoints".to_string(), Value::Array(kept_points));
                let mut kept = metric.clone();
                kept[shape] = Value::Object(series);
                kept_metrics.push(kept);
            }
            if !kept_metrics.is_empty() {
                let mut kept = scope.clone();
                kept["metrics"] = Value::Array(kept_metrics);
                kept_scopes.push(kept);
            }
        }
        if !kept_scopes.is_empty() {
            let mut kept = resource_metrics.clone();
            kept["scopeMetrics"] = Value::Array(kept_scopes);
            kept_resources.push(kept);
        }
    }
    if kept_resources.is_empty() {
        return (None, left_out);
    }
    let mut kept = payload.clone();
    kept["resourceMetrics"] = Value::Array(kept_resources);
    (Some(kept), left_out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SUBSCRIPTION: &str = "11111111-2222-3333-4444-555555555555";
    const VM: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-01";

    fn time(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn point(value: f64, grain: &str, location: &str) -> Value {
        json!({ "asDouble": value, "timeUnixNano": "1766052000000000000", "attributes": [
            { "key": "azuremonitor.resource_id", "value": { "stringValue": VM } },
            { "key": "type", "value": { "stringValue": "Microsoft.Compute/virtualMachines" } },
            { "key": "timegrain", "value": { "stringValue": grain } },
            { "key": "location", "value": { "stringValue": location } },
        ]})
    }

    fn payload(metrics: Vec<(&str, Vec<Value>)>) -> Value {
        let metrics: Vec<Value> = metrics
            .into_iter()
            .map(|(name, points)| json!({ "name": name, "gauge": { "dataPoints": points } }))
            .collect();
        json!({ "resourceMetrics": [{
            "resource": { "attributes": [
                { "key": "azuremonitor.subscription_id", "value": { "stringValue": SUBSCRIPTION } },
            ]},
            "scopeMetrics": [{ "scope": { "name": "oneuptime-cloud-read" }, "metrics": metrics }],
        }]})
    }

    fn names(payload: &Value) -> Vec<String> {
        payload["resourceMetrics"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .flat_map(|resource| {
                resource["scopeMetrics"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
            })
            .flat_map(|scope| {
                scope["metrics"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
            })
            .filter_map(|metric| metric["name"].as_str().map(str::to_string))
            .collect()
    }

    fn summary() -> Value {
        json!({ "metricSources": [{
            "accountId": SUBSCRIPTION,
            "region": "westeurope",
            "namespaces": ["Microsoft.Compute/virtualMachines"],
            "lastAt": "2026-12-18T10:00:00.000Z",
        }]})
    }

    fn streaming(now: DateTime<Utc>) -> StreamedMetrics {
        StreamedMetrics::of(Some(&summary()), now)
    }

    #[test]
    fn a_stream_delivers_the_namespaces_it_delivered_in_the_last_fifteen_minutes() {
        let now = time("2026-12-18T10:10:00Z");
        assert_eq!(
            streamed_metric_keys(Some(&summary()), now),
            HashSet::from([format!(
                "{SUBSCRIPTION}|westeurope|microsoft.compute/virtualmachines"
            )])
        );
        // Quiet for longer: the read writes everything again.
        let quiet = time("2026-12-18T10:16:00Z");
        assert!(streamed_metric_keys(Some(&summary()), quiet).is_empty());
        // A source without its account, or its time, is no source.
        let odd = json!({ "metricSources": [
            { "region": "westeurope", "namespaces": ["a"], "lastAt": "2026-12-18T10:00:00.000Z" },
            { "accountId": "s", "region": "westeurope", "namespaces": ["a"], "lastAt": "soon" },
            "junk",
        ]});
        assert!(streamed_metric_keys(Some(&odd), now).is_empty());
        assert!(streamed_metric_keys(None, now).is_empty());
    }

    #[test]
    fn a_streamed_key_metric_read_a_minute_at_a_time_is_left_to_the_stream() {
        let now = time("2026-12-18T10:10:00Z");
        let read = payload(vec![
            (
                "azure_percentage_cpu_average",
                vec![point(12.5, "PT1M", "westeurope")],
            ),
            (
                "azure_network_in_total_total",
                vec![point(4.0, "PT1M", "westeurope")],
            ),
        ]);
        let empty_aws = AwsStreamCoverage::new();
        let (kept, left_out) = without_streamed_metrics(&read, &streaming(now), &empty_aws);
        assert_eq!(left_out, 1);
        // A diagnostic setting does not export a machine's network totals: still the read's.
        assert_eq!(
            names(&kept.unwrap_or_default()),
            vec!["azure_network_in_total_total".to_string()]
        );
    }

    #[test]
    fn what_was_measured_while_a_region_was_far_behind_is_the_reads() {
        let now = time("2026-12-18T10:10:00Z");
        let mut said = summary();
        said["ownReads"] = json!([
            { "region": "WestEurope", "from": "2026-12-18T07:30:00.000Z", "until": "2026-12-18T09:00:30.000Z" },
            { "region": "westeurope", "from": "2026-12-18T10:01:30.000Z" },
        ]);
        let streamed = StreamedMetrics::of(Some(&said), now);
        let minutes = [
            ("07:29", true),
            ("07:30", false),
            ("09:00", false),
            ("09:01", true),
            ("10:01", true),
            ("10:02", false),
        ];
        let measured = |minute: &str, location: &str| {
            let mut point = point(1.0, "PT1M", location);
            let at = time(&format!("2026-12-18T{minute}:00Z"));
            point["timeUnixNano"] = json!(format!("{}000000", at.timestamp_millis()));
            payload(vec![("azure_percentage_cpu_average", vec![point])])
        };
        let empty_aws = AwsStreamCoverage::new();
        for (minute, is_streamed) in minutes {
            let read = measured(minute, "westeurope");
            let (kept, _) = without_streamed_metrics(&read, &streamed, &empty_aws);
            assert_eq!(kept.is_none(), is_streamed, "{minute}");
            let of_event_hub = OwnReads::of(Some(&said));
            let at = time(&format!("2026-12-18T{minute}:00Z")).timestamp_millis();
            assert_eq!(!of_event_hub.has("westeurope", at), is_streamed, "{minute}");
            assert!(!of_event_hub.has("northeurope", at), "{minute}");
        }
        // Times that cannot be read are none.
        let odd = json!({ "ownReads": [
            { "region": "westeurope", "from": "soon" },
            { "region": "westeurope", "from": "2026-12-18T07:30:00.000Z", "until": "later" },
        ]});
        assert_eq!(OwnReads::of(Some(&odd)), OwnReads::default());
        assert_eq!(
            OwnReads::of(Some(&json!({ "ownReads": "junk" }))),
            OwnReads::default()
        );
    }

    #[test]
    fn a_coarser_grain_another_region_or_no_stream_is_still_written() {
        let now = time("2026-12-18T10:10:00Z");
        let empty_aws = AwsStreamCoverage::new();
        let read = payload(vec![(
            "azure_percentage_cpu_average",
            vec![
                point(1.0, "PT1H", "westeurope"),
                point(2.0, "PT1M", "northeurope"),
                point(3.0, "PT1M", "westeurope"),
            ],
        )]);
        let (kept, left_out) = without_streamed_metrics(&read, &streaming(now), &empty_aws);
        assert_eq!(left_out, 1);
        let kept = kept.unwrap_or_default();
        let values: Vec<f64> = kept["resourceMetrics"][0]["scopeMetrics"][0]["metrics"][0]["gauge"]
            ["dataPoints"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|point| point["asDouble"].as_f64())
            .collect();
        assert_eq!(values, vec![1.0, 2.0]);
        // No stream lately: the payload as it is.
        let nothing = StreamedMetrics::default();
        let (unchanged, none) = without_streamed_metrics(&read, &nothing, &empty_aws);
        assert_eq!((unchanged, none), (Some(read), 0));
    }

    #[test]
    fn a_payload_whose_every_point_is_streamed_is_none_and_another_cloud_s_is_kept() {
        let now = time("2026-12-18T10:10:00Z");
        let empty_aws = AwsStreamCoverage::new();
        let read = payload(vec![(
            "azure_percentage_cpu_average",
            vec![point(12.5, "PT1M", "westeurope")],
        )]);
        assert_eq!(
            without_streamed_metrics(&read, &streaming(now), &empty_aws),
            (None, 1)
        );
        // No subscription on the resource: an AWS or Google Cloud read's, kept whole when no AWS
        // coverage is active.
        let mut aws = read.clone();
        aws["resourceMetrics"][0]["resource"]["attributes"] = json!([
            { "key": "cloud.account.id", "value": { "stringValue": "123456789012" } },
        ]);
        assert_eq!(
            without_streamed_metrics(&aws, &streaming(now), &empty_aws),
            (Some(aws.clone()), 0)
        );
    }

    #[test]
    fn aws_stream_coverage_drops_carried_key_metrics_and_keeps_daily_and_other_regions() {
        use ou_telemetry::aws_stream_stack::aws_stream_coverage;

        let now = time("2026-11-19T12:00:00Z");
        let aws_point = |ns: &str, value: f64| {
            json!({
                "timeUnixNano": "1792584000000000000",
                "asDouble": value,
                "attributes": [{ "key": "Namespace", "value": { "stringValue": ns } }],
            })
        };
        let gauge = |name: &str, points: Vec<Value>| json!({ "name": name, "unit": "Percent", "gauge": { "dataPoints": points } });
        let aws_payload = json!({
            "resourceMetrics": [
                {
                    "resource": {
                        "attributes": [
                            { "key": "service.name", "value": { "stringValue": "Production AWS" } },
                            { "key": "cloud.account.id", "value": { "stringValue": "123456789012" } },
                            { "key": "cloud.region", "value": { "stringValue": "us-east-1" } },
                        ],
                    },
                    "scopeMetrics": [{
                        "scope": { "name": "oneuptime-cloud-connection" },
                        "metrics": [
                            gauge("amazonaws.com/AWS/EC2/CPUUtilization", vec![aws_point("AWS/EC2", 10.0), aws_point("AWS/EC2", 20.0)]),
                            gauge("amazonaws.com/AWS/EC2/CPUCreditBalance", vec![aws_point("AWS/EC2", 144.0)]),
                            gauge("amazonaws.com/AWS/RDS/CPUUtilization", vec![aws_point("AWS/RDS", 1.0)]),
                            gauge("amazonaws.com/AWS/S3/BucketSizeBytes", vec![aws_point("AWS/S3", 1.0)]),
                        ],
                    }],
                },
                {
                    "resource": {
                        "attributes": [
                            { "key": "service.name", "value": { "stringValue": "Production AWS" } },
                            { "key": "cloud.account.id", "value": { "stringValue": "123456789012" } },
                            { "key": "cloud.region", "value": { "stringValue": "eu-west-1" } },
                        ],
                    },
                    "scopeMetrics": [{
                        "scope": { "name": "oneuptime-cloud-connection" },
                        "metrics": [
                            gauge("amazonaws.com/AWS/EC2/CPUUtilization", vec![aws_point("AWS/EC2", 5.0)]),
                        ],
                    }],
                },
            ],
        });

        // Template 1 (unversioned): drops EC2 CPUUtilization (2 pts), keeps CPUCreditBalance, RDS, S3, eu-west-1.
        let t1_cov = aws_stream_coverage(
            Some(&json!({
                "metricSources": [{
                    "accountId": "123456789012",
                    "region": "us-east-1",
                    "namespaces": ["AWS/EC2"],
                    "lastAt": "2026-11-19T11:59:00.000Z"
                }]
            })),
            now,
        );
        let nothing = StreamedMetrics::default();
        let (kept_t1, left_t1) = without_streamed_metrics(&aws_payload, &nothing, &t1_cov);
        assert_eq!(left_t1, 2);
        assert_eq!(
            names(&kept_t1.unwrap_or_default()),
            vec![
                "amazonaws.com/AWS/EC2/CPUCreditBalance",
                "amazonaws.com/AWS/RDS/CPUUtilization",
                "amazonaws.com/AWS/S3/BucketSizeBytes",
                "amazonaws.com/AWS/EC2/CPUUtilization",
            ]
        );

        // Template 2 + everyMetric across EC2/RDS/S3: drops EC2 (3) + RDS (1) = 4, keeps daily S3 and eu-west-1.
        let every_cov = aws_stream_coverage(
            Some(&json!({
                "metricSources": [{
                    "accountId": "123456789012",
                    "region": "us-east-1",
                    "namespaces": ["AWS/EC2", "AWS/RDS", "AWS/S3"],
                    "lastAt": "2026-11-19T11:59:00.000Z",
                    "templateVersion": 2,
                    "everyMetric": true
                }]
            })),
            now,
        );
        let (kept_all, left_all) = without_streamed_metrics(&aws_payload, &nothing, &every_cov);
        assert_eq!(left_all, 4);
        assert_eq!(
            names(&kept_all.unwrap_or_default()),
            vec![
                "amazonaws.com/AWS/S3/BucketSizeBytes",
                "amazonaws.com/AWS/EC2/CPUUtilization",
            ]
        );
    }

    #[test]
    fn a_stored_name_is_its_type_s_key_metric_under_any_aggregation() {
        let vms = "Microsoft.Compute/virtualMachines";
        assert!(is_azure_streamed_key_metric_stored_name(
            vms,
            "azure_percentage_cpu_average"
        ));
        assert!(is_azure_streamed_key_metric_stored_name(
            vms,
            " AZURE_PERCENTAGE_CPU_MAXIMUM "
        ));
        assert!(!is_azure_streamed_key_metric_stored_name(
            vms,
            "azure_network_in_total_total"
        ));
        assert!(!is_azure_streamed_key_metric_stored_name(
            vms,
            "azure_percentage_cpu_p99"
        ));
        assert!(!is_azure_streamed_key_metric_stored_name(
            "Microsoft.Unknown/things",
            "azure_percentage_cpu_average"
        ));
        assert!(!is_azure_streamed_key_metric_stored_name(vms, ""));
    }
}
