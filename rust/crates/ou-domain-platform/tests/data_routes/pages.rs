//! The Overview, the Issues page, the checks' Status and how well Data Observability works.

use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

/// What the project watches: a database, a late table and a fresh one, a check whose alert is
/// open, a failed pipeline and a late data product.
struct Watched {
    store: Uuid,
    late: Uuid,
    check: Uuid,
    alert: Uuid,
    pipeline: Uuid,
    ada: Uuid,
}

async fn watched(platform: &Platform, alert_is_private: bool) -> TestResult<Watched> {
    let of = Watched {
        store: Uuid::new_v4(),
        late: Uuid::new_v4(),
        check: Uuid::new_v4(),
        alert: Uuid::new_v4(),
        pipeline: Uuid::new_v4(),
        ada: Uuid::new_v4(),
    };
    let (fresh, monitor, status, severity) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let (open, resolved) = (Uuid::new_v4(), Uuid::new_v4());
    let Watched {
        store,
        late,
        check,
        alert,
        pipeline,
        ada,
    } = &of;
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "connectionString", "tableHealthStatus", "tableHealthMessage")
                   VALUES ('{store}', 1, '{{project}}', 'Shop', 'manual:1', 'PostgreSQL', 'kept',
                           'Failed', 'password authentication failed')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "dataStoreName", "assetKey",
                                            "name", "lastChangedAt", "updateIntervalInSeconds", "lateAt", "unreadSince",
                                            "sizeInBytes", "isDropped")
                   VALUES ('{late}', 1, '{{project}}', '{store}', 'Shop', 'public.orders', 'orders',
                           now() - interval '5 hours', 3600, now() - interval '3 hours', NULL, 10, false),
                          ('{fresh}', 1, '{{project}}', '{store}', 'Shop', 'public.refunds', 'refunds',
                           now(), 3600, now() + interval '2 hours', now() - interval '100 days', 500, false),
                          ('{}', 1, '{{project}}', '{store}', 'Shop', 'public.gone', 'gone',
                           now(), 3600, now() - interval '2 hours', NULL, 1, true)"#,
                Uuid::new_v4()
            ),
            &format!(
                r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
                   VALUES ('{status}', 1, '{{project}}', 'Operational', 'operational', '#00ff00', 1)"##
            ),
            &format!(
                r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                                          "currentMonitorStatusId")
                   VALUES ('{monitor}', 1, '{{project}}', 'Orders not null', '{monitor}', 'Metrics', '{status}')"#
            ),
            &format!(
                r##"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                                              "isCreatedState", "isAcknowledgedState", "isResolvedState")
                   VALUES ('{open}', 1, '{{project}}', 'Identified', '#ff0000', 1, true, false, false),
                          ('{resolved}', 1, '{{project}}', 'Resolved', '#00ff00', 3, false, false, true)"##
            ),
            &format!(
                r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{severity}', 1, '{{project}}', 'Critical', 'critical', '#ff0000', 1)"##
            ),
            &format!(
                r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumberWithPrefix",
                                        "currentAlertStateId", "alertSeverityId", "monitorId", "isPrivate")
                   VALUES ('{alert}', 1, '{{project}}', 'Orders have no customer', 'ALT-7', '{open}',
                           '{severity}', '{monitor}', {alert_is_private})"#
            ),
            &format!(
                r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataStoreId", "dataAssetId", "name",
                                            "checkType", "monitorId", "lastRunAt", "lastRunStatus", "lastRunMessage")
                   VALUES ('{check}', 1, '{{project}}', '{store}', '{late}', 'orders_not_null', 'Null Count',
                           '{monitor}', '2026-12-17T10:00:00Z', 'Succeeded', NULL),
                          ('{}', 1, '{{project}}', '{store}', '{late}', 'row_count', 'Row Count',
                           NULL, '2026-12-17T10:00:00Z', 'Failed', 'statement timeout')"#,
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "DataPipeline" ("_id", "version", "projectId", "jobNamespace", "jobName", "pipelineKey",
                                               "lastRunState", "lastRunStartedAt", "lastErrorMessage")
                   VALUES ('{pipeline}', 1, '{{project}}', 'airflow', 'load_orders', 'airflow/load_orders',
                           'FAIL', now() - interval '1 hour', 'relation does not exist')"#
            ),
            r#"INSERT INTO "DataProduct" ("version", "projectId", "name", "status", "statusChangedAt")
               VALUES (1, '{project}', 'Revenue', 'Late', '2026-12-17T09:00:00Z')"#,
            &format!(
                r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
                   VALUES ('{ada}', 1, 'ada@example.com', 'Ada', 'ada')"#
            ),
            &format!(
                r#"INSERT INTO "DataAssetOwnerUser" ("version", "projectId", "userId", "dataAssetId")
                   VALUES (1, '{{project}}', '{ada}', '{late}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAlert" ("version", "projectId", "alertId", "dataAssetId", "dataStoreId")
                   VALUES (1, '{{project}}', '{alert}', '{late}', '{store}')"#
            ),
            &format!(
                r##"INSERT INTO "DataAssetFeed" ("version", "projectId", "dataAssetId", "feedInfoInMarkdown",
                                                 "dataAssetFeedEventType", "displayColor", "postedAt")
                   VALUES (1, '{{project}}', '{late}', 'Column **status** was added.', 'ColumnAdded', '#3b82f6',
                           now() - interval '1 day'),
                          (1, '{{project}}', '{late}', 'An owner was added.', 'OwnerUserAdded', '#3b82f6', now())"##
            ),
        ])
        .await?;
    Ok(of)
}

