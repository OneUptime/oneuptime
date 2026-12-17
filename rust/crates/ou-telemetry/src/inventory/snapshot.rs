//! What the platforms' snapshot scans share (Node's `ProxmoxCephSnapshotScan`,
//! `VMwareSnapshotScan`, `XcpNgSnapshotScan`, `IoTSnapshotScan`,
//! `StorageArraySnapshotScan`): a reading's value, its time and its labels as Node read
//! them, how the readings of one object fold into one row, and how a number is bound to
//! its column.

use super::container_host::{point_time, point_value};
use super::js::js_number_to_string;
use crate::otlp_codec::{AnyValue, KeyValue, NumberDataPoint, OtlpMetricData, ResourceMetrics};
use crate::pipelines::trim_js;
use chrono::{DateTime, Utc};

/// One number reading of a metrics request.
#[derive(Debug, Clone, Copy)]
pub struct Reading<'a> {
    /// The scope it came under.
    pub scope: &'a str,
    /// Its metric's name, lower-cased.
    pub metric: &'a str,
    /// Its value.
    pub value: f64,
    /// When it was taken; when it arrived, for one that does not say.
    pub observed_at: DateTime<Utc>,
    /// Whether its series ended (OTLP's "no recorded value" flag, Prometheus' stale marker).
    pub is_stale: bool,
    /// Its own attributes.
    pub labels: &'a [KeyValue],
}

impl<'a> Reading<'a> {
    /// `getStringAttribute` of the reading's attributes.
    pub fn label(&self, key: &str) -> Option<&'a str> {
        text_label(self.labels, key)
    }

    /// `getLabelAllowingEmpty` of the reading's attributes.
    pub fn label_or_empty(&self, key: &str) -> Option<&'a str> {
        label_or_empty(self.labels, key)
    }

    /// The value as a count or a number of bytes: whole, never below zero.
    pub fn whole(&self) -> f64 {
        self.value.trunc().max(0.0)
    }

    /// The value as a flag (`value >= 1`).
    pub fn is_on(&self) -> bool {
        self.value >= 1.0
    }
}

/// Whether a point says its series ended rather than a value.
pub fn is_stale(point: &NumberDataPoint) -> bool {
    point.flags & 1 == 1
}

/// `getStringAttribute`: the first text of `key` that is not white space alone, trimmed.
pub fn text_label<'a>(attributes: &'a [KeyValue], key: &str) -> Option<&'a str> {
    attributes.iter().find_map(|attribute| {
        if attribute.key != key {
            return None;
        }
        match &attribute.value {
            AnyValue::String(text) => Some(trim_js(text)).filter(|text| !text.is_empty()),
            _ => None,
        }
    })
}

/// `getLabelAllowingEmpty`: the first text of `key`, trimmed, an empty one too - a label
/// the platform sends empty says "none", and one it leaves out says nothing.
pub fn label_or_empty<'a>(attributes: &'a [KeyValue], key: &str) -> Option<&'a str> {
    attributes.iter().find_map(|attribute| {
        if attribute.key != key {
            return None;
        }
        match &attribute.value {
            AnyValue::String(text) => Some(trim_js(text)),
            _ => None,
        }
    })
}

/// A point as a reading; none for one that is no number.
pub fn reading_of<'a>(
    scope: &'a str,
    metric: &'a str,
    point: &'a NumberDataPoint,
    received_at: DateTime<Utc>,
) -> Option<Reading<'a>> {
    Some(Reading {
        scope,
        metric,
        value: point_value(point)?,
        observed_at: point_time(point, received_at),
        is_stale: is_stale(point),
        labels: &point.attributes,
    })
}

