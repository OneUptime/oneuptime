//! A BI tool's routes: Read Now, which reads the tool's dashboards over the server's way out to
//! it and keeps them as it says, and the monitor on a Power BI tool's failed refreshes. The tool
//! is a fake one answering as each tool's API does; what is checked is what each leaves behind.

use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::data_observability::bi::connectors::POWER_BI_NOT_READ;
use ou_domain_platform::data_observability::bi::sync::sync_all_bi_connections;
use ou_domain_platform::state::PlatformConfig;
use ou_security_connectors::testing::{answer, path_of, FakeApi};
use ou_security_connectors::HttpRequest;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// A Metabase that knows one database, its `public.orders`, and two dashboards: Revenue on the
/// orders, Refunds on a table no store has.
fn metabase() -> Arc<FakeApi> {
    FakeApi::new(|request: &HttpRequest, _| {
        let body = match (request.method.as_str(), path_of(request).as_str()) {
            ("GET", "/api/database") => json!([{
                "id": 1, "name": "Orders", "engine": "postgres", "details": { "dbname": "orders" },
            }]),
            ("GET", "/api/table") => {
                json!([{ "id": 10, "name": "orders", "schema": "public", "db_id": 1 }])
            }
            ("GET", "/api/collection") => json!([]),
            ("GET", "/api/dashboard/") => json!([{ "id": 42 }, { "id": 43 }]),
            ("GET", "/api/dashboard/42") => json!({
                "id": 42, "name": "Revenue", "dashcards": [{ "card": { "table_id": 10 } }],
            }),
            ("GET", "/api/dashboard/43") => json!({
                "id": 43, "name": "Refunds", "collection_id": 5,
                "dashcards": [{ "card": { "dataset_query": {
                    "database": 1, "native": { "query": "select * from public.refunds" },
                } } }],
            }),
            _ => return Ok(answer(404, &json!({ "message": "no such page" }))),
        };
        Ok(answer(200, &body))
    })
}

/// The project's PostgreSQL store, its `public.orders`, and a tool of `tool` with `credentials`.
async fn seed(platform: &Platform, tool: &str, credentials: Value) -> TestResult<(Uuid, Uuid)> {
    let (store, orders, connection) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "tableHealthTarget")
                   VALUES ('{store}', 1, '{{project}}', 'Shop', 'manual:{store}', 'PostgreSQL',
                           '{{"databaseName": "orders"}}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "dataStoreName", "assetKey",
                                            "schemaName", "name", "assetKind", "isDropped")
                   VALUES ('{orders}', 1, '{{project}}', '{store}', 'Shop', 'public.orders', 'public', 'orders',
                           'Table', false)"#
            ),
            &format!(
                r#"INSERT INTO "DataBiConnection" ("_id", "version", "projectId", "name", "tool", "baseUrl",
                                                   "credentials", "isEnabled")
                   VALUES ('{connection}', 1, '{{project}}', '{tool} {connection}', '{tool}',
                           'https://bi.acme.com', '{}', true)"#,
                credentials.to_string().replace('\'', "''")
            ),
        ])
        .await?;
    Ok((connection, orders))
}

/// A dashboard the tool's last read kept.
async fn kept_dashboard(
    platform: &Platform,
    connection: Uuid,
    external_id: &str,
    name: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataDashboard" ("_id", "version", "projectId", "dataBiConnectionId", "tool",
                                            "externalId", "name", "folder", "tableCount")
               VALUES ('{id}', 1, '{{project}}', '{connection}', 'Metabase', '{external_id}', '{name}',
                       'Kept folder', 0)"#
        )])
        .await?;
    Ok(id)
}

