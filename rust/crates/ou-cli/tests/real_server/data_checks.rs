//! Data checks against the real server (#14553): `oneuptime dbt upload` records each test of
//! a watched table as a check of type dbt Test, with its result, its health and the rows it
//! found failing as the check's metric; `oneuptime data-checks apply` makes the project's checks
//! match a file - judged whole before anything is written, `--dry-run` writing nothing and
//! `--prune` deleting what an earlier file made and this one no longer names.

use crate::support::{RealIngest, RealServer, TestResult, API_KEY, INGESTION_KEY, PROJECT_ID};
use chrono::{SecondsFormat, Utc};
use ou_cli::commands::LiveStdout;
use ou_cli::{CliExitCode, CliRuntime};
use ou_config::EnvSource;
use serde_json::{json, Value};
use sqlx::Row;
use std::path::Path;
use uuid::Uuid;

/// The warehouse the project watches, and its `public.orders` table.
const STORE_ID: &str = "d1000000-0000-4000-8000-000000000001";
const ORDERS_ID: &str = "d2000000-0000-4000-8000-000000000001";

/// The project's monitor statuses: what a check's alert starts its monitor in.
const OPERATIONAL_ID: &str = "a9000000-0000-4000-8000-000000000001";
const OFFLINE_ID: &str = "a9000000-0000-4000-8000-000000000002";

/// The warehouse, a PostgreSQL database, and the table of it the project watches, with the
/// columns the collection saw.
async fn watch_orders(server: &RealServer) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"
INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind") VALUES
  ('{STORE_ID}', 1, '{PROJECT_ID}', 'warehouse', 'postgres://warehouse/analytics', 'PostgreSQL');
INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "schemaName", "name", "columns") VALUES
  ('{ORDERS_ID}', 1, '{PROJECT_ID}', '{STORE_ID}', 'public.orders', 'public', 'orders',
   '[{{"name": "id", "type": "integer"}}, {{"name": "status", "type": "text"}}, {{"name": "email", "type": "text"}}]');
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

/// The project's operational and offline monitor statuses, as a new project has them.
async fn add_monitor_statuses(server: &RealServer) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"
INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState") VALUES
  ('{OPERATIONAL_ID}', 1, '{PROJECT_ID}', 'Operational', 'operational', '#00ff00', 1, true, false),
  ('{OFFLINE_ID}', 1, '{PROJECT_ID}', 'Offline', 'offline', '#ff0000', 2, false, true);
"#
    )))
    .execute(&server.pool)
    .await?;
    Ok(())
}

/// The project's live checks, by name: what a file can say of them, and what the server keeps.
async fn live_checks(server: &RealServer) -> TestResult<Vec<Value>> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "checkType", "columnName", "pattern", "intervalInMinutes",
                  "alertCondition", "alertThreshold"::float8 AS "alertThreshold",
                  "isManagedByFile", "dataStoreId", "health", "nextRunAt" IS NOT NULL AS "isDue",
                  "monitorId"
           FROM "DataCheck"
           WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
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
                "checkType": row.try_get::<String, _>("checkType")?,
                "columnName": row.try_get::<Option<String>, _>("columnName")?,
                "pattern": row.try_get::<Option<String>, _>("pattern")?,
                "intervalInMinutes": row.try_get::<i32, _>("intervalInMinutes")?,
                "alertCondition": row.try_get::<Option<String>, _>("alertCondition")?,
                "alertThreshold": row.try_get::<Option<f64>, _>("alertThreshold")?,
                "isManagedByFile": row.try_get::<Option<bool>, _>("isManagedByFile")?,
                "dataStoreId": row.try_get::<Option<Uuid>, _>("dataStoreId")?.map(|id| id.to_string()),
                "health": row.try_get::<Option<String>, _>("health")?,
                "isDue": row.try_get::<bool, _>("isDue")?,
                "monitorId": row.try_get::<Option<Uuid>, _>("monitorId")?.map(|id| id.to_string()),
            }))
        })
        .collect::<Result<Vec<Value>, sqlx::Error>>()
        .map_err(Into::into)
}

