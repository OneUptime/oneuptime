//! A check or a reconciliation run now, how many things need someone, and a data product's badge.

use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use ou_db_pg::{find_table, InteractionProps};
use serde_json::{json, Value};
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
    let (ada, ada_id) = platform.member_with(&[("ProjectAdmin", &[][..])]).await?;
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

    // The audit log says who ended the old link, and nobody reads the new one in the database.
    let told = platform.changes_told("DataProduct");
    let [told] = told.as_slice() else {
        return Err(format!("one entry of the reset: {told:?}").into());
    };
    assert_eq!(told.event.record_id, product.to_string());
    assert_eq!(told.event.tenant_id.as_deref(), Some(platform.project));
    assert_eq!(told.event.user_id.as_deref(), Some(ada_id));
    assert_eq!(told.after.keys().collect::<Vec<_>>(), ["badgeToken"]);
    assert_eq!(told.include_columns, ["badgeToken"]);
    let kept =
        format!(r#"SELECT "badgeToken" AS "kept" FROM "DataProduct" WHERE "_id" = '{product}'"#);
    assert_ne!(platform.read(&kept).await?, [json!({ "kept": token })]);
    Ok(())
}

/// The link a new data product's badge has works at once, though its secret is kept encrypted.
#[tokio::test]
async fn a_new_products_badge_is_shown_by_the_link_it_was_made_with() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let service = platform.state.hooked_service.as_ref().ok_or("service")?;
    let products = find_table("DataProduct").ok_or("DataProduct")?;
    let row = json!({
        "projectId": platform.project, "name": "Revenue", "maxDataAgeInMinutes": 60,
    });
    let row = row.as_object().cloned().ok_or("not a row")?;
    let root = InteractionProps::root();
    let made = service.create(products, row, &root, Vec::new()).await?;
    let id = made.record["_id"].as_str().ok_or("no _id")?;
    let select = json!({ "badgeToken": true });
    let product = service
        .find_one_by_id(products, id.parse()?, select.as_object(), &root)
        .await?
        .ok_or("no product")?;
    let token = product["badgeToken"].as_str().ok_or("no token")?;
    let badge = format!("/api/data-observability/data-products/{id}/badge?token={token}");
    assert_eq!(platform.get(&badge).await?.status, StatusCode::OK);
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

#[tokio::test]
async fn checks_apply_validates_creates_updates_prunes_and_syncs_alert_monitors() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectOwner").await?;
    let store_a = Uuid::new_v4();
    let store_b = Uuid::new_v4();
    let asset_orders_a = Uuid::new_v4();
    let asset_customers_a = Uuid::new_v4();
    let asset_orders_b = Uuid::new_v4();
    let hand_check = Uuid::new_v4();

    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store_a}', 1, '{{project}}', 'prod-pg', 'manual:{store_a}', 'PostgreSQL'),
                          ('{store_b}', 1, '{{project}}', 'replica-pg', 'manual:{store_b}', 'PostgreSQL')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "dataStoreName",
                                            "assetKey", "schemaName", "name", "columns")
                   VALUES ('{asset_orders_a}', 1, '{{project}}', '{store_a}', 'prod-pg',
                           'public.orders', 'public', 'orders',
                           '[{{"name":"id","dataType":"integer"}},{{"name":"customer_id","dataType":"integer"}},{{"name":"status","dataType":"text"}}]'::jsonb),
                          ('{asset_customers_a}', 1, '{{project}}', '{store_a}', 'prod-pg',
                           'public.customers', 'public', 'customers',
                           '[{{"name":"id","dataType":"integer"}}]'::jsonb),
                          ('{asset_orders_b}', 1, '{{project}}', '{store_b}', 'replica-pg',
                           'public.orders', 'public', 'orders',
                           '[{{"name":"id","dataType":"integer"}}]'::jsonb)"#
            ),
            &format!(
                r#"INSERT INTO "DataCheck" ("_id", "version", "projectId", "dataStoreId", "dataAssetId",
                                            "name", "checkType", "isManagedByFile")
                   VALUES ('{hand_check}', 1, '{{project}}', '{store_a}', '{asset_orders_a}',
                           'Hand Check', 'Row Count', false)"#
            ),
        ])
        .await?;

    // 1. Invalid manifest syntax returns errors without writing anything.
    let bad_manifest = platform
        .ask(&ada, "/checks/apply", json!({ "manifest": "" }))
        .await?;
    assert!(!bad_manifest["errors"]
        .as_array()
        .unwrap_or(&vec![])
        .is_empty());

    // 2. Ambiguous table name (in two stores), missing table, and invalid column all produce
    //    errors atomically without creating valid checks in the same file.
    let atomic_err = platform
        .ask(
            &ada,
            "/checks/apply",
            json!({
                "manifest": "checks:\n  - name: Ambiguous\n    table: public.orders\n    type: Row Count\n  - name: Missing\n    table: public.missing\n    database: prod-pg\n    type: Row Count\n  - name: BadCol\n    table: public.orders\n    database: prod-pg\n    type: Null Percent\n    column: nonexistent\n"
            }),
        )
        .await?;
    assert_eq!(atomic_err["errors"].as_array().map(Vec::len), Some(3));
    assert_eq!(atomic_err["created"], json!([]));

    // 3. Dry run with valid checks returns planned creates without touching DB.
    let manifest_v1 = "\
checks:
  - name: Orders Row Count
    table: public.orders
    database: prod-pg
    type: Row Count
    every: 15
    alert:
      when: Below
      threshold: 1
  - name: Valid Statuses
    table: public.orders
    database: prod-pg
    type: Invalid Percent
    column: status
    accepted_values: [paid, shipped]
    every: 60
  - name: Orphan Customer
    table: public.orders
    database: prod-pg
    type: Orphan Count
    column: customer_id
    references: public.customers.id
    every: 60
