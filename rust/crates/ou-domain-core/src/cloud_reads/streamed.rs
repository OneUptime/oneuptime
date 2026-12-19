//! What a connection's read no longer writes while a stream delivers it (Node's
//! `CloudStreamedMetrics.withoutStreamedMetrics` and `CloudStream.getStreamedMetricKeys`).
//!
//! An Azure connection's event hubs deliver, a minute at a time, the key metrics a diagnostic
//! setting exports, and the stream reader writes each as the read writes it
//! ([`crate::cloud_streams::diagnostic_records`]), so a streamed metric and a read one are one
//! series. So for each subscription, region and resource type the event hubs delivered in the
//! last [`CLOUD_STREAM_ACTIVE_WINDOW_MS`], the read leaves out the key metrics the stream writes
//! in its place: those it reads a minute at a time (`timegrain` PT1M) that a diagnostic setting
//! exports ([`is_azure_streamed_key_metric`]). It keeps writing the rest, which no stream
//! delivers:
//!
//! - a metric read at a coarser grain: an hourly storage capacity;
//! - one a diagnostic setting cannot export: a virtual machine's network totals, a Cosmos DB
//!   account's requests;
//! - every metric of a Service Bus or Event Hubs namespace, which the read splits by queue, topic
//!   and event hub.
//!
//! What the read leaves out still makes the resource's readings, which are read from the read's
//! own payloads, so a resource's health reads the same whether its subscription streams or not.
//! When a stream goes quiet the read writes everything again.
//!
//! Node's read also left an AWS account's key metrics to its metric stream. Here an AWS stream is
//! not stored as the read stores them (#15723), so the read keeps writing them.

use super::azure_catalog::{key_metrics, stored_metric_name};
use crate::cloud_streams::diagnostic_records::{is_azure_streamed_key_metric, STREAMED_TIME_GRAIN};
use chrono::{DateTime, Utc};
use ou_security::log_parsers::js::js_date_parse;
use serde_json::{Map, Value};
use std::collections::HashSet;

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
/// is left. `streamed_keys` are the subscriptions, regions and resource types the connection's
/// event hubs delivered lately ([`streamed_metric_keys`]).
pub fn without_streamed_metrics(
    payload: &Value,
    streamed_keys: &HashSet<String>,
) -> (Option<Value>, usize) {
    if streamed_keys.is_empty() {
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
        let subscription_id = string_attribute(
            resource_metrics
                .get("resource")
                .and_then(|resource| resource.get("attributes")),
            AZURE_SUBSCRIPTION_ATTRIBUTE,
        );
        // Only an Azure resource's: an AWS key metric stays the read's here (#15723).
        let is_streamed = |metric_name: &str, point: &Value| -> bool {
            if subscription_id.is_empty() {
                return false;
            }
            let attributes = point.get("attributes");
            let resource_type = string_attribute(attributes, "type");
            let grain = string_attribute(attributes, "timegrain");
            !resource_type.is_empty()
                && grain.to_uppercase() == STREAMED_TIME_GRAIN
                && is_azure_streamed_key_metric_stored_name(&resource_type, metric_name)
                && streamed_keys.contains(&streamed_metric_key(
                    &subscription_id,
                    &string_attribute(attributes, "location"),
                    &resource_type,
                ))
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
        payload["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|metric| metric["name"].as_str().map(str::to_string))
            .collect()
    }

    fn streaming(now: DateTime<Utc>) -> HashSet<String> {
        streamed_metric_keys(
            Some(&json!({ "metricSources": [{
                "accountId": SUBSCRIPTION,
                "region": "westeurope",
                "namespaces": ["Microsoft.Compute/virtualMachines"],
                "lastAt": "2026-12-18T10:00:00.000Z",
            }]})),
            now,
        )
    }

    #[test]
    fn a_stream_delivers_the_namespaces_it_delivered_in_the_last_fifteen_minutes() {
        let now = time("2026-12-18T10:10:00Z");
        assert_eq!(
            streaming(now),
            HashSet::from([format!(
                "{SUBSCRIPTION}|westeurope|microsoft.compute/virtualmachines"
            )])
        );
        // Quiet for longer: the read writes everything again.
        assert!(streaming(time("2026-12-18T10:16:00Z")).is_empty());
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
        let (kept, left_out) = without_streamed_metrics(&read, &streaming(now));
        assert_eq!(left_out, 1);
        // A diagnostic setting does not export a machine's network totals: still the read's.
        assert_eq!(
            names(&kept.unwrap_or_default()),
            vec!["azure_network_in_total_total".to_string()]
        );
    }

    #[test]
    fn a_coarser_grain_another_region_or_no_stream_is_still_written() {
        let now = time("2026-12-18T10:10:00Z");
        let read = payload(vec![(
            "azure_percentage_cpu_average",
            vec![
                point(1.0, "PT1H", "westeurope"),
                point(2.0, "PT1M", "northeurope"),
                point(3.0, "PT1M", "westeurope"),
            ],
        )]);
        let (kept, left_out) = without_streamed_metrics(&read, &streaming(now));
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
        let (unchanged, none) = without_streamed_metrics(&read, &HashSet::new());
        assert_eq!((unchanged, none), (Some(read), 0));
    }

    #[test]
    fn a_payload_whose_every_point_is_streamed_is_none_and_another_cloud_s_is_kept() {
        let now = time("2026-12-18T10:10:00Z");
        let read = payload(vec![(
            "azure_percentage_cpu_average",
            vec![point(12.5, "PT1M", "westeurope")],
        )]);
        assert_eq!(without_streamed_metrics(&read, &streaming(now)), (None, 1));
        // No subscription on the resource: an AWS or Google Cloud read's, kept whole.
        let mut aws = read.clone();
        aws["resourceMetrics"][0]["resource"]["attributes"] = json!([
            { "key": "cloud.account.id", "value": { "stringValue": "123456789012" } },
        ]);
        assert_eq!(
            without_streamed_metrics(&aws, &streaming(now)),
            (Some(aws.clone()), 0)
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
