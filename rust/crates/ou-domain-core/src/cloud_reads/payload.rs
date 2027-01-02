//! OTLP/JSON metrics, in the shape each cloud's collector receiver sends (Node's
//! `CloudMetricPayload.ts`).
//!
//! A cloud connection reads the cloud's monitoring API itself and hands what it read to
//! OneUptime's own metrics ingest, as the request body an OpenTelemetry Collector would have
//! sent: CloudWatch's Namespace and Dimensions on each datapoint, the account and Region on the
//! resource. So everything the ingest does with a collector's metrics it does with these, and
//! a resource's pages read them the same either way. Every OTel resource also carries the
//! connection's telemetry service (`service.name`) and the connection's id.

use serde_json::{json, Value};

/// The attribute every resource of a connection's export carries its connection's id in
/// (`CLOUD_CONNECTION_ID_ATTRIBUTE`).
pub const CLOUD_CONNECTION_ID_ATTRIBUTE: &str = "oneuptime.cloud.connection.id";
/// The scope a connection's metrics are exported under.
pub const SCOPE_NAME: &str = "oneuptime-cloud-connection";
/// Its version.
pub const SCOPE_VERSION: &str = "1.0.0";
/// Datapoints in one ingest request at most; more are split across several
/// (`MAX_DATAPOINTS_PER_PAYLOAD`).
pub const MAX_DATAPOINTS_PER_PAYLOAD: usize = 2000;

/// An OTLP attribute: its key and its `AnyValue`.
#[derive(Debug, Clone, PartialEq)]
pub struct OtlpAttribute {
    /// The key.
    pub key: String,
    /// `{"stringValue": ...}` or `{"kvlistValue": {"values": [...]}}`.
    pub value: Value,
}

impl OtlpAttribute {
    /// As OTLP/JSON writes it: `{"key": ..., "value": ...}`.
    pub fn to_json(&self) -> Value {
        json!({ "key": self.key, "value": self.value })
    }
}

/// A string attribute (`stringAttribute`).
pub fn string_attribute(key: &str, value: &str) -> OtlpAttribute {
    OtlpAttribute {
        key: key.to_string(),
        value: json!({ "stringValue": value }),
    }
}

/// A kvlist attribute (`kvlistAttribute`): CloudWatch's Dimensions.
pub fn kvlist_attribute(key: &str, values: &[OtlpAttribute]) -> OtlpAttribute {
    OtlpAttribute {
        key: key.to_string(),
        value: json!({
            "kvlistValue": {
                "values": values.iter().map(OtlpAttribute::to_json).collect::<Vec<_>>()
            }
        }),
    }
}

/// The attributes every resource of a connection's export carries
/// (`connectionResourceAttributes`).
pub fn connection_resource_attributes(
    service_name: &str,
    connection_id: &str,
    cloud_provider: &str,
) -> Vec<OtlpAttribute> {
    vec![
        string_attribute("service.name", service_name),
        string_attribute("cloud.provider", cloud_provider),
        string_attribute(CLOUD_CONNECTION_ID_ATTRIBUTE, connection_id),
    ]
}

/// One datapoint: when, in epoch milliseconds, and its value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CloudMetricPoint {
    /// Epoch milliseconds.
    pub time_ms: i64,
    /// The value.
    pub value: f64,
}

/// The points of one series, with its datapoint attributes.
#[derive(Debug, Clone, PartialEq)]
pub struct CloudMetricDatapointSet {
    /// The series' attributes.
    pub attributes: Vec<OtlpAttribute>,
    /// Its points.
    pub points: Vec<CloudMetricPoint>,
}

/// One metric of a group.
#[derive(Debug, Clone, PartialEq)]
pub struct CloudMetric {
    /// Its stored name.
    pub name: String,
    /// Its unit.
    pub unit: String,
    /// Its series.
    pub datapoint_sets: Vec<CloudMetricDatapointSet>,
}

/// One OTel resource and its metrics (`CloudMetricGroup`).
#[derive(Debug, Clone, PartialEq)]
pub struct CloudMetricGroup {
    /// The resource's attributes.
    pub resource_attributes: Vec<OtlpAttribute>,
    /// Its metrics.
    pub metrics: Vec<CloudMetric>,
}

impl CloudMetricGroup {
    /// The datapoints it holds.
    pub fn point_count(&self) -> usize {
        self.metrics
            .iter()
            .flat_map(|metric| &metric.datapoint_sets)
            .map(|set| set.points.len())
            .sum()
    }
}

fn to_unix_nano(time_ms: i64) -> String {
    format!("{time_ms}000000")
}

fn to_resource_metrics(group: &CloudMetricGroup) -> Value {
    let metrics: Vec<Value> = group
        .metrics
        .iter()
        .filter(|metric| {
            metric
                .datapoint_sets
                .iter()
                .any(|set| !set.points.is_empty())
        })
        .map(|metric| {
            let data_points: Vec<Value> = metric
                .datapoint_sets
                .iter()
                .flat_map(|set| {
                    let attributes: Vec<Value> =
                        set.attributes.iter().map(OtlpAttribute::to_json).collect();
                    set.points.iter().map(move |point| {
                        json!({
                            "startTimeUnixNano": to_unix_nano(point.time_ms),
                            "timeUnixNano": to_unix_nano(point.time_ms),
                            "asDouble": point.value,
                            "attributes": attributes.clone(),
                        })
                    })
                })
                .collect();
            json!({
                "name": metric.name,
                "unit": metric.unit,
                "gauge": { "dataPoints": data_points },
            })
        })
        .collect();
    json!({
        "resource": {
            "attributes": group
                .resource_attributes
                .iter()
                .map(OtlpAttribute::to_json)
                .collect::<Vec<_>>(),
        },
        "scopeMetrics": [{
            "scope": { "name": SCOPE_NAME, "version": SCOPE_VERSION },
            "metrics": metrics,
        }],
    })
}

