//! OTLP/JSON gauge resource builder for storage array pollers
//! (`packages/Probe/Utils/StorageArray/StorageArrayOtlp.ts` at `9d77202ce4e`).

use serde_json::{json, Value};
use std::collections::HashMap;

/// Default OTLP scope name (`STORAGE_ARRAY_OTLP_SCOPE_NAME`).
pub const STORAGE_ARRAY_OTLP_SCOPE_NAME: &str = "oneuptime-probe/storage-array";

#[derive(Debug, Clone)]
struct MetricBucket {
    name: String,
    data_points: Vec<Value>,
}

/// One OTLP/JSON `resourceMetrics` resource of gauges.
///
/// Preserves metric insertion order, drops non-finite values, omits empty label values,
/// and supports trimming metric families or specific labeled datapoints when fitting
/// under the upload byte cap.
#[derive(Debug, Clone)]
pub struct StorageArrayOtlpResource {
    attributes: Vec<Value>,
    default_time_unix_nano: String,
    buckets: Vec<MetricBucket>,
    bucket_indices: HashMap<String, usize>,
    datapoints: usize,
}

impl StorageArrayOtlpResource {
    /// Creates a new resource with string resource attributes and default timestamp in epoch ms.
    pub fn new(resource_attributes: &[(&str, &str)], time_ms: i64) -> Self {
        Self {
            attributes: Self::to_attributes(resource_attributes),
            default_time_unix_nano: Self::to_unix_nano(time_ms),
            buckets: Vec::new(),
            bucket_indices: HashMap::new(),
            datapoints: 0,
        }
    }

    /// Formats epoch milliseconds as OTLP `timeUnixNano` string.
    pub fn to_unix_nano(time_ms: i64) -> String {
        if time_ms == 0 {
            "0".to_string()
        } else {
            format!("{time_ms}000000")
        }
    }

    /// Converts `(key, value)` pairs into OTLP string attributes, omitting empty values.
    pub fn to_attributes(labels: &[(&str, &str)]) -> Vec<Value> {
        let mut attrs = Vec::with_capacity(labels.len());
        for (key, value) in labels {
            if !value.is_empty() {
                attrs.push(json!({
                    "key": key,
                    "value": { "stringValue": value },
                }));
            }
        }
        attrs
    }

    /// Appends one finite gauge datapoint.
    pub fn gauge(
        &mut self,
        name: &str,
        value: Option<f64>,
        labels: &[(&str, &str)],
        time_ms: Option<i64>,
    ) {
        let Some(v) = value else {
            return;
        };
        if !v.is_finite() {
            return;
        }
        let idx = if let Some(&existing) = self.bucket_indices.get(name) {
            existing
        } else {
            let next = self.buckets.len();
            self.buckets.push(MetricBucket {
                name: name.to_string(),
                data_points: Vec::new(),
            });
            self.bucket_indices.insert(name.to_string(), next);
            next
        };
        let time_unix_nano = match time_ms {
            Some(ms) => Self::to_unix_nano(ms),
            None => self.default_time_unix_nano.clone(),
        };
        self.buckets[idx].data_points.push(json!({
            "asDouble": v,
            "timeUnixNano": time_unix_nano,
            "attributes": Self::to_attributes(labels),
        }));
        self.datapoints += 1;
    }

    /// Total number of gauge datapoints currently in this resource.
    pub fn datapoint_count(&self) -> usize {
        self.datapoints
    }

    /// Drops every metric whose name starts with `prefix` and returns the number of dropped datapoints.
    pub fn drop_metrics(&mut self, prefix: &str) -> usize {
        let mut dropped = 0usize;
        let mut kept = Vec::with_capacity(self.buckets.len());
        let mut new_indices = HashMap::with_capacity(self.buckets.len());
        for bucket in self.buckets.drain(..) {
            if bucket.name.starts_with(prefix) {
                dropped += bucket.data_points.len();
            } else {
                let idx = kept.len();
                new_indices.insert(bucket.name.clone(), idx);
                kept.push(bucket);
            }
        }
        self.buckets = kept;
        self.bucket_indices = new_indices;
        self.datapoints = self.datapoints.saturating_sub(dropped);
        dropped
    }

