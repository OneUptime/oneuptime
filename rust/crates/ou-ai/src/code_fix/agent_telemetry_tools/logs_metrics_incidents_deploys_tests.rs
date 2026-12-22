use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::super::super::telemetry_scope::ScopedService;
use super::{
    read_metric_attributes, read_metric_group_by, run_query_metric_values, TelemetryToolStores,
    MAX_ATTRIBUTE_FILTERS, MAX_ATTRIBUTE_KEY_LENGTH, MAX_ATTRIBUTE_VALUE_LENGTH, MAX_GROUP_BY_KEYS,
};
use crate::toolbox::ClickHouseQueryClient;

#[derive(Debug)]
struct StubChClient(Vec<Value>);

#[async_trait]
impl ClickHouseQueryClient for StubChClient {
    async fn query_json_rows(&self, _sql: &str) -> Result<Vec<Value>, String> {
        Ok(self.0.clone())
    }
}

fn svc() -> ScopedService {
    ScopedService {
        id: Uuid::new_v4(),
        name: "checkout".to_string(),
        method: "name-match",
        evidence: "matched".to_string(),
        path_in_repository: None,
    }
}

#[test]
fn read_metric_attributes_and_group_by_validate_every_shape_and_limit() {
    // attributes validation errors + happy path (string/number/bool/blank-key)
    let mut m = Map::new();
    m.insert("attributes".to_string(), json!("bad"));
    assert!(read_metric_attributes(&m).is_err());

    m.insert(
        "attributes".to_string(),
        json!({ "k".repeat(MAX_ATTRIBUTE_KEY_LENGTH + 2): "v" }),
    );
    assert!(read_metric_attributes(&m).is_err());

    m.insert("attributes".to_string(), json!({ "k": [1, 2] }));
    assert!(read_metric_attributes(&m).is_err());

    m.insert(
        "attributes".to_string(),
        json!({ "k": "v".repeat(MAX_ATTRIBUTE_VALUE_LENGTH + 2) }),
    );
    assert!(read_metric_attributes(&m).is_err());

    let mut too_many = Map::new();
    for i in 0..=MAX_ATTRIBUTE_FILTERS {
        too_many.insert(format!("k{i}"), json!(i));
    }
    m.insert("attributes".to_string(), Value::Object(too_many));
    assert!(read_metric_attributes(&m).is_err());

    m.insert(
        "attributes".to_string(),
        json!({ " ": "skip", "s": "ok", "n": 42, "b": true }),
    );
    let parsed = read_metric_attributes(&m);
    assert!(parsed.as_ref().is_ok_and(|v| v.len() == 3));

    // groupBy validation errors + dedup + happy path
    let mut g = Map::new();
    g.insert("groupBy".to_string(), json!("not-array"));
    assert!(read_metric_group_by(&g).is_err());

    g.insert("groupBy".to_string(), json!([123]));
    assert!(read_metric_group_by(&g).is_err());

    g.insert(
        "groupBy".to_string(),
        json!(["g".repeat(MAX_ATTRIBUTE_KEY_LENGTH + 2)]),
    );
    assert!(read_metric_group_by(&g).is_err());

    let too_many_gb: Vec<String> = (0..=MAX_GROUP_BY_KEYS).map(|i| format!("g{i}")).collect();
    g.insert("groupBy".to_string(), json!(too_many_gb));
    assert!(read_metric_group_by(&g).is_err());

    g.insert(
        "groupBy".to_string(),
        json!([" ", "state", "state", "host"]),
    );
    assert_eq!(
        read_metric_group_by(&g),
        Ok(vec!["state".to_string(), "host".to_string()])
    );
}

#[tokio::test]
async fn run_query_metric_values_covers_all_aggregations_and_error_branches(
) -> Result<(), Box<dyn std::error::Error>> {
    let ch: Arc<dyn ClickHouseQueryClient> = Arc::new(StubChClient(vec![json!({
        "bucket": "2026-01-01 00:00:00",
        "aggValue": 12.5,
        "pointCount": 10
    })]));
    let stores = TelemetryToolStores {
        pool: None,
        db: None,
        clickhouse: Some(ch),
    };
    let pid = Uuid::new_v4();
    let service = svc();

    for agg in [
        "Avg", "Max", "Min", "Sum", "Count", "P50", "P75", "P90", "P95", "P99",
    ] {
        let mut args = Map::new();
        args.insert("aggregationType".to_string(), json!(agg));
        let out = run_query_metric_values(&stores, pid, &service, "http.duration", &args).await?;
        assert!(out.text.contains("http.duration"), "agg={agg}");
    }

    let mut invalid_agg = Map::new();
    invalid_agg.insert("aggregationType".to_string(), json!("Median"));
    let err_out =
        run_query_metric_values(&stores, pid, &service, "http.duration", &invalid_agg).await?;
    assert!(err_out.text.contains("Invalid aggregationType: Median"));

    let mut bad_attrs = Map::new();
    bad_attrs.insert("attributes".to_string(), json!("bad"));
    let err_attrs =
        run_query_metric_values(&stores, pid, &service, "http.duration", &bad_attrs).await?;
    assert!(err_attrs.text.contains("Tool error:"));

    let mut bad_gb = Map::new();
    bad_gb.insert("groupBy".to_string(), json!("bad"));
    let err_gb = run_query_metric_values(&stores, pid, &service, "http.duration", &bad_gb).await?;
    assert!(err_gb.text.contains("Tool error:"));

    let mut bad_time = Map::new();
    bad_time.insert("startTime".to_string(), json!("not-a-timestamp"));
    let err_time =
        run_query_metric_values(&stores, pid, &service, "http.duration", &bad_time).await?;
    assert!(err_time.text.contains("Tool error:"));

    // Attributes filter + groupBy query formatting + row projection
    let ch_grouped: Arc<dyn ClickHouseQueryClient> = Arc::new(StubChClient(vec![json!({
        "g0": "web-01",
        "aggVal": 12.5,
        "sampleCount": 10,
        "minVal": 5.0,
        "maxVal": 25.0
    })]));
    let grouped_stores = TelemetryToolStores {
        pool: None,
        db: None,
        clickhouse: Some(ch_grouped),
    };
    let mut grouped_args = Map::new();
    grouped_args.insert("attributes".to_string(), json!({ "env": "prod" }));
    grouped_args.insert("groupBy".to_string(), json!(["host"]));
    let grouped_out = run_query_metric_values(
        &grouped_stores,
        pid,
        &service,
        "http.duration",
        &grouped_args,
    )
    .await?;
    assert!(grouped_out.text.contains("web-01"));
    assert!(grouped_out.text.contains("http.duration"));
    Ok(())
}
