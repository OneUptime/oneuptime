//! Criteria that are bands of one another (`CriteriaBands.ts`, issue `#11349`).
//!
//! On a per-series monitor (grouped by an attribute or written in PromQL, or with `*`
//! wildcard disks/ports/table rows/transceivers), every criteria is judged against each
//! series, so multiple criteria can match the same series on a single evaluation.
//!
//! Two criteria are bands of one another when they read the exact same set of
//! measurements and differ only in the threshold line drawn (for example,
//! `"Disk above 95%"` Critical and `"Disk above 80%"` Warning). A series matching both
//! bands is one problem and opens only the highest-priority matching band.
//!
//! Criteria that read different measurements — such as a hot CPU and full memory on the
//! same host, or interface saturation and interface errors on the same switch port —
//! have distinct band keys and each opens its own incident/alert independently.

use crate::criteria::filter_type;
use crate::criteria_types::extra_filter_type;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

/// Filter comparisons whose value is a line drawn on what the filter reads, so bands
/// move that line (`LINE_FILTER_TYPES` in `CriteriaBands.ts`).
const LINE_FILTER_TYPES: [&str; 11] = [
    filter_type::GREATER_THAN,
    filter_type::LESS_THAN,
    filter_type::GREATER_THAN_OR_EQUAL_TO,
    filter_type::LESS_THAN_OR_EQUAL_TO,
    extra_filter_type::ANOMALOUSLY_HIGH,
    extra_filter_type::ANOMALOUSLY_LOW,
    extra_filter_type::ANOMALOUS,
    extra_filter_type::FORECAST_ABOVE,
    extra_filter_type::FORECAST_BELOW,
    filter_type::NOT_RECEIVED_IN_MINUTES,
    filter_type::RECEIVED_IN_MINUTES,
];

/// Returns `true` when `filter_type` draws a threshold/anomaly/forecast/silence line on
/// what the filter measures (`CriteriaBands.isLineFilterType`).
pub fn is_line_filter_type(ft: Option<&str>) -> bool {
    ft.is_some_and(|ft| LINE_FILTER_TYPES.contains(&ft))
}

/// Converts a JSON selector/filter value to trimmed text (`toText` in `CriteriaBands.ts`).
fn to_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string().trim().to_string(),
    }
}

