//! `DataProduct` and `DataIssueReport`: a product's freshness SLA is checked and tidied as it is
//! saved, it gets a badge token and its monitor and SLO go with it; a report says whether an
//! alert was already open on its table or a table directly upstream.

use crate::support::{admin, new_id, refusal, text, Harness, TestResult, PROJECT};
use serde_json::{json, Value};

const PRODUCTS: &str = "DataProduct";

#[tokio::test]
async fn a_product_promises_freshness_and_takes_its_monitor_and_slo_with_it() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    for (data, expected) in [
        (
            json!({"name": "Revenue"}),
            "A data product needs a freshness SLA: a time of day its data lands by, a maximum age, or both.",
        ),
        (
            json!({"name": "Revenue", "freshByTimeOfDay": "7am"}),
            "Fresh By is a time of day in UTC, written HH:MM, such as 07:00.",
        ),
        (
            json!({"name": "Revenue", "maxDataAgeInMinutes": 5}),
            "Maximum Data Age is a whole number of minutes, from 15 to 10080 (a week).",
        ),
        (
            json!({"name": "Revenue", "freshByTimeOfDay": "07:00", "slaTargetPercentage": 100}),
            "The SLA target is a percentage from 50 to 99.999.",
        ),
    ] {
        assert_eq!(refusal(h.create(PRODUCTS, data, &admin()).await), expected);
    }
    assert_eq!(h.count(PRODUCTS).await?, 0);
    let id = h
        .create(
            PRODUCTS,
            json!({"name": "Revenue", "freshByTimeOfDay": " 7:00 "}),
            &admin(),
        )
        .await?;
    let row = h.row(PRODUCTS, &id).await?;
    assert_eq!(text(&row, "freshByTimeOfDay"), Some("07:00"));
    assert_eq!(row["slaTargetPercentage"].as_f64(), Some(99.0));
    // Its badge token, kept encrypted, reads back as a new id.
    let read = h
        .service
        .find_one_by_id(
            crate::support::table_of(PRODUCTS)?,
            uuid::Uuid::parse_str(&id)?,
            Some(&crate::support::object(json!({"badgeToken": true}))),
            &ou_db_pg::InteractionProps::root(),
        )
        .await?
        .ok_or("the product is not there")?;
    assert!(text(&read, "badgeToken").is_some_and(|token| uuid::Uuid::parse_str(token).is_ok()));
    assert_ne!(text(&row, "badgeToken"), text(&read, "badgeToken"));
    // An update is checked against the product as it will be saved.
    assert_eq!(
        refusal(
            h.update(PRODUCTS, &id, json!({"freshByTimeOfDay": ""}), &admin())
                .await
        ),
        "A data product needs a freshness SLA: a time of day its data lands by, a maximum age, or both."
    );
    h.update(
        PRODUCTS,
        &id,
        json!({"freshByTimeOfDay": "", "maxDataAgeInMinutes": 120}),
        &admin(),
    )
    .await?;
    let row = h.row(PRODUCTS, &id).await?;
    assert_eq!(row["freshByTimeOfDay"], Value::Null);
    assert_eq!(row["maxDataAgeInMinutes"], json!(120));
    h.update(PRODUCTS, &id, json!({"freshByTimeOfDay": "8:30"}), &admin())
        .await?;
    assert_eq!(
        text(&h.row(PRODUCTS, &id).await?, "freshByTimeOfDay"),
        Some("08:30")
    );
    // Its monitor and SLO, made by the products' sync, go with it.
    let (status, monitor, slo) = (new_id(), new_id(), new_id());
    h.exec(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority") VALUES ($1::uuid, 1, $2::uuid, 'Operational', 'operational', '#00ff00', 1)"#,
        &[&status, PROJECT],
    )
    .await?;
    h.exec(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId") VALUES ($1::uuid, 1, $2::uuid, 'Revenue freshness', $1, 'Manual', $3::uuid)"#,
        &[&monitor, PROJECT, &status],
    )
    .await?;
    h.exec(
        r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug", "targetPercentage") VALUES ($1::uuid, 1, $2::uuid, 'Revenue fresh', $1, 99)"#,
        &[&slo, PROJECT],
    )
    .await?;
    // Its monitor and SLO are the products' sync's to make, never a caller's to name.
    assert_eq!(
        refusal(
            h.create(
                PRODUCTS,
                json!({"name": "Orders", "maxDataAgeInMinutes": 60, "monitorId": monitor}),
                &admin(),
            )
            .await
        ),
        "User is not allowed to create on monitorId column of Data Product. No permission allows it: the column is set by the server, not by a request."
    );
    h.exec(
        r#"UPDATE "DataProduct" SET "monitorId" = $2::uuid, "serviceLevelObjectiveId" = $3::uuid WHERE "_id" = $1::uuid"#,
        &[&id, &monitor, &slo],
    )
    .await?;
    assert_eq!(h.delete(PRODUCTS, &id, &admin()).await?, 1);
    assert!(!h.exists(PRODUCTS, &id).await?);
    assert!(!h.exists("Monitor", &monitor).await?);
    assert!(!h.exists("ServiceLevelObjective", &slo).await?);
    Ok(())
}