#[tokio::test]
async fn read_now_keeps_a_tools_dashboards_as_it_says() -> TestResult {
    let api = metabase();
    let Some(platform) = Platform::start_reading_bi_tools(api.clone()).await? else {
        return Ok(());
    };
    let (connection, orders) =
        seed(&platform, "Metabase", json!({ "apiKey": "mb_secret" })).await?;
    let revenue = kept_dashboard(&platform, connection, "42", "Old name").await?;
    let gone = kept_dashboard(&platform, connection, "99", "Gone").await?;
    let admin = platform.member("ProjectAdmin").await?;

    let answer = platform
        .ask(
            &admin,
            &format!("/bi-connections/{connection}/sync"),
            json!({}),
        )
        .await?;
    assert_eq!(
        answer,
        json!({ "dashboardCount": 2, "matchedTableCount": 1, "error": null })
    );
    // The tool was asked with its own key, over the way out the server holds.
    assert!(api
        .requests()
        .iter()
        .all(|request| request.header_value("x-api-key") == Some("mb_secret")));

    let dashboards = platform
        .read(&format!(
            r#"SELECT "externalId", "name", "url", "folder", "tableCount", "tool",
                      "deletedAt" IS NOT NULL AS "isDeleted", "upstream"
               FROM "DataDashboard" WHERE "dataBiConnectionId" = '{connection}'
               ORDER BY "externalId""#
        ))
        .await?;
    let postgres = json!({
        "type": "PostgreSQL", "engine": "postgresql", "server": null, "database": "orders",
        "location": null,
    });
    assert_eq!(
        dashboards,
        [
            // Updated: what the tool did not say - its folder - stays as it was.
            json!({
                "externalId": "42", "name": "Revenue", "url": "https://bi.acme.com/dashboard/42",
                "folder": "Kept folder", "tableCount": 1, "tool": "Metabase", "isDeleted": false,
                "upstream": { "datasets": [], "sources": [postgres] },
            }),
            // Made: on a table no store has, so on none.
            json!({
                "externalId": "43", "name": "Refunds", "url": "https://bi.acme.com/dashboard/43",
                "folder": null, "tableCount": 0, "tool": "Metabase", "isDeleted": false,
                "upstream": { "datasets": [], "sources": [postgres] },
            }),
        ]
    );
    // Gone from the tool, gone here.
    assert_eq!(
        platform
            .read(&format!(
                r#"SELECT "_id" FROM "DataDashboard" WHERE "_id" = '{gone}' AND "deletedAt" IS NULL"#
            ))
            .await?,
        Vec::<Value>::new()
    );
    // Revenue reads the orders, and only Revenue does.
    assert_eq!(
        platform
            .read(r#"SELECT "dataDashboardId", "dataAssetId" FROM "DataDashboardDataAsset""#)
            .await?,
        [json!({ "dataDashboardId": revenue, "dataAssetId": orders })]
    );
    let tool = platform
        .read(&format!(
            r#"SELECT "lastSyncError", "lastSyncWarning", "dashboardCount", "matchedTableCount",
                      "lastSyncedAt" IS NOT NULL AS "wasRead", "readState",
                      "lineageSummary"->'dashboardCount' AS "summaryDashboards"
               FROM "DataBiConnection" WHERE "_id" = '{connection}'"#
        ))
        .await?;
    assert_eq!(
        tool,
        [json!({
            "lastSyncError": "", "lastSyncWarning": "", "dashboardCount": 2,
            "matchedTableCount": 1, "wasRead": true, "readState": null, "summaryDashboards": 2,
        })]
    );
    Ok(())
}

#[tokio::test]
async fn a_read_that_fails_keeps_the_dashboards_and_says_why_without_the_credentials() -> TestResult
{
    let api = FakeApi::new(|_, _| {
        Ok(answer(
            401,
            &json!({ "message": "bad secret s3cr3t-value" }),
        ))
    });
    let Some(platform) = Platform::start_reading_bi_tools(api).await? else {
        return Ok(());
    };
    let (looker, _) = seed(
        &platform,
        "Looker",
        json!({ "clientId": "id", "clientSecret": "s3cr3t-value" }),
    )
    .await?;
    kept_dashboard(&platform, looker, "1", "Board").await?;
    let admin = platform.member("ProjectAdmin").await?;
    let answer = platform
        .ask(&admin, &format!("/bi-connections/{looker}/sync"), json!({}))
        .await?;
    assert_eq!(
        answer,
        json!({
            "dashboardCount": 0, "matchedTableCount": 0,
            "error": "Looker answered 401: bad secret ****",
        })
    );
    let read = |id: Uuid| {
        format!(
            r#"SELECT "lastSyncError", "lastSyncedAt" IS NOT NULL AS "wasRead", "readState",
                      (SELECT count(*) FROM "DataDashboard" d
                       WHERE d."dataBiConnectionId" = c."_id" AND d."deletedAt" IS NULL) AS "dashboards"
               FROM "DataBiConnection" c WHERE "_id" = '{id}'"#
        )
    };
    assert_eq!(
        platform.read(&read(looker)).await?,
        [json!({
            "lastSyncError": "Looker answered 401: bad secret ****", "wasRead": true,
            "readState": null, "dashboards": 1,
        })]
    );

    // Power BI is not read here: its read says so, and what the last one kept stays.
    let (power_bi, _) = seed(&platform, "Power BI", json!({ "tenantId": "t" })).await?;
    platform
        .run(&[&format!(
            r#"UPDATE "DataBiConnection" SET "readState" = '{{"powerBi": {{"version": 3}}}}'
               WHERE "_id" = '{power_bi}'"#
        )])
        .await?;
    kept_dashboard(&platform, power_bi, "report-1", "Budget").await?;
    let answer = platform
        .ask(
            &admin,
            &format!("/bi-connections/{power_bi}/sync"),
            json!({}),
        )
        .await?;
    assert_eq!(answer["error"], json!(POWER_BI_NOT_READ));
    assert_eq!(
        platform.read(&read(power_bi)).await?,
        [json!({
            "lastSyncError": POWER_BI_NOT_READ, "wasRead": true,
            "readState": { "powerBi": { "version": 3 } }, "dashboards": 1,
        })]
    );
    Ok(())
}

#[tokio::test]
async fn read_now_is_for_who_may_connect_and_for_the_projects_own_tools() -> TestResult {
    let Some(platform) = Platform::start_reading_bi_tools(metabase()).await? else {
        return Ok(());
    };
    let (connection, _) = seed(&platform, "Metabase", json!({ "apiKey": "k" })).await?;
    let member = platform.member("ProjectMember").await?;
    let (status, answer) = platform
        .post(
            &member,
            &format!("/bi-connections/{connection}/sync"),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            refused("You do not have permission to do this in Data Observability.")
        )
    );
    let admin = platform.member("ProjectAdmin").await?;
    let elsewhere = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
                   VALUES ('{elsewhere}', 1, 'Elsewhere', 'elsewhere-{elsewhere}')"#
            ),
            &format!(
                r#"UPDATE "DataBiConnection" SET "projectId" = '{elsewhere}' WHERE "_id" = '{connection}'"#
            ),
        ])
        .await?;
    for (id, why) in [
        (connection.to_string(), "No such BI tool in this project."),
        (
            Uuid::new_v4().to_string(),
            "No such BI tool in this project.",
        ),
        ("nope".to_string(), "Not found."),
    ] {
        let (status, answer) = platform
            .post(&admin, &format!("/bi-connections/{id}/sync"), json!({}))
            .await?;
        assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused(why)));
    }
    // Another project's tool was not read.
    assert_eq!(
        platform
            .read(&format!(
                r#"SELECT "lastSyncedAt" FROM "DataBiConnection" WHERE "_id" = '{connection}'"#
            ))
            .await?,
        [json!({ "lastSyncedAt": null })]
    );
    Ok(())
}

