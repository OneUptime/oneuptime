//! The circuit breaker, asked by a pipeline's own step with the project's API key.

use crate::common::{api_key_headers, TestResult};
use crate::support::Platform;
use axum::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

/// A pipeline that reads orders and refunds and writes revenue, orders' check failing, refunds
/// late.
async fn pipeline(platform: &Platform) -> TestResult<Uuid> {
    let (store, pipeline) = (Uuid::new_v4(), Uuid::new_v4());
    let (orders, refunds, revenue) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let edge = |upstream: Uuid, downstream: Uuid| {
        format!(
            r#"INSERT INTO "DataAssetLineage" ("version", "projectId", "upstreamDataAssetId", "downstreamDataAssetId",
                                               "dataPipelineId", "edgeKey", "firstSeenAt", "lastSeenAt")
               VALUES (1, '{{project}}', '{upstream}', '{downstream}', '{pipeline}', '{upstream}>{downstream}', now(), now())"#
        )
    };
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store}', 1, '{{project}}', 'Shop', 'manual:1', 'PostgreSQL')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "dataStoreName", "assetKey",
                                            "name", "lastChangedAt", "updateIntervalInSeconds")
                   VALUES ('{orders}', 1, '{{project}}', '{store}', 'Shop', 'public.orders', 'orders', now(), 3600),
                          ('{refunds}', 1, '{{project}}', '{store}', 'Shop', 'public.refunds', 'refunds',
                           now() - interval '4 hours', 3600),
                          ('{revenue}', 1, '{{project}}', '{store}', 'Shop', 'public.revenue', 'revenue', now(), 3600)"#
            ),
            &format!(
                r#"INSERT INTO "DataPipeline" ("_id", "version", "projectId", "jobNamespace", "jobName", "pipelineKey")
                   VALUES ('{pipeline}', 1, '{{project}}', 'airflow', 'load_revenue', 'airflow/load_revenue')"#
            ),
            &edge(orders, revenue),
            &edge(refunds, revenue),
            &format!(
                r#"INSERT INTO "DataCheck" ("version", "projectId", "dataStoreId", "dataAssetId", "name", "checkType",
                                            "lastRunAt", "lastRunStatus")
                   VALUES (1, '{{project}}', '{store}', '{orders}', 'orders_not_null', 'dbt Test', now(), 'Failed')"#
            ),
        ])
        .await?;
    Ok(pipeline)
}

#[tokio::test]
async fn a_run_stops_while_a_table_it_reads_has_a_failing_check() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let id = pipeline(&platform).await?;
    let key = api_key_headers(platform.project);
    let asked = platform
        .ask(
            &key,
            "/circuit-breaker",
            json!({ "pipeline": "Airflow/Load_Revenue" }),
        )
        .await?;
    assert_eq!(asked["verdict"], "stop");
    assert_eq!(asked["isRecorded"], true);
    assert_eq!(
        asked["answer"],
        "Stop: load_revenue should not run. The check orders_not_null is failing on public.orders (Shop)."
    );
    // What it writes is never judged as an input.
    assert_eq!(asked["tables"].as_array().map(Vec::len), Some(2));
    assert_eq!(asked["tables"][1]["table"], "public.refunds");
    assert_eq!(asked["tables"][1]["freshness"], "Late");

    // Kept on the pipeline, as its page shows it.
    let state = platform
        .ask(&key, &format!("/pipelines/{id}/circuit-breaker"), json!({}))
        .await?;
    assert_eq!(state["stopsOnLateTables"], false);
    assert!(state["stoppedAt"].is_string(), "{state}");
    assert_eq!(state["reasons"][0]["check"], "orders_not_null");

    // A step that reads only the status code fails on a stop.
    let (status, stop) = platform
        .post(
            &key,
            "/circuit-breaker",
            json!({ "tables": ["public.refunds", "public.gone"], "stopsOnLateTables": true, "failWithStatusCode": true }),
        )
        .await?;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(stop["verdict"], "stop");
    assert_eq!(stop["notFound"], json!(["public.gone"]));
    assert_eq!(stop["reasons"][0]["kind"], "Table Late");
    assert_eq!(stop["isRecorded"], false);

    // The check passes: go, and the stop is cleared.
    platform
        .run(&[r#"UPDATE "DataCheck" SET "lastRunStatus" = 'Passed'"#])
        .await?;
    let go = platform
        .ask(
            &key,
            "/circuit-breaker",
            json!({ "pipeline": id.to_string() }),
        )
        .await?;
    assert_eq!(go["verdict"], "go");
    let state = platform
        .ask(&key, &format!("/pipelines/{id}/circuit-breaker"), json!({}))
        .await?;
    assert_eq!(
        (&state["stoppedAt"], &state["reasons"]),
        (&json!(null), &json!([]))
    );
    Ok(())
}

#[tokio::test]
async fn a_name_that_is_no_one_pipelines_is_refused() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    pipeline(&platform).await?;
    platform
        .run(&[
            r#"INSERT INTO "DataPipeline" ("version", "projectId", "jobNamespace", "jobName", "pipelineKey")
               VALUES (1, '{project}', 'dagster', 'load_revenue', 'dagster/load_revenue')"#,
        ])
        .await?;
    let key = api_key_headers(platform.project);
    for (body, why) in [
        (json!({}), "Name the pipeline that is about to run"),
        (
            json!({ "pipeline": "nightly" }),
            "No pipeline named nightly was found.",
        ),
        (
            json!({ "pipeline": "load_revenue" }),
            "More than one pipeline is named load_revenue: ",
        ),
    ] {
        let (status, answer) = platform.post(&key, "/circuit-breaker", body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            answer["error"]
                .as_str()
                .unwrap_or_default()
                .starts_with(why),
            "{answer}"
        );
    }
    Ok(())
}
