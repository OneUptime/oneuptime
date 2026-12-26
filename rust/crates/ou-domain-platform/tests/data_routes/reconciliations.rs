//! A reconciliation's two checks and its monitor: made as the person who saves it, brought in
//! step with it when it changes, and run together.

use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

/// The project's statuses and severities, the monitor's offline status among them.
async fn seed(platform: &Platform) -> TestResult<Uuid> {
    let (operational, offline, severity, alert_severity) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    platform
        .run(&[
            &format!(
                r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority",
                                                "isOperationalState", "isOfflineState")
                   VALUES ('{operational}', 1, '{{project}}', 'Operational', 'operational', '#00ff00', 1, true, false),
                          ('{offline}', 1, '{{project}}', 'Offline', 'offline', '#ff0000', 2, false, true)"##
            ),
            &format!(
                r##"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{severity}', 1, '{{project}}', 'Critical', 'critical', '#ff0000', 1)"##
            ),
            &format!(
                r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{alert_severity}', 1, '{{project}}', 'High', 'high', '#ff0000', 1)"##
            ),
        ])
        .await?;
    Ok(offline)
}

/// A table of a database of the project, with an `amount` column.
async fn table(platform: &Platform, name: &str) -> TestResult<Uuid> {
    let (store, asset) = (Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store}', 1, '{{project}}', '{name}', 'manual:{store}', 'PostgreSQL')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "schemaName",
                                            "name", "columns")
                   VALUES ('{asset}', 1, '{{project}}', '{store}', 'public.{name}', 'public', '{name}',
                           '[{{"name": "id", "type": "uuid"}}, {{"name": "amount", "type": "numeric"}}]')"#
            ),
        ])
        .await?;
    Ok(asset)
}

/// A reconciliation of `source`'s row count with the sum of `target`'s amounts, every quarter hour.
async fn reconciliation(
    platform: &Platform,
    name: &str,
    source: &str,
    target: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataReconciliation" ("_id", "version", "projectId", "name", "intervalInMinutes",
                                                 "toleranceType", "tolerance",
                                                 "sourceDataAssetId", "sourceMeasure",
                                                 "targetDataAssetId", "targetMeasure", "targetColumnName")
               VALUES ('{id}', 1, '{{project}}', '{name}', 15, 'Percent', 1,
                       {source}, 'Row Count', {target}, 'Sum', 'amount')"#
        )])
        .await?;
    Ok(id)
}

async fn check(platform: &Platform, id: &Value) -> TestResult<Value> {
    Ok(platform
        .read(&format!(
            r#"SELECT "name", "checkType", "columnName", "intervalInMinutes", "isEnabled",
                      "dataAssetId"::text AS "table", "dataReconciliationId"::text AS "reconciliation",
                      "nextRunAt" <= now() AS "isDue", "deletedAt" IS NOT NULL AS "isDeleted"
               FROM "DataCheck" WHERE "_id" = '{}'"#,
            id.as_str().unwrap_or_default()
        ))
        .await?
        .into_iter()
        .next()
        .unwrap_or_default())
}

