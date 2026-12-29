//! What the points that a monitor's checks write say of the monitor: its labels and custom fields
//! (#17614) and the network site it is at (#22009), and those of a server which network interface
//! they are of (#17615).

use super::complete_monitoring::{
    attach_probe, build_evaluator_and_store, seed_monitor, seed_probe_row, seed_project_fixture,
    single_criteria_steps,
};
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::testing::fresh_pool;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::history::ClickHouseMonitorSeriesReader;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

/// Gives `monitor` custom fields and three labels, of which one was deleted since.
async fn describe(pool: &PgPool, project: Uuid, monitor: Uuid) -> TestResult {
    let fields = json!({ "Cost Center": 4200.0, "Regions": ["eu", "us"], "Runbook": " " });
    sqlx::query(r#"UPDATE "Monitor" SET "customFields" = $2 WHERE "_id" = $1"#)
        .bind(monitor)
        .bind(fields)
        .execute(pool)
        .await?;
    for (name, is_deleted) in [
        ("Product: Checkout", false),
        ("urgent", false),
        ("Product: Search", true),
    ] {
        let label = Uuid::new_v4();
        sqlx::query(
            r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "deletedAt")
                VALUES ($1, 1, $2, $3, $1::text, '#3b82f6', CASE WHEN $4 THEN now() END)"##,
        )
        .bind(label)
        .bind(project)
        .bind(name)
        .bind(is_deleted)
        .execute(pool)
        .await?;
        sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
            .bind(monitor)
            .bind(label)
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// A point that is stored: its metric, its value and its attributes.
pub(super) type Point = (String, f64, BTreeMap<String, String>);

pub(super) async fn points_of(
    clickhouse: &ClickHouseClient,
    monitor: Uuid,
) -> TestResult<Vec<Point>> {
    let sql = format!(
        "SELECT name, value, attributes FROM MetricItemV3
         WHERE primaryEntityId = '{monitor}'
           AND arraySort(attributeKeys) = arraySort(mapKeys(attributes))
         ORDER BY name, value"
    );
    let rows: Vec<Value> = clickhouse.query_json_rows(&sql).await?;
    rows.into_iter()
        .map(|row| {
            let name = row["name"].as_str().ok_or("a name")?.to_string();
            let value = row["value"].as_f64().ok_or("a value")?;
            let attributes = serde_json::from_value(row["attributes"].clone())?;
            Ok((name, value, attributes))
        })
        .collect()
}

/// Puts `monitor` at a network site of its own, which has this code.
async fn put_at_site(
    pool: &PgPool,
    project: Uuid,
    monitor: Uuid,
    code: Option<&str>,
) -> TestResult<String> {
    let site: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkSite" ("version", "projectId", "name", "slug", "code")
           VALUES (1, $1, 'Store 12', gen_random_uuid()::text, $2) RETURNING "_id""#,
    )
    .bind(project)
    .bind(code)
    .fetch_one(pool)
    .await?;
    sqlx::query(r#"UPDATE "Monitor" SET "siteId" = $2 WHERE "_id" = $1"#)
        .bind(monitor)
        .bind(site)
        .execute(pool)
        .await?;
    Ok(site.to_string())
}

/// The attributes whose names start with `prefix`.
fn named<'a>(attributes: &'a BTreeMap<String, String>, prefix: &str) -> Vec<(&'a str, &'a str)> {
    let attributes = attributes
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()));
    attributes
        .filter(|(key, _)| key.starts_with(prefix))
        .collect()
}