fn kinds(items: &Value) -> Vec<&str> {
    items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["kind"].as_str())
        .collect()
}

#[tokio::test]
async fn the_overview_says_what_needs_someone_and_how_much_there_is() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectMember").await?;
    let of = watched(&platform, false).await?;
    let overview = platform.ask(&ada, "/overview", json!({})).await?;
    assert_eq!(overview["storeCount"], 1);
    assert_eq!(overview["failingStoreCount"], 1);
    assert_eq!(overview["assetCount"], 2);
    assert_eq!(overview["droppedAssetCount"], 1);
    assert_eq!(overview["lateAssetCount"], 1);
    assert_eq!(overview["unusedAssetCount"], 1);
    assert_eq!(overview["unusedSizeInBytes"], 500);
    assert_eq!(overview["schemaChangeCount"], 1);
    assert_eq!(overview["recentChanges"][0]["assetKey"], "public.orders");
    assert_eq!(overview["recentChanges"][0]["eventType"], "ColumnAdded");
    assert_eq!(
        overview["lateAssets"][0]["dataAssetId"],
        of.late.to_string()
    );
    assert_eq!(
        kinds(&overview["attention"]),
        vec![
            "Collection Failed",
            "Pipeline Failed",
            "Check Failing",
            "Data Product Late",
            "Table Late",
            "Check Could Not Run",
        ]
    );
    assert_eq!(overview["attentionCount"], 6);
    assert_eq!(overview["failingCheckCount"], 1);
    // The check's alert, and the one recorded about the late table.
    let alert = json!({
        "alertId": of.alert.to_string(), "number": "ALT-7", "title": "Orders have no customer"
    });
    assert_eq!(overview["attention"][2]["alert"], alert);
    assert_eq!(overview["attention"][2]["where"], "public.orders");
    assert_eq!(overview["attention"][4]["alert"], alert);
    assert_eq!(overview["attention"][5]["message"], "statement timeout");
    assert_eq!(
        overview["setup"],
        json!({
            "storeCount": 1, "storesWithAlertsCount": 0,
            "firstStoreWithoutAlertsId": of.store.to_string(), "checkCount": 2, "pipelineCount": 1,
            "tableOwnerCount": 1, "ownerRuleCount": 0
        })
    );
    // As the Status column reads it.
    let health = platform
        .ask(
            &ada,
            "/checks/health",
            json!({ "dataCheckIds": [of.check, "x", Uuid::new_v4()] }),
        )
        .await?;
    assert_eq!(
        health,
        json!({ "checks": { of.check.to_string(): { "health": "Failing", "alert": alert } } })
    );
    let (status, answer) = platform.post(&ada, "/checks/health", json!({})).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("Name the checks: dataCheckIds.")
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_private_alert_is_told_of_to_those_who_may_see_it_alone() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let member = platform.member("ProjectMember").await?;
    let owner = platform.member("ProjectOwner").await?;
    let of = watched(&platform, true).await?;
    let ids = json!({ "dataCheckIds": [of.check] });
    let seen = platform.ask(&owner, "/checks/health", ids.clone()).await?;
    assert_eq!(seen["checks"][of.check.to_string()]["health"], "Failing");
    let unseen = platform.ask(&member, "/checks/health", ids).await?;
    assert_eq!(
        unseen["checks"][of.check.to_string()],
        json!({ "health": "Passing", "alert": null })
    );
    let overview = platform.ask(&member, "/overview", json!({})).await?;
    assert!(
        !overview.to_string().contains("Orders have no customer"),
        "{overview}"
    );
    Ok(())
}

