//! A check or a reconciliation run now, how many things need someone, and a data product's badge.

use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

/// A database of the project, and a check of one of its tables, not due for a day.
async fn checked_table(platform: &Platform, name: &str) -> TestResult<(Uuid, Uuid)> {
    let (store, asset, check) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "connectionString", "nextTableHealthCollectionAt")
                   VALUES ('{store}', 1, '{{project}}', '{name}', 'manual:{store}', 'PostgreSQL', 'kept',
                           now() + interval '1 day')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "name")
                   VALUES ('{asset}', 1, '{{project}}', '{store}', 'public.{name}', '{name}')"#
            ),
            &format!(
                r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataStoreId", "dataAssetId",
                                            "name", "checkType", "health", "nextRunAt")
                   VALUES ('{check}', 1, '{{project}}', '{store}', '{asset}', '{name} rows', 'Row Count',
                           'Failing', now() + interval '1 day')"#
            ),
        ])
        .await?;
    Ok((store, check))
}

fn is_due(table: &str, id: Uuid, column: &str) -> String {
    format!(r#"SELECT "{column}" <= now() AS "isDue" FROM "{table}" WHERE "_id" = '{id}'"#)
}

#[tokio::test]
async fn a_check_runs_at_its_stores_next_collection_which_is_now() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("TelemetryMember").await?;
    let (store, check) = checked_table(&platform, "orders").await?;
    platform
        .ask(&ada, &format!("/checks/{check}/run-now"), json!({}))
        .await?;
    let due = vec![json!({ "isDue": true })];
    assert_eq!(
        platform
            .read(&is_due("DataCheck", check, "nextRunAt"))
            .await?,
        due
    );
    assert_eq!(
        platform
            .read(&is_due("DataStore", store, "nextTableHealthCollectionAt"))
            .await?,
        due
    );
    assert_eq!(platform.take_collections().await?, vec![store.to_string()]);

    // A check failing needs someone.
    assert_eq!(
        platform.ask(&ada, "/attention/count", json!({})).await?,
        json!({ "count": 1 })
    );
    let (status, answer) = platform
        .post(
            &ada,
            &format!("/checks/{}/run-now", Uuid::new_v4()),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, refused("Data check not found."))
    );

    // A probe's store is picked up at its next poll.
    let probe = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion")
                   VALUES ('{probe}', 1, '{{project}}', 'Office', 'office', 'k1', '1.0.0')"#
            ),
            &format!(
                r#"UPDATE "DataStore" SET "scanProbeId" = '{probe}' WHERE "_id" = '{store}'"#
            ),
        ])
        .await?;
    platform
        .ask(&ada, &format!("/checks/{check}/run-now"), json!({}))
        .await?;
    assert!(platform.take_collections().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_reconciliation_runs_both_of_its_checks() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectMember").await?;
    let (source_store, source) = checked_table(&platform, "orders").await?;
    let (target_store, target) = checked_table(&platform, "warehouse_orders").await?;
    let reconciliation = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataReconciliation" ("_id", "version", "projectId", "name", "toleranceType",
                                                 "tolerance", "sourceMeasure", "targetMeasure", "sourceDataCheckId")
               VALUES ('{reconciliation}', 1, '{{project}}', 'Orders match', 'Percent', 1, 'Row Count',
                       'Row Count', '{source}')"#
        )])
        .await?;
    let path = format!("/reconciliations/{reconciliation}/run-now");
    let (status, answer) = platform.post(&ada, &path, json!({})).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("This reconciliation's checks are not set up yet: save it again to make them.")
        )
    );
    platform
        .run(&[&format!(
            r#"UPDATE "DataReconciliation" SET "targetDataCheckId" = '{target}' WHERE "_id" = '{reconciliation}'"#
        )])
        .await?;
    platform.ask(&ada, &path, json!({})).await?;
    for check in [source, target] {
        assert_eq!(
            platform
                .read(&is_due("DataCheck", check, "nextRunAt"))
                .await?,
            vec![json!({ "isDue": true })]
        );
    }
    let mut collected = platform.take_collections().await?;
    collected.sort();
    let mut stores = vec![source_store.to_string(), target_store.to_string()];
    stores.sort();
    assert_eq!(collected, stores);
    Ok(())
}

#[tokio::test]
async fn a_badge_is_shown_to_whoever_has_its_link_until_it_is_reset() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectAdmin").await?;
    let product = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataProduct" ("_id", "version", "projectId", "name", "badgeToken", "status", "dataAsOf")
               VALUES ('{product}', 1, '{{project}}', 'Revenue', 'first', 'Late', '2026-11-03T07:12:00Z')"#
        )])
        .await?;
    let badge = format!("/api/data-observability/data-products/{product}/badge");
    let shown = platform.get(&format!("{badge}?token=first")).await?;
    assert_eq!(shown.status, StatusCode::OK);
    assert_eq!(shown.header("content-type"), Some("image/svg+xml"));
    assert_eq!(shown.header("x-content-type-options"), Some("nosniff"));
    assert!(shown
        .text()?
        .contains("data as of: Nov 3, 07:12 UTC - late"));
    for uri in [
        badge.clone(),
        format!("{badge}?token=second"),
        format!(
            "/api/data-observability/data-products/{}/badge?token=first",
            Uuid::new_v4()
        ),
    ] {
        let refused = platform.get(&uri).await?;
        assert_eq!(
            (refused.status, refused.text()?),
            (StatusCode::NOT_FOUND, "Not Found".to_string())
        );
    }
    let reset = platform
        .ask(
            &ada,
            &format!("/data-products/{product}/badge/reset"),
            json!({}),
        )
        .await?;
    let token = reset["badgeToken"].as_str().unwrap_or_default().to_string();
    assert_eq!(
        platform.get(&format!("{badge}?token=first")).await?.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        platform
            .get(&format!("{badge}?token={token}"))
            .await?
            .status,
        StatusCode::OK
    );
    Ok(())
}