/// The groups of one ingest request. They are written as JSON only when it is sent: a datapoint
/// takes 16 bytes here and over a kilobyte as JSON values, and a read can hold 200,000 of them.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricsPayload {
    groups: Vec<CloudMetricGroup>,
}

impl MetricsPayload {
    /// The ingest request's body (`{"resourceMetrics": [...]}`).
    pub fn to_json(&self) -> Value {
        json!({
            "resourceMetrics": self.groups.iter().map(to_resource_metrics).collect::<Vec<_>>(),
        })
    }
}

/// The groups as ingest requests, at most [`MAX_DATAPOINTS_PER_PAYLOAD`] datapoints each - a
/// group is never split, so one bigger than that is a request of its own. Groups with no
/// datapoint are left out (`buildMetricsPayloads`).
pub fn metrics_payloads(groups: Vec<CloudMetricGroup>) -> Vec<MetricsPayload> {
    let mut payloads = Vec::new();
    let mut current: Vec<CloudMetricGroup> = Vec::new();
    let mut current_points = 0usize;
    for group in groups {
        let points = group.point_count();
        if points == 0 {
            continue;
        }
        if !current.is_empty() && current_points + points > MAX_DATAPOINTS_PER_PAYLOAD {
            payloads.push(MetricsPayload {
                groups: std::mem::take(&mut current),
            });
            current_points = 0;
        }
        current.push(group);
        current_points += points;
    }
    if !current.is_empty() {
        payloads.push(MetricsPayload { groups: current });
    }
    payloads
}

/// The datapoints the groups hold (`countPayloadPoints`).
pub fn count_points(groups: &[CloudMetricGroup]) -> usize {
    groups.iter().map(CloudMetricGroup::point_count).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json_of(groups: Vec<CloudMetricGroup>) -> Vec<Value> {
        metrics_payloads(groups)
            .iter()
            .map(MetricsPayload::to_json)
            .collect()
    }

    fn group(points: usize) -> CloudMetricGroup {
        CloudMetricGroup {
            resource_attributes: connection_resource_attributes("aws-prod", "c-1", "aws"),
            metrics: vec![CloudMetric {
                name: "amazonaws.com/AWS/EC2/CPUUtilization".to_string(),
                unit: "Percent".to_string(),
                datapoint_sets: vec![CloudMetricDatapointSet {
                    attributes: vec![
                        string_attribute("Namespace", "AWS/EC2"),
                        kvlist_attribute("Dimensions", &[string_attribute("InstanceId", "i-1")]),
                    ],
                    points: (0..points)
                        .map(|index| CloudMetricPoint {
                            time_ms: 1_766_000_000_000 + index as i64 * 300_000,
                            value: 12.5,
                        })
                        .collect(),
                }],
            }],
        }
    }

    #[test]
    fn a_group_is_written_as_the_cloudwatch_receivers_write_it() {
        let payloads = json_of(vec![group(1)]);
        assert_eq!(
            payloads,
            vec![json!({
                "resourceMetrics": [{
                    "resource": { "attributes": [
                        { "key": "service.name", "value": { "stringValue": "aws-prod" } },
                        { "key": "cloud.provider", "value": { "stringValue": "aws" } },
                        { "key": "oneuptime.cloud.connection.id", "value": { "stringValue": "c-1" } },
                    ]},
                    "scopeMetrics": [{
                        "scope": { "name": "oneuptime-cloud-connection", "version": "1.0.0" },
                        "metrics": [{
                            "name": "amazonaws.com/AWS/EC2/CPUUtilization",
                            "unit": "Percent",
                            "gauge": { "dataPoints": [{
                                "startTimeUnixNano": "1766000000000000000",
                                "timeUnixNano": "1766000000000000000",
                                "asDouble": 12.5,
                                "attributes": [
                                    { "key": "Namespace", "value": { "stringValue": "AWS/EC2" } },
                                    { "key": "Dimensions", "value": { "kvlistValue": { "values": [
                                        { "key": "InstanceId", "value": { "stringValue": "i-1" } }
                                    ]}}},
                                ],
                            }]},
                        }],
                    }],
                }],
            })]
        );
    }

    #[test]
    fn payloads_hold_two_thousand_points_and_a_group_is_never_split() {
        let payloads = json_of(vec![group(1500), group(600), group(0), group(2500)]);
        let sizes: Vec<usize> = payloads
            .iter()
            .map(|payload| payload["resourceMetrics"].as_array().map_or(0, Vec::len))
            .collect();
        assert_eq!(sizes, vec![1, 1, 1]);
        assert_eq!(count_points(&[group(1500), group(600)]), 2100);
    }
}