/// A table of a store of the project; its id.
async fn table(h: &Harness, store: &str, name: &str) -> TestResult<String> {
    let id = new_id();
    h.exec(
        r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "name") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, $4)"#,
        &[&id, PROJECT, store, name],
    )
    .await?;
    Ok(id)
}

/// A person's report that `asset`'s data looks wrong, claiming OneUptime caught it first; its id.
async fn report(h: &Harness, asset: &str) -> TestResult<String> {
    Ok(h.create(
        "DataIssueReport",
        json!({"dataAssetId": asset, "note": "The numbers look off", "wasCaughtFirst": true}),
        &admin(),
    )
    .await?)
}

#[tokio::test]
async fn a_report_is_caught_first_when_an_alert_is_open_on_its_table_or_upstream() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let store = new_id();
    h.exec(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind") VALUES ($1::uuid, 1, $2::uuid, 'Warehouse', $1, 'PostgreSQL')"#,
        &[&store, PROJECT],
    )
    .await?;
    let orders = table(&h, &store, "orders").await?;
    let raw_orders = table(&h, &store, "raw_orders").await?;
    let customers = table(&h, &store, "customers").await?;
    // raw_orders feeds orders.
    h.exec(
        r#"INSERT INTO "DataAssetLineage" ("_id", "version", "projectId", "upstreamDataAssetId", "downstreamDataAssetId", "edgeKey", "firstSeenAt", "lastSeenAt") VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, $3::uuid, 'raw_orders>orders', NOW(), NOW())"#,
        &[PROJECT, &raw_orders, &orders],
    )
    .await?;
    let (created, resolved, closed, severity) = (new_id(), new_id(), new_id(), new_id());
    for (id, name, order, is_resolved) in [
        (&created, "Created", "1", "false"),
        (&resolved, "Resolved", "2", "true"),
        (&closed, "Closed", "3", "false"),
    ] {
        h.exec(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isResolvedState") VALUES ($1::uuid, 1, $2::uuid, $3, '#000000', $4::int, $5::boolean)"#,
            &[id, PROJECT, name, order, is_resolved],
        )
        .await?;
    }
    h.exec(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1::uuid, 1, $2::uuid, 'High', 'high', '#ff0000', 1)"#,
        &[&severity, PROJECT],
    )
    .await?;
    let alert_on = |asset: String, state: String| {
        let (h, severity) = (&h, severity.clone());
        async move {
            let alert = new_id();
            h.exec(
                r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId") VALUES ($1::uuid, 1, $2::uuid, 'Late', $3::uuid, $4::uuid)"#,
                &[&alert, PROJECT, &state, &severity],
            )
            .await?;
            h.exec(
                r#"INSERT INTO "DataAlert" ("_id", "version", "projectId", "alertId", "dataAssetId") VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, $3::uuid)"#,
                &[PROJECT, &alert, &asset],
            )
            .await?;
            TestResult::Ok(())
        }
    };
    // A resolved alert on the table, and one in a state after Resolved, open nothing.
    alert_on(orders.clone(), resolved.clone()).await?;
    alert_on(orders.clone(), closed.clone()).await?;
    // Whether OneUptime caught it first is not the reporter's to say.
    assert_eq!(
        refusal(
            h.create(
                "DataIssueReport",
                json!({"dataAssetId": orders, "note": "The numbers look off", "wasCaughtFirst": true}),
                &admin(),
            )
            .await
        ),
        "User is not allowed to create on wasCaughtFirst column of Data Issue Report. No permission allows it: the column is set by the server, not by a request."
    );
    let missed = report(&h, &orders).await?;
    assert_eq!(
        h.row("DataIssueReport", &missed).await?["wasCaughtFirst"],
        json!(false)
    );
    // An open alert directly upstream catches it.
    alert_on(raw_orders.clone(), created.clone()).await?;
    let caught = report(&h, &orders).await?;
    assert_eq!(
        h.row("DataIssueReport", &caught).await?["wasCaughtFirst"],
        json!(true)
    );
    // Not one downstream: customers has no alert of its own, nor above it.
    let elsewhere = report(&h, &customers).await?;
    assert_eq!(
        h.row("DataIssueReport", &elsewhere).await?["wasCaughtFirst"],
        json!(false)
    );
    Ok(())
}
