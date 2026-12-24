//! A data product's monitor and SLO: made as the person who saves the product, and brought in
//! step with it when it changes.

use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

/// The project's monitor statuses and severities: what a product's monitor starts from.
struct Seed {
    operational: Uuid,
    degraded: Uuid,
    minor: Uuid,
    low: Uuid,
}

async fn seed(platform: &Platform) -> TestResult<Seed> {
    let made = Seed {
        operational: Uuid::new_v4(),
        degraded: Uuid::new_v4(),
        minor: Uuid::new_v4(),
        low: Uuid::new_v4(),
    };
    let Seed {
        operational,
        degraded,
        minor,
        low,
    } = made;
    let (offline, critical, high) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority",
                                                "isOperationalState", "isOfflineState")
                   VALUES ('{operational}', 1, '{{project}}', 'Operational', 'operational', '#00ff00', 1, true, false),
                          ('{degraded}', 1, '{{project}}', 'Degraded', 'degraded', '#ffff00', 2, false, false),
                          ('{offline}', 1, '{{project}}', 'Offline', 'offline', '#ff0000', 3, false, true)"##
            ),
            &format!(
                r##"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{critical}', 1, '{{project}}', 'Critical', 'critical', '#ff0000', 1),
                          ('{minor}', 1, '{{project}}', 'Minor', 'minor', '#ffff00', 2)"##
            ),
            &format!(
                r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{high}', 1, '{{project}}', 'High', 'high', '#ff0000', 1),
                          ('{low}', 1, '{{project}}', 'Low', 'low', '#ffff00', 2)"##
            ),
        ])
        .await?;
    Ok(made)
}

async fn product(platform: &Platform, name: &str, target: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataProduct" ("_id", "version", "projectId", "name", "slaTargetPercentage")
               VALUES ('{id}', 1, '{{project}}', '{name}', {target})"#
        )])
        .await?;
    Ok(id)
}

/// One row `sql` reads, `{project}` standing for the project.
async fn row(platform: &Platform, sql: &str) -> TestResult<Value> {
    Ok(platform
        .read(sql)
        .await?
        .into_iter()
        .next()
        .unwrap_or_default())
}

