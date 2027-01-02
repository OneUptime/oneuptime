//! What the server works out of a row created through the analytics API, on a live
//! ClickHouse: a Kubernetes cost row's efficiency weight and weighted efficiency are worked out
//! from its own namespace, costs and efficiency, whatever the caller sent, so it weighs in every
//! efficiency as an ingested row does (Node's `KubernetesCostAllocationService.onBeforeCreate`).
//! And who is told of a row before it is stored: the detection rules that run in real time.
use crate::common::{owner_headers, send_json, smallest_row, HeaderCallers, TEST_TENANT_ID};
use axum::http::{Method, StatusCode};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_pg::testing::fresh_pool;
use ou_jobs::PgJobQueue;
use ou_telemetry::kept_times::keep_fixed_times;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn a_cost_row_created_through_the_api_weighs_its_cpu_and_memory_cost() -> TestResult {
    keep_fixed_times();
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

/// The project's detection rules that run in real time hear of an event before it is stored,
/// however it came: one they cannot be told of is not stored, and is asked for again.
#[tokio::test]
async fn a_security_event_created_through_the_api_is_judged_as_it_arrives() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = Uuid::parse_str(TEST_TENANT_ID)?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'SIEM', 'siem')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DetectionRule" ("version", "projectId", "name", "sigmaRuleYaml", "isRealTime")
           VALUES (1, $1, 'Sign-ins of ana', $2, true)"#,
    )
    .bind(project)
    .bind("title: Sign-ins of ana\ndetection:\n  s: {'user': ana}\n  condition: s")
    .execute(&pool)
    .await?;
    let state = AnalyticsApiState::new(ch.clone(), Arc::new(HeaderCallers));
    let router = analytics_router(Arc::new(state.with_pg_pool(pool.clone())));
    let create = |user: &str| {
        let event = smallest_row("/security-events", json!({ "principalUser": user }));
        let body = json!({ "data": event });
        let router = router.clone();
        async move {
            let path = "/security-events";
            send_json(&router, Method::POST, path, &owner_headers(), Some(body)).await
        }
    };

    sqlx::raw_sql(r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "closed" CHECK (false) NOT VALID"#)
        .execute(&pool)
        .await?;
    let (status, body) = create("ana").await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    sqlx::raw_sql(r#"ALTER TABLE "ou_jobs" DROP CONSTRAINT "closed""#)
        .execute(&pool)
        .await?;

    for user in ["bob", "ana"] {
        let (status, body) = create(user).await?;
        assert_eq!(status, StatusCode::OK, "{user}: {body}");
    }

    let events =
        "SELECT toString(_id) AS id, principalUser AS user FROM SecurityEventItemV1 ORDER BY user";
    let stored: Vec<Value> = ch.query_json_rows(events).await?;
    let users: Vec<&Value> = stored.iter().map(|event| &event["user"]).collect();
    assert_eq!(users, ["ana", "bob"]);
    let told: Vec<Value> = sqlx::query_scalar(
        r#"SELECT "payload"->'data'->'events'->0->'id' FROM "ou_jobs"
           WHERE "payload"->>'jobName' = 'DetectionRules:EvaluateRealTime'"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(told, [stored[0]["id"].clone()]);
    pool.close().await;
    Ok(())
}