/// The live monitor `id` names: its name, type, description and rolling window.
async fn live_monitor(server: &RealServer, id: &str) -> TestResult<Option<Value>> {
    let row = sqlx::query(
        r#"SELECT "name", "monitorType", "description", "currentMonitorStatusId",
                  "monitorSteps" #>> '{value,monitorStepsInstanceArray,0,value,metricMonitor,rollingTime}' AS "rollingTime"
           FROM "Monitor"
           WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(&server.pool)
    .await?;
    row.map(|row| {
        Ok(json!({
            "name": row.try_get::<String, _>("name")?,
            "monitorType": row.try_get::<String, _>("monitorType")?,
            "description": row.try_get::<Option<String>, _>("description")?,
            "currentMonitorStatusId": row.try_get::<Uuid, _>("currentMonitorStatusId")?.to_string(),
            "rollingTime": row.try_get::<Option<String>, _>("rollingTime")?,
        }))
    })
    .transpose()
    .map_err(|error: sqlx::Error| error.into())
}

/// The first file of checks: a row count that alerts when the table empties, checked every
/// quarter hour, and an email format check.
const FIRST_FILE: &str = "\
checks:
  - name: Orders arrive
    table: public.orders
    type: Row Count
    every: 15
    alert:
      when: Below
      threshold: 1
  - name: Emails look like emails
    table: public.orders
    type: Format Mismatch Percent
    column: email
    format: Email
";

/// The next: the row count checked hourly without an alert, and the email check gone.
const SECOND_FILE: &str = "\
checks:
  - name: Orders arrive
    table: public.orders
    type: Row Count
";

#[tokio::test]
async fn data_checks_apply_makes_the_projects_checks_match_the_file() -> TestResult {
    let Some(server) = RealServer::start_with_data_observability().await? else {
        return Ok(());
    };
    watch_orders(&server).await?;
    add_monitor_statuses(&server).await?;
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("checks.yaml");
    std::fs::write(&file, FIRST_FILE)?;
    let file = file.display().to_string();

    // A dry run says what would change, and writes nothing.
    let planned = server
        .cli(&["data-checks", "apply", &file, "--dry-run", "--json"])
        .await;
    assert_eq!(planned.exit_code, CliExitCode::Success, "{planned:?}");
    let planned: Value = serde_json::from_str(&planned.stdout)?;
    assert_eq!(
        planned,
        json!({
            "isDryRun": true,
            "created": ["public.orders: Orders arrive", "public.orders: Emails look like emails"],
            "updated": [],
            "unchanged": [],
            "removed": [],
            "errors": [],
            "warnings": [],
        })
    );
    let dry = server
        .cli(&["data-checks", "apply", &file, "--dry-run"])
        .await;
    assert_eq!(
        dry.stdout, "Would apply: 2 to create, 0 to update, 0 to remove, 0 unchanged.",
        "{dry:?}"
    );
    assert_eq!(live_checks(&server).await?, Vec::<Value>::new());

    // Applied: each check saved through the checks' own service - on the table's store, due at
    // its next collection, waiting for its first run - and the alert set up as a monitor.
    let applied = server.cli(&["data-checks", "apply", &file]).await;
    assert_eq!(applied.exit_code, CliExitCode::Success, "{applied:?}");
    assert_eq!(
        applied.stdout,
        "Applied: 2 to create, 0 to update, 0 to remove, 0 unchanged."
    );
    let checks = live_checks(&server).await?;
    assert_eq!(checks.len(), 2, "{checks:#?}");
    let (emails, orders) = (&checks[0], &checks[1]);
    assert_eq!(emails["name"], "Emails look like emails");
    assert_eq!(emails["checkType"], "Format Mismatch Percent");
    assert_eq!(emails["columnName"], "email");
    assert_eq!(emails["pattern"], "^[^@ ]+@[^@ ]+[.][^@ ]+$");
    assert_eq!(emails["intervalInMinutes"], 60);
    assert_eq!(emails["monitorId"], Value::Null);
    assert_eq!(orders["name"], "Orders arrive");
    assert_eq!(orders["intervalInMinutes"], 15);
    assert_eq!(orders["alertCondition"], "Below");
    assert_eq!(orders["alertThreshold"], 1.0);
    for check in &checks {
        assert_eq!(check["isManagedByFile"], true);
        assert_eq!(check["dataStoreId"], STORE_ID);
        assert_eq!(check["health"], "Waiting");
        assert_eq!(check["isDue"], true);
    }
    let orders_id = orders["id"].clone();
    let monitor_id = orders["monitorId"].as_str().unwrap_or_default().to_string();
    assert_eq!(
        live_monitor(&server, &monitor_id).await?,
        Some(json!({
            "name": "Orders arrive - public.orders",
            "monitorType": "Metrics",
            "description": "Alerts on the data check \"Orders arrive\" of public.orders, from Data Observability.",
            "currentMonitorStatusId": OPERATIONAL_ID,
            "rollingTime": "Past 30 Minutes",
        }))
    );

    // The same file again changes nothing.
    let again = server.cli(&["data-checks", "apply", &file]).await;
    assert_eq!(
        again.stdout, "Applied: 0 to create, 0 to update, 0 to remove, 2 unchanged.",
        "{again:?}"
    );

    // A check a person added by hand is never pruned.
    sqlx::query(
        r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataAssetId", "name", "checkType")
           VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'Added by hand', 'Row Count')"#,
    )
    .bind(Uuid::new_v4().to_string())
    .bind(PROJECT_ID)
    .bind(ORDERS_ID)
    .execute(&server.pool)
    .await?;

    // The next file: what changed is updated, its alert taken down; with --prune, the check
    // the file no longer names is deleted.
    std::fs::write(dir.path().join("checks.yaml"), SECOND_FILE)?;
    let pruned = server
        .cli(&["data-checks", "apply", &file, "--prune"])
        .await;
    assert_eq!(pruned.exit_code, CliExitCode::Success, "{pruned:?}");
    assert_eq!(
        pruned.stdout,
        "Applied: 0 to create, 1 to update, 1 to remove, 0 unchanged."
    );
    let checks = live_checks(&server).await?;
    let names: Vec<&str> = checks
        .iter()
        .filter_map(|check| check["name"].as_str())
        .collect();
    assert_eq!(names, vec!["Added by hand", "Orders arrive"]);
    // The same check, changed: not deleted and made again.
    let orders = &checks[1];
    assert_eq!(orders["id"], orders_id);
    assert_eq!(orders["intervalInMinutes"], 60);
    assert_eq!(orders["alertCondition"], Value::Null);
    assert_eq!(orders["alertThreshold"], Value::Null);
    assert_eq!(orders["monitorId"], Value::Null);
    assert_eq!(live_monitor(&server, &monitor_id).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_file_with_a_mistake_applies_nothing() -> TestResult {
    let Some(server) = RealServer::start_with_data_observability().await? else {
        return Ok(());
    };
    watch_orders(&server).await?;
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("checks.yaml");
    std::fs::write(
        &file,
        "\
checks:
  - name: Orders arrive
    table: public.orders
    type: Row Count
  - name: Somewhere else
    table: public.nowhere
    type: Row Count
  - name: Mail is there
    table: public.orders
    type: Null Percent
    column: mail
",
    )?;
    let file = file.display().to_string();

    let out = server.cli(&["data-checks", "apply", &file]).await;
    assert_ne!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert!(
        out.stderr.contains(
            "Nothing was applied:\n  \
             public.nowhere: Somewhere else: no watched table is called public.nowhere.\n  \
             public.orders: Mail is there: The table has no column \"mail\"."
        ),
        "{out:?}"
    );
    assert_eq!(live_checks(&server).await?, Vec::<Value>::new());

    // Not YAML at all: said so, the answer printed whole with --json, and nothing written.
    std::fs::write(dir.path().join("checks.yaml"), "checks: [")?;
    let (live_stdout, printed) = LiveStdout::kept();
    let mut runtime = server.runtime();
    runtime.live_stdout = live_stdout;
    let out = server
        .cli_with(
            &[
                "data-checks",
                "apply",
                &file,
                "--json",
                "--url",
                &server.url,
                "--api-key",
                API_KEY,
            ],
            &runtime,
        )
        .await;
    assert_ne!(out.exit_code, CliExitCode::Success, "{out:?}");
    let printed = printed
        .lock()
        .map(|lines| lines.join("\n"))
        .unwrap_or_default();
    let answer: Value = serde_json::from_str(&printed)?;
    assert_eq!(answer["isDryRun"], false);
    let errors = answer["errors"].as_array().cloned().unwrap_or_default();
    assert_eq!(errors.len(), 1, "{answer}");
    assert!(
        errors[0]
            .as_str()
            .is_some_and(|error| error.starts_with("The file is not YAML: ")),
        "{answer}"
    );
    assert_eq!(live_checks(&server).await?, Vec::<Value>::new());
    Ok(())
}