#[tokio::test]
async fn a_products_sync_makes_its_monitor_and_slo_and_keeps_them_in_step() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectOwner").await?;
    let seed = seed(&platform).await?;
    let revenue = product(&platform, "Revenue", "99.5").await?;
    let path = format!("/data-products/{revenue}/sync");

    let synced = platform.ask(&ada, &path, json!({})).await?;
    let monitor = synced["monitorId"].as_str().unwrap_or_default().to_string();
    let slo = synced["serviceLevelObjectiveId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    // The product keeps what was made for it.
    assert_eq!(
        row(
            &platform,
            &format!(
                r#"SELECT "monitorId"::text AS "monitor", "serviceLevelObjectiveId"::text AS "slo"
                   FROM "DataProduct" WHERE "_id" = '{revenue}'"#
            )
        )
        .await?,
        json!({ "monitor": monitor, "slo": slo })
    );
    // A Metrics monitor over the product's late tables: degraded while one is late, at the least
    // severe levels.
    let made = row(
        &platform,
        &format!(
            r#"SELECT "name", "monitorType", "description", "monitorSteps" FROM "Monitor"
               WHERE "_id" = '{monitor}' AND "projectId" = '{{project}}'"#
        ),
    )
    .await?;
    assert_eq!(made["name"], "Revenue - Data Product");
    assert_eq!(made["monitorType"], "Metrics");
    assert!(
        made["description"]
            .as_str()
            .unwrap_or_default()
            .starts_with(
                "Degraded while a table of the data product \"Revenue\" is late by its SLA"
            ),
        "{made}"
    );
    let steps = made["monitorSteps"].to_string();
    for expected in [
        "oneuptime.data.product.late_tables".to_string(),
        format!("\"oneuptime.data.product.id\":\"{revenue}\""),
        format!("\"monitorStatusId\":\"{}\"", seed.degraded),
        format!("\"defaultMonitorStatusId\":\"{}\"", seed.operational),
        format!("\"value\":\"{}\"", seed.minor),
        format!("\"value\":\"{}\"", seed.low),
        "[Data] Revenue is late".to_string(),
    ] {
        assert!(steps.contains(&expected), "{expected} in {steps}");
    }
    // Its SLO: the monitor's uptime against the product's target, over thirty rolling days.
    assert_eq!(
        row(
            &platform,
            &format!(
                r#"SELECT "name", "sliType", "targetPercentage"::float8 AS "target", "windowType", "windowDays"
                   FROM "ServiceLevelObjective" WHERE "_id" = '{slo}' AND "projectId" = '{{project}}'"#
            )
        )
        .await?,
        json!({ "name": "Revenue freshness", "sliType": "Monitor Uptime", "target": 99.5,
                "windowType": "Rolling", "windowDays": 30 })
    );
    assert_eq!(
        platform
            .read(&format!(
                r#"SELECT "monitorId"::text AS "monitor" FROM "ServiceLevelObjectiveMonitor"
                   WHERE "serviceLevelObjectiveId" = '{slo}'"#
            ))
            .await?,
        vec![json!({ "monitor": monitor })]
    );

    // Renamed, with a new target: the same monitor and SLO, in step, with what people chose in
    // the monitor meanwhile.
    let policy = platform.choose_in_monitor(&monitor).await?;
    platform
        .run(&[&format!(
            r#"UPDATE "DataProduct" SET "name" = 'Revenue v2', "slaTargetPercentage" = 99.9
               WHERE "_id" = '{revenue}'"#
        )])
        .await?;
    let again = platform.ask(&ada, &path, json!({})).await?;
    assert_eq!(again, synced);
    assert_eq!(
        row(
            &platform,
            &format!(r#"SELECT "name" FROM "Monitor" WHERE "_id" = '{monitor}'"#)
        )
        .await?["name"],
        "Revenue v2 - Data Product"
    );
    assert_eq!(
        row(
            &platform,
            &format!(
                r#"SELECT "name", "targetPercentage"::float8 AS "target"
                   FROM "ServiceLevelObjective" WHERE "_id" = '{slo}'"#
            )
        )
        .await?,
        json!({ "name": "Revenue v2 freshness", "target": 99.9 })
    );
    let made = platform.chosen_in_monitor(&monitor, policy).await?;
    assert_eq!(made["name"], "Revenue v2 is late");

    // Somebody has the monitor read something else: the sync leaves it as it is and says so. The
    // SLO is in step all the same.
    let mut steps = platform.steps_of(&monitor).await?;
    let queries =
        "/value/monitorStepsInstanceArray/0/value/metricMonitor/metricViewConfig/queryConfigs";
    let query = steps
        .pointer_mut(queries)
        .ok_or("the monitor has no query")?;
    query[0]["metricQueryData"]["filterData"]["metricName"] = json!("orders.late");
    platform.save_steps(&monitor, &steps).await?;
    platform
        .run(&[&format!(
            r#"UPDATE "DataProduct" SET "name" = 'Revenue v3', "slaTargetPercentage" = 99
               WHERE "_id" = '{revenue}'"#
        )])
        .await?;
    let left = "Somebody changed its monitor, and what this data product says is not found there any more. The monitor was left as it is. Change it on its own page, or delete it and save the data product again to get a new one.";
    assert_eq!(
        platform.post(&ada, &path, json!({})).await?,
        (StatusCode::BAD_REQUEST, refused(left))
    );
    assert_eq!(platform.steps_of(&monitor).await?, steps);
    assert_eq!(
        row(
            &platform,
            &format!(
                r#"SELECT m."name" AS "monitor", s."name" AS "slo"
                   FROM "Monitor" m, "ServiceLevelObjective" s
                   WHERE m."_id" = '{monitor}' AND s."_id" = '{slo}'"#
            )
        )
        .await?,
        json!({ "monitor": "Revenue v2 - Data Product", "slo": "Revenue v3 freshness" })
    );

    // Someone deleted the monitor on the Monitors page: the next sync makes another.
    platform
        .run(&[&format!(
            r#"UPDATE "Monitor" SET "deletedAt" = now() WHERE "_id" = '{monitor}'"#
        )])
        .await?;
    let remade = platform.ask(&ada, &path, json!({})).await?;
    assert_ne!(remade["monitorId"], synced["monitorId"]);
    assert_eq!(
        remade["serviceLevelObjectiveId"],
        synced["serviceLevelObjectiveId"]
    );
    assert_eq!(
        row(
            &platform,
            &format!(
                r#"SELECT "monitorId"::text AS "monitor" FROM "DataProduct" WHERE "_id" = '{revenue}'"#
            )
        )
        .await?["monitor"],
        remade["monitorId"]
    );
    Ok(())
}

#[tokio::test]
async fn a_products_sync_is_refused_in_nodes_words() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectOwner").await?;
    let revenue = product(&platform, "Revenue", "NULL").await?;
    // Nothing to build a monitor from yet.
    let (status, answer) = platform
        .post(&ada, &format!("/data-products/{revenue}/sync"), json!({}))
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("This project is missing an operational or degraded monitor status, or an incident or alert severity. Add them in Settings, then save the data product again.")
        )
    );
    seed(&platform).await?;
    for (path, why) in [
        (
            format!("/data-products/{}/sync", Uuid::new_v4()),
            "Data product not found.",
        ),
        ("/data-products/nope/sync".to_string(), "Not found."),
    ] {
        let (status, answer) = platform.post(&ada, &path, json!({})).await?;
        assert_eq!(
            (status, answer),
            (StatusCode::BAD_REQUEST, refused(why)),
            "{path}"
        );
    }
    // A product with no target gets the default one.
    let synced = platform
        .ask(&ada, &format!("/data-products/{revenue}/sync"), json!({}))
        .await?;
    let slo = synced["serviceLevelObjectiveId"]
        .as_str()
        .unwrap_or_default();
    assert_eq!(
        row(
            &platform,
            &format!(
                r#"SELECT "targetPercentage"::float8 AS "target" FROM "ServiceLevelObjective"
                   WHERE "_id" = '{slo}'"#
            )
        )
        .await?["target"],
        99.0
    );
    // Reading Data Observability is not enough to set up a product's monitor.
    let viewer = platform.member("Viewer").await?;
    let (status, _) = platform
        .post(
            &viewer,
            &format!("/data-products/{revenue}/sync"),
            json!({}),
        )
        .await?;
    assert_ne!(status, StatusCode::OK);
    Ok(())
}
