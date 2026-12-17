//! What the server works out of a row created through the API, whatever the caller sent, as
//! Node's analytics services do in `onBeforeCreate`.
//!
//! - `KubernetesCostAllocation` (`KubernetesCostAllocationService.setEfficiencyColumns`): a
//!   row's efficiency weight - what its CPU and memory cost - and its weighted efficiency, from
//!   its own namespace, costs and efficiency, as ingest works them out
//!   (`Common/Types/Kubernetes/KubernetesCostEfficiency`), so a row created through the API
//!   weighs in every efficiency exactly as an ingested one does. Idle and unallocated capacity
//!   is no workload's, and weighs nothing.

use serde_json::{Map, Number, Value};

/// The table of `KubernetesCostAllocation` rows.
const KUBERNETES_COST_ALLOCATION_TABLE: &str = "KubernetesCostAllocationV1";

/// `isKubernetesCostSentinelNamespace`: idle and unallocated capacity.
fn is_sentinel_namespace(namespace: Option<&Value>) -> bool {
    matches!(
        namespace.and_then(Value::as_str),
        Some("__idle__" | "__unallocated__")
    )
}

/// `nonNegative`: a cost that is a finite number above 0, else 0 - a negative cost counts as
/// nothing rather than against the others.
fn non_negative(value: Option<&Value>) -> f64 {
    value
        .and_then(Value::as_f64)
        .filter(|cost| cost.is_finite() && *cost > 0.0)
        .unwrap_or(0.0)
}

/// `getKubernetesCostEfficiencyWeight`.
fn efficiency_weight(row: &Map<String, Value>) -> f64 {
    if is_sentinel_namespace(row.get("namespace")) {
        return 0.0;
    }
    non_negative(row.get("cpuCost")) + non_negative(row.get("ramCost"))
}

/// `getKubernetesCostWeightedEfficiency`.
fn weighted_efficiency(row: &Map<String, Value>, weight: f64) -> f64 {
    let efficiency = row
        .get("totalEfficiency")
        .and_then(Value::as_f64)
        .filter(|efficiency| efficiency.is_finite());
    match efficiency {
        Some(efficiency) if weight > 0.0 => efficiency * weight,
        _ => 0.0,
    }
}

fn number(value: f64) -> Value {
    Number::from_f64(value).map_or(Value::from(0), Value::Number)
}

/// Writes into `row`, about to be created in `table_name`, the columns the server works out of
/// it on create.
pub fn fill_columns_worked_out_on_create(table_name: &str, row: &mut Map<String, Value>) {
    if table_name == KUBERNETES_COST_ALLOCATION_TABLE {
        let weight = efficiency_weight(row);
        let weighted = weighted_efficiency(row, weight);
        row.insert("efficiencyWeight".to_string(), number(weight));
        row.insert("weightedEfficiency".to_string(), number(weighted));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn filled(table: &str, row: Value) -> Value {
        let mut row = row.as_object().cloned().unwrap_or_default();
        fill_columns_worked_out_on_create(table, &mut row);
        Value::Object(row)
    }

    #[test]
    fn a_cost_row_weighs_its_cpu_and_memory_cost() {
        let row = filled(
            KUBERNETES_COST_ALLOCATION_TABLE,
            json!({ "namespace": "shop", "cpuCost": 3.0, "ramCost": 1.0, "totalEfficiency": 0.5, "efficiencyWeight": 99, "weightedEfficiency": 99 }),
        );
        assert_eq!(row["efficiencyWeight"], json!(4.0));
        assert_eq!(row["weightedEfficiency"], json!(2.0));
        let negative = filled(
            KUBERNETES_COST_ALLOCATION_TABLE,
            json!({ "namespace": "shop", "cpuCost": -3.0, "ramCost": 2.0, "totalEfficiency": 0.25 }),
        );
        assert_eq!(negative["efficiencyWeight"], json!(2.0));
        assert_eq!(negative["weightedEfficiency"], json!(0.5));
        let idle = filled(
            KUBERNETES_COST_ALLOCATION_TABLE,
            json!({ "namespace": "__idle__", "cpuCost": 3.0, "ramCost": 1.0, "totalEfficiency": 0.5 }),
        );
        assert_eq!(idle["efficiencyWeight"], json!(0.0));
        assert_eq!(idle["weightedEfficiency"], json!(0.0));
        let no_efficiency = filled(
            KUBERNETES_COST_ALLOCATION_TABLE,
            json!({ "namespace": "shop", "cpuCost": "3", "ramCost": 1.0 }),
        );
        assert_eq!(no_efficiency["efficiencyWeight"], json!(1.0));
        assert_eq!(no_efficiency["weightedEfficiency"], json!(0.0));
        let other = filled("LogItemV3", json!({ "cpuCost": 3.0 }));
        assert_eq!(other, json!({ "cpuCost": 3.0 }));
    }
}
