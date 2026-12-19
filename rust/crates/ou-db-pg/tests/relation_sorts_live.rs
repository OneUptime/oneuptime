//! A list's sort through a relation and `{ direction, nulls }` against a real PostgreSQL (#15417):
//! the orders the Dashboard's list widgets send when a viewer sorts a column - a monitor list by
//! status (its status's place in the project's list), any text column Z to A with the monitors
//! that hold none last - read as Node's TypeORM read them, a related record that is deleted holding
//! no value.

use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const DOWN: &str = "22222222-2222-4222-8222-222222222222";
const DEGRADED: &str = "33333333-3333-4333-8333-333333333333";
const UP: &str = "44444444-4444-4444-8444-444444444444";
const RETIRED: &str = "55555555-5555-4555-8555-555555555555";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn object(value: Value) -> Result<Map<String, Value>, String> {
    match value {
        Value::Object(map) => Ok(map),
        other => Err(format!("not an object: {other}")),
    }
}

/// A project's statuses, worst first by their priority, one of them deleted, and a monitor in each,
/// some with a description.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut statements = vec![format!(
        "INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"
    )];
    for (id, name, priority) in [
        (UP, "Operational", 1),
        (DEGRADED, "Degraded", 2),
        (DOWN, "Offline", 3),
        (RETIRED, "Retired", 4),
    ] {
        statements.push(format!(
            "INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) VALUES ('{id}', 1, '{PROJECT}', '{name}', '{}', '#16a34a', {priority})",
            name.to_lowercase()
        ));
    }
    for (name, status, description) in [
        ("api", DOWN, Some("checks the API")),
        ("web", UP, None),
        ("db", DEGRADED, Some("checks the database")),
        ("cron", RETIRED, None),
        ("cache", UP, Some("checks the cache")),
    ] {
        let description = description.map_or("NULL".to_string(), |text| format!("'{text}'"));
        statements.push(format!(
            "INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, description, \"monitorType\", \"currentMonitorStatusId\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{name}', '{name}', {description}, 'Manual', '{status}')"
        ));
    }
    // The status a monitor is in is deleted: it holds no status to sort by.
    statements.push(format!(
        "UPDATE \"MonitorStatus\" SET \"deletedAt\" = now() WHERE _id = '{RETIRED}'"
    ));
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_list_reads_the_order_its_widget_sends() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let monitors = table("Monitor")?;
    let root = InteractionProps::root();
    let select = object(json!({ "name": true }))?;
    let names = |sort: Value| {
        let service = &service;
        let select = &select;
        let root = &root;
        async move {
            let sort = object(sort)?;
            let found = service
                .find_by(
                    monitors,
                    object(json!({ "projectId": PROJECT }))?,
                    Some(select),
                    Some(&sort),
                    0,
                    100,
                    root,
                    false,
                )
                .await?;
            Ok::<Vec<String>, Box<dyn std::error::Error>>(
                found
                    .rows
                    .iter()
                    .filter_map(|row| row.get("name").and_then(Value::as_str).map(str::to_string))
                    .collect(),
            )
        }
    };

    // By status, worst first, a monitor whose status is gone last; then by name.
    assert_eq!(
        names(json!({
            "currentMonitorStatus": { "priority": { "direction": "DESC", "nulls": "LAST" } },
            "name": "ASC",
        }))
        .await?,
        vec!["api", "db", "cache", "web", "cron"]
    );
    // Best first: the one with no status still last, as asked.
    assert_eq!(
        names(json!({
            "currentMonitorStatus": { "priority": { "direction": "ASC", "nulls": "LAST" } },
            "name": "ASC",
        }))
        .await?,
        vec!["cache", "web", "db", "api", "cron"]
    );
    // Postgres's own place without `nulls`: first when descending.
    assert_eq!(
        names(json!({ "currentMonitorStatus": { "priority": "DESC" } }))
            .await?
            .first()
            .map(String::as_str),
        Some("cron")
    );
    // A text column Z to A, the monitors that hold none at the bottom.
    assert_eq!(
        names(json!({ "description": { "direction": "DESC", "nulls": "LAST" } })).await?[..3],
        ["db", "cache", "api"]
    );
    // By a related record's name, and through it by its project's.
    assert_eq!(
        names(json!({ "currentMonitorStatus": { "name": "ASC" }, "name": "ASC" })).await?,
        vec!["db", "api", "cache", "web", "cron"]
    );
    assert_eq!(
        names(json!({ "project": { "name": "ASC" }, "name": "DESC" })).await?,
        vec!["web", "db", "cron", "cache", "api"]
    );
    Ok(())
}