/// What one filter reads, whatever it compares that with: two filters of which one is the
/// opposite of the other read the same.
pub(crate) fn what_filter_reads(filter: &Map<String, Value>) -> Vec<(&'static str, String)> {
    let mut reads = vec![("checkOn", to_text(filter.get("checkOn")))];

    let selectors: [(&'static str, Option<&Value>); 11] = [
        (
            "metricAlias",
            filter
                .get("metricMonitorOptions")
                .and_then(|o| o.get("metricAlias")),
        ),
        (
            "diskPath",
            filter
                .get("serverMonitorOptions")
                .and_then(|o| o.get("diskPath")),
        ),
        (
            "oid",
            filter.get("snmpMonitorOptions").and_then(|o| o.get("oid")),
        ),
        (
            "interfaceName",
            filter
                .get("snmpMonitorOptions")
                .and_then(|o| o.get("interfaceName")),
        ),
        (
            "tableKey",
            filter
                .get("snmpMonitorOptions")
                .and_then(|o| o.get("tableKey")),
        ),
        (
            "tableColumnOid",
            filter
                .get("snmpMonitorOptions")
                .and_then(|o| o.get("tableColumnOid")),
        ),
        (
            "tableRow",
            filter
                .get("snmpMonitorOptions")
                .and_then(|o| o.get("tableRow")),
        ),
        (
            "transceiverReading",
            filter
                .get("snmpMonitorOptions")
                .and_then(|o| o.get("transceiverReading")),
        ),
        (
            "fibreChannelCounter",
            filter
                .get("snmpMonitorOptions")
                .and_then(|o| o.get("fibreChannelCounter")),
        ),
        (
            "databaseMetricType",
            filter
                .get("databaseMonitorOptions")
                .and_then(|o| o.get("metricType")),
        ),
        (
            "resultValuePath",
            filter
                .get("customCodeMonitorOptions")
                .and_then(|o| o.get("resultValuePath")),
        ),
    ];

    for (name, val) in selectors {
        let text = to_text(val);
        if !text.is_empty() {
            reads.push((name, text));
        }
    }
    reads
}

/// What one filter reads, serialized canonically as a JSON array of `[key, value]` pairs
/// (`CriteriaBands.getMeasurement`). Two filters measuring the same thing produce the
/// exact same string regardless of threshold lines, units, or aggregation windows.
pub fn measurement_of_filter(filter: &Map<String, Value>) -> String {
    let mut measurement = what_filter_reads(filter);
    let filter_type_val = filter.get("filterType").and_then(Value::as_str);
    if !is_line_filter_type(filter_type_val) {
        measurement.push(("filterType", to_text(filter.get("filterType"))));
        let val = to_text(filter.get("value"));
        if !val.is_empty() {
            measurement.push(("value", val));
        }
    }

    serde_json::to_string(&measurement).unwrap_or_default()
}

/// Equivalence key for criteria bands (`CriteriaBands.getBandKey`): the sorted,
/// deduplicated set of measurements read by `criteria["filters"]`. Two criteria with the
/// same band key are bands of one another and suppress lower-priority bands on the same
/// series; criteria with different band keys are independent problems.
pub fn band_key(criteria: &Map<String, Value>) -> String {
    let mut measurements: BTreeSet<String> = BTreeSet::new();
    if let Some(filters) = criteria.get("filters").and_then(Value::as_array) {
        for filter in filters.iter().filter_map(Value::as_object) {
            measurements.insert(measurement_of_filter(filter));
        }
    }
    let ordered: Vec<&String> = measurements.iter().collect();
    serde_json::to_string(&ordered).unwrap_or_default()
}

/// Returns `true` when `first` and `second` are threshold bands of the exact same
/// measurement set (`CriteriaBands.areBandsOfOneAnother`).
pub fn are_bands_of_one_another(first: &Map<String, Value>, second: &Map<String, Value>) -> bool {
    band_key(first) == band_key(second)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn as_obj(value: Value) -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
        match value {
            Value::Object(map) => Ok(map),
            _ => Err("expected JSON object".into()),
        }
    }

    #[test]
    fn threshold_bands_of_same_measurement_share_one_band_key(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let disk_crit = as_obj(json!({
            "id": "crit-95",
            "filters": [{
                "checkOn": "Disk Usage (in %)",
                "filterType": "Greater Than",
                "value": 95,
                "serverMonitorOptions": { "diskPath": "*" }
            }]
        }))?;
        let disk_warn = as_obj(json!({
            "id": "warn-80",
            "filters": [{
                "checkOn": "Disk Usage (in %)",
                "filterType": "Greater Than Or Equal To",
                "value": 80,
                "serverMonitorOptions": { "diskPath": "*" }
            }]
        }))?;
        assert!(are_bands_of_one_another(&disk_crit, &disk_warn));

        // Anomaly / forecast / silence line filter types on the same metric alias also
        // share the same band key.
        let metric_gt = as_obj(json!({
            "filters": [{
                "checkOn": "Metric Value",
                "filterType": "Greater Than",
                "value": 90,
                "metricMonitorOptions": { "metricAlias": "cpu" }
            }]
        }))?;
        let metric_anom = as_obj(json!({
            "filters": [{
                "checkOn": "Metric Value",
                "filterType": "Anomalously High",
                "metricMonitorOptions": { "metricAlias": "cpu" }
            }]
        }))?;
        assert!(are_bands_of_one_another(&metric_gt, &metric_anom));
        Ok(())
    }

    #[test]
    fn distinct_measurements_on_same_host_or_interface_have_distinct_band_keys(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let hot_cpu = as_obj(json!({
            "filters": [{
                "checkOn": "Metric Value",
                "filterType": "Greater Than",
                "value": 90,
                "metricMonitorOptions": { "metricAlias": "cpu" }
            }]
        }))?;
        let full_mem = as_obj(json!({
            "filters": [{
                "checkOn": "Metric Value",
                "filterType": "Greater Than",
                "value": 85,
                "metricMonitorOptions": { "metricAlias": "memory" }
            }]
        }))?;
        assert!(!are_bands_of_one_another(&hot_cpu, &full_mem));

        let port_sat = as_obj(json!({
            "filters": [{
                "checkOn": "SNMP Interface Utilization (in %)",
                "filterType": "Greater Than",
                "value": 80,
                "snmpMonitorOptions": { "interfaceName": "*" }
            }]
        }))?;
        let port_err = as_obj(json!({
            "filters": [{
                "checkOn": "SNMP Interface Errors",
                "filterType": "Greater Than",
                "value": 0,
                "snmpMonitorOptions": { "interfaceName": "*" }
            }]
        }))?;
        assert!(!are_bands_of_one_another(&port_sat, &port_err));

        // Non-line filter types include their comparison & target value in the band key.
        let proc_nginx = as_obj(json!({
            "filters": [{
                "checkOn": "Server Process Name",
                "filterType": "Not Equal To",
                "value": "nginx"
            }]
        }))?;
        let proc_postgres = as_obj(json!({
            "filters": [{
                "checkOn": "Server Process Name",
                "filterType": "Not Equal To",
                "value": "postgres"
            }]
        }))?;
        assert!(!are_bands_of_one_another(&proc_nginx, &proc_postgres));
        Ok(())
    }

    #[test]
    fn filter_order_and_duplicates_do_not_change_band_key() -> Result<(), Box<dyn std::error::Error>>
    {
        let first = as_obj(json!({
            "filters": [
                { "checkOn": "CPU Usage (in %)", "filterType": "Greater Than", "value": 90 },
                { "checkOn": "Memory Usage (in %)", "filterType": "Greater Than", "value": 90 }
            ]
        }))?;
        let second = as_obj(json!({
            "filters": [
                { "checkOn": "Memory Usage (in %)", "filterType": "Greater Than Or Equal To", "value": 80 },
                { "checkOn": "CPU Usage (in %)", "filterType": "Less Than", "value": 50 },
                { "checkOn": "CPU Usage (in %)", "filterType": "Greater Than", "value": 70 }
            ]
        }))?;
        assert!(are_bands_of_one_another(&first, &second));
        Ok(())
    }
}