#[tokio::test]
async fn the_hourly_read_reads_every_enabled_tool_and_one_that_fails_stops_none() -> TestResult {
    let Some(platform) = Platform::start_reading_bi_tools(metabase()).await? else {
        return Ok(());
    };
    let (read, _) = seed(&platform, "Metabase", json!({ "apiKey": "k" })).await?;
    let (refused_tool, _) = seed(&platform, "Census", json!({ "apiKey": "census" })).await?;
    let (off, _) = seed(&platform, "Metabase", json!({ "apiKey": "k" })).await?;
    platform
        .run(&[&format!(
            r#"UPDATE "DataBiConnection" SET "isEnabled" = false WHERE "_id" = '{off}'"#
        )])
        .await?;
    // Census lives at its maker's address, which the fake does not know: its read fails.
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(platform.pool.clone(), None)),
        PgServiceConfig {
            hooks: PgHookRegistry::new(),
            encryption_secret: PlatformConfig::default().encryption_secret,
            ..PgServiceConfig::default()
        },
    );
    let tools = sync_all_bi_connections(
        &service,
        &platform.pool,
        metabase().as_ref(),
        chrono::Utc::now(),
    )
    .await?;
    assert_eq!(tools, 2);
    let state = platform
        .read(&format!(
            r#"SELECT "_id", "dashboardCount", "lastSyncError", "lastSyncedAt" IS NOT NULL AS "wasRead"
               FROM "DataBiConnection" WHERE "_id" IN ('{read}', '{refused_tool}', '{off}')
               ORDER BY "dashboardCount" DESC NULLS LAST, "lastSyncError""#
        ))
        .await?;
    assert_eq!(
        state,
        [
            json!({ "_id": read, "dashboardCount": 2, "lastSyncError": "", "wasRead": true }),
            json!({
                "_id": refused_tool, "dashboardCount": null,
                "lastSyncError": "Census answered 404: no such page", "wasRead": true,
            }),
            json!({ "_id": off, "dashboardCount": null, "lastSyncError": null, "wasRead": false }),
        ]
    );
    Ok(())
}

/// The project's monitor statuses and severities, which a monitor it makes starts from.
async fn seed_monitor_records(platform: &Platform) -> TestResult {
    platform
        .run(&[
            r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority",
                                            "isOperationalState", "isOfflineState")
               VALUES (gen_random_uuid(), 1, '{project}', 'Operational', 'operational', '#00ff00', 1, true, false),
                      (gen_random_uuid(), 1, '{project}', 'Offline', 'offline', '#ff0000', 3, false, true)"##,
            r##"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES (gen_random_uuid(), 1, '{project}', 'Critical', 'critical', '#ff0000', 1)"##,
            r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES (gen_random_uuid(), 1, '{project}', 'High', 'high', '#ff0000', 1)"##,
        ])
        .await
}

