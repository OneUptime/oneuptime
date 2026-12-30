//! Amazon CloudWatch, the two calls a cloud connection's read makes (Node's
//! `Aws/AwsCloudWatch.ts`), over CloudWatch's AWS JSON 1.0 protocol (target prefix
//! `GraniteServiceVersion20100801`), signed for the service `monitoring`:
//!
//! ```text
//! ListMetrics    { Namespace, MetricName, RecentlyActive: "PT3H", NextToken }
//!                -> { Metrics: [{ Namespace, MetricName, Dimensions: [{ Name, Value }] }],
//!                     NextToken }, 500 a page
//! GetMetricData  { MetricDataQueries: [{ Id, MetricStat: { Metric, Period, Stat },
//!                  ReturnData }], StartTime, EndTime, ScanBy, NextToken }
//!                -> { MetricDataResults: [{ Id, Timestamps, Values }], NextToken };
//!                   at most 500 queries a call, charged per metric read
//! ```
//!
//! Timestamps in a JSON answer are epoch seconds. Every try of a call is a request of the
//! read's budget.

use crate::cloud_costs::aws::{array_of, send_json, text_of, JsonCall};
use crate::cloud_costs::records::{ReadBudget, ReadError};
use crate::cloud_savings::aws::AwsKeys;
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

const SERVICE: &str = "monitoring";
const TARGET_PREFIX: &str = "GraniteServiceVersion20100801";
const PROVIDER_TITLE: &str = "Amazon CloudWatch";
/// Queries in one GetMetricData call at most (`MAX_QUERIES_PER_CALL`).
pub const MAX_QUERIES_PER_CALL: usize = 500;
/// Pages of one listing at most (500 metrics a page).
const MAX_LIST_PAGES: usize = 20;
/// Pages of one batch of queries at most.
const MAX_DATA_PAGES: usize = 20;

/// One dimension of a series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dimension {
    /// Its name.
    pub name: String,
    /// Its value.
    pub value: String,
}

/// A series ListMetrics listed (`AwsListedMetric`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedMetric {
    /// Its namespace.
    pub namespace: String,
    /// Its metric's name.
    pub metric_name: String,
    /// Its dimensions, in CloudWatch's order.
    pub dimensions: Vec<Dimension>,
}

/// One query of a GetMetricData call (`AwsMetricQuery`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricQuery {
    /// Its id in the call: what its answer is matched to.
    pub id: String,
    /// The series' namespace.
    pub namespace: String,
    /// The series' metric.
    pub metric_name: String,
    /// The series' dimensions.
    pub dimensions: Vec<Dimension>,
    /// The statistic read.
    pub statistic: String,
    /// Seconds per datapoint.
    pub period_seconds: i64,
    /// Only the data published with this unit (`MetricStat.Unit`): CloudWatch answers a query
    /// of another unit with no data, and converts nothing.
    pub unit: Option<String>,
}

/// CloudWatch's units, as its datapoints carry them (`StandardUnit`, the values
/// GetMetricData's `MetricStat.Unit` takes; `AWS_CLOUDWATCH_UNITS`).
pub const AWS_CLOUDWATCH_UNITS: [&str; 27] = [
    "Seconds",
    "Microseconds",
    "Milliseconds",
    "Bytes",
    "Kilobytes",
    "Megabytes",
    "Gigabytes",
    "Terabytes",
    "Bits",
    "Kilobits",
    "Megabits",
    "Gigabits",
    "Terabits",
    "Percent",
    "Count",
    "Bytes/Second",
    "Kilobytes/Second",
    "Megabytes/Second",
    "Gigabytes/Second",
    "Terabytes/Second",
    "Bits/Second",
    "Kilobits/Second",
    "Megabits/Second",
    "Gigabits/Second",
    "Terabits/Second",
    "Count/Second",
    "None",
];

/// A query's answer: its datapoints' times, in epoch milliseconds, and values
/// (`AwsMetricResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricResult {
    /// The query's id.
    pub id: String,
    /// Epoch milliseconds.
    pub timestamps: Vec<i64>,
    /// The values, one for each time.
    pub values: Vec<f64>,
}

/// Where and as whom CloudWatch is asked.
#[derive(Debug, Clone, Copy)]
pub struct CloudWatch<'a> {
    /// The clouds' clients and endpoints.
    pub clouds: &'a Clouds,
    /// The keys the calls are signed with.
    pub keys: &'a AwsKeys,
    /// The Region asked.
    pub region: &'a str,
    /// The read's budget.
    pub budget: &'a ReadBudget,
}

