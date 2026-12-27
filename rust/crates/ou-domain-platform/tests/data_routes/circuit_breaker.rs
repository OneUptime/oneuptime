//! The circuit breaker, asked by a pipeline's own step with the project's API key.

use crate::common::{api_key_headers, TestResult};
use crate::support::Platform;
use axum::http::StatusCode;
use ou_db_pg::testing::ToldWorkflows;
use serde_json::{json, Value};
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
                                            "name", "lastCollectedAt", "lastChangedAt", "updateIntervalInSeconds")
                   VALUES ('{orders}', 1, '{{project}}', '{store}', 'Shop', 'public.orders', 'orders', now(), now(), 3600),
                          ('{refunds}', 1, '{{project}}', '{store}', 'Shop', 'public.refunds', 'refunds',
                           now(), now() - interval '4 hours', 3600),
                          ('{revenue}', 1, '{{project}}', '{store}', 'Shop', 'public.revenue', 'revenue', now(), now(), 3600)"#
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

/// A pipeline asks before each of its runs. That it stops is told once, and so is that it goes on.
#[tokio::test]
async fn the_workflows_that_wait_for_a_pipeline_hear_of_a_stop_and_of_its_end() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    pipeline(&platform).await?;
    let told = ToldWorkflows::install(&platform.pool);
    let key = api_key_headers(platform.project);
    for (check, verdict) in [
        ("Failed", "stop"),
        ("Failed", "stop"),
        ("Passed", "go"),
        ("Passed", "go"),
    ] {
        let reports = format!(r#"UPDATE "DataCheck" SET "lastRunStatus" = '{check}'"#);
        platform.run(&[&reports]).await?;
        let body = json!({ "pipeline": "airflow/load_revenue" });
        let asked = platform.ask(&key, "/circuit-breaker", body).await?;
        assert_eq!(asked["verdict"], verdict);
    }
    let news = told.news("DataPipeline");
    let stops: Vec<bool> = (news.iter())
        .map(|(_, changed)| changed["circuitBreakerStoppedAt"].is_string())
        .collect();
    assert_eq!(stops, [true, false], "{news:?}");
    Ok(())
}

/// The pipeline was changed and does not read orders any more, whose check fails.
#[tokio::test]
async fn a_table_that_the_pipeline_stopped_reading_is_not_judged_for_good() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    pipeline(&platform).await?;
    let key = api_key_headers(platform.project);
    // How many days ago it was last seen reading each. What counts is its own newest run: one that
    // rests keeps what it read last.
    for (orders, refunds, verdict, judged) in [
        (29, 0, "stop", 2),
        (31, 0, "go", 1),
        (229, 200, "stop", 2),
        (231, 200, "go", 1),
    ] {
        platform
            .run(&[&format!(
                r#"UPDATE "DataAssetLineage" edge
                   SET "lastSeenAt" = now() - make_interval(
                     days => CASE source."name" WHEN 'orders' THEN {orders} ELSE {refunds} END)
                   FROM "DataAsset" source WHERE source."_id" = edge."upstreamDataAssetId""#
            )])
            .await?;
        let body = json!({ "pipeline": "airflow/load_revenue" });
        let asked = platform.ask(&key, "/circuit-breaker", body).await?;
        assert_eq!(asked["verdict"], verdict, "{orders} {refunds}: {asked}");
        assert_eq!(asked["tables"].as_array().map(Vec::len), Some(judged));
    }

    // One that it reads less often is judged when the request names it.
    let body = json!({ "pipeline": "airflow/load_revenue", "tables": ["public.orders"] });
    let asked = platform.ask(&key, "/circuit-breaker", body).await?;
    assert_eq!(asked["verdict"], "stop");

    // What it wrote stays its output, however long ago that was.
    platform
        .run(&[
            r#"INSERT INTO "DataAssetLineage" ("version", "projectId", "upstreamDataAssetId", "downstreamDataAssetId",
                                               "dataPipelineId", "edgeKey", "firstSeenAt", "lastSeenAt")
               SELECT 1, '{project}', revenue."_id", refunds."_id", job."_id", 'revenue>refunds', now(), now()
               FROM "DataAsset" revenue, "DataAsset" refunds, "DataPipeline" job
               WHERE revenue."name" = 'revenue' AND refunds."name" = 'refunds'"#,
            r#"UPDATE "DataCheck"
               SET "dataAssetId" = (SELECT "_id" FROM "DataAsset" WHERE "name" = 'revenue')"#,
        ])
        .await?;
    let body = json!({ "pipeline": "airflow/load_revenue" });
    let asked = platform.ask(&key, "/circuit-breaker", body).await?;
    assert_eq!(
        (&asked["verdict"], &asked["tables"]),
        (&json!("go"), &json!([]))
    );
    Ok(())
}

