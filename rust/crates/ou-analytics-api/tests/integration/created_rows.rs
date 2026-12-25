//! What the server works out of a row created through the analytics API, on a live
//! ClickHouse: a Kubernetes cost row's efficiency weight and weighted efficiency are worked out
//! from its own namespace, costs and efficiency, whatever the caller sent, so it weighs in every
//! efficiency as an ingested row does (Node's `KubernetesCostAllocationService.onBeforeCreate`).
use crate::common::{owner_headers, send_json, smallest_row, HeaderCallers};
use axum::http::{Method, StatusCode};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn a_cost_row_created_through_the_api_weighs_its_cpu_and_memory_cost() -> TestResult {
    let Some((_ch_db, ch)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        ch.clone(),
        Arc::new(HeaderCallers),
    )));
    let cluster = Uuid::new_v4();
    let headers = owner_headers();
    for (namespace, cpu_cost, ram_cost, efficiency) in [
        ("shop", 3.0, 1.0, 0.5),
        ("billing", -2.0, 2.0, 0.25),
        ("__idle__", 4.0, 4.0, 0.1),
    ] {
        let (status, body) = send_json(
            &router,
            Method::POST,
            "/kubernetes-cost-allocation",
            &headers,
            Some(
                json!({ "data": smallest_row("/kubernetes-cost-allocation", json!({
                    "kubernetesClusterId": cluster,
                    "windowStart": "2026-12-01 00:00:00",
                    "windowEnd": "2026-12-01 01:00:00",
                    "namespace": namespace,
                    "cpuCost": cpu_cost,
                    "ramCost": ram_cost,
                    "totalCost": cpu_cost + ram_cost,
                    "totalEfficiency": efficiency,
                    "efficiencyWeight": 999,
                    "weightedEfficiency": 999
                }))}),
            ),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{namespace}: {body}");
    }
    let rows: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT namespace, toFloat64(efficiencyWeight) AS weight, toFloat64(weightedEfficiency) AS weighted FROM KubernetesCostAllocationV1 WHERE kubernetesClusterId = '{cluster}' ORDER BY namespace"
        ))
        .await?;
    let read: Vec<(String, f64, f64)> = rows
        .iter()
        .map(|row| {
            (
                row["namespace"].as_str().unwrap_or_default().to_string(),
                row["weight"].as_f64().unwrap_or(f64::NAN),
                row["weighted"].as_f64().unwrap_or(f64::NAN),
            )
        })
        .collect();
    assert_eq!(
        read,
        vec![
            ("__idle__".to_string(), 0.0, 0.0),
            ("billing".to_string(), 2.0, 0.5),
            ("shop".to_string(), 4.0, 2.0),
        ]
    );
    Ok(())
}
