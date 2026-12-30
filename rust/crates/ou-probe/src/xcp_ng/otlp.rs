//! OTLP/JSON metric builder matching the XCP-ng Agent's OpenTelemetry Collector pipeline
//! (`packages/Probe/Utils/XcpNg/XcpNgOtlpBuilder.ts` and `Common/Types/XcpNg/XcpNgTelemetry.ts`
//! at `9d77202ce4e`).

use crate::xcp_ng::openmetrics::{OpenMetricsSample, OpenMetricsType};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Instrumentation scope name stamped on every probe-built XCP-ng `scopeMetrics`.
pub const XCP_NG_PROBE_SCOPE_NAME: &str = "oneuptime-probe-xcp-ng";

/// Resource attribute carrying the pool's XAPI UUID (`XCP_NG_POOL_ID_ATTRIBUTE`).
pub const XCP_NG_POOL_ID_ATTRIBUTE: &str = "xcp_ng.pool.id";
/// Resource attribute carrying the pool's name (`XCP_NG_POOL_NAME_ATTRIBUTE`).
pub const XCP_NG_POOL_NAME_ATTRIBUTE: &str = "xcp_ng.pool.name";

/// Eight series Xen Orchestra types as `counter` (`*_total`) even though XAPI emits
/// per-second rates; kept as OTLP gauges (`XCP_NG_RATE_TYPED_AS_COUNTER_SERIES`).
pub const XCP_NG_RATE_TYPED_AS_COUNTER_SERIES: &[&str] = &[
    "xcp_host_network_receive_bytes_total",
    "xcp_host_network_transmit_bytes_total",
    "xcp_vm_network_receive_bytes_total",
    "xcp_vm_network_transmit_bytes_total",
    "xcp_vm_network_receive_errors_total",
    "xcp_vm_network_transmit_errors_total",
    "xcp_vm_disk_read_bytes_total",
    "xcp_vm_disk_write_bytes_total",
];

/// Returns `true` when `metric_name` is one of the 8 rate series typed as counter by XO.
pub fn is_rate_typed_as_counter(metric_name: &str) -> bool {
    XCP_NG_RATE_TYPED_AS_COUNTER_SERIES.contains(&metric_name)
}

/// Normalizes a pool XAPI UUID to trimmed lowercase (`XcpNgTelemetryUtil.normalizePoolIdentifier`).
pub fn normalize_pool_identifier(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

/// Summary of one pool discovered during a collection or connection test (`XcpNgPoolSummary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPoolSummary {
    /// Pool XAPI UUID, lowercase.
    pub pool_id: String,
    /// Pool display name, omitted when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pool_name: Option<String>,
    /// Total hosts seen in `xcp_host_status`.
    pub host_count: usize,
    /// Hosts with `power_state="Running"`.
    pub running_host_count: usize,
    /// Total VMs seen in `xcp_vm_status`.
    pub vm_count: usize,
    /// VMs with `power_state="Running"`.
    pub running_vm_count: usize,
    /// Storage repositories seen in `xcp_sr_physical_size_bytes`.
    pub storage_repository_count: usize,
}

/// Target host/port stamped on OTLP resource attributes (`server.address`, `server.port`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgTarget {
    /// Target hostname or IP.
    pub host: String,
    /// Target HTTPS port.
    pub port: u16,
}

/// Output of [`build_xcp_ng_otlp`] (`XcpNgOtlpBuildResult`).
#[derive(Debug, Clone)]
pub struct XcpNgOtlpBuildResult {
    /// OTLP/JSON `resourceMetrics` array.
    pub resource_metrics: Vec<Value>,
    /// Number of emitted resources.
    pub resource_count: usize,
    /// Total emitted datapoints.
    pub datapoint_count: usize,
    /// Normalized sorted pool IDs present in `resource_metrics`.
    pub pool_ids: Vec<String>,
    /// Samples served without a timestamp in this scrape (used to emit stale markers next time).
    pub untimed_series: HashMap<String, OpenMetricsSample>,
    /// Dropped non-`xcp_*` samples.
    pub dropped_not_xcp_count: usize,
    /// Dropped samples lacking `pool_id`.
    pub dropped_without_pool_count: usize,
    /// Dropped `NaN`/`Inf` samples.
    pub dropped_not_finite_count: usize,
}

/// Computes a deterministic series key across reads (`getSeriesKey`).
pub fn get_series_key(name: &str, labels: &[(String, String)]) -> String {
    let mut sorted: Vec<(&str, &str)> = labels
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    serde_json::to_string(&(name, sorted)).unwrap_or_default()
}

/// Converts milliseconds since Unix epoch into OTLP nanosecond decimal text (`toUnixNanoText`).
pub fn to_unix_nano_text(milliseconds: f64) -> String {
    let whole = milliseconds.round() as i64;
    if whole == 0 {
        "0".to_string()
    } else {
        format!("{whole}000000")
    }
}