/// 2,500 tables more than the fixture's two, of which 1,000 are judged at once: the one whose check
/// fails has the last ID, and was seen the longest ago.
#[tokio::test]
async fn a_failing_check_on_the_last_of_more_tables_than_a_page_holds_stops_the_run() -> TestResult
{
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    pipeline(&platform).await?;
    platform
        .run(&[
            r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "dataStoreName", "assetKey", "name")
               SELECT CASE n WHEN 2500 THEN 'ffffffff-ffff-4fff-bfff-ffffffffffff' ELSE gen_random_uuid() END,
                      1, '{project}', store."_id", store."name", 'raw.raw_' || n, 'raw_' || n
               FROM "DataStore" store, generate_series(1, 2500) AS n"#,
            r#"INSERT INTO "DataAssetLineage" ("version", "projectId", "upstreamDataAssetId", "downstreamDataAssetId",
                                               "dataPipelineId", "edgeKey", "firstSeenAt", "lastSeenAt")
               SELECT 1, '{project}', source."_id", revenue."_id", job."_id", source."name" || '>revenue',
                      now() - interval '60 days',
                      now() - CASE source."name" WHEN 'raw_2500' THEN interval '30 days' ELSE interval '1 day' END
               FROM "DataAsset" source, "DataAsset" revenue, "DataPipeline" job
               WHERE source."name" LIKE 'raw%' AND revenue."name" = 'revenue'"#,
            r#"UPDATE "DataCheck" SET "lastRunStatus" = 'Passed'"#,
            r#"INSERT INTO "DataCheck" ("version", "projectId", "dataStoreId", "dataAssetId", "name", "checkType",
                                        "lastRunAt", "lastRunStatus")
               SELECT 1, '{project}', source."dataStoreId", source."_id", 'not_null', 'dbt Test', now(),
                      CASE source."name" WHEN 'raw_2500' THEN 'Failed' ELSE 'Passed' END
               FROM "DataAsset" source WHERE source."name" LIKE 'raw%'"#,
        ])
        .await?;
    let key = api_key_headers(platform.project);
    let body = json!({ "pipeline": "airflow/load_revenue" });
    let stop = platform.ask(&key, "/circuit-breaker", body.clone()).await?;
    assert_eq!(stop["verdict"], "stop");
    assert_eq!(
        stop["answer"],
        "Stop: load_revenue should not run. The check not_null is failing on raw.raw_2500 (Shop)."
    );
    // Every table is in the answer, each with its own checks counted: refunds alone has none.
    let tables = stop["tables"].as_array().ok_or("no tables")?;
    assert_eq!(tables.len(), 2_502);
    let without_one: Vec<(&Value, &Value)> = tables
        .iter()
        .filter(|table| table["checkCount"] != 1)
        .map(|table| (&table["table"], &table["checkCount"]))
        .collect();
    assert_eq!(without_one, [(&json!("public.refunds"), &json!(0))]);

    platform
        .run(&[r#"UPDATE "DataCheck" SET "lastRunStatus" = 'Passed'"#])
        .await?;
    let go = platform.ask(&key, "/circuit-breaker", body).await?;
    assert_eq!(
        go["answer"],
        "Go: load_revenue may run. None of the 2502 tables it reads has a failing check."
    );
    Ok(())
}

/// Two failing checks, a dbt test and one whose alert is open, each older than the 2,500 of its
/// table that pass.
#[tokio::test]
async fn a_failing_check_older_than_more_passing_ones_than_a_page_holds_stops_the_run() -> TestResult
{
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    pipeline(&platform).await?;
    platform
        .run(&[
            r##"INSERT INTO "MonitorStatus" ("version", "projectId", "name", "slug", "color", "priority")
                VALUES (1, '{project}', 'Offline', 'offline', '#ff0000', 1)"##,
            r#"INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               SELECT 1, '{project}', 'refunds_row_count', 'refunds-row-count', 'Metrics', status."_id"
               FROM "MonitorStatus" status"#,
            r##"INSERT INTO "AlertState" ("version", "projectId", "name", "color", "order", "isCreatedState")
                VALUES (1, '{project}', 'Created', '#ff0000', 1, true)"##,
            r##"INSERT INTO "AlertSeverity" ("version", "projectId", "name", "slug", "color", "order")
                VALUES (1, '{project}', 'High', 'high', '#ff0000', 1)"##,
            r#"INSERT INTO "Alert" ("version", "projectId", "title", "monitorId", "currentAlertStateId", "alertSeverityId")
               SELECT 1, '{project}', 'Too few refunds', monitor."_id", state."_id", severity."_id"
               FROM "Monitor" monitor, "AlertState" state, "AlertSeverity" severity"#,
            r#"INSERT INTO "DataCheck" ("version", "projectId", "dataStoreId", "dataAssetId", "name", "checkType",
                                        "monitorId", "lastRunAt", "lastRunStatus")
               SELECT 1, '{project}', refunds."dataStoreId", refunds."_id", 'refunds_row_count', 'Row Count',
                      monitor."_id", now(), 'Ran'
               FROM "DataAsset" refunds, "Monitor" monitor WHERE refunds."name" = 'refunds'"#,
            r#"UPDATE "DataCheck" SET "createdAt" = now() - interval '60 days'"#,
            r#"INSERT INTO "DataCheck" ("version", "projectId", "dataStoreId", "dataAssetId", "name", "checkType",
                                        "lastRunAt", "lastRunStatus")
               SELECT 1, '{project}', source."dataStoreId", source."_id", 'passes_' || n, 'dbt Test', now(), 'Passed'
               FROM "DataAsset" source, generate_series(1, 2500) AS n
               WHERE source."name" IN ('orders', 'refunds')"#,
        ])
        .await?;
    let key = api_key_headers(platform.project);
    let body = json!({ "pipeline": "airflow/load_revenue" });
    let stop = platform.ask(&key, "/circuit-breaker", body.clone()).await?;
    assert_eq!(stop["verdict"], "stop");
    assert_eq!(
        stop["answer"],
        "Stop: load_revenue should not run. The check orders_not_null is failing on public.orders (Shop). The check refunds_row_count is failing on public.refunds (Shop)."
    );
    for table in [0_usize, 1] {
        assert_eq!(stop["tables"][table]["checkCount"], 2_501);
        assert_eq!(stop["tables"][table]["failingCheckCount"], 1);
    }

    // While the alert is private, only who may see it is told of its check: the project's owner,
    // whose key this is, and not a member it is private from.
    platform
        .run(&[r#"UPDATE "Alert" SET "isPrivate" = true"#])
        .await?;
    let owner = platform.ask(&key, "/circuit-breaker", body.clone()).await?;
    assert_eq!(owner["answer"], stop["answer"]);
    let member = platform.member("DataObservabilityMember").await?;
    let member = platform.ask(&member, "/circuit-breaker", body).await?;
    assert_eq!(
        member["answer"],
        "Stop: load_revenue should not run. The check orders_not_null is failing on public.orders (Shop)."
    );
    assert_eq!(member["tables"][1]["checkCount"], 2_501);
    assert_eq!(member["tables"][1]["failingCheckCount"], 0);
    Ok(())
}

#[tokio::test]
async fn a_name_many_databases_share_is_judged_in_each_of_them() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    platform
        .run(&[
            r#"INSERT INTO "DataStore" ("version", "projectId", "name", "storeKey", "kind")
               SELECT 1, '{project}', 'Shop ' || n, 'manual:' || n, 'PostgreSQL' FROM generate_series(1, 12) AS n"#,
            r#"INSERT INTO "DataAsset" ("version", "projectId", "dataStoreId", "dataStoreName", "assetKey", "name")
               SELECT 1, '{project}', store."_id", store."name", 'public.orders', 'orders' FROM "DataStore" store"#,
            r#"INSERT INTO "DataCheck" ("version", "projectId", "dataStoreId", "dataAssetId", "name", "checkType",
                                        "lastRunAt", "lastRunStatus")
               SELECT 1, '{project}', orders."dataStoreId", orders."_id", 'not_null', 'dbt Test', now(), 'Failed'
               FROM "DataAsset" orders ORDER BY orders."_id" DESC LIMIT 1"#,
        ])
        .await?;
    let failing = platform
        .read(
            r#"SELECT store."name" FROM "DataCheck" data_check
               JOIN "DataStore" store ON store."_id" = data_check."dataStoreId""#,
        )
        .await?;
    let key = api_key_headers(platform.project);
    for name in ["public.orders", "orders"] {
        let stop = platform
            .ask(&key, "/circuit-breaker", json!({ "tables": [name] }))
            .await?;
        assert_eq!(stop["verdict"], "stop", "{name}");
        assert_eq!(stop["reasons"][0]["database"], failing[0]["name"]);
        assert_eq!(stop["tables"].as_array().map(Vec::len), Some(12));
        assert_eq!(stop["notFound"], json!([]));
    }
    Ok(())
}