impl CloudWatch<'_> {
    async fn call(&self, action: &str, body: &Value) -> Result<Value, ReadError> {
        let target = format!("{TARGET_PREFIX}.{action}");
        let step = format!("{action} request in {}", self.region);
        send_json(
            self.clouds,
            self.keys,
            JsonCall {
                service: SERVICE,
                region: self.region,
                target: &target,
                step: &step,
                json_version: "1.0",
                provider_title: PROVIDER_TITLE,
            },
            body,
            self.budget,
        )
        .await
    }

    /// The series of a namespace (and a metric, when given) that reported in the last three
    /// hours - or, with `include_quiet`, in the last two weeks (`listMetrics`). With
    /// `first_page_only`, one call answers whether there are any.
    pub async fn list_metrics(
        &self,
        namespace: &str,
        metric_name: Option<&str>,
        first_page_only: bool,
        include_quiet: bool,
    ) -> Result<Vec<ListedMetric>, ReadError> {
        self.list_metrics_on(namespace, metric_name, &[], first_page_only, include_quiet)
            .await
    }

    /// The same, of the series published on `dimensions` (and any more): a resource's own
    /// series and its splits (`listMetrics` with `dimensions`).
    pub async fn list_metrics_on(
        &self,
        namespace: &str,
        metric_name: Option<&str>,
        dimensions: &[Dimension],
        first_page_only: bool,
        include_quiet: bool,
    ) -> Result<Vec<ListedMetric>, ReadError> {
        let mut metrics = Vec::new();
        let mut next_token = String::new();
        for _ in 0..MAX_LIST_PAGES {
            let mut payload = Map::new();
            payload.insert("Namespace".to_string(), json!(namespace));
            if !include_quiet {
                payload.insert("RecentlyActive".to_string(), json!("PT3H"));
            }
            if let Some(metric_name) = metric_name.filter(|name| !name.is_empty()) {
                payload.insert("MetricName".to_string(), json!(metric_name));
            }
            if !dimensions.is_empty() {
                payload.insert("Dimensions".to_string(), dimensions_json(dimensions));
            }
            if !next_token.is_empty() {
                payload.insert("NextToken".to_string(), json!(next_token));
            }
            let response = self.call("ListMetrics", &Value::Object(payload)).await?;
            for metric in array_of(response.get("Metrics")) {
                let name = text_of(metric.get("MetricName"));
                if name.is_empty() {
                    continue;
                }
                let listed_namespace = text_of(metric.get("Namespace"));
                metrics.push(ListedMetric {
                    namespace: if listed_namespace.is_empty() {
                        namespace.to_string()
                    } else {
                        listed_namespace
                    },
                    metric_name: name,
                    dimensions: read_dimensions(metric.get("Dimensions")),
                });
            }
            let next = text_of(response.get("NextToken"));
            if first_page_only || next.is_empty() || next == next_token {
                break;
            }
            next_token = next;
        }
        Ok(metrics)
    }

    /// The values of the queries over `[start, end)`, in calls of at most
    /// [`MAX_QUERIES_PER_CALL`] (`getMetricData`). A query with no data in the window has no
    /// entry.
    pub async fn get_metric_data(
        &self,
        queries: &[MetricQuery],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<MetricResult>, ReadError> {
        let mut order: Vec<String> = Vec::new();
        let mut results: HashMap<String, MetricResult> = HashMap::new();
        for batch in queries.chunks(MAX_QUERIES_PER_CALL) {
            let mut next_token = String::new();
            for _ in 0..MAX_DATA_PAGES {
                let mut payload = Map::new();
                payload.insert(
                    "MetricDataQueries".to_string(),
                    Value::Array(batch.iter().map(query_json).collect()),
                );
                payload.insert("StartTime".to_string(), json!(start.timestamp()));
                payload.insert("EndTime".to_string(), json!(end.timestamp()));
                payload.insert("ScanBy".to_string(), json!("TimestampAscending"));
                if !next_token.is_empty() {
                    payload.insert("NextToken".to_string(), json!(next_token));
                }
                let response = self.call("GetMetricData", &Value::Object(payload)).await?;
                for result in array_of(response.get("MetricDataResults")) {
                    let id = text_of(result.get("Id"));
                    if id.is_empty() {
                        continue;
                    }
                    let entry = results.entry(id.clone()).or_insert_with(|| {
                        order.push(id.clone());
                        MetricResult {
                            id: id.clone(),
                            timestamps: Vec::new(),
                            values: Vec::new(),
                        }
                    });
                    let values = array_of(result.get("Values"));
                    for (position, timestamp) in
                        array_of(result.get("Timestamps")).iter().enumerate()
                    {
                        let time = read_timestamp(timestamp);
                        let value = values.get(position).and_then(Value::as_f64);
                        if let (Some(time), Some(value)) = (time, value) {
                            if value.is_finite() {
                                entry.timestamps.push(time);
                                entry.values.push(value);
                            }
                        }
                    }
                }
                let next = text_of(response.get("NextToken"));
                if next.is_empty() || next == next_token {
                    break;
                }
                next_token = next;
            }
        }
        Ok(order
            .into_iter()
            .filter_map(|id| results.remove(&id))
            .filter(|result| !result.timestamps.is_empty())
            .collect())
    }
}

