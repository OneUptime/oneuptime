//! Data checks against the real server (#14553): `oneuptime dbt upload` records each test of
//! a watched table as a check of type dbt Test, with its result, its health and the rows it
//! found failing as the check's metric.

use crate::support::{RealIngest, RealServer, TestResult, INGESTION_KEY, PROJECT_ID};
use chrono::{SecondsFormat, Utc};
use ou_cli::{CliExitCode, CliRuntime};
use ou_config::EnvSource;
use serde_json::{json, Value};
use sqlx::Row;
use std::path::Path;
use uuid::Uuid;

/// The warehouse the project watches, and its `public.orders` table.
const STORE_ID: &str = "d1000000-0000-4000-8000-000000000001";
const ORDERS_ID: &str = "d2000000-0000-4000-8000-000000000001";

/// The warehouse, a PostgreSQL database, and the table of it the project watches.
async fn watch_orders(server: &RealServer) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"
INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind") VALUES
  ('{STORE_ID}', 1, '{PROJECT_ID}', 'warehouse', 'postgres://warehouse/analytics', 'PostgreSQL');
INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "schemaName", "name") VALUES
  ('{ORDERS_ID}', 1, '{PROJECT_ID}', '{STORE_ID}', 'public.orders', 'public', 'orders');
"#
    )))
    .execute(&server.pool)
    .await?;
    Ok(())
}

/// dbt's `target/` folder after `dbt build`: the manifest of project `shop`, whose `orders`
/// model is watched and `customers` is not, with three tests on `orders` and one on
/// `customers`, and the results of the build.
fn write_target(dir: &Path, accepted_values_description: Option<&str>) -> TestResult {
    let accepted_values = json!({
        "unique_id": "test.shop.accepted_values_orders_status",
        "name": "accepted_values_orders_status",
        "resource_type": "test",
        "attached_node": "model.shop.orders",
        "column_name": "status",
        "config": { "severity": "ERROR" },
        "test_metadata": {
            "name": "accepted_values",
            "kwargs": { "column_name": "status", "values": ["open", "shipped"] }
        },
        "compiled_code": "select status from analytics.public.orders where status not in ('open', 'shipped')",
        "description": accepted_values_description.unwrap_or("")
    });
    let manifest = json!({
        "metadata": { "project_name": "shop", "adapter_type": "postgres" },
        "nodes": {
            "model.shop.orders": {
                "unique_id": "model.shop.orders", "name": "orders", "resource_type": "model",
                "database": "analytics", "schema": "public"
            },
            "model.shop.customers": {
                "unique_id": "model.shop.customers", "name": "customers", "resource_type": "model",
                "database": "analytics", "schema": "crm"
            },
            "test.shop.not_null_orders_id": {
                "unique_id": "test.shop.not_null_orders_id",
                "name": "not_null_orders_id",
                "resource_type": "test",
                "attached_node": "model.shop.orders",
                "column_name": "id",
                "test_metadata": { "name": "not_null", "kwargs": { "column_name": "id" } }
            },
            "test.shop.accepted_values_orders_status": accepted_values,
            "test.shop.assert_orders_positive": {
                "unique_id": "test.shop.assert_orders_positive",
                "name": "assert_orders_positive",
                "resource_type": "test",
                "depends_on": { "nodes": ["model.shop.orders"] }
            },
            "test.shop.unique_customers_id": {
                "unique_id": "test.shop.unique_customers_id",
                "name": "unique_customers_id",
                "resource_type": "test",
                "attached_node": "model.shop.customers",
                "column_name": "id",
                "test_metadata": { "name": "unique", "kwargs": { "column_name": "id" } }
            }
        },
        "sources": {}
    });
    let generated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let run_results = json!({
        "metadata": { "invocation_id": Uuid::new_v4().to_string(), "generated_at": generated_at },
        "elapsed_time": 3.25,
        "args": { "which": "build" },
        "results": [
            { "unique_id": "model.shop.orders", "status": "success" },
            { "unique_id": "test.shop.not_null_orders_id", "status": "pass", "failures": 0 },
            {
                "unique_id": "test.shop.accepted_values_orders_status",
                "status": "fail",
                "failures": 3,
                "message": "Got 3 results, configured to fail if != 0"
            },
            {
                "unique_id": "test.shop.assert_orders_positive",
                "status": "error",
                "message": "Database Error in test assert_orders_positive: relation does not exist"
            },
            { "unique_id": "test.shop.unique_customers_id", "status": "pass", "failures": 0 }
        ]
    });
    std::fs::write(dir.join("manifest.json"), manifest.to_string())?;
    std::fs::write(dir.join("run_results.json"), run_results.to_string())?;
    Ok(())
}

/// The runtime of a CI job with the project's ingestion key.
fn ci_runtime(server: &RealServer) -> CliRuntime {
    CliRuntime::from_process(
        EnvSource::from_pairs([
            ("HOME".to_string(), server.home.path().display().to_string()),
            (
                "ONEUPTIME_TELEMETRY_INGESTION_KEY".to_string(),
                INGESTION_KEY.to_string(),
            ),
        ]),
        false,
    )
}