#[tokio::test]
async fn a_table_whose_database_was_stopped_is_not_called_late() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    pipeline(&platform).await?;
    platform
        .run(&[
            r#"UPDATE "DataAsset" SET "lateAt" = "lastChangedAt" + interval '2 hours'"#,
            r#"UPDATE "DataStore" SET "connectionString" = 'kept', "discoveredFrom" = 'Manual',
                                      "isContentScanEnabled" = false"#,
        ])
        .await?;
    let ada = platform.member("TelemetryAdmin").await?;
    let of = platform
        .read(r#"SELECT "_id", "dataStoreId" FROM "DataAsset" WHERE "name" = 'refunds'"#)
        .await?;
    let refunds = of[0]["_id"].clone();
    let store = of[0]["dataStoreId"].as_str().unwrap_or_default();
    // What the breaker, the API's answer, the lineage and the list of databases say of the table.
    let told = async || {
        let breaker = platform
            .ask(
                &ada,
                "/circuit-breaker",
                json!({ "tables": ["public.refunds"], "stopsOnLateTables": true }),
            )
            .await?;
        let asked = platform
            .ask(
                &ada,
                "/tables/freshness",
                json!({ "table": "public.refunds" }),
            )
            .await?;
        let lineage = platform
            .ask(&ada, "/tables/lineage", json!({ "dataAssetId": refunds }))
            .await?;
        let drawn = lineage["nodes"]
            .as_array()
            .and_then(|nodes| nodes.iter().find(|node| node["name"] == "public.refunds"))
            .cloned()
            .unwrap_or_default();
        let listed = platform.ask(&ada, "/stores", json!({})).await?;
        assert_eq!(
            asked["tables"][0]["freshness"],
            breaker["tables"][0]["freshness"]
        );
        assert_eq!(
            drawn["freshness"], breaker["tables"][0]["freshness"],
            "{lineage}"
        );
        TestResult::Ok(json!({
            "verdict": breaker["verdict"],
            "freshness": breaker["tables"][0]["freshness"],
            "isLate": asked["tables"][0]["lateBySeconds"].as_i64() > Some(0),
            "lateTables": listed["stores"][0]["lateAssetCount"],
        }))
    };
    let late = json!({ "verdict": "stop", "freshness": "Late", "isLate": true, "lateTables": 1 });
    let not_judged =
        json!({ "verdict": "go", "freshness": "Not Watched", "isLate": false, "lateTables": 0 });
    assert_eq!(told().await?, late);

    let watch = format!("/stores/{store}/watch");
    platform
        .ask(&ada, &watch, json!({ "isWatched": false }))
        .await?;
    assert_eq!(told().await?, not_judged);
    let asked = platform
        .ask(
            &ada,
            "/tables/freshness",
            json!({ "table": "public.refunds" }),
        )
        .await?;
    let answer = asked["tables"][0]["answer"].as_str().unwrap_or_default();
    assert!(answer.contains("its database is not watched"), "{asked}");

    // Watched again, it is judged once its database has read it.
    platform
        .ask(&ada, &watch, json!({ "isWatched": true }))
        .await?;
    assert_eq!(told().await?, not_judged);
    platform
        .run(&[r#"UPDATE "DataAsset" SET "lastCollectedAt" = now(),
                      "lateAt" = "lastChangedAt" + interval '2 hours'"#])
        .await?;
    assert_eq!(told().await?, late);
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
