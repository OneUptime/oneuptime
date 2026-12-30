//! What needs someone in Data Observability is decided in one place: the Overview, the Issues page,
//! Home and the numbers beside the menu entries tell a person the same of the same records.
//! [`Platform::told`] asks all of them, and fails where two say something else.

use crate::common::TestResult;
use crate::support::{Limit, Platform};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

/// What is told, a line each: its kind and its name.
fn lines(told: &[Value]) -> Vec<String> {
    let text = |value: &Value| value.as_str().unwrap_or("-").to_string();
    told.iter()
        .map(|item| format!("{}: {}", text(&item["kind"]), text(&item["name"])))
        .collect()
}

/// Gives a project the records of a shop, as the server keeps them. `Shop` is its database with the
/// label, `Ledger` one without; of each there is what needs someone, and beside it all that only
/// looks as if it did.
async fn stock(
    platform: &Platform,
    project: &str,
    label: Option<Uuid>,
    now: DateTime<Utc>,
) -> TestResult {
    let ago = |hours: i64| (now - Duration::hours(hours)).to_rfc3339();
    let (just_now, hour, hours, in_an_hour) = (ago(0), ago(1), ago(3), ago(-1));
    // A pipeline not seen for a month is retired.
    let month = ago(31 * 24);
    let [shop, ledger, orders, entries] = [(); 4].map(|()| Uuid::new_v4());
    let [status, severity, open, resolved] = [(); 4].map(|()| Uuid::new_v4());
    let reasons = json!([
        { "kind": "Check Failing", "dataAssetId": entries, "table": "ledger.entries",
          "database": "Ledger", "check": "entries_balance" },
        { "kind": "Table Late", "dataAssetId": orders, "table": "shop.orders", "lateBySeconds": 7_200 },
        { "kind": "Something Else", "dataAssetId": orders, "table": "shop.orders" },
    ]);
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "connectionString", "watchedPaths", "tableHealthStatus",
                                            "tableHealthMessage", "tableHealthCollectedAt",
                                            "tableHealthAttemptedAt", "isTableHealthEnabled", "isArchived")
                   SELECT store.id::uuid, 1, '{project}', store.name, store.name, store.kind, store.connection,
                          store.paths, store.status, 'timed out', '{hours}', '{hour}', store.watched, store.archived
                   FROM (VALUES
                     ('{shop}', 'Shop', 'PostgreSQL', 'kept', NULL, 'Failed', true, false),
                     ('{ledger}', 'Ledger', 'PostgreSQL', 'kept', NULL, 'Failed', true, false),
                     ('{}', 'Exports', 'AWS S3 Bucket', 'kept', 'daily/', 'Failed', true, false),
                     ('{}', 'Collected', 'PostgreSQL', 'kept', NULL, 'Collected', true, false),
                     ('{}', 'Archived', 'PostgreSQL', 'kept', NULL, 'Failed', true, true),
                     ('{}', 'Not watched', 'PostgreSQL', 'kept', NULL, 'Failed', false, false),
                     ('{}', 'No way in', 'PostgreSQL', NULL, NULL, 'Failed', true, false),
                     ('{}', 'No paths any more', 'AWS S3 Bucket', 'kept', NULL, 'Failed', true, false)
                   ) AS store(id, name, kind, connection, paths, status, watched, archived)"#,
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4(),
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "dataStoreName",
                                            "assetKey", "name", "lastChangedAt", "updateIntervalInSeconds",
                                            "lateAt", "isDropped")
                   VALUES ('{orders}', 1, '{project}', '{shop}', 'Shop', 'shop.orders', 'orders', '{hours}', 3600,
                           '{hour}', false),
                          (gen_random_uuid(), 1, '{project}', '{shop}', 'Shop', 'shop.returns', 'returns', '{hours}',
                           3600, '{hour}', false),
                          (gen_random_uuid(), 1, '{project}', '{shop}', 'Shop', 'shop.on_time', 'on_time', '{hour}',
                           3600, '{in_an_hour}', false),
                          (gen_random_uuid(), 1, '{project}', '{shop}', 'Shop', 'shop.dropped', 'dropped', '{hours}',
                           3600, '{hour}', true),
                          ('{entries}', 1, '{project}', '{ledger}', 'Ledger', 'ledger.entries', 'entries', '{hours}',
                           3600, '{hour}', false)"#
            ),
            &format!(
                r#"INSERT INTO "DataPipeline" ("version", "projectId", "jobNamespace", "jobName", "pipelineKey",
                                               "lastRunState", "lastRunStartedAt", "lateAt", "circuitBreakerStoppedAt",
                                               "circuitBreakerReasons", "lastErrorMessage")
                   SELECT 1, '{project}', 'airflow', job.name, 'airflow/' || job.name, job.state,
                          job.started::timestamptz, job.late::timestamptz, job.stopped::timestamptz,
                          job.reasons::jsonb, 'relation does not exist'
                   FROM (VALUES
                     ('load_orders', 'FAIL', '{hour}', NULL, NULL, NULL),
                     ('load_returns', 'FAIL', '{hours}', '{hour}', '{hour}', '{reasons}'),
                     ('load_entries', 'COMPLETE', '{hours}', '{hour}', NULL, NULL),
                     ('on_time', 'COMPLETE', '{just_now}', '{in_an_hour}', NULL, NULL),
                     ('retired_failed', 'FAIL', '{month}', NULL, NULL, NULL),
                     ('retired_late', 'COMPLETE', '{month}', '{month}', NULL, NULL),
                     ('retired_stopped', 'FAIL', '{month}', NULL, '{month}', NULL)
                   ) AS job(name, state, started, late, stopped, reasons)"#
            ),
            &format!(
                r#"INSERT INTO "DataProduct" ("version", "projectId", "name", "status", "statusChangedAt")
                   VALUES (1, '{project}', 'Revenue', 'Late', '{hours}'),
                          (1, '{project}', 'Churn', 'On Time', '{hours}')"#
            ),
            &format!(
                r#"INSERT INTO "DataReconciliation" ("version", "projectId", "name", "sourceMeasure", "targetMeasure",
                                                     "tolerance", "toleranceType", "status", "statusMessage",
                                                     "statusChangedAt")
                   VALUES (1, '{project}', 'Orders and ledger', '{{}}', '{{}}', 1, 'Percent', 'Drifted', 'off by 5%',
                           '{hours}'),
                          (1, '{project}', 'Returns and ledger', '{{}}', '{{}}', 1, 'Percent', 'Failed', 'timed out',
                           '{hours}'),
                          (1, '{project}', 'Users and CRM', '{{}}', '{{}}', 1, 'Percent', 'In Step', NULL,
                           '{hours}')"#
            ),
            &format!(
                r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
                    VALUES ('{status}', 1, '{project}', 'Operational', 'operational', '#00ff00', 1)"##
            ),
            &format!(
                r##"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                                              "isCreatedState", "isAcknowledgedState", "isResolvedState")
                    VALUES ('{open}', 1, '{project}', 'Identified', '#ff0000', 1, true, false, false),
                           ('{resolved}', 1, '{project}', 'Resolved', '#00ff00', 3, false, false, true)"##
            ),
            &format!(
                r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                    VALUES ('{severity}', 1, '{project}', 'Critical', 'critical', '#ff0000', 1)"##
            ),
            // The checks that alert, each through a monitor of its name, and the alert of each.
            &format!(
                r#"INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType",
                                          "currentMonitorStatusId")
                   SELECT 1, '{project}', checked.name, checked.name || '-{project}', 'Metrics', '{status}'
                   FROM unnest(ARRAY['orders_not_null', 'orders_passing', 'orders_off', 'orders_salary',
                                     'orders_timed_out', 'orders_compared', 'entries_balance',
                                     'entries_salary']) AS checked(name)"#
            ),
            &format!(
                r#"INSERT INTO "Alert" ("version", "projectId", "title", "currentAlertStateId", "alertSeverityId",
                                        "monitorId", "isPrivate")
                   SELECT 1, '{project}', 'Look at ' || monitor."name",
                          CASE WHEN monitor."name" = 'orders_passing' THEN '{resolved}'::uuid ELSE '{open}'::uuid END,
                          '{severity}', monitor."_id",
                          monitor."name" IN ('orders_salary', 'orders_timed_out', 'entries_salary')
                   FROM "Monitor" monitor WHERE monitor."projectId" = '{project}'"#
            ),
            &format!(
                r#"INSERT INTO "DataCheck" ("version", "projectId", "dataStoreId", "dataAssetId", "name", "checkType",
                                            "monitorId", "lastRunAt", "lastRunStatus", "isEnabled",
                                            "dataReconciliationId")
                   SELECT 1, '{project}', asset."dataStoreId", asset."_id", checked.name, 'Row Count', monitor."_id",
                          '{hour}', checked.status, checked.name <> 'orders_off', compared."_id"
                   FROM (VALUES
                     ('orders_not_null', 'shop.orders', 'Ran'),
                     ('orders_row_count', 'shop.orders', 'Failed'),
                     ('orders_known', 'shop.orders', 'Failed'),
                     ('orders_passing', 'shop.orders', 'Ran'),
                     ('orders_off', 'shop.orders', 'Ran'),
                     ('orders_salary', 'shop.orders', 'Ran'),
                     ('orders_timed_out', 'shop.orders', 'Failed'),
                     ('orders_compared', 'shop.orders', 'Ran'),
                     ('entries_balance', 'ledger.entries', 'Ran'),
                     ('entries_salary', 'ledger.entries', 'Ran')
                   ) AS checked(name, of_table, status)
                   JOIN "DataAsset" asset
                     ON asset."assetKey" = checked.of_table AND asset."projectId" = '{project}'
                   LEFT JOIN "Monitor" monitor
                     ON monitor."name" = checked.name AND monitor."projectId" = '{project}'
                   LEFT JOIN "DataReconciliation" compared
                     ON checked.name = 'orders_compared' AND compared."name" = 'Orders and ledger'
                        AND compared."projectId" = '{project}'"#
            ),
        ])
        .await?;
    if let Some(label) = label {
        platform
            .run(&[&format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ('{shop}', '{label}')"#
            )])
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn everyone_is_told_the_same_wherever_they_look() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let now = Utc::now();
    let label = platform.label().await?;
    stock(&platform, platform.project, Some(label), now).await?;
    // Another project has the same records.
    let other = Uuid::new_v4().to_string();
    platform
        .run(&[&format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{other}', 1, 'Other', 'other')"#
        )])
        .await?;
    stock(&platform, &other, None, now).await?;
    platform.refresh_checks().await?;

    let owner = platform.member("ProjectOwner").await?;
    let viewer = async |limit| {
        platform
            .limited_member(&[("DataObservabilityViewer", limit)])
            .await
    };
    let (by_label, _) = viewer(Limit::Label(label)).await?;
    let (by_what_they_own, user) = viewer(Limit::Owned).await?;
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataAssetOwnerUser" ("version", "projectId", "userId", "dataAssetId")
                   SELECT 1, "projectId", '{user}', "_id" FROM "DataAsset"
                   WHERE "projectId" = '{{project}}' AND "dataStoreName" = 'Shop'"#
            ),
            &format!(
                r#"INSERT INTO "DataPipelineOwnerUser" ("version", "projectId", "userId", "dataPipelineId")
                   SELECT 1, "projectId", '{user}', "_id" FROM "DataPipeline"
                   WHERE "projectId" = '{{project}}' AND "jobName" IN ('load_orders', 'load_returns')"#
            ),
        ])
        .await?;

    // Somebody looks into one late table and one check, for everybody.
    let of_everything = platform.told(&owner).await?;
    let known: Vec<&Value> = of_everything
        .iter()
        .filter(|item| item["name"] == "shop.returns" || item["name"] == "orders_known")
        .map(|item| &item["id"])
        .collect();
    assert_eq!(known.len(), 2);
    platform
        .ask(&owner, "/issues/dismiss", json!({ "issueIds": known }))
        .await?;

    // The owner of the project may see private alerts: three of the checks fail by one.
    let told = platform.told(&owner).await?;
    assert_eq!(
        lines(&told),
        [
            "Collection Failed: Exports",
            "Collection Failed: Ledger",
            "Collection Failed: Shop",
            "Pipeline Failed: load_orders",
            "Pipeline Stopped: load_returns",
            "Check Failing: entries_balance",
            "Check Failing: entries_salary",
            "Check Failing: orders_not_null",
            "Check Failing: orders_salary",
            "Check Failing: orders_timed_out",
            "Reconciliation Drifted: Orders and ledger",
            "Data Product Late: Revenue",
            "Table Late: ledger.entries",
            "Table Late: shop.orders",
            "Pipeline Late: load_entries",
            "Check Could Not Run: orders_row_count",
            "Reconciliation Could Not Run: Returns and ledger",
        ]
    );
    assert_eq!(told.len() + known.len(), of_everything.len());
    let stopped = "The check entries_balance is failing on ledger.entries (Ledger). 1 more reason.";
    assert_eq!(told[4]["message"], stopped);

    // A label is on the databases: whoever is held to one is told of the tables of those and of
    // their checks, and of every pipeline, for a pipeline has none.
    let of_the_shop = [
        "Collection Failed: Shop",
        "Pipeline Failed: load_orders",
        "Pipeline Stopped: load_returns",
        "Check Failing: orders_not_null",
        "Reconciliation Drifted: Orders and ledger",
        "Data Product Late: Revenue",
        "Table Late: shop.orders",
        "Pipeline Late: load_entries",
        "Check Could Not Run: orders_row_count",
        "Check Could Not Run: orders_timed_out",
        "Reconciliation Could Not Run: Returns and ledger",
    ];
    let told = platform.told(&by_label).await?;
    assert_eq!(lines(&told), of_the_shop);
    // It names no table that they may not read.
    let stopped = "shop.orders is late by 2\u{a0}hours.";
    assert_eq!(told[2]["message"], stopped);

    // Who is held to what they own is told of their own pipelines.
    let told = platform.told(&by_what_they_own).await?;
    let mut of_theirs = of_the_shop.to_vec();
    of_theirs.retain(|line| *line != "Pipeline Late: load_entries");
    assert_eq!(lines(&told), of_theirs);
    assert_eq!(told[2]["message"], stopped);
    Ok(())
}