#[tokio::test]
async fn a_power_bi_tools_refresh_alert_is_one_monitor_kept_in_step_with_it() -> TestResult {
    let Some(platform) = Platform::start_reading_bi_tools(metabase()).await? else {
        return Ok(());
    };
    let (tool, _) = seed(&platform, "Power BI", json!({})).await?;
    let admin = platform.member("ProjectAdmin").await?;
    let path = format!("/bi-connections/{tool}/refresh-alert");

    // A project without the records a monitor starts from is told what to add.
    platform
        .run(&[&format!(
            r#"UPDATE "DataBiConnection" SET "name" = 'Finance', "alertOnFailedRefreshes" = true
               WHERE "_id" = '{tool}'"#
        )])
        .await?;
    let (status, answer) = platform.post(&admin, &path, json!({})).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("This project is missing an operational or offline monitor status, or an incident or alert severity. Add them in Settings, then save the BI tool again.")
        )
    );
    seed_monitor_records(&platform).await?;

    let made = platform.ask(&admin, &path, json!({})).await?;
    let monitor = made["monitorId"].as_str().unwrap_or_default().to_string();
    assert!(Uuid::parse_str(&monitor).is_ok());
    let read_monitor = format!(
        r#"SELECT "name", "monitorType",
                  "monitorSteps"->'value'->'monitorStepsInstanceArray'->0->'value'->'metricMonitor'
                      ->'metricViewConfig'->'queryConfigs'->0->'metricQueryData' AS "query"
           FROM "Monitor" WHERE "_id" = '{monitor}' AND "deletedAt" IS NULL"#
    );
    assert_eq!(
        platform.read(&read_monitor).await?,
        [json!({
            "name": "Finance - Failed Refreshes", "monitorType": "Metrics",
            "query": {
                "filterData": {
                    "metricName": "oneuptime.data.bi.refresh_failed",
                    "attributes": { "oneuptime.data.bi.connection.id": tool },
                    "aggegationType": "Max", "aggregateBy": {},
                },
                "groupByAttributeKeys": [
                    "oneuptime.data.bi.dataset.name", "oneuptime.data.bi.workspace.name",
                ],
            },
        })]
    );
    let kept_id =
        format!(r#"SELECT "refreshMonitorId" FROM "DataBiConnection" WHERE "_id" = '{tool}'"#);
    assert_eq!(
        platform.read(&kept_id).await?,
        [json!({ "refreshMonitorId": monitor })]
    );

    // Saved again under a new name: the same monitor, renamed.
    platform
        .run(&[&format!(
            r#"UPDATE "DataBiConnection" SET "name" = 'Ops' WHERE "_id" = '{tool}'"#
        )])
        .await?;
    assert_eq!(
        platform.ask(&admin, &path, json!({})).await?,
        json!({ "monitorId": monitor })
    );
    let names = format!(
        r#"SELECT "name" FROM "Monitor" WHERE "_id" = '{monitor}' AND "deletedAt" IS NULL"#
    );
    assert_eq!(
        platform.read(&names).await?,
        [json!({ "name": "Ops - Failed Refreshes" })]
    );

    // Told to stop: the monitor goes, and the tool keeps none.
    platform
        .run(&[&format!(
            r#"UPDATE "DataBiConnection" SET "alertOnFailedRefreshes" = false WHERE "_id" = '{tool}'"#
        )])
        .await?;
    assert_eq!(
        platform.ask(&admin, &path, json!({})).await?,
        json!({ "monitorId": null })
    );
    assert_eq!(platform.read(&names).await?, Vec::<Value>::new());
    assert_eq!(
        platform.read(&kept_id).await?,
        [json!({ "refreshMonitorId": null })]
    );

    // A tool that is not Power BI has none, whatever it says.
    let (metabase_tool, _) = seed(&platform, "Metabase", json!({})).await?;
    platform
        .run(&[&format!(
            r#"UPDATE "DataBiConnection" SET "alertOnFailedRefreshes" = true WHERE "_id" = '{metabase_tool}'"#
        )])
        .await?;
    assert_eq!(
        platform
            .ask(
                &admin,
                &format!("/bi-connections/{metabase_tool}/refresh-alert"),
                json!({})
            )
            .await?,
        json!({ "monitorId": null })
    );
    assert_eq!(
        platform
            .read(r#"SELECT count(*) AS "monitors" FROM "Monitor" WHERE "deletedAt" IS NULL"#)
            .await?,
        [json!({ "monitors": 0 })]
    );
    let (status, answer) = platform
        .post(
            &admin,
            &format!("/bi-connections/{}/refresh-alert", Uuid::new_v4()),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("No such BI tool in this project.")
        )
    );
    Ok(())
}
