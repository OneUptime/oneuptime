use super::*;
use serde::Deserialize;
use std::error::Error;

/// What the Node release keeps of checks that ended at 05:06:07 (`MonitorResource.ts`,
/// `MetricTelemetrySnapshot.ts`).
const KEPT_BY_NODE: &str = include_str!("../../../tests/fixtures/node_telemetry_queries.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    name: String,
    monitor_type: String,
    step: Map<String, Value>,
    query_attributes: Option<Value>,
    telemetry_query: Value,
}

#[test]
fn a_record_keeps_what_its_check_read_as_node_does() -> Result<(), Box<dyn Error>> {
    let cases: Vec<Case> = serde_json::from_str(KEPT_BY_NODE)?;
    let project = Uuid::parse_str("11111111-1111-4111-8111-111111111111")?;
    for case in cases {
        let check = json!({
            "evaluatedAt": "2026-03-04T05:06:07+00:00",
            "queryAttributes": case.query_attributes,
        });
        let kept = telemetry_query((project, &case.monitor_type), &case.step, &check);
        assert_eq!(kept, Some(case.telemetry_query), "{}", case.name);
    }
    Ok(())
}

/// The chart of an incident asks for a metric by the name it is stored under, which is in lower
/// case, and a monitor may have it in the capitals its exporter writes.
#[test]
fn a_record_names_a_metric_as_it_is_stored() {
    let query = |name: &str| json!({ "metricQueryData": { "filterData": { "metricName": name } } });
    let step = json!({ "metricMonitor": {
        "metricViewConfig": { "queryConfigs": [query("MyShop.Orders.Failed")] },
    } });
    let check = json!({ "evaluatedAt": "2026-03-04T05:06:07+00:00" });
    let of = (Uuid::nil(), monitor_type::METRICS);
    let kept = step
        .as_object()
        .and_then(|step| telemetry_query(of, step, &check))
        .unwrap_or_default();
    assert_eq!(
        kept["metricViewData"]["queryConfigs"],
        json!([query("myshop.orders.failed")])
    );
}

#[test]
fn a_check_that_read_no_telemetry_keeps_none() {
    let step = Map::from_iter([("profileMonitor".to_string(), json!({}))]);
    let check = json!({ "evaluatedAt": "2026-03-04T05:06:07+00:00" });
    for monitor_type in [monitor_type::PROFILES, "Website", monitor_type::METRICS] {
        let kept = telemetry_query((Uuid::nil(), monitor_type), &step, &check);
        assert_eq!(kept, None, "{monitor_type}");
    }
    let no_time = telemetry_query((Uuid::nil(), monitor_type::LOGS), &step, &json!({}));
    assert_eq!(no_time, None);
}