#[tokio::test]
async fn each_point_of_a_monitor_says_its_labels_custom_fields_and_site() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let tables = fresh_clickhouse_tables(&["MetricItemV3"]).await?;
    let (_tables, clickhouse) = ou_testkit::or_skip!(tables);
    let seeded = seed_project_fixture(&pool).await?;
    let project = seeded.project_id;
    let lock = Arc::new(LocalCacheBackend::new(100));
    let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
    let reader = ClickHouseMonitorSeriesReader::new(clickhouse.clone());
    let evaluator = evaluator.with_series_reader(Arc::new(reader));
    let probe = seed_probe_row(&pool, project, "Frankfurt", "connected", false).await?;
    let mut monitors = Vec::new();
    for kind in [monitor_type::CUSTOM_JS_CODE, monitor_type::SERVER] {
        let never = json!([{ "checkOn": "Is Online", "filterType": "False" }]);
        let steps = single_criteria_steps("step", "down", &seeded, never, None);
        let monitor = seed_monitor(&pool, &store, &seeded, kind, steps, None, true).await?;
        describe(&pool, project, monitor).await?;
        monitors.push(monitor);
    }
    let [script, server] = monitors[..] else {
        return Err("two monitors".into());
    };
    attach_probe(&pool, project, script, probe, true).await?;
    let site_of_script = put_at_site(&pool, project, script, Some("NY-12")).await?;
    let site_of_server = put_at_site(&pool, project, server, None).await?;

    let now = Utc::now();
    let measured = json!({
        "name": "cart.size", "value": 3,
        "attributes": { "region": "eu", "oneuptime.label.product": "the script's own" },
    });
    // A script that watches several sites says which one a value is of.
    let elsewhere =
        json!({ "name": "stock", "value": 7, "attributes": { "siteName": "Warehouse" } });
    let ran = json!({
        "monitorId": script, "probeId": probe, "monitorStepId": "step", "isOnline": true,
        "customCodeMonitorResponse": { "executionTimeInMS": 12.5, "capturedMetrics": [measured, elsewhere] },
    });
    evaluator.evaluate_probe_response(&ran, now).await?;
    let interface = |name: &str, received: u32| {
        json!({
            "interfaceName": name, "bytesReceived": received, "bytesSent": received + 1,
            "packetsReceived": 1, "packetsSent": 2, "errorsIn": 0, "errorsOut": 0,
            "dropsIn": 0, "dropsOut": 0,
        })
    };
    let reported = json!({
        "monitorId": server, "requestReceivedAt": now, "isOnline": true,
        "basicInfrastructureMetrics": {
            "cpuMetrics": { "percentUsed": 12, "cores": 4 },
            "networkMetrics": { "interfaces": [interface("eth0", 100), interface("docker0", 200)] },
        },
    });
    evaluator
        .evaluate_server_monitor(&reported, None, now)
        .await?;

    let of_script = points_of(&clickhouse, script).await?;
    let of_server = points_of(&clickhouse, server).await?;
    let names: Vec<&str> = of_script.iter().map(|(name, ..)| name.as_str()).collect();
    assert!(names.contains(&"custom.monitor.cart.size"), "{names:?}");
    assert!(names.len() >= 3, "{names:?}");
    let described = [
        ("oneuptime.customField.cost_center", "4200"),
        ("oneuptime.customField.regions", "eu, us"),
        ("oneuptime.label.product", "Checkout"),
        ("oneuptime.label.urgent", "true"),
    ];
    let site_of_script = vec![
        ("siteCode", "NY-12"),
        ("siteId", site_of_script.as_str()),
        ("siteName", "Store 12"),
    ];
    let site_of_server = vec![
        ("siteId", site_of_server.as_str()),
        ("siteName", "Store 12"),
    ];
    for (monitor, points, site) in [
        (script, &of_script, site_of_script),
        (server, &of_server, site_of_server),
    ] {
        for (name, _, attributes) in points {
            assert_eq!(named(attributes, "oneuptime."), described, "{name}");
            let is_elsewhere = name == "custom.monitor.stock";
            let of_its_own = vec![("siteName", "Warehouse")];
            let expected = if is_elsewhere { &of_its_own } else { &site };
            assert_eq!(&named(attributes, "site"), expected, "{name}");
            let of = attributes.get("monitorId").map(String::as_str);
            assert_eq!(of, Some(monitor.to_string().as_str()), "{name}");
        }
    }
    let region = of_script
        .iter()
        .find(|(name, ..)| name == "custom.monitor.cart.size")
        .and_then(|(.., attributes)| attributes.get("region"));
    assert_eq!(region.map(String::as_str), Some("eu"));

    let received: Vec<(&str, f64)> = of_server
        .iter()
        .filter(|(name, ..)| name == "oneuptime.monitor.network.bytes.received.total")
        .filter_map(|(_, value, attributes)| {
            Some((attributes.get("interfaceName")?.as_str(), *value))
        })
        .collect();
    assert_eq!(received, [("eth0", 100.0), ("docker0", 200.0)]);
    Ok(())
}