";
    let dry = platform
        .ask(
            &ada,
            "/checks/apply",
            json!({ "manifest": manifest_v1, "isDryRun": true, "shouldPrune": true }),
        )
        .await?;
    assert_eq!(dry["isDryRun"], json!(true));
    assert_eq!(dry["created"].as_array().map(Vec::len), Some(3));
    assert_eq!(dry["errors"], json!([]));
    assert_eq!(
        platform
            .read(r#"SELECT count(*)::int AS c FROM "DataCheck" WHERE "isManagedByFile" = true"#)
            .await?,
        vec![json!({ "c": 0 })]
    );

    // 4. Real apply WITHOUT project seed (MonitorStatus/AlertSeverity/IncidentSeverity):
    //    checks are saved, and alert sync records a warning rather than failing the apply.
    let no_seed = platform
        .ask(&ada, "/checks/apply", json!({ "manifest": manifest_v1 }))
        .await?;
    assert_eq!(no_seed["created"].as_array().map(Vec::len), Some(3));
    assert_eq!(no_seed["warnings"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        platform
            .read(r#"SELECT count(*)::int AS c FROM "DataCheck" WHERE "isManagedByFile" = true"#)
            .await?,
        vec![json!({ "c": 3 })]
    );

    // 5. Re-applying the exact same manifest reports all 3 unchanged.
    let same = platform
        .ask(&ada, "/checks/apply", json!({ "manifest": manifest_v1 }))
        .await?;
    assert_eq!(same["unchanged"].as_array().map(Vec::len), Some(3));
    assert_eq!(same["created"], json!([]));
    assert_eq!(same["updated"], json!([]));

    // 6. Seed MonitorStatus + IncidentSeverity + AlertSeverity so sync_data_check_alert creates
    //    a real Monitor on update, updates it on threshold change, keeps it when disabled, and
    //    deletes it when alert condition is removed!
    let online_st = Uuid::new_v4();
    let offline_st = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
                   VALUES ('{online_st}', 1, '{{project}}', 'Online', 'online', '#22c55e', 1, true, false),
                          ('{offline_st}', 1, '{{project}}', 'Offline', 'offline', '#ef4444', 2, false, true)"#
            ),
            &format!(
                r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{inc_sev}', 1, '{{project}}', 'Critical', 'critical', '#ef4444', 1)"#
            ),
            &format!(
                r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{alert_sev}', 1, '{{project}}', 'Critical', 'critical', '#ef4444', 1)"#
            ),
        ])
        .await?;

    // Update threshold -> creates Monitor via sync_data_check_alert; prune removes Orphan Customer
    // while preserving the hand-created check!
    let manifest_v2 = "\
checks:
  - name: Orders Row Count
    table: public.orders
    database: prod-pg
    type: Row Count
    every: 15
    alert:
      when: Below
      threshold: 5
  - name: Valid Statuses
    table: public.orders
    database: prod-pg
    type: Invalid Percent
    column: status
    accepted_values: [paid, shipped]
    every: 60