fn dimensions_json(dimensions: &[Dimension]) -> Value {
    Value::Array(
        dimensions
            .iter()
            .map(|dimension| json!({ "Name": dimension.name, "Value": dimension.value }))
            .collect(),
    )
}

fn query_json(query: &MetricQuery) -> Value {
    let mut stat = json!({
        "Metric": {
            "Namespace": query.namespace,
            "MetricName": query.metric_name,
            "Dimensions": dimensions_json(&query.dimensions),
        },
        "Period": query.period_seconds,
        "Stat": query.statistic,
    });
    if let (Some(unit), Some(stat)) = (
        query.unit.as_deref().filter(|unit| !unit.is_empty()),
        stat.as_object_mut(),
    ) {
        stat.insert("Unit".to_string(), json!(unit));
    }
    json!({
        "Id": query.id,
        "MetricStat": stat,
        "ReturnData": true,
    })
}

fn read_dimensions(value: Option<&Value>) -> Vec<Dimension> {
    array_of(value)
        .iter()
        .filter_map(|dimension| {
            let name = text_of(dimension.get("Name"));
            (!name.is_empty()).then(|| Dimension {
                name,
                value: text_of(dimension.get("Value")),
            })
        })
        .collect()
}

/// Epoch seconds (the JSON protocol) or an ISO string, as epoch milliseconds
/// (`readAwsTimestamp`).
fn read_timestamp(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_f64()
            .filter(|seconds| seconds.is_finite())
            .map(|seconds| (seconds * 1000.0).round() as i64),
        Value::String(text) => DateTime::parse_from_rfc3339(text)
            .ok()
            .map(|time| time.timestamp_millis()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_is_written_as_cloudwatch_reads_it() {
        assert_eq!(
            query_json(&MetricQuery {
                id: "q0".to_string(),
                namespace: "AWS/EC2".to_string(),
                metric_name: "CPUUtilization".to_string(),
                dimensions: vec![Dimension {
                    name: "InstanceId".to_string(),
                    value: "i-1".to_string(),
                }],
                statistic: "Average".to_string(),
                period_seconds: 300,
                unit: None,
            }),
            json!({
                "Id": "q0",
                "MetricStat": {
                    "Metric": {
                        "Namespace": "AWS/EC2",
                        "MetricName": "CPUUtilization",
                        "Dimensions": [{ "Name": "InstanceId", "Value": "i-1" }],
                    },
                    "Period": 300,
                    "Stat": "Average",
                },
                "ReturnData": true,
            })
        );
    }

    #[test]
    fn timestamps_are_epoch_seconds_or_iso_times() {
        assert_eq!(
            read_timestamp(&json!(1_766_000_000)),
            Some(1_766_000_000_000)
        );
        assert_eq!(
            read_timestamp(&json!("2026-12-18T09:55:00Z")),
            Some(1_797_587_700_000)
        );
        assert_eq!(read_timestamp(&json!(null)), None);
        assert_eq!(
            read_dimensions(Some(
                &json!([{ "Name": "InstanceId", "Value": "i-1" }, { "Value": "x" }])
            )),
            vec![Dimension {
                name: "InstanceId".to_string(),
                value: "i-1".to_string()
            }]
        );
    }
}