#[tokio::test]
async fn a_reconciliations_sync_makes_both_checks_and_its_monitor_and_runs_them_together(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectOwner").await?;
    let offline = seed(&platform).await?;
    let orders = table(&platform, "orders").await?;
    let warehouse = table(&platform, "warehouse_orders").await?;
    let id = reconciliation(
        &platform,
        "Orders match",
        &format!("'{orders}'"),
        &format!("'{warehouse}'"),
    )
    .await?;
    let path = format!("/reconciliations/{id}/sync");

    let synced = platform.ask(&ada, &path, json!({})).await?;
    let reconciliation_id = id.to_string();
    assert_eq!(
        check(&platform, &synced["sourceDataCheckId"]).await?,
        json!({ "name": "Orders match - source", "checkType": "Row Count", "columnName": null,
                "intervalInMinutes": 15, "isEnabled": true, "table": orders.to_string(),
                "reconciliation": reconciliation_id, "isDue": true, "isDeleted": false })
    );
    assert_eq!(
        check(&platform, &synced["targetDataCheckId"]).await?,
        json!({ "name": "Orders match - target", "checkType": "Sum", "columnName": "amount",
                "intervalInMinutes": 15, "isEnabled": true, "table": warehouse.to_string(),
                "reconciliation": reconciliation_id, "isDue": true, "isDeleted": false })
    );
    // The reconciliation keeps what was made for it.
    assert_eq!(
        platform
            .read(&format!(
                r#"SELECT "sourceDataCheckId"::text AS "sourceDataCheckId",
                          "targetDataCheckId"::text AS "targetDataCheckId", "monitorId"::text AS "monitorId"
                   FROM "DataReconciliation" WHERE "_id" = '{id}'"#
            ))
            .await?,
        vec![synced.clone()]
    );
    // A Metrics monitor over the reconciliation's drift, offline on one.
    let monitor = platform
        .read(&format!(
            r#"SELECT "name", "monitorType", "monitorSteps" FROM "Monitor" WHERE "_id" = '{}'"#,
            synced["monitorId"].as_str().unwrap_or_default()
        ))
        .await?
        .into_iter()
        .next()
        .unwrap_or_default();
    assert_eq!(
        (&monitor["name"], &monitor["monitorType"]),
        (&json!("Orders match - Reconciliation"), &json!("Metrics"))
    );
    let steps = monitor["monitorSteps"].to_string();
    for expected in [
        "oneuptime.data.reconciliation.drifted".to_string(),
        format!("\"oneuptime.data.reconciliation.id\":\"{id}\""),
        format!("\"monitorStatusId\":\"{offline}\""),
        "Past 30 Minutes".to_string(),
        "[Data] Orders match has drifted".to_string(),
    ] {
        assert!(steps.contains(&expected), "{expected} in {steps}");
    }

    // The target reads distinct values now, on the same table: the same check, changed. The
    // source moved to another table: its old check goes, and the new table gets one. The monitor
    // reads as far back as the new interval needs, and keeps what people chose in it.
    let monitor = synced["monitorId"].as_str().unwrap_or_default();
    let policy = platform.choose_in_monitor(monitor).await?;
    let refunds = table(&platform, "refunds").await?;
    platform
        .run(&[&format!(
            r#"UPDATE "DataReconciliation"
               SET "targetMeasure" = 'Distinct Count', "sourceDataAssetId" = '{refunds}',
                   "tolerance" = 5, "intervalInMinutes" = 60
               WHERE "_id" = '{id}'"#
        )])
        .await?;
    let again = platform.ask(&ada, &path, json!({})).await?;
    assert_eq!(again["targetDataCheckId"], synced["targetDataCheckId"]);
    assert_eq!(again["monitorId"], synced["monitorId"]);
    let made = platform.chosen_in_monitor(monitor, policy).await?;
    assert_eq!(made["name"], "Orders match has drifted");
    let steps = platform.steps_of(monitor).await?;
    let window = "/value/monitorStepsInstanceArray/0/value/metricMonitor/rollingTime";
    assert_eq!(steps.pointer(window), Some(&json!("Past 2 Hours")));
    assert_ne!(again["sourceDataCheckId"], synced["sourceDataCheckId"]);
    assert_eq!(
        check(&platform, &again["targetDataCheckId"]).await?["checkType"],
        "Distinct Count"
    );
    // The old source check is gone.
    assert_eq!(
        check(&platform, &synced["sourceDataCheckId"]).await?,
        Value::Null
    );
    assert_eq!(
        check(&platform, &again["sourceDataCheckId"]).await?["table"],
        refunds.to_string()
    );
    Ok(())
}

#[tokio::test]
async fn a_reconciliations_sync_is_refused_in_nodes_words() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectOwner").await?;
    let orders = table(&platform, "orders").await?;
    let warehouse = table(&platform, "warehouse_orders").await?;
    let no_source =
        reconciliation(&platform, "No source", "NULL", &format!("'{warehouse}'")).await?;
    let unseeded = reconciliation(
        &platform,
        "Unseeded",
        &format!("'{orders}'"),
        &format!("'{warehouse}'"),
    )
    .await?;
    for (path, why) in [
        (
            format!("/reconciliations/{}/sync", Uuid::new_v4()),
            "Reconciliation not found.",
        ),
        ("/reconciliations/nope/sync".to_string(), "Not found."),
        (
            format!("/reconciliations/{no_source}/sync"),
            "The reconciliation's source needs a table.",
        ),
        (
            format!("/reconciliations/{unseeded}/sync"),
            "This project is missing an operational or offline monitor status, or an incident or alert severity. Add them in Settings, then save the reconciliation again.",
        ),
    ] {
        let (status, answer) = platform.post(&ada, &path, json!({})).await?;
        assert_eq!(
            (status, answer),
            (StatusCode::BAD_REQUEST, refused(why)),
            "{path}"
        );
    }
    // Reading Data Observability is not enough to set up a reconciliation's checks.
    let viewer = platform.member("Viewer").await?;
    let (status, _) = platform
        .post(
            &viewer,
            &format!("/reconciliations/{unseeded}/sync"),
            json!({}),
        )
        .await?;
    assert_ne!(status, StatusCode::OK);
    Ok(())
}
