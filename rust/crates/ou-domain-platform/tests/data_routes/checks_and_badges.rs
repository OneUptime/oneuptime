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

#[tokio::test]
async fn label_scoped_caller_cannot_run_cross_label_reconciliation_or_reset_cross_label_product_badge(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let team_a = Uuid::new_v4().to_string();
    let team_b = Uuid::new_v4().to_string();
    let (caller_a, _) = platform
        .member_with(&[("DataObservabilityMember", &[team_a.clone()][..])])
        .await?;

    let (store_a, asset_a, check_a1, check_a2) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let (store_b, asset_b, check_b) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (rec_a, rec_mixed, rec_b_unset) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (prod_a, prod_b_asset, prod_b_mon, monitor_status, monitor_b) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );

    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{team_a}', 1, '{{project}}', 'team-a', 'team-a', '#111111'),
                          ('{team_b}', 1, '{{project}}', 'team-b', 'team-b', '#222222')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "connectionString", "nextTableHealthCollectionAt")
                   VALUES ('{store_a}', 1, '{{project}}', 'db-a', 'manual:{store_a}', 'PostgreSQL', 'kept',
                           now() + interval '1 day'),
                          ('{store_b}', 1, '{{project}}', 'db-b', 'manual:{store_b}', 'PostgreSQL', 'kept',
                           now() + interval '1 day')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId")
                   VALUES ('{store_a}', '{team_a}'), ('{store_b}', '{team_b}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "name")
                   VALUES ('{asset_a}', 1, '{{project}}', '{store_a}', 'public.orders_a', 'orders_a'),
                          ('{asset_b}', 1, '{{project}}', '{store_b}', 'public.orders_b', 'orders_b')"#
            ),
            &format!(
                r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataStoreId", "dataAssetId",
                                            "name", "checkType", "health", "nextRunAt")
                   VALUES ('{check_a1}', 1, '{{project}}', '{store_a}', '{asset_a}', 'a1', 'Row Count',
                           'Passing', now() + interval '1 day'),
                          ('{check_a2}', 1, '{{project}}', '{store_a}', '{asset_a}', 'a2', 'Row Count',
                           'Passing', now() + interval '1 day'),
                          ('{check_b}', 1, '{{project}}', '{store_b}', '{asset_b}', 'b1', 'Row Count',
                           'Passing', now() + interval '1 day')"#
            ),
            &format!(
                r#"INSERT INTO "DataReconciliation" ("_id", "version", "projectId", "name", "toleranceType",
                                                     "tolerance", "sourceMeasure", "targetMeasure",
                                                     "sourceDataAssetId", "targetDataAssetId",
                                                     "sourceDataCheckId", "targetDataCheckId")
                   VALUES ('{rec_a}', 1, '{{project}}', 'Team A match', 'Percent', 1, 'Row Count',
                           'Row Count', '{asset_a}', '{asset_a}', '{check_a1}', '{check_a2}'),
                          ('{rec_mixed}', 1, '{{project}}', 'Cross-team match', 'Percent', 1, 'Row Count',
                           'Row Count', NULL, NULL, '{check_a1}', '{check_b}'),
                          ('{rec_b_unset}', 1, '{{project}}', 'Team B unset', 'Percent', 1, 'Row Count',
                           'Row Count', '{asset_b}', NULL, NULL, NULL)"#
            ),
            &format!(
                r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
                    VALUES ('{monitor_status}', 1, '{{project}}', 'Operational', 'operational', '#00ff00', 1)"##
            ),
            &format!(
                r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                                          "currentMonitorStatusId")
                   VALUES ('{monitor_b}', 1, '{{project}}', 'Team B Product Monitor', 'team-b-mon', 'Metrics',
                           '{monitor_status}')"#
            ),
            &format!(
                r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId")
                   VALUES ('{monitor_b}', '{team_b}')"#
            ),
            &format!(
                r#"INSERT INTO "DataProduct" ("_id", "version", "projectId", "name", "badgeToken", "status", "monitorId")
                   VALUES ('{prod_a}', 1, '{{project}}', 'Product A', 'tok-a', 'Fresh', NULL),
                          ('{prod_b_asset}', 1, '{{project}}', 'Product B Asset', 'tok-b-asset', 'Fresh', NULL),
                          ('{prod_b_mon}', 1, '{{project}}', 'Product B Monitor', 'tok-b-mon', 'Fresh', '{monitor_b}')"#
            ),
            &format!(
                r#"INSERT INTO "DataProductDataAsset" ("dataProductId", "dataAssetId")
                   VALUES ('{prod_a}', '{asset_a}'), ('{prod_b_asset}', '{asset_b}')"#
            ),
        ])
        .await?;

    // Cross-label reconciliation (target check on team-b) is refused; neither check runs and no collection queues.
    let (status, answer) = platform
        .post(
            &caller_a,
            &format!("/reconciliations/{rec_mixed}/run-now"),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, refused("Data check not found."))
    );
    assert_eq!(
        platform
            .read(&is_due("DataCheck", check_b, "nextRunAt"))
            .await?,
        vec![json!({ "isDue": false })]
    );
    assert_eq!(
        platform
            .read(&is_due("DataCheck", check_a1, "nextRunAt"))
            .await?,
        vec![json!({ "isDue": false })]
    );
    assert!(platform.take_collections().await?.is_empty());

    // Half-configured team-b reconciliation returns not found instead of leaking setup state.
    let (status, answer) = platform
        .post(
            &caller_a,
            &format!("/reconciliations/{rec_b_unset}/run-now"),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("Reconciliation not found.")
        )
    );

    // Same-label reconciliation succeeds for team-a caller.
    platform
        .ask(
            &caller_a,
            &format!("/reconciliations/{rec_a}/run-now"),
            json!({}),
        )
        .await?;
    assert_eq!(
        platform
            .read(&is_due("DataCheck", check_a1, "nextRunAt"))
            .await?,
        vec![json!({ "isDue": true })]
    );
    assert_eq!(
        platform.take_collections().await?,
        vec![store_a.to_string()]
    );

    // Cross-label product badge resets (both via linked team-b asset and via team-b monitor) are refused; tokens stay unchanged.
    for (prod_id, original_token) in [(prod_b_asset, "tok-b-asset"), (prod_b_mon, "tok-b-mon")] {
        let (status, answer) = platform
            .post(
                &caller_a,
                &format!("/data-products/{prod_id}/badge/reset"),
                json!({}),
            )
            .await?;
        assert_eq!(
            (status, answer),
            (StatusCode::BAD_REQUEST, refused("Data product not found."))
        );
        assert_eq!(
            platform
                .read(&format!(
                    r#"SELECT "badgeToken" FROM "DataProduct" WHERE "_id" = '{prod_id}'"#
                ))
                .await?,
            vec![json!({ "badgeToken": original_token })]
        );
    }

    // Same-label product badge reset succeeds for team-a caller.
    let reset = platform
        .ask(
            &caller_a,
            &format!("/data-products/{prod_a}/badge/reset"),
            json!({}),
        )
        .await?;
    let new_token = reset["badgeToken"].as_str().unwrap_or_default();
    assert!(!new_token.is_empty() && new_token != "tok-a");
    Ok(())
}