#[tokio::test]
async fn issues_are_filtered_and_paged() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectAdmin").await?;
    let of = watched(&platform, false).await?;
    let all = platform.ask(&ada, "/issues", json!({})).await?;
    assert_eq!(
        (&all["count"], &all["totalCount"], &all["limit"]),
        (&json!(6), &json!(6), &json!(25))
    );
    assert_eq!(
        all["owners"],
        json!([{ "key": format!("user:{}", of.ada), "kind": "user", "id": of.ada.to_string(), "name": "Ada" }])
    );
    let of_kinds = |body: Value| {
        let (platform, ada) = (&platform, &ada);
        async move {
            let page = platform.ask(ada, "/issues", body).await?;
            TestResult::Ok(
                kinds(&page["items"])
                    .into_iter()
                    .map(str::to_string)
                    .collect::<Vec<_>>(),
            )
        }
    };
    assert_eq!(
        of_kinds(json!({ "kinds": ["Table Late", "Pipeline Failed"] })).await?,
        vec!["Pipeline Failed", "Table Late"]
    );
    // The table is Ada's, and so are its checks.
    assert_eq!(
        of_kinds(json!({ "owner": format!("user:{}", of.ada) })).await?,
        vec!["Check Failing", "Table Late", "Check Could Not Run"]
    );
    assert_eq!(
        of_kinds(json!({ "owner": "none" })).await?,
        vec!["Pipeline Failed", "Data Product Late"]
    );
    assert_eq!(
        of_kinds(json!({ "dataStoreId": of.store.to_string() })).await?,
        vec![
            "Collection Failed",
            "Check Failing",
            "Table Late",
            "Check Could Not Run"
        ]
    );
    assert_eq!(
        of_kinds(json!({ "alert": "open" })).await?,
        vec!["Check Failing", "Table Late"]
    );
    assert_eq!(
        of_kinds(json!({ "skip": 1, "limit": 2 })).await?,
        vec!["Pipeline Failed", "Check Failing"]
    );
    let (status, answer) = platform
        .post(&ada, "/issues", json!({ "kinds": "Table Late" }))
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("Name the kinds as a list.")
        )
    );
    Ok(())
}

#[tokio::test]
async fn quality_is_measured_of_the_projects_own_alerts() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("Viewer").await?;
    let of = watched(&platform, false).await?;
    platform
        .run(&[
            &format!(
                r#"UPDATE "DataAlert" SET "feedback" = 'Useful', "detectedAfterInSeconds" = 120
                   WHERE "alertId" = '{}'"#,
                of.alert
            ),
            &format!(
                r#"INSERT INTO "DataIssueReport" ("version", "projectId", "dataAssetId", "note", "wasCaughtFirst")
                   VALUES (1, '{{project}}', '{}', 'Numbers are off', true)"#,
                of.late
            ),
            r#"UPDATE "DataAsset" SET "lastCollectedAt" = now() WHERE "assetKey" = 'public.orders'"#,
        ])
        .await?;
    assert_eq!(
        platform.ask(&ada, "/quality", json!({})).await?,
        json!({
            "windowInDays": 30, "issueCount": 1, "usefulIssuesPerWeek": 0.2, "precisionPercent": 100,
            "coveragePercent": 50, "caughtFirstPercent": 100, "medianTimeToDetectInSeconds": 120,
            "causeFoundPercent": null
        })
    );
    Ok(())
}
