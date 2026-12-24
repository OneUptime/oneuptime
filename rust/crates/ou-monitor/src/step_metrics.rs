//! The queries and formulas of a step that watches metrics.

use ou_model_hooks::metric_name::stored_metric_name;
use serde_json::{Map, Value};

/// Where a query names its metric; the second place is that of an older form.
const METRIC_NAMES: [&str; 2] = ["/metricQueryData/filterData/metricName", "/metricName"];

/// The queries and formulas of a step, each metric by the name it is stored under: the step has
/// it as it was written, which an exporter does with capitals. `settings` are those the step has
/// under the type of its monitor.
pub(crate) fn view_of_step(
    settings: Option<&Map<String, Value>>,
    step: &Map<String, Value>,
) -> Option<Value> {
    let view = settings.and_then(|settings| settings.get("metricViewConfig"));
    let mut view = view.or_else(|| step.get("metricViewConfig"))?.clone();
    let queries = view.get_mut("queryConfigs").and_then(Value::as_array_mut);
    for query in queries.into_iter().flatten() {
        for place in METRIC_NAMES {
            if let Some(Value::String(name)) = query.pointer_mut(place) {
                *name = stored_metric_name(name);
            }
        }
    }
    Some(view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_metric_is_read_by_the_name_it_is_stored_under() {
        let query = |name: &str| {
            json!({
                "metricAliasData": { "metricVariable": "a", "title": "Orders That FAILED" },
                "metricQueryData": {
                    "filterData": { "metricName": name, "attributes": { "Shop": "EU" } },
                },
            })
        };
        let view = |name: &str| {
            json!({ "metricViewConfig": {
                "queryConfigs": [query(name), { "metricName": name }, null],
                "formulaConfigs": [{ "metricFormulaData": { "metricFormula": "A * 2" } }],
            } })
        };
        let none = Map::new();
        for (written, stored) in [
            ("MyShop.Orders.Failed", "myshop.orders.failed"),
            (
                "custom.monitor.checkoutLatency",
                "custom.monitor.checkoutLatency",
            ),
        ] {
            let (settings, expected) = (view(written), view(stored));
            let expected = expected.get("metricViewConfig").cloned();
            assert_eq!(view_of_step(settings.as_object(), &none), expected);
            // Where the step itself has them.
            let of_step = settings
                .as_object()
                .and_then(|step| view_of_step(None, step));
            assert_eq!(of_step, expected);
        }
        assert_eq!(view_of_step(None, &none), None);
    }
}
