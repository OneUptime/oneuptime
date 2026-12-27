//! A project on a trial that has no card on file, on OneUptime Cloud: what has OneUptime connect
//! to a store or a tool the project names waits for one (`ou_db_pg::trial_features`), and work on
//! what OneUptime already holds does not.

use crate::common::trial::{add_a_card, NoCardOnFile};
use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use ou_security_connectors::testing::{answer, FakeApi};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

/// What connects to a store, a tool or an account, or has it done soon, and the feature it is part
/// of. `{id}` stands for the record it is about.
const CONNECTS: [(&str, &str); 13] = [
    ("/data-observability/stores/connect", "data stores"),
    ("/data-observability/stores/{id}/update", "data stores"),
    ("/data-observability/stores/{id}/watch", "data stores"),
    ("/data-observability/stores/{id}/collect-now", "data stores"),
    ("/data-observability/storage-paths/{id}", "data stores"),
    ("/data-observability/checks/apply", "data stores"),
    ("/data-observability/checks/suggest", "data checks"),
    ("/data-observability/checks/{id}/run-now", "data checks"),
    (
        "/data-observability/reconciliations/{id}/run-now",
        "data checks",
    ),
    (
        "/data-observability/reconciliations/{id}/sync",
        "data checks",
    ),
    (
        "/data-observability/bi-connections/{id}/sync",
        "BI connections",
    ),
    ("/data-store/{id}/scan-now", "data security scans"),
    ("/data-store/{id}/check-now", "data security scans"),
];

/// What works on what OneUptime holds: `{orders}` and `{refunds}` are stores there are, `{revenue}`
/// a data product.
const WORKS_ON_WHAT_IS_HELD: [&str; 6] = [
    "/data-observability/stores",
    "/data-observability/stores/{orders}/settings",
    "/data-observability/data-products/{revenue}/badge/reset",
    "/data-security/overview",
    "/data-observability/stores/{orders}/remove",
    "/data-observability/stores/{refunds}/delete",
];

#[tokio::test]
async fn what_has_oneuptime_connect_waits_for_a_card() -> TestResult {
    let tools = FakeApi::new(|_, _| Ok(answer(200, &json!([]))));
    let way_out = Arc::clone(&tools);
    let started = Platform::start_composed(None, Arc::new(NoCardOnFile), |state| {
        state.with_bi_transport(way_out)
    });
    let Some(platform) = started.await? else {
        return Ok(());
    };
    let ada = platform.member("TelemetryAdmin,SecurityAdmin").await?;
    let (store, tool) = (Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey",
                     "kind", "provider", "isTableHealthEnabled", "isContentScanEnabled")
                   VALUES ('{store}', 1, '{{project}}', 'Orders', 'manual:orders', 'PostgreSQL',
                     'self-managed', true, true)"#
            ),
            &format!(
                r#"INSERT INTO "DataBiConnection" ("_id", "version", "projectId", "name", "tool",
                     "baseUrl", "credentials")
                   VALUES ('{tool}', 1, '{{project}}', 'Reports', 'Metabase',
                     'https://bi.example.com', '{{"apiKey": "k"}}')"#
            ),
        ])
        .await?;
    for (path, feature) in CONNECTS {
        let id = if path.contains("bi-connections") {
            tool
        } else {
            store
        };
        let (status, answer) = platform
            .post_api(&ada, &path.replace("{id}", &id.to_string()), json!({}))
            .await?;
        assert_eq!(
            (status, answer),
            (StatusCode::PAYMENT_REQUIRED, refused(&add_a_card(feature))),
            "{path}"
        );
    }

    // Nothing was asked, queued or changed.
    assert!(tools.requests().is_empty());
    let left = platform
        .read(
            r#"SELECT (SELECT COUNT(*) FROM "ou_jobs") AS "jobs", COUNT(*) AS "stores",
                      bool_and("isTableHealthEnabled") AS "watched",
                      bool_and("nextContentScanAt" IS NULL) AS "scannedLater"
               FROM "DataStore" WHERE "projectId" = '{project}'"#,
        )
        .await?;
    let untouched = json!({ "jobs": 0, "stores": 1, "watched": true, "scannedLater": true });
    assert_eq!(left, [untouched]);
    Ok(())
}

#[tokio::test]
async fn work_on_what_oneuptime_holds_waits_for_no_card() -> TestResult {
    let Some(platform) = Platform::start_with_gate(None, Arc::new(NoCardOnFile)).await? else {
        return Ok(());
    };
    let ada = platform.member("TelemetryAdmin,SecurityAdmin").await?;
    let (orders, refunds, revenue) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey",
                     "kind", "provider", "isTableHealthEnabled")
                   VALUES ('{orders}', 1, '{{project}}', 'Orders', 'manual:orders', 'PostgreSQL',
                     'self-managed', true),
                     ('{refunds}', 1, '{{project}}', 'Refunds', 'manual:refunds', 'PostgreSQL',
                     'self-managed', true)"#
            ),
            &format!(
                r#"INSERT INTO "DataProduct" ("_id", "version", "projectId", "name",
                     "slaTargetPercentage")
                   VALUES ('{revenue}', 1, '{{project}}', 'Revenue', 99)"#
            ),
        ])
        .await?;
    for path in WORKS_ON_WHAT_IS_HELD {
        let path = path
            .replace("{orders}", &orders.to_string())
            .replace("{refunds}", &refunds.to_string())
            .replace("{revenue}", &revenue.to_string());
        let (status, answer) = platform.post_api(&ada, &path, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    }
    let left = platform
        .read(
            r#"SELECT "name", "isTableHealthEnabled" AS "isWatched" FROM "DataStore"
               WHERE "deletedAt" IS NULL"#,
        )
        .await?;
    assert_eq!(left, [json!({ "name": "Orders", "isWatched": false })]);
    Ok(())
}