/// Every number reading of `resource_metrics`, its metric's name lower-cased; a reading
/// that is no number (`NaN`, an infinity, no recorded value) is left out, as Node's scans
/// left it out.
pub fn for_each_reading(
    resource_metrics: &ResourceMetrics,
    received_at: DateTime<Utc>,
    mut read: impl FnMut(&Reading<'_>),
) {
    for scope_metrics in &resource_metrics.scope_metrics {
        let scope = scope_metrics
            .scope
            .as_ref()
            .map_or("", |scope| scope.name.as_str());
        for metric in &scope_metrics.metrics {
            let points: &[NumberDataPoint] = match &metric.data {
                OtlpMetricData::Gauge(points) => points,
                OtlpMetricData::Sum { data_points, .. } => data_points,
                _ => continue,
            };
            if points.is_empty() {
                continue;
            }
            let name = metric.name.to_lowercase();
            for point in points {
                if let Some(reading) = reading_of(scope, &name, point, received_at) {
                    read(&reading);
                }
            }
        }
    }
}

/// Folds the fields that keep the first value said: each is taken from `$patch` while
/// `$existing` has none.
macro_rules! keep_first {
    ($existing:ident, $patch:ident, $($field:ident),+ $(,)?) => {
        $(
            if $existing.$field.is_none() {
                $existing.$field = $patch.$field.clone();
            }
        )+
    };
}
pub(crate) use keep_first;

/// Folds the fields that keep the latest value said: each is taken from `$patch` when it
/// says one and is `$newer` than (or as new as) what `$existing` holds.
macro_rules! keep_newest {
    ($existing:ident, $patch:ident, $newer:ident, $($field:ident),+ $(,)?) => {
        $(
            if $newer && $patch.$field.is_some() {
                $existing.$field = $patch.$field.clone();
            }
        )+
    };
}
pub(crate) use keep_newest;

/// A number for an `integer` column; none for one the column cannot hold.
pub fn int4(value: Option<f64>) -> Option<i32> {
    let value = value?.trunc();
    if value >= f64::from(i32::MIN) && value <= f64::from(i32::MAX) {
        // In range, checked above.
        #[allow(clippy::cast_possible_truncation)]
        return Some(value as i32);
    }
    None
}

/// A number for a `bigint` column; none for one the column cannot hold.
pub fn int8(value: Option<f64>) -> Option<i64> {
    let value = value?.trunc();
    if value.abs() < 9_223_372_036_854_775_808.0 {
        // In range, checked above.
        #[allow(clippy::cast_possible_truncation)]
        return Some(value as i64);
    }
    None
}

/// A number for a `numeric` column, as Node's driver sent it: JavaScript's text of it.
pub fn numeric(value: Option<f64>) -> Option<String> {
    value
        .filter(|value| value.is_finite())
        .map(js_number_to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{InstrumentationScope, NumberValue, OtlpMetric, ScopeMetrics};

    fn label(key: &str, value: AnyValue) -> KeyValue {
        KeyValue {
            key: key.to_string(),
            value,
        }
    }

    #[test]
    fn reads_labels_as_node_did() {
        let labels = [
            label("id", AnyValue::Int(4)),
            label("id", AnyValue::String("  ".to_string())),
            label("id", AnyValue::String(" node/pve1 ".to_string())),
            label("tags", AnyValue::String(String::new())),
            label("tags", AnyValue::String("web".to_string())),
        ];
        assert_eq!(text_label(&labels, "id"), Some("node/pve1"));
        assert_eq!(text_label(&labels, "tags"), Some("web"));
        assert_eq!(text_label(&labels, "name"), None);
        assert_eq!(label_or_empty(&labels, "id"), Some(""));
        assert_eq!(label_or_empty(&labels, "tags"), Some(""));
        assert_eq!(label_or_empty(&labels, "name"), None);
    }

    #[test]
    fn hands_on_every_number_reading_and_no_other() {
        let received_at =
            DateTime::<Utc>::from_timestamp_millis(1_790_298_620_523).unwrap_or_default();
        let point = |value: Option<NumberValue>, nanos: u64| NumberDataPoint {
            value,
            time_unix_nano: nanos,
            ..NumberDataPoint::default()
        };
        let metrics = ResourceMetrics {
            scope_metrics: vec![ScopeMetrics {
                scope: Some(InstrumentationScope {
                    name: "pve".to_string(),
                    ..InstrumentationScope::default()
                }),
                metrics: vec![
                    OtlpMetric {
                        name: "PVE_Up".to_string(),
                        data: OtlpMetricData::Gauge(vec![
                            point(Some(NumberValue::Int(1)), 1_790_298_600_000_000_000),
                            point(Some(NumberValue::Double(f64::NAN)), 0),
                            point(None, 0),
                        ]),
                        ..OtlpMetric::default()
                    },
                    OtlpMetric {
                        name: "pve_uptime_seconds".to_string(),
                        data: OtlpMetricData::Sum {
                            data_points: vec![point(Some(NumberValue::Double(12.9)), 0)],
                            aggregation_temporality: 2,
                            is_monotonic: true,
                        },
                        ..OtlpMetric::default()
                    },
                ],
                ..ScopeMetrics::default()
            }],
            ..ResourceMetrics::default()
        };
        let mut read = Vec::new();
        for_each_reading(&metrics, received_at, |reading| {
            read.push((
                reading.scope.to_string(),
                reading.metric.to_string(),
                reading.value,
                reading.whole(),
                reading.observed_at.timestamp_millis(),
            ));
        });
        assert_eq!(
            read,
            [
                (
                    "pve".to_string(),
                    "pve_up".to_string(),
                    1.0,
                    1.0,
                    1_790_298_600_000
                ),
                (
                    "pve".to_string(),
                    "pve_uptime_seconds".to_string(),
                    12.9,
                    12.0,
                    1_790_298_620_523
                ),
            ]
        );
    }

    #[test]
    fn binds_only_what_a_column_holds() {
        assert_eq!(int4(Some(12.9)), Some(12));
        assert_eq!(int4(Some(-3.2)), Some(-3));
        assert_eq!(int4(Some(3e9)), None);
        assert_eq!(int4(None), None);
        assert_eq!(int8(Some(3e9)), Some(3_000_000_000));
        assert_eq!(int8(Some(1e19)), None);
        assert_eq!(numeric(Some(12.5)).as_deref(), Some("12.5"));
        assert_eq!(numeric(Some(f64::NAN)), None);
    }
}