/// The project's dbt tests' checks, by name: their run, health and what they hold.
async fn dbt_checks(server: &RealServer) -> TestResult<Vec<Value>> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "externalId", "dataAssetId", "dataStoreId", "description",
                  "columnName", "acceptedValues", "customSql", "intervalInMinutes", "isEnabled",
                  "lastRunStatus", "lastRunMessage", "lastValue"::float8 AS "lastValue",
                  "lastRunAt" IS NOT NULL AS "hasRun", "health", "healthRank",
                  "createdByActorType"
           FROM "DataCheck"
           WHERE "projectId" = $1::uuid AND "checkType" = 'dbt Test' AND "deletedAt" IS NULL
           ORDER BY "name""#,
    )
    .bind(PROJECT_ID)
    .fetch_all(&server.pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(json!({
                "id": row.try_get::<Uuid, _>("_id")?.to_string(),
                "name": row.try_get::<String, _>("name")?,
                "externalId": row.try_get::<Option<String>, _>("externalId")?,
                "dataAssetId": row.try_get::<Uuid, _>("dataAssetId")?.to_string(),
                "dataStoreId": row.try_get::<Option<Uuid>, _>("dataStoreId")?.map(|id| id.to_string()),
                "description": row.try_get::<Option<String>, _>("description")?,
                "columnName": row.try_get::<Option<String>, _>("columnName")?,
                "acceptedValues": row.try_get::<Option<Value>, _>("acceptedValues")?,
                "customSql": row.try_get::<Option<String>, _>("customSql")?,
                "intervalInMinutes": row.try_get::<i32, _>("intervalInMinutes")?,
                "isEnabled": row.try_get::<bool, _>("isEnabled")?,
                "lastRunStatus": row.try_get::<Option<String>, _>("lastRunStatus")?,
                "lastRunMessage": row.try_get::<Option<String>, _>("lastRunMessage")?,
                "lastValue": row.try_get::<Option<f64>, _>("lastValue")?,
                "hasRun": row.try_get::<bool, _>("hasRun")?,
                "health": row.try_get::<Option<String>, _>("health")?,
                "healthRank": row.try_get::<Option<i32>, _>("healthRank")?,
                "createdByActorType": row.try_get::<Option<String>, _>("createdByActorType")?,
            }))
        })
        .collect::<Result<Vec<Value>, sqlx::Error>>()
        .map_err(Into::into)
}

