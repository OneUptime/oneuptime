//! What a table's page reads beside the table, the late tables of AI apps, and the warehouse's
//! spend.

use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn a_tables_page_says_what_it_holds_who_breaks_it_and_what_reads_it() -> TestResult {
    let Some((_clickhouse, client)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let Some(platform) = Platform::start(Some(client.clone())).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectMember").await?;
    let (store, orders, revenue, service) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let (connection, direct, built) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store}', 1, '{{project}}', 'Shop', 'manual:1', 'PostgreSQL')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "schemaName",
                                            "name", "columns", "lastCollectedAt", "lastChangedAt",
                                            "updateIntervalInSeconds", "lateAt", "writeCredits")
                   VALUES ('{orders}', 1, '{{project}}', '{store}', 'public.orders', 'public', 'orders',
                           '[{{"name": "id", "type": "uuid"}}, {{"name": "contact", "type": "text"}}, {{"name": "email", "type": "text"}}]',
                           now(), now() - interval '5 hours', 3600, now() - interval '3 hours', 12.5),
                          ('{revenue}', 1, '{{project}}', '{store}', 'public.revenue', 'public', 'revenue', '[]',
                           now(), now(), 3600, now() + interval '2 hours', NULL)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey", "location",
                                                   "dataTypeId", "dataTypeName", "sensitivity", "matchCount")
                   VALUES (1, '{{project}}', '{store}', 'k', 'public.orders.contact', 'phone-number', 'Phone number',
                           'Confidential', 3)"#
            ),
            &format!(
                r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{service}', 1, '{{project}}', 'checkout', 'checkout')"#
            ),
            &format!(
                r#"INSERT INTO "DataAssetUsage" ("version", "projectId", "dataAssetId", "dataStoreId", "serviceId",
                                                 "serviceName", "accessKind", "usageKey", "firstSeenAt", "lastSeenAt", "isAiApp")
                   VALUES (1, '{{project}}', '{orders}', '{store}', '{service}', 'checkout', 'Write', 'w', now(), now(), false),
                          (1, '{{project}}', '{orders}', '{store}', '{service}', 'assistant', 'Read', 'r', now(), now(), true)"#
            ),
            &format!(
                r#"INSERT INTO "TelemetryException" ("version", "projectId", "primaryEntityId", "message", "exceptionType",
                                                     "occuranceCount", "lastSeenAt")
                   VALUES (1, '{{project}}', '{service}', 'could not insert into Orders', 'PgError', 4, '2026-12-17T10:00:00Z'),
                          (1, '{{project}}', '{service}', 'out of memory', 'OOM', 1, '2026-12-17T10:00:00Z')"#
            ),
            &format!(
                r#"INSERT INTO "DataBiConnection" ("_id", "version", "projectId", "name", "tool")
                   VALUES ('{connection}', 1, '{{project}}', 'BI', 'Metabase')"#
            ),
            &format!(
                r#"INSERT INTO "DataDashboard" ("_id", "version", "projectId", "dataBiConnectionId", "tool", "externalId", "name")
                   VALUES ('{direct}', 1, '{{project}}', '{connection}', 'Metabase', '1', 'Orders today'),
                          ('{built}', 1, '{{project}}', '{connection}', 'Metabase', '2', 'Revenue')"#
            ),
            &format!(
                r#"INSERT INTO "DataDashboardDataAsset" ("dataDashboardId", "dataAssetId")
                   VALUES ('{direct}', '{orders}'), ('{built}', '{revenue}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAssetLineage" ("version", "projectId", "upstreamDataAssetId", "downstreamDataAssetId",
                                                   "edgeKey", "firstSeenAt", "lastSeenAt")
                   VALUES (1, '{{project}}', '{orders}', '{revenue}', 'e', now(), now())"#
            ),
            &format!(
                r#"INSERT INTO "DataWarehouseJob" ("version", "projectId", "dataStoreId", "jobKey", "name", "team",
                                                   "credits", "failedRunCount", "writesOnlyUnusedTables")
                   VALUES (1, '{{project}}', '{store}', 'a', 'load', 'Finance', 10, 1, false),
                          (1, '{{project}}', '{store}', 'b', 'old', NULL, 2.5, 0, true)"#
            ),
        ])
        .await?;
    let table = json!({ "dataAssetId": orders });
    assert_eq!(
        platform
            .ask(&ada, "/tables/sensitivity", table.clone())
            .await?,
        json!({ "columns": [
            { "column": "contact", "dataTypeId": "phone-number", "dataTypeName": "Phone number",
              "sensitivity": "Confidential", "isFromName": false },
            { "column": "email", "dataTypeId": "email-address", "dataTypeName": "Email address",
              "sensitivity": "Confidential", "isFromName": true },
        ] })
    );
    let errors = platform.ask(&ada, "/tables/errors", table.clone()).await?;
    assert_eq!(errors["services"], json!(["checkout"]));
    assert_eq!(errors["exceptions"].as_array().map(Vec::len), Some(1));
    assert_eq!(errors["exceptions"][0]["type"], "PgError");
    assert_eq!(errors["exceptions"][0]["count"], 4);
    assert_eq!(errors["logs"], json!([]));
    let dashboards = platform.ask(&ada, "/tables/dashboards", table).await?;
    assert_eq!(dashboards["dashboards"][0]["name"], "Orders today");
    assert_eq!(dashboards["dashboards"][0]["via"], json!(null));
    assert_eq!(
        dashboards["dashboards"][1]["via"],
        json!({ "dataAssetId": revenue.to_string(), "table": "public.revenue" })
    );
    let late = platform.ask(&ada, "/tables/ai-apps", json!({})).await?;
    assert_eq!(late["tables"].as_array().map(Vec::len), Some(1));
    assert_eq!(late["tables"][0]["serviceName"], "assistant");
    assert_eq!(late["tables"][0]["table"], "public.orders");
    let spend = platform.ask(&ada, "/spend/summary", json!({})).await?;
    assert_eq!(spend["credits"], 12.5);
    assert_eq!(
        (&spend["jobCount"], &spend["failingJobCount"]),
        (&json!(2), &json!(1))
    );
    assert_eq!(
        (&spend["unusedJobCount"], &spend["unusedCredits"]),
        (&json!(1), &json!(2.5))
    );
    assert_eq!(spend["byTeam"][0]["team"], "Finance");
    assert_eq!(spend["byTeam"][1]["team"], "Unassigned");
    assert_eq!(spend["topTables"][0]["table"], "public.orders");

    // Told in words too, as the MCP server's tool answers.
    let fresh = platform
        .ask(
            &ada,
            "/tables/freshness",
            json!({ "table": " Public.Orders " }),
        )
        .await?;
    assert_eq!(fresh["tables"][0]["freshness"], "Late");
    assert_eq!(fresh["tables"][0]["dashboards"][1]["via"], "public.revenue");
    assert!(
        fresh["tables"][0]["answer"]
            .as_str()
            .unwrap_or_default()
            .starts_with("public.orders is late by 3 hours: it last changed 5 hours ago; it usually changes every hour. No open alert on it."),
        "{fresh}"
    );

    for (body, why) in [
        (json!({}), "Name the table by its ID."),
        (json!({ "dataAssetId": Uuid::new_v4() }), "Table not found."),
    ] {
        let (status, answer) = platform.post(&ada, "/tables/errors", body).await?;
        assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused(why)));
    }
    Ok(())
}