    /// Drops datapoints from `name` whose attribute `label == value`, returning how many were dropped.
    pub fn drop_datapoints(&mut self, name: &str, label: &str, value: &str) -> usize {
        let Some(&idx) = self.bucket_indices.get(name) else {
            return 0;
        };
        let before = self.buckets[idx].data_points.len();
        self.buckets[idx].data_points.retain(|point| {
            let Some(attrs) = point.get("attributes").and_then(Value::as_array) else {
                return true;
            };
            !attrs.iter().any(|entry| {
                entry.get("key").and_then(Value::as_str) == Some(label)
                    && entry
                        .get("value")
                        .and_then(|v| v.get("stringValue"))
                        .and_then(Value::as_str)
                        == Some(value)
            })
        });
        let after = self.buckets[idx].data_points.len();
        let dropped = before.saturating_sub(after);
        if after == 0 {
            self.buckets.remove(idx);
            self.bucket_indices.clear();
            for (i, b) in self.buckets.iter().enumerate() {
                self.bucket_indices.insert(b.name.clone(), i);
            }
        }
        self.datapoints = self.datapoints.saturating_sub(dropped);
        dropped
    }

    /// Builds the OTLP/JSON `resourceMetrics` entry with the default storage array scope name.
    pub fn build(&self, scope_version: &str) -> Value {
        self.build_with_scope(STORAGE_ARRAY_OTLP_SCOPE_NAME, scope_version)
    }

    /// Builds the OTLP/JSON `resourceMetrics` entry with an explicit scope name.
    pub fn build_with_scope(&self, scope_name: &str, scope_version: &str) -> Value {
        let metrics: Vec<Value> = self
            .buckets
            .iter()
            .map(|bucket| {
                json!({
                    "name": bucket.name,
                    "gauge": { "dataPoints": bucket.data_points },
                })
            })
            .collect();
        json!({
            "resource": { "attributes": self.attributes },
            "scopeMetrics": [{
                "scope": { "name": scope_name, "version": scope_version },
                "metrics": metrics,
            }],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl StorageArrayOtlpResource {
        /// Returns true if any datapoint has been recorded for `name`.
        fn has_metric(&self, name: &str) -> bool {
            self.bucket_indices.contains_key(name)
        }
    }

    #[test]
    fn builds_and_trims_otlp_gauge_resources() {
        let mut res = StorageArrayOtlpResource::new(
            &[("dell.powermax.symmetrix_id", "000197900123")],
            1_700_000_000_000,
        );
        res.gauge(
            "powermax_inventory_listed",
            Some(2.0),
            &[("scrape_endpoint", "volumes")],
            None,
        );
        res.gauge(
            "powermax_inventory_listed",
            Some(1.0),
            &[("scrape_endpoint", "storage_groups")],
            None,
        );
        res.gauge(
            "powermax_volume_info",
            Some(1.0),
            &[("volume", "0001A"), ("empty", "")],
            None,
        );
        res.gauge("powermax_volume_capacity_bytes", Some(f64::NAN), &[], None);
        assert_eq!(res.datapoint_count(), 3);

        let dropped_vols = res.drop_metrics("powermax_volume_");
        assert_eq!(dropped_vols, 1);
        let dropped_mark =
            res.drop_datapoints("powermax_inventory_listed", "scrape_endpoint", "volumes");
        assert_eq!(dropped_mark, 1);
        assert_eq!(res.datapoint_count(), 1);
        assert!(!res.has_metric("powermax_volume_info"));
        assert!(res.has_metric("powermax_inventory_listed"));
    }
}
