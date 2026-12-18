//! `IncludesAnyOfGroups` against a real PostgreSQL (#15418): a list of monitors filtered by
//! groups of labels holds the monitors that carry at least one label of each group, as Node's
//! `QueryUtil` reads it - the groups ANDed, the labels of a group ORed, an empty group matching
//! nothing - and the operator is refused on a column that is no many-to-many relation.

use ou_db_pg::{DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const STATUS: &str = "22222222-2222-4222-8222-222222222222";
const TEAM_A: &str = "33333333-3333-4333-8333-333333333333";
const TEAM_B: &str = "44444444-4444-4444-8444-444444444444";
const EU: &str = "55555555-5555-4555-8555-555555555555";
const US: &str = "66666666-6666-4666-8666-666666666666";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn object(value: Value) -> Result<Map<String, Value>, String> {
    match value {
        Value::Object(map) => Ok(map),
        other => Err(format!("not an object: {other}")),
    }
}

/// A project, its four labels, and five monitors with the labels their names say.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut statements = vec![
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) VALUES ('{STATUS}', 1, '{PROJECT}', 'Operational', 'operational', '#16a34a', 1)"),
    ];
    for (id, name) in [
        (TEAM_A, "team-a"),
        (TEAM_B, "team-b"),
        (EU, "eu"),
        (US, "us"),
    ] {
        statements.push(format!(
            "INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{id}', 1, '{PROJECT}', '{name}', '{name}', '#0000ff')"
        ));
    }
    let monitors: [(&str, &[&str]); 5] = [
        ("a-eu", &[TEAM_A, EU]),
        ("a-us", &[TEAM_A, US]),
        ("b-eu", &[TEAM_B, EU]),
        ("a", &[TEAM_A]),
        ("eu", &[EU]),
    ];
    for (name, labels) in monitors {
        statements.push(format!(
            "INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, \"monitorType\", \"currentMonitorStatusId\") VALUES (gen_random_uuid(), 1, '{PROJECT}', '{name}', '{name}', 'Manual', '{STATUS}')"
        ));
        for label in labels {
            statements.push(format!(
                "INSERT INTO \"MonitorLabel\" (\"monitorId\", \"labelId\") SELECT _id, '{label}' FROM \"Monitor\" WHERE name = '{name}'"
            ));
        }
    }
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_list_by_label_groups_holds_the_monitors_with_a_label_of_each_group() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let monitors = table("Monitor")?;
    let root = InteractionProps::root();
    let select = object(json!({ "name": true }))?;
    let sort = object(json!({ "name": "ASC" }))?;
    let list = |filter: Value| {
        let service = &service;
        let select = &select;
        let sort = &sort;
        let root = &root;
        async move {
            let query = object(json!({ "projectId": PROJECT, "labels": filter }))?;
            let found = service
                .find_by(
                    monitors,
                    query,
                    Some(select),
                    Some(sort),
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
    let groups = |groups: Value| json!({ "_type": "IncludesAnyOfGroups", "value": groups });

    // The widget's team, and one of the regions picked.
    assert_eq!(
        list(groups(json!([[TEAM_A], [EU, US]]))).await?,
        vec!["a-eu", "a-us"]
    );
    // Either team, in the EU.
    assert_eq!(
        list(groups(json!([[TEAM_A, TEAM_B], [EU]]))).await?,
        vec!["a-eu", "b-eu"]
    );
    // One group: any of its labels; an id the group repeats counts once.
    assert_eq!(
        list(groups(json!([[TEAM_A, TEAM_A]]))).await?,
        vec!["a", "a-eu", "a-us"]
    );
    assert_eq!(
        list(groups(json!([[TEAM_B, US]]))).await?,
        vec!["a-us", "b-eu"]
    );
    // An empty group matches nothing.
    assert!(list(groups(json!([[TEAM_A], []]))).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn label_groups_are_refused_as_node_refused_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let monitors = table("Monitor")?;
    let root = InteractionProps::root();
    let refusal = |query: Value| {
        let service = &service;
        let root = &root;
        async move {
            let query = object(query)?;
            match service
                .find_by(monitors, query, None, None, 0, 100, root, false)
                .await
            {
                Err(DbError::BadData(message)) => Ok(message),
                other => Err(format!("not refused: {other:?}").into()),
            }
        }
    };
    let groups = |groups: Value| json!({ "_type": "IncludesAnyOfGroups", "value": groups });
    for (filter, message) in [
        (
            json!({ "name": groups(json!([["a"]])) }),
            "IncludesAnyOfGroups requires a many-to-many entity relation.",
        ),
        (
            json!({ "currentMonitorStatus": groups(json!([[STATUS]])) }),
            "IncludesAnyOfGroups requires a many-to-many entity relation.",
        ),
        (
            json!({ "labels": groups(json!([])) }),
            "IncludesAnyOfGroups requires between 1 and 32 groups.",
        ),
        (
            json!({ "labels": groups(json!([[TEAM_A], "eu"])) }),
            "IncludesAnyOfGroups requires arrays of at most 1000 ids.",
        ),
        (
            json!({ "labels": groups(json!([[TEAM_A, ""]])) }),
            "IncludesAnyOfGroups ids must be nonempty strings of at most 256 characters.",
        ),
    ] {
        let mut query = object(json!({ "projectId": PROJECT }))?;
        query.extend(object(filter)?);
        let answer: Result<String, Box<dyn std::error::Error>> =
            refusal(Value::Object(query)).await;
        assert_eq!(answer?, message);
    }
    Ok(())
}