/// Each says for how long a thing has been late, in seconds, so none tells of it before the first of
/// them has passed.
#[tokio::test]
async fn what_is_late_is_told_of_once_it_is_late_by_a_second() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectOwner").await?;
    let due = DateTime::from_timestamp_millis(Utc::now().timestamp_millis()).ok_or("a time")?;
    let (at, store) = (due.to_rfc3339(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store}', 1, '{{project}}', 'Shop', 'manual:1', 'PostgreSQL')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("version", "projectId", "dataStoreId", "assetKey", "name", "lateAt")
                   VALUES (1, '{{project}}', '{store}', 'shop.orders', 'orders', '{at}')"#
            ),
            &format!(
                r#"INSERT INTO "DataPipeline" ("version", "projectId", "jobNamespace", "jobName", "pipelineKey",
                                               "lastRunState", "lastRunStartedAt", "lateAt")
                   VALUES (1, '{{project}}', 'airflow', 'load_orders', 'airflow/load_orders', 'COMPLETE',
                           '{at}'::timestamptz - interval '2 hours', '{at}')"#
            ),
        ])
        .await?;
    for (milliseconds, count) in [(-1, 0), (0, 0), (999, 0), (1_000, 2)] {
        let now = due + Duration::milliseconds(milliseconds);
        platform.state.config.set_now(Some(now));
        let told = platform.told(&ada).await?;
        assert_eq!(told.len(), count, "{milliseconds} ms after it was due");
    }
    Ok(())
}
