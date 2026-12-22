//! The metric rows the checks write, key for key as Node's builders write them.

use crate::support::{at, id, RecordingWriter, TestResult};
use ou_domain_platform::data_observability::metric_rows::{
    build_metric_row, clickhouse_date_time, unix_nano_text, write_metric_rows, MetricDefinition,
    MetricValue, RowsByProject,
};
use serde_json::json;
use std::collections::BTreeMap;

const PROJECT: &str = "22222222-2222-4222-8222-222222222222";
const PRODUCT: &str = "11111111-1111-4111-8111-111111111111";
const METRICS: [MetricDefinition; 1] = [MetricDefinition {
    name: "oneuptime.data.product.late_tables",
    description: "How many",
    unit: "",
}];

fn value(metric_value: f64) -> MetricValue<'static> {
    MetricValue {
        project_id: id(PROJECT),
        entity_id: id(PRODUCT),
        entity_type: "DataProduct",
        metric_name: "oneuptime.data.product.late_tables",
        attributes: BTreeMap::from([
            (
                "oneuptime.data.product.name".to_string(),
                "Revenue dashboard".to_string(),
            ),
            ("oneuptime.data.product.id".to_string(), PRODUCT.to_string()),
        ]),
        value: metric_value,
        at: at("2026-11-03T12:00:00.250Z"),
        retention_days: 15,
    }
}

#[test]
fn a_row_is_a_gauge_of_its_record_kept_for_the_retention() {
    let mut row = build_metric_row(&value(2.0));
    let row_id = row["_id"].as_str().map(str::to_string).unwrap_or_default();
    // A time-ordered id, as ObjectID.generateTimeOrdered makes.
    assert_eq!(
        uuid::Uuid::parse_str(&row_id)
            .map(|id| id.get_version_num())
            .ok(),
        Some(7)
    );
    row["_id"] = json!("id");
    assert_eq!(
        row,
        json!({
            "_id": "id",
            "createdAt": "2026-11-03 12:00:00",
            "projectId": PROJECT,
            "primaryEntityId": PRODUCT,
            "primaryEntityType": "DataProduct",
            "name": "oneuptime.data.product.late_tables",
            "aggregationTemporality": null,
            "metricPointType": "Gauge",
            "time": "2026-11-03 12:00:00",
            "startTime": null,
            "timeUnixNano": "1793707200250000000",
            "startTimeUnixNano": null,
            "attributes": {
                "oneuptime.data.product.id": PRODUCT,
                "oneuptime.data.product.name": "Revenue dashboard",
            },
            "attributeKeys": ["oneuptime.data.product.id", "oneuptime.data.product.name"],
            "isMonotonic": null,
            "count": null,
            "sum": null,
            "min": null,
            "max": null,
            "bucketCounts": [],
            "explicitBounds": [],
            "value": 2,
            "retentionDate": "2026-11-18 12:00:00",
        })
    );
    assert_eq!(row["value"].to_string(), "2");
}

#[test]
fn times_are_written_as_node_writes_them() {
    assert_eq!(
        clickhouse_date_time(at("2026-01-02T03:04:05.999Z")),
        "2026-01-02 03:04:05"
    );
    assert_eq!(
        unix_nano_text(at("2026-11-03T12:00:00Z")),
        "1793707200000000000"
    );
    assert_eq!(unix_nano_text(at("1969-12-31T23:59:59.999Z")), "-1000000");
}

#[tokio::test]
async fn a_projects_rows_go_in_inserts_of_the_size_asked_then_its_catalog() -> TestResult {
    let writer = RecordingWriter::default();
    let rows: Vec<_> = (0..5)
        .map(|n| build_metric_row(&value(f64::from(n))))
        .collect();
    write_metric_rows(&writer, id(PROJECT), &rows, &METRICS, 2).await?;
    let sizes: Vec<usize> = writer.inserts.lock().iter().map(Vec::len).collect();
    assert_eq!(sizes, [2, 2, 1]);
    assert_eq!(*writer.indexed.lock(), [(id(PROJECT), METRICS.to_vec())]);
    // No rows: nothing written, nothing listed.
    let idle = RecordingWriter::default();
    write_metric_rows(&idle, id(PROJECT), &[], &METRICS, 2).await?;
    assert!(idle.inserts.lock().is_empty() && idle.indexed.lock().is_empty());
    // An insert refused stops the write before the catalog.
    let refusing = RecordingWriter::refusing(&[id(PROJECT)]);
    let refused = write_metric_rows(&refusing, id(PROJECT), &rows, &METRICS, 2).await;
    assert_eq!(
        refused.map_err(|error| error.to_string()),
        Err("ClickHouse refused the insert".to_string())
    );
    assert!(refusing.indexed.lock().is_empty());
    Ok(())
}

#[test]
fn rows_are_kept_by_project_in_the_order_projects_were_first_seen() {
    let mut by_project = RowsByProject::default();
    let (first, second) = (id(PROJECT), id(PRODUCT));
    by_project.add(second, vec![json!(1)]);
    by_project.add(first, vec![]);
    by_project.add(second, vec![json!(2)]);
    assert_eq!(
        by_project.into_projects(),
        [(second, vec![json!(1), json!(2)]), (first, vec![])]
    );
}