fn string_attribute(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": { "stringValue": value } })
}

fn read_label<'a>(labels: &'a [(String, String)], name: &str) -> Option<&'a str> {
    labels
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

struct BuiltDatapoint {
    attributes: Vec<Value>,
    attributes_key: String,
    time_unix_nano: String,
    start_time_unix_nano: Option<String>,
    value: Option<f64>,
    is_stale: bool,
}

struct BuiltMetric {
    name: String,
    description: String,
    prometheus_type: &'static str,
    is_sum: bool,
    datapoints: Vec<BuiltDatapoint>,
}

struct BuiltResource {
    pool_id: String,
    pool_name: String,
    metrics: BTreeMap<String, BuiltMetric>,
}

/// Builds OTLP/JSON `resourceMetrics` matching `XcpNgOtlpBuilder.build`.
pub fn build_xcp_ng_otlp(
    samples: &[OpenMetricsSample],
    scrape_time_ms: i64,
    target: &XcpNgTarget,
    scope_version: &str,
    previous_untimed_series: Option<&HashMap<String, OpenMetricsSample>>,
    mut counter_start_times: Option<&mut HashMap<String, i64>>,
) -> XcpNgOtlpBuildResult {
    let mut dropped_not_xcp_count = 0usize;
    let mut dropped_without_pool_count = 0usize;
    let mut dropped_not_finite_count = 0usize;
    let mut untimed_series: HashMap<String, OpenMetricsSample> = HashMap::new();
    let mut resources: BTreeMap<(String, String), BuiltResource> = BTreeMap::new();
    let mut local_counter_starts: HashMap<String, i64> = HashMap::new();
    let scrape_time = to_unix_nano_text(scrape_time_ms as f64);

    let mut add_sample = |sample: &OpenMetricsSample, is_stale: bool| {
        let Some(pool_id) = read_label(&sample.labels, "pool_id").filter(|s| !s.is_empty()) else {
            dropped_without_pool_count += 1;
            return;
        };
        let pool_name = read_label(&sample.labels, "pool_name").unwrap_or("");
        let res_key = (pool_id.to_string(), pool_name.to_string());
        let resource = resources.entry(res_key).or_insert_with(|| BuiltResource {
            pool_id: pool_id.to_string(),
            pool_name: pool_name.to_string(),
            metrics: BTreeMap::new(),
        });

        let is_sum = sample.metric_type == OpenMetricsType::Counter
            && !is_rate_typed_as_counter(&sample.name);
        let metric = resource
            .metrics
            .entry(sample.name.clone())
            .or_insert_with(|| BuiltMetric {
                name: sample.name.clone(),
                description: sample.help.clone(),
                prometheus_type: sample.metric_type.as_str(),
                is_sum,
                datapoints: Vec::new(),
            });

        let mut filtered_labels: Vec<(&str, &str)> = sample
            .labels
            .iter()
            .filter(|(k, v)| k != "pool_id" && k != "pool_name" && !v.is_empty())
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        filtered_labels.sort_by(|a, b| a.0.cmp(b.0));

        let attributes: Vec<Value> = filtered_labels
            .iter()
            .map(|(k, v)| string_attribute(k, v))
            .collect();
        let attributes_key = serde_json::to_string(&filtered_labels).unwrap_or_default();

        let time_unix_nano = if is_stale {
            scrape_time.clone()
        } else if let Some(ts) = sample.timestamp_seconds {
            to_unix_nano_text(ts * 1000.0)
        } else {
            scrape_time.clone()
        };

        let start_time_unix_nano = if is_sum && !is_stale {
            let series_key = get_series_key(&sample.name, &sample.labels);
            let starts = match counter_start_times.as_deref_mut() {
                Some(m) => m,
                None => &mut local_counter_starts,
            };
            let start = *starts.entry(series_key).or_insert(scrape_time_ms);
            Some(to_unix_nano_text(start as f64))
        } else {
            None
        };

        metric.datapoints.push(BuiltDatapoint {
            attributes,
            attributes_key,
            time_unix_nano,
            start_time_unix_nano,
            value: (!is_stale).then_some(sample.value),
            is_stale,
        });
    };

    for sample in samples {
        if !sample.name.starts_with("xcp_") {
            dropped_not_xcp_count += 1;
            continue;
        }
        if !sample.value.is_finite() {
            dropped_not_finite_count += 1;
            continue;
        }
        if sample.timestamp_seconds.is_none() {
            untimed_series.insert(get_series_key(&sample.name, &sample.labels), sample.clone());
        }
        add_sample(sample, false);
    }

    if let Some(prev) = previous_untimed_series {
        for (key, previous) in prev {
            if !untimed_series.contains_key(key) && previous.name.starts_with("xcp_") {
                add_sample(previous, true);
            }
        }
    }

    let mut resource_metrics = Vec::with_capacity(resources.len());
    let mut datapoint_count = 0usize;
    let mut pool_ids = BTreeSet::new();

    for (_, resource) in resources {
        let mut resource_attrs = vec![
            ("server.address", target.host.as_str()),
            ("url.scheme", "https"),
            (XCP_NG_POOL_ID_ATTRIBUTE, resource.pool_id.as_str()),
        ];
        let port_str = target.port.to_string();
        resource_attrs.push(("server.port", port_str.as_str()));
        if !resource.pool_name.is_empty() {
            resource_attrs.push((XCP_NG_POOL_NAME_ATTRIBUTE, resource.pool_name.as_str()));
        }
        resource_attrs.sort_by(|a, b| a.0.cmp(b.0));

        let encoded_attrs: Vec<Value> = resource_attrs
            .into_iter()
            .map(|(k, v)| string_attribute(k, v))
            .collect();

        let mut metrics = Vec::with_capacity(resource.metrics.len());
        for (_, metric) in resource.metrics {
            datapoint_count += metric.datapoints.len();
            metrics.push(emit_metric(metric));
        }

        pool_ids.insert(normalize_pool_identifier(&resource.pool_id));
        resource_metrics.push(json!({
            "resource": { "attributes": encoded_attrs },
            "scopeMetrics": [{
                "scope": { "name": XCP_NG_PROBE_SCOPE_NAME, "version": scope_version },
                "metrics": metrics,
            }],
        }));
    }

    let resource_count = resource_metrics.len();
    XcpNgOtlpBuildResult {
        resource_metrics,
        resource_count,
        datapoint_count,
        pool_ids: pool_ids.into_iter().collect(),
        untimed_series,
        dropped_not_xcp_count,
        dropped_without_pool_count,
        dropped_not_finite_count,
    }
}