/// The check metric's rows ClickHouse holds of the project, once there are `count`.
async fn check_metric_rows(ingest: &RealIngest, count: usize) -> TestResult<Vec<Value>> {
    let sql = format!(
        "SELECT value, primaryEntityType, primaryEntityId, \
         attributes['oneuptime.data.check.name'] AS checkName, \
         attributes['oneuptime.data.check.type'] AS checkType, \
         attributes['oneuptime.data.table.key'] AS tableKey, \
         attributes['oneuptime.data.store.kind'] AS storeKind \
         FROM MetricItemV3 \
         WHERE projectId = '{PROJECT_ID}' AND name = 'oneuptime.data.check.value' \
         ORDER BY value, time"
    );
    for _ in 0..50 {
        let rows: Vec<Value> = ingest.clickhouse.query_json_rows(&sql).await?;
        if rows.len() >= count {
            return Ok(rows);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Err(format!("ClickHouse holds fewer than {count} check metric rows").into())
}

#[tokio::test]
async fn a_dbt_upload_records_each_test_of_a_watched_table_as_a_check() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let Some(ingest) = server.start_ingest().await? else {
        return Ok(());
    };
    watch_orders(&server).await?;
    let target = tempfile::tempdir()?;
    write_target(target.path(), None)?;
    let target_path = target.path().display().to_string();
    let runtime = ci_runtime(&server);

    let upload = server
        .cli_with(
            &[
                "dbt",
                "upload",
                "--target-path",
                &target_path,
                "--url",
                &ingest.url,
            ],
            &runtime,
        )
        .await;
    assert_eq!(upload.exit_code, CliExitCode::Success, "{upload:?}");
    assert_eq!(
        upload.stdout,
        "Uploaded dbt project shop: 1 of 2 models, seeds, snapshots and sources matched watched \
         tables, 3 of 4 tests are on them, 3 test results recorded, the build is recorded as failed."
    );

    let checks = dbt_checks(&server).await?;
    assert_eq!(checks.len(), 3, "{checks:#?}");
    let (accepted, singular, not_null) = (&checks[0], &checks[1], &checks[2]);

    // A test the data failed: failing, with the rows it found as its value.
    assert_eq!(accepted["name"], "accepted_values: status");
    assert_eq!(
        accepted["externalId"],
        "test.shop.accepted_values_orders_status"
    );
    assert_eq!(accepted["dataAssetId"], ORDERS_ID);
    assert_eq!(accepted["dataStoreId"], STORE_ID);
    assert_eq!(
        accepted["description"],
        "dbt test accepted_values on status (severity error)."
    );
    assert_eq!(accepted["columnName"], "status");
    assert_eq!(accepted["acceptedValues"], json!(["open", "shipped"]));
    assert_eq!(
        accepted["customSql"],
        "select status from analytics.public.orders where status not in ('open', 'shipped')"
    );
    assert_eq!(accepted["intervalInMinutes"], 1440);
    assert_eq!(accepted["isEnabled"], true);
    assert_eq!(accepted["lastRunStatus"], "Failed");
    assert_eq!(
        accepted["lastRunMessage"],
        "Got 3 results, configured to fail if != 0"
    );
    assert_eq!(accepted["lastValue"], 3.0);
    assert_eq!(accepted["health"], "Failing");
    assert_eq!(accepted["healthRank"], 0);
    assert_eq!(accepted["createdByActorType"], "System");

    // A singular test, on the table it depends on, that could not run.
    assert_eq!(singular["name"], "assert_orders_positive");
    assert_eq!(singular["description"], "dbt singular test.");
    assert_eq!(singular["lastRunStatus"], "Errored");
    assert_eq!(singular["lastValue"], Value::Null);
    assert_eq!(singular["health"], "Could Not Run");
    assert_eq!(singular["healthRank"], 1);

    // A test the data passed: passing, having found no rows.
    assert_eq!(not_null["name"], "not_null: id");
    assert_eq!(not_null["lastRunStatus"], "Passed");
    assert_eq!(not_null["lastValue"], 0.0);
    assert_eq!(not_null["hasRun"], true);
    assert_eq!(not_null["health"], "Passing");
    assert_eq!(not_null["healthRank"], 2);

    // What the tests found, as the checks' metric: one row per test that read a value.
    let rows = check_metric_rows(&ingest, 2).await?;
    assert_eq!(rows.len(), 2, "{rows:#?}");
    assert_eq!(rows[0]["value"], 0.0);
    assert_eq!(rows[0]["checkName"], "not_null: id");
    assert_eq!(rows[1]["value"], 3.0);
    assert_eq!(rows[1]["checkName"], "accepted_values: status");
    for row in &rows {
        assert_eq!(row["primaryEntityType"], "DataStore");
        assert_eq!(row["primaryEntityId"], STORE_ID);
        assert_eq!(row["checkType"], "dbt Test");
        assert_eq!(row["tableKey"], "public.orders");
        assert_eq!(row["storeKind"], "PostgreSQL");
    }
    let catalog = server
        .texts(
            r#"SELECT "description" FROM "MetricType" WHERE "projectId" = $1::uuid AND "name" = 'oneuptime.data.check.value'"#,
            PROJECT_ID,
        )
        .await?;
    assert_eq!(
        catalog,
        vec!["The value a data check read: a percentage, a count, a minimum, a maximum or an average, per segment when it has one."]
    );

    // The build, as a failed run of the project's pipeline.
    let run = server
        .texts(
            r#"SELECT run."errorMessage" FROM "DataPipelineRun" run
               JOIN "DataPipeline" pipeline ON pipeline."_id" = run."dataPipelineId"
               WHERE pipeline."projectId" = $1::uuid AND pipeline."pipelineKey" = 'dbt/shop'
                 AND run."state" = 'FAIL'"#,
            PROJECT_ID,
        )
        .await?;
    assert_eq!(
        run,
        vec![
            "2 of 5 nodes failed.\n\
             test.shop.accepted_values_orders_status: Got 3 results, configured to fail if != 0\n\
             test.shop.assert_orders_positive: Database Error in test assert_orders_positive: relation does not exist"
        ]
    );

    // A test turned off on its check keeps no result; the next build keeps the others, and
    // what dbt now says of a test is kept on its check, which is not made again.
    sqlx::query(r#"UPDATE "DataCheck" SET "isEnabled" = FALSE WHERE "_id" = $1::uuid"#)
        .bind(not_null["id"].as_str().unwrap_or_default())
        .execute(&server.pool)
        .await?;
    write_target(target.path(), Some("Orders are open or shipped."))?;
    let again = server
        .cli_with(
            &[
                "dbt",
                "upload",
                "--target-path",
                &target_path,
                "--url",
                &ingest.url,
                "--json",
            ],
            &runtime,
        )
        .await;
    assert_eq!(again.exit_code, CliExitCode::Success, "{again:?}");
    let summary: Value = serde_json::from_str(&again.stdout)?;
    assert_eq!(summary["matchedTests"], 3);
    assert_eq!(summary["testResults"], 2);
    assert_eq!(summary["run"], "FAIL");

    let checks = dbt_checks(&server).await?;
    assert_eq!(checks.len(), 3, "{checks:#?}");
    assert_eq!(checks[0]["id"], accepted["id"]);
    assert_eq!(checks[0]["description"], "Orders are open or shipped.");
    assert_eq!(checks[2]["isEnabled"], false);
    // One more row for the failed test; none for the test turned off.
    let rows = check_metric_rows(&ingest, 3).await?;
    assert_eq!(rows.len(), 3, "{rows:#?}");
    Ok(())
}