";
    let v2 = platform
        .ask(
            &ada,
            "/checks/apply",
            json!({ "manifest": manifest_v2, "shouldPrune": true }),
        )
        .await?;
    assert_eq!(v2["updated"], json!(["public.orders: Orders Row Count"]));
    assert_eq!(v2["unchanged"], json!(["public.orders: Valid Statuses"]));
    assert_eq!(v2["removed"], json!(["public.orders: Orphan Customer"]));
    assert_eq!(v2["warnings"], json!([]));
    assert_eq!(
        platform
            .read(r#"SELECT count(*)::int AS c FROM "Monitor" WHERE "deletedAt" IS NULL"#)
            .await?,
        vec![json!({ "c": 1 })]
    );
    // Hand-added check was NOT pruned.
    assert_eq!(
        platform
            .read(&format!(
                r#"SELECT count(*)::int AS c FROM "DataCheck" WHERE "_id" = '{hand_check}' AND "deletedAt" IS NULL"#
            ))
            .await?,
        vec![json!({ "c": 1 })]
    );

    // Update threshold again -> updates existing live Monitor in place, and keeps what people
    // chose in it.
    let row = platform
        .read(r#"SELECT "_id"::text AS "check", "monitorId"::text AS "monitor" FROM "DataCheck" WHERE "name" = 'Orders Row Count' AND "deletedAt" IS NULL"#)
        .await?;
    let orders_check = row[0]["check"].as_str().unwrap_or_default();
    let monitor = row[0]["monitor"].as_str().unwrap_or_default();
    let policy = platform.choose_in_monitor(monitor).await?;
    let manifest_v3 = "\
checks:
  - name: Orders Row Count
    table: public.orders
    database: prod-pg
    type: Row Count
    every: 15
    alert:
      when: Above
      threshold: 100
";
    let v3 = platform
        .ask(&ada, "/checks/apply", json!({ "manifest": manifest_v3 }))
        .await?;
    assert_eq!(v3["updated"], json!(["public.orders: Orders Row Count"]));
    assert_eq!(
        platform
            .read(r#"SELECT count(*)::int AS c FROM "Monitor" WHERE "deletedAt" IS NULL"#)
            .await?,
        vec![json!({ "c": 1 })]
    );

    let made = platform.chosen_in_monitor(monitor, policy).await?;
    assert_eq!(made["name"], "Orders Row Count is above 100");
    assert_eq!(made["filters"][0]["filterType"], "Greater Than");
    assert_eq!(made["filters"][0]["value"], 100);

    // The same when the check is saved in the Dashboard, which asks for its alert afterwards.
    platform
        .run(&[&format!(
            r#"UPDATE "DataCheck" SET "alertThreshold" = 200 WHERE "_id" = '{orders_check}'"#
        )])
        .await?;
    let path = format!("/checks/{orders_check}/alert");
    let saved = platform.ask(&ada, &path, json!({})).await?;
    assert_eq!(saved, json!({ "monitorId": monitor }));
    let made = platform.chosen_in_monitor(monitor, policy).await?;
    assert_eq!(made["filters"][0]["value"], 200);

    // Somebody has taken the check's condition out of the monitor: it is left as it is, and the
    // person who saves the check is told.
    let mut rebuilt = platform.steps_of(monitor).await?;
    let criteria = rebuilt
        .pointer_mut("/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray")
        .ok_or("the monitor has no criteria")?;
    criteria[1]["value"]["filters"] = json!([]);
    platform.save_steps(monitor, &rebuilt).await?;
    let left = "Somebody changed its monitor, and what this check says is not found there any more. The monitor was left as it is. Change it on its own page, or delete it and save the check again to get a new one.";
    assert_eq!(
        platform.post(&ada, &path, json!({})).await?,
        (StatusCode::BAD_REQUEST, refused(left))
    );
    assert_eq!(platform.steps_of(monitor).await?, rebuilt);

    // Disable check -> keeps its existing Monitor.
    let manifest_v4 = "\
checks:
  - name: Orders Row Count
    table: public.orders
    database: prod-pg
    type: Row Count
    every: 15
    enabled: false
    alert:
      when: Above
      threshold: 100
";
    let v4 = platform
        .ask(&ada, "/checks/apply", json!({ "manifest": manifest_v4 }))
        .await?;
    assert_eq!(v4["updated"], json!(["public.orders: Orders Row Count"]));
    assert_eq!(
        platform
            .read(r#"SELECT count(*)::int AS c FROM "Monitor" WHERE "deletedAt" IS NULL"#)
            .await?,
        vec![json!({ "c": 1 })]
    );

    // Re-enable without alert -> deletes the Monitor and clears monitorId!
    let manifest_v5 = "\
checks:
  - name: Orders Row Count
    table: public.orders
    database: prod-pg
    type: Row Count
    every: 15
    enabled: true
";
    let v5 = platform
        .ask(&ada, "/checks/apply", json!({ "manifest": manifest_v5 }))
        .await?;
    assert_eq!(v5["updated"], json!(["public.orders: Orders Row Count"]));
    assert_eq!(
        platform
            .read(r#"SELECT count(*)::int AS c FROM "Monitor" WHERE "deletedAt" IS NULL"#)
            .await?,
        vec![json!({ "c": 0 })]
    );

    // Unauthenticated call is refused.
    let anon = Vec::new();
    let (status, _) = platform.post(&anon, "/checks/apply", json!({})).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    Ok(())
}

/// A permission limited to a label reaches the tables of the databases that have it, with those
/// tables' checks: a file of checks is judged by those, and prunes among those.
#[tokio::test]
async fn a_file_of_checks_keeps_to_the_tables_that_its_caller_reaches() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let team = Uuid::new_v4().to_string();
    let everywhere = platform.member("DataObservabilityMember").await?;
    let (limited, _) = platform
        .member_with(&[("DataObservabilityMember", &[team.clone()][..])])
        .await?;
    let (shop, people) = (Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{team}', 1, '{{project}}', 'shop', 'shop', '#111111')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{shop}', 1, '{{project}}', 'shop-pg', 'manual:{shop}', 'PostgreSQL'),
                          ('{people}', 1, '{{project}}', 'people-pg', 'manual:{people}', 'PostgreSQL')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ('{shop}', '{team}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("version", "projectId", "dataStoreId", "dataStoreName",
                                            "assetKey", "schemaName", "name", "columns")
                   VALUES (1, '{{project}}', '{shop}', 'shop-pg', 'public.orders', 'public', 'orders',
                           '[{{"name":"id","dataType":"integer"}}]'::jsonb),
                          (1, '{{project}}', '{people}', 'people-pg', 'public.staff', 'public', 'staff',
                           '[{{"name":"id","dataType":"integer"}}]'::jsonb)"#
            ),
        ])
        .await?;
    let rows_of = |name: &str, table: &str| {
        format!("  - name: {name}\n    table: {table}\n    type: Row Count\n    every: 60\n")
    };
    let of_orders = format!("checks:\n{}", rows_of("Rows", "public.orders"));
    let of_staff = format!("checks:\n{}", rows_of("Rows", "public.staff"));
    let of_both = format!("{of_orders}{}", rows_of("Rows", "public.staff"));
    let made = platform
        .ask(&everywhere, "/checks/apply", json!({ "manifest": of_both }))
        .await?;
    assert_eq!(
        made["created"],
        json!(["public.orders: Rows", "public.staff: Rows"]),
        "{made}"
    );

    // What a file with neither of them would delete.
    let neither = format!("checks:\n{}", rows_of("Other", "public.orders"));
    let dry = json!({ "manifest": neither, "isDryRun": true, "shouldPrune": true });
    let told = platform
        .ask(&everywhere, "/checks/apply", dry.clone())
        .await?;
    let mut removed: Vec<&str> = told["removed"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    removed.sort_unstable();
    assert_eq!(removed, ["public.orders: Rows", "public.staff: Rows"]);
    let told = platform.ask(&limited, "/checks/apply", dry).await?;
    assert_eq!(told["created"], json!(["public.orders: Other"]), "{told}");
    assert_eq!(told["removed"], json!(["public.orders: Rows"]), "{told}");

    // A table that they do not reach is not watched, for them.
    let told = platform
        .ask(&limited, "/checks/apply", json!({ "manifest": of_staff }))
        .await?;
    assert_eq!(
        told["errors"],
        json!(["public.staff: Rows: no watched table is called public.staff."]),
        "{told}"
    );
    assert_eq!(told["unchanged"], json!([]), "{told}");

    // The file of their own tables leaves the other checks where they are.
    let applied = platform
        .ask(
            &limited,
            "/checks/apply",
            json!({ "manifest": of_orders, "shouldPrune": true }),
        )
        .await?;
    assert_eq!(
        applied["unchanged"],
        json!(["public.orders: Rows"]),
        "{applied}"
    );
    assert_eq!(applied["removed"], json!([]), "{applied}");
    assert_eq!(
        platform
            .read(
                r#"SELECT count(*)::int AS c FROM "DataCheck"
                   WHERE "isManagedByFile" = true AND "deletedAt" IS NULL"#
            )
            .await?,
        vec![json!({ "c": 2 })]
    );
    Ok(())
}

#[tokio::test]
async fn store_settings_lineage_map_table_answer_attention_and_circuit_breaker_cover_scoped_and_validation_paths(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("TelemetryAdmin").await?;

    // 1. Store settings & updates: Dataverse (with tables in connection JSON) + PG + DatabaseAgent / Probe validations.
    let dv_conn = r#"{"environmentUrl":"https://contoso.crm.dynamics.com","clientId":"11111111-2222-3333-4444-555555555555","clientSecret":"s3cr3t","tables":["account","contact"]}"#;
    let dv_created = platform
        .ask(
            &ada,
            "/stores/connect",
            json!({ "name": "CRM", "kind": "Microsoft Dataverse", "connectionString": dv_conn }),
        )
        .await?;
    let dv_id = dv_created["dataStoreId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let dv_settings = platform
        .ask(&ada, &format!("/stores/{dv_id}/settings"), json!({}))
        .await?;
    assert_eq!(
        dv_settings["dataverseTables"]["namedInConnection"],
        json!(["account", "contact"])
    );
    // Update watchedTables on Dataverse succeeds.
    platform
        .ask(
            &ada,
            &format!("/stores/{dv_id}/update"),
            json!({ "watchedTables": ["account", "lead"] }),
        )
        .await?;

    let pg_created = platform
        .ask(
            &ada,
            "/stores/connect",
            json!({
                "name": "Warehouse",
                "kind": "PostgreSQL",
                "connectionString": "postgres://ro:pw@db.example.com:5432/shop"
            }),
        )
        .await?;
    let pg_id = pg_created["dataStoreId"]
        .as_str()
        .unwrap_or_default()
        .to_string();

    // Validation refusals on /stores/{id}/update.
    let long_name = "x".repeat(505);
    let pg_srv = Uuid::new_v4();
    let mysql_srv = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug",
                                                 "databaseIdentifier", "dbSystem")
                   VALUES ('{pg_srv}', 1, '{{project}}', 'pg-srv', 'pg-srv', 'pg-1', 'postgresql'),
                          ('{mysql_srv}', 1, '{{project}}', 'my-srv', 'my-srv', 'my-1', 'mysql')"#
        )])
        .await?;

    for (store, body) in [
        (pg_id.as_str(), json!({})),
        (pg_id.as_str(), json!({ "name": "   " })),
        (pg_id.as_str(), json!({ "name": long_name })),
        (pg_id.as_str(), json!({ "watchedTables": ["a"] })),
        (pg_id.as_str(), json!({ "connection": "not-an-object" })),
        (
            pg_id.as_str(),
            json!({ "connection": { "collector": "Unknown" } }),
        ),
        (
            pg_id.as_str(),
            json!({ "connection": { "collector": "Probe", "probeId": "bad" } }),
        ),
        (
            pg_id.as_str(),
            json!({ "connection": { "collector": "Probe", "probeId": Uuid::new_v4().to_string(), "probeConnectionVariable": "OK" } }),
        ),
        (
            dv_id.as_str(),
            json!({ "connection": { "collector": "DatabaseAgent", "databaseServerId": pg_srv.to_string(), "databaseName": "shop" } }),
        ),
        (
            pg_id.as_str(),
            json!({ "connection": { "collector": "DatabaseAgent", "databaseServerId": Uuid::new_v4().to_string(), "databaseName": "shop" } }),
        ),
        (
            pg_id.as_str(),
            json!({ "connection": { "collector": "DatabaseAgent", "databaseServerId": mysql_srv.to_string(), "databaseName": "shop" } }),
        ),
        (
            pg_id.as_str(),
            json!({ "connection": { "collector": "DatabaseAgent", "databaseServerId": pg_srv.to_string(), "databaseName": 123 } }),
        ),
        (
            pg_id.as_str(),
            json!({ "connection": { "collector": "DatabaseAgent", "databaseServerId": pg_srv.to_string() } }),
        ),
        (
            pg_id.as_str(),
            json!({ "connection": { "collector": "DatabaseAgent", "databaseServerId": pg_srv.to_string(), "databaseName": "bad/db" } }),
        ),
    ] {
        let (status, _) = platform
            .post(&ada, &format!("/stores/{store}/update"), body)
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    // Valid switch to DatabaseAgent, then read settings showing agentState + databaseServer!
    platform
        .ask(
            &ada,
            &format!("/stores/{pg_id}/update"),
            json!({
                "connection": {
                    "collector": "DatabaseAgent",
                    "databaseServerId": pg_srv.to_string(),
                    "databaseName": "shop"
                }
            }),
        )
        .await?;
    let pg_settings = platform
        .ask(&ada, &format!("/stores/{pg_id}/settings"), json!({}))
        .await?;
    assert_eq!(
        pg_settings["connection"]["collector"],
        json!("DatabaseAgent")
    );
    assert_eq!(
        pg_settings["connection"]["databaseServer"]["name"],
        json!("pg-srv")
    );
    assert!(pg_settings["connection"]["agentState"].is_string());

    // 2. Seed labels, tables, pipelines, open alert, BI dashboards (name, upstream, tool),
    //    and drifted/failed reconciliations to cover lineage/map, table_answer, circuit_breaker,
    //    and attention under BOTH admin and label-scoped callers!
    let label_a = Uuid::new_v4();
    let label_b = Uuid::new_v4();
    let tbl_a = Uuid::new_v4();
    let tbl_b = Uuid::new_v4();
    let pipe_a = Uuid::new_v4();
    let pipe_b = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let bi_id = Uuid::new_v4();
    let dash_name = Uuid::new_v4();
    let dash_up = Uuid::new_v4();
    let dash_tool = Uuid::new_v4();
    let rec_drift = Uuid::new_v4();
    let rec_err = Uuid::new_v4();

    let cb_reasons = json!([
        { "dataAssetId": tbl_a.to_string(), "table": "public.orders_a", "kind": "Table Late", "lateBySeconds": 3600 },
        { "dataAssetId": tbl_b.to_string(), "table": "public.orders_b", "kind": "Table Late", "lateBySeconds": 7200 }
    ])
    .to_string();
    let upstream_json = json!({
        "datasets": [{
            "id": "ds-fin",
            "name": "Quarterly Ledger",
            "workspace": "Finance Hub",
            "sources": [{ "kind": "Snowflake", "engine": "snowflake", "server": "acme.snowflakecomputing.com", "database": "FIN" }]
        }],
        "sources": []
    })
    .to_string();
    let bi_summary = json!({
        "dashboardCount": 3,
        "matchedDashboardCount": 1,
        "unmatchedDashboardCount": 2
    })
    .to_string();

    let pg_b_id = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{label_a}', 1, '{{project}}', 'team-a', 'team-a', '#111111'),
                          ('{label_b}', 1, '{{project}}', 'team-b', 'team-b', '#222222')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "isTableHealthEnabled")
                   VALUES ('{pg_b_id}', 1, '{{project}}', 'Warehouse B', 'manual:{pg_b_id}', 'PostgreSQL', true)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId")
                   VALUES ('{pg_id}', '{label_a}'), ('{pg_b_id}', '{label_b}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey",
                                            "schemaName", "name", "assetKind", "lastCollectedAt", "lastChangedAt",
                                            "updateIntervalInSeconds", "lateAt")
                   VALUES ('{tbl_a}', 1, '{{project}}', '{pg_id}', 'public.orders_a', 'public', 'orders_a', 'Table',
                           now(), now() - interval '3 hours', 3600, now() - interval '1 hour'),
                          ('{tbl_b}', 1, '{{project}}', '{pg_b_id}', 'public.orders_b', 'public', 'orders_b', 'Table',
                           now(), now() - interval '4 hours', 3600, now() - interval '2 hours')"#
            ),
            &format!(
                r#"INSERT INTO "DataAssetLabel" ("dataAssetId", "labelId")
                   VALUES ('{tbl_a}', '{label_a}'), ('{tbl_b}', '{label_b}')"#
            ),
            &format!(
                r#"INSERT INTO "DataPipeline" ("_id", "version", "projectId", "pipelineKey", "jobName", "jobNamespace",
                                               "lastRunState", "lastRunStartedAt", "lastErrorMessage",
                                               "circuitBreakerStopsOnLateTables", "circuitBreakerCheckedAt",
                                               "circuitBreakerStoppedAt", "circuitBreakerReasons")
                   VALUES ('{pipe_a}', 1, '{{project}}', 'prod/load_orders_a', 'load_orders_a', 'prod', 'FAIL', now(), 'oom',
                           true, now(), now(), '{cb_reasons}'::jsonb),
                          ('{pipe_b}', 1, '{{project}}', 'prod/load_orders_b', 'load_orders_b', 'prod', 'COMPLETE', now(), NULL,
                           true, now(), now(), '{cb_reasons}'::jsonb)"#
            ),
            &format!(
                r#"INSERT INTO "DataAssetLineage" ("_id", "version", "projectId", "edgeKey", "upstreamDataAssetId",
                                                   "downstreamDataAssetId", "dataPipelineId", "source", "firstSeenAt", "lastSeenAt")
                   VALUES ('{}', 1, '{{project}}', 'e1:{tbl_b}:{tbl_a}', '{tbl_b}', '{tbl_a}', '{pipe_a}', 'Pipeline', now(), now()),
                          ('{}', 1, '{{project}}', 'e2:null:{tbl_a}', NULL, '{tbl_a}', '{pipe_a}', 'Pipeline', now(), now())"#,
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
            &format!(
                r##"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                                              "isCreatedState", "isAcknowledgedState", "isResolvedState")
                    VALUES ('{alert_state}', 1, '{{project}}', 'Triggered', '#ff0000', 1, true, false, false)"##
            ),
            &format!(
                r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                    VALUES ('{alert_sev}', 1, '{{project}}', 'High', 'high', '#ff0000', 1)"##
            ),
            &format!(
                r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumberWithPrefix",
                                        "currentAlertStateId", "alertSeverityId", "createdAt")
                   VALUES ('{alert_id}', 1, '{{project}}', 'orders_a is late', 'ALT-9', '{alert_state}', '{alert_sev}', now())"#
            ),
            &format!(
                r#"INSERT INTO "DataAlert" ("_id", "version", "projectId", "alertId", "dataAssetId", "dataStoreId")
                   VALUES ('{}', 1, '{{project}}', '{alert_id}', '{tbl_a}', '{pg_id}')"#,
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "DataBiConnection" ("_id", "version", "projectId", "name", "tool", "lineageSummary")
                   VALUES ('{bi_id}', 1, '{{project}}', 'Exec PowerBI', 'Power BI', '{bi_summary}'::jsonb)"#
            ),
            &format!(
                r#"INSERT INTO "DataDashboard" ("_id", "version", "projectId", "dataBiConnectionId",
                                                "externalId", "name", "tool", "upstream")
                   VALUES ('{dash_name}', 1, '{{project}}', '{bi_id}', 'd-1', 'Finance Overview', 'Power BI', NULL),
                          ('{dash_up}', 1, '{{project}}', '{bi_id}', 'd-2', 'Exec KPI', 'Power BI', '{upstream_json}'::jsonb),
                          ('{dash_tool}', 1, '{{project}}', '{bi_id}', 'd-3', 'Board Deck', 'Power BI', NULL)"#
            ),
            &format!(
                r#"INSERT INTO "DataDashboardDataAsset" ("dataDashboardId", "dataAssetId")
                   VALUES ('{dash_name}', '{tbl_a}'), ('{dash_name}', '{tbl_b}'), ('{dash_tool}', '{tbl_a}')"#
            ),
            &format!(
                r#"INSERT INTO "DataReconciliation" ("_id", "version", "projectId", "name", "toleranceType",
                                                     "tolerance", "sourceMeasure", "targetMeasure",
                                                     "status", "statusMessage", "statusChangedAt")
                   VALUES ('{rec_drift}', 1, '{{project}}', 'Orders vs Ledger', 'Percent', 1, 'Row Count', 'Row Count',
                           'Drifted', 'off by 5%', now()),
                          ('{rec_err}', 1, '{{project}}', 'Users vs CRM', 'Percent', 1, 'Row Count', 'Row Count',
                           'Failed', 'timed out', now())"#
            ),
        ])
        .await?;

    let (scoped_a, _) = platform
        .member_with(&[
            ("DataObservabilityMember", &[label_a.to_string()][..]),
            ("ReadDataPipeline", &[]),
            ("ReadAlert", &[]),
        ])
        .await?;

    // table_answer (/tables/freshness): full admin sees open alert + writer; scoped_a filters out tbl_b edge!
    let fresh_admin = platform
        .ask(
            &ada,
            "/tables/freshness",
            json!({ "table": "public.orders_a" }),
        )
        .await?;
    assert_eq!(
        fresh_admin["tables"][0]["openAlerts"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        fresh_admin["tables"][0]["writerPipelines"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    let fresh_scoped = platform
        .ask(
            &scoped_a,
            "/tables/freshness",
            json!({ "table": "public.orders_a" }),
        )
        .await?;
    assert_eq!(fresh_scoped["tables"].as_array().map(Vec::len), Some(1));

    // circuit_breaker (/pipelines/{id}/circuit-breaker): unknown pipeline returns 400,
    // and on pipe_a scoped_a only sees tbl_a's reason (tbl_b filtered out)!
    let (st_hidden, _) = platform
        .post(
            &scoped_a,
            &format!("/pipelines/{}/circuit-breaker", Uuid::new_v4()),
            json!({}),
        )
        .await?;
    assert_eq!(st_hidden, StatusCode::BAD_REQUEST);
    let cb_state = platform
        .ask(
            &scoped_a,
            &format!("/pipelines/{pipe_a}/circuit-breaker"),
            json!({}),
        )
        .await?;
    assert_eq!(cb_state["reasons"].as_array().map(Vec::len), Some(1));
    assert_eq!(cb_state["reasons"][0]["table"], json!("public.orders_a"));

    // lineage/map: search matching dashboard name, upstream dataset, BI tool, pipeline + BI connection & store focus + scoped!
    for body in [
        json!({ "search": "Finance" }),
        json!({ "search": "Power BI" }),
        json!({ "dataStoreId": pg_id, "search": "load_orders_a" }),
        json!({ "dataBiConnectionId": bi_id.to_string() }),
        json!({ "dataBiConnectionId": bi_id.to_string(), "dataStoreId": pg_id, "search": "Finance" }),
    ] {
        let m_admin = platform.ask(&ada, "/lineage/map", body.clone()).await?;
        assert!(m_admin["nodes"].is_array());
        let m_scoped = platform.ask(&scoped_a, "/lineage/map", body).await?;
        assert!(m_scoped["nodes"].is_array());
    }

    // attention: both are told of the stopped pipelines and of the reconciliations; scoped_a of
    // tbl_a alone, and of it alone as the reason for a stop!
    for (caller, late, why) in [
        (
            &ada,
            &["public.orders_b", "public.orders_a"][..],
            "public.orders_a is late by 1\u{a0}hour. 1 more reason.",
        ),
        (
            &scoped_a,
            &["public.orders_a"],
            "public.orders_a is late by 1\u{a0}hour.",
        ),
    ] {
        let mut expected = vec![
            json!(["Pipeline Stopped", "load_orders_a", why, null]),
            json!(["Pipeline Stopped", "load_orders_b", why, null]),
            json!([
                "Reconciliation Drifted",
                "Orders vs Ledger",
                "off by 5%",
                null
            ]),
        ];
        expected.extend(late.iter().map(|table| {
            let alert = (*table == "public.orders_a").then_some("ALT-9");
            json!(["Table Late", table, null, alert])
        }));
        expected.push(json!([
            "Reconciliation Could Not Run",
            "Users vs CRM",
            "timed out",
            null
        ]));
        let told: Vec<Value> = platform
            .told(caller)
            .await?
            .iter()
            .map(|item| {
                json!([
                    item["kind"],
                    item["name"],
                    item["message"],
                    item["alert"]["number"]
                ])
            })
            .collect();
        assert_eq!(told, expected);
    }

    Ok(())
}