/// Builds stale-marker OTLP datapoints (`flags: 1`, no value) for every untimed series
/// served by the last successful read when the current read fails (#11318).
pub fn build_stale_markers(
    previous_untimed_series: &HashMap<String, OpenMetricsSample>,
    scrape_time_ms: i64,
    target: &XcpNgTarget,
    scope_version: &str,
) -> XcpNgOtlpBuildResult {
    build_xcp_ng_otlp(
        &[],
        scrape_time_ms,
        target,
        scope_version,
        Some(previous_untimed_series),
        None,
    )
}

fn emit_metric(mut metric: BuiltMetric) -> Value {
    metric
        .datapoints
        .sort_by(|a, b| a.attributes_key.cmp(&b.attributes_key));

    let data_points: Vec<Value> = metric
        .datapoints
        .into_iter()
        .map(|dp| {
            let mut obj = Map::new();
            if !dp.attributes.is_empty() {
                obj.insert("attributes".to_string(), Value::Array(dp.attributes));
            }
            if let Some(start) = dp.start_time_unix_nano {
                obj.insert("startTimeUnixNano".to_string(), Value::String(start));
            }
            obj.insert("timeUnixNano".to_string(), Value::String(dp.time_unix_nano));
            if dp.is_stale {
                obj.insert("flags".to_string(), json!(1));
            } else if let Some(val) = dp.value {
                obj.insert("asDouble".to_string(), json!(val));
            }
            Value::Object(obj)
        })
        .collect();

    let mut emitted = Map::new();
    emitted.insert("name".to_string(), Value::String(metric.name));
    if !metric.description.is_empty() {
        emitted.insert("description".to_string(), Value::String(metric.description));
    }
    if metric.is_sum {
        emitted.insert(
            "sum".to_string(),
            json!({
                "dataPoints": data_points,
                "aggregationTemporality": 2,
                "isMonotonic": true,
            }),
        );
    } else {
        emitted.insert("gauge".to_string(), json!({ "dataPoints": data_points }));
    }
    emitted.insert(
        "metadata".to_string(),
        Value::Array(vec![string_attribute(
            "prometheus.type",
            metric.prometheus_type,
        )]),
    );
    Value::Object(emitted)
}

/// Summarizes every pool discovered in `samples` (`XcpNgOtlpBuilder.summarizePools`).
pub fn summarize_pools(samples: &[OpenMetricsSample]) -> Vec<XcpNgPoolSummary> {
    #[derive(Default)]
    struct PoolCounts {
        pool_name: String,
        hosts: HashMap<String, bool>,
        vms: HashMap<String, bool>,
        srs: BTreeSet<String>,
    }

    let mut pools: BTreeMap<String, PoolCounts> = BTreeMap::new();
    for sample in samples {
        if !sample.name.starts_with("xcp_") {
            continue;
        }
        let Some(raw_pool_id) = read_label(&sample.labels, "pool_id").filter(|s| !s.is_empty())
        else {
            continue;
        };
        let pool_id = normalize_pool_identifier(raw_pool_id);
        let pool = pools.entry(pool_id.clone()).or_default();

        let pool_name = read_label(&sample.labels, "pool_name").unwrap_or("").trim();
        if !pool_name.is_empty()
            && pool.pool_name.is_empty()
            && normalize_pool_identifier(pool_name) != pool_id
        {
            pool.pool_name = pool_name.to_string();
        }

        let uuid = read_label(&sample.labels, "uuid")
            .unwrap_or("")
            .to_ascii_lowercase();
        let power_state = read_label(&sample.labels, "power_state").unwrap_or("");

        match sample.name.as_str() {
            "xcp_host_status" if !uuid.is_empty() => {
                let entry = pool.hosts.entry(uuid).or_insert(false);
                if power_state == "Running" {
                    *entry = true;
                }
            }
            "xcp_vm_status" if !uuid.is_empty() => {
                let entry = pool.vms.entry(uuid).or_insert(false);
                if power_state == "Running" {
                    *entry = true;
                }
            }
            "xcp_sr_physical_size_bytes" => {
                let sr_uuid = read_label(&sample.labels, "sr_uuid")
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !sr_uuid.is_empty() {
                    pool.srs.insert(sr_uuid);
                }
            }
            _ => {}
        }
    }

    pools
        .into_iter()
        .map(|(pool_id, counts)| XcpNgPoolSummary {
            pool_id,
            pool_name: (!counts.pool_name.is_empty()).then_some(counts.pool_name),
            host_count: counts.hosts.len(),
            running_host_count: counts.hosts.values().filter(|&&r| r).count(),
            vm_count: counts.vms.len(),
            running_vm_count: counts.vms.values().filter(|&&r| r).count(),
            storage_repository_count: counts.srs.len(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xcp_ng::openmetrics::parse_openmetrics_text;

    #[test]
    fn converts_rates_to_gauges_counters_to_sums_and_emits_stale_markers() {
        let text = "\
# TYPE xo_process_uptime gauge\n\
xo_process_uptime 123\n\
# HELP xcp_pool_connected Pool connected\n\
# TYPE xcp_pool_connected gauge\n\
xcp_pool_connected{pool_id=\"POOL-1\",pool_name=\"Prod\"} 1\n\
# TYPE xcp_host_network_receive_bytes_total counter\n\
xcp_host_network_receive_bytes_total{pool_id=\"POOL-1\",pool_name=\"Prod\",uuid=\"h-1\"} 512 1700000000\n\
# TYPE xcp_custom_events_total counter\n\
xcp_custom_events_total{pool_id=\"POOL-1\",pool_name=\"Prod\"} 7 1700000000\n\
# EOF\n";
        let parsed = parse_openmetrics_text(text);
        let target = XcpNgTarget {
            host: "xo.lab".to_string(),
            port: 443,
        };
        let mut starts = HashMap::new();
        let built = build_xcp_ng_otlp(
            &parsed.samples,
            1_700_000_060_000,
            &target,
            "10.0.0",
            None,
            Some(&mut starts),
        );
        assert_eq!(built.dropped_not_xcp_count, 1);
        assert_eq!(built.resource_count, 1);
        assert_eq!(built.datapoint_count, 3);
        assert_eq!(built.pool_ids, vec!["pool-1"]);

        let metrics = built.resource_metrics[0]["scopeMetrics"][0]["metrics"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        // Rate typed as counter stays gauge.
        let net_rx = metrics
            .iter()
            .find(|m| m["name"] == "xcp_host_network_receive_bytes_total");
        assert!(net_rx.is_some_and(|m| m.get("gauge").is_some() && m.get("sum").is_none()));
        // Non-rate counter becomes cumulative monotonic sum with startTimeUnixNano.
        let custom = metrics
            .iter()
            .find(|m| m["name"] == "xcp_custom_events_total");
        assert!(custom.is_some_and(|m| {
            m["sum"]["aggregationTemporality"] == 2
                && m["sum"]["isMonotonic"] == true
                && m["sum"]["dataPoints"][0]["startTimeUnixNano"] == "1700000060000000000"
        }));

        // Failed scrape emits stale marker (flags: 1, no asDouble) for untimed xcp_pool_connected only.
        let stale =
            build_stale_markers(&built.untimed_series, 1_700_000_120_000, &target, "10.0.0");
        assert_eq!(stale.resource_count, 1);
        assert_eq!(stale.datapoint_count, 1);
        let stale_dp =
            &stale.resource_metrics[0]["scopeMetrics"][0]["metrics"][0]["gauge"]["dataPoints"][0];
        assert_eq!(stale_dp["flags"], json!(1));
        assert!(stale_dp.get("asDouble").is_none());
    }
}
