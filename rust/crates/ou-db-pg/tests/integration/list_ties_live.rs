//! A list people keep in order, read from a real PostgreSQL (#20566): by its number, and of two
//! rows at one number the older first, whichever way a read asks for the number. Two share a
//! number when the API or Terraform numbers them so.

use ou_db_pg::list_order::{
    from_end_of_list, in_list_order, sort_items, to_list_order_number, to_time, ListOrderItem,
    SortOrder,
};
use ou_db_pg::{
    FindBy, InteractionProps, PgService, PgServiceConfig, SortDirection, SqlxPgExecutor,
};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const PAGE: &str = "22222222-2222-4222-8222-222222222222";

/// The rows of each list: name, the last digit of its ID, its number, how many days old it is. At
/// one number the older has the higher ID.
const ROWS: &[(&str, u8, i32, i32)] = &[
    ("last", 1, 3, 9),
    ("newer", 2, 2, 1),
    ("older", 3, 2, 8),
    ("first", 4, 1, 2),
];

/// A project with a severity, a naming rule for its network devices and a group of its status page
/// for each of [`ROWS`].
async fn seed(pool: &PgPool) -> TestResult {
    let mut statements = vec![
        format!(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"#
        ),
        format!(
            r#"INSERT INTO "StatusPage" (_id, version, "projectId", name, slug)
               VALUES ('{PAGE}', 1, '{PROJECT}', 'Status', 'status')"#
        ),
    ];
    for (name, digit, number, days) in ROWS {
        let id = |list: u8| format!("{list}{digit}000000-0000-4000-8000-000000000000");
        let created = format!("now() - interval '{days} days'");
        statements.extend([
            format!(
                r#"INSERT INTO "AlertSeverity" (_id, version, "projectId", name, slug, color, "order", "createdAt")
                   VALUES ('{}', 1, '{PROJECT}', '{name}', '{name}', '#ef4444', {number}, {created})"#,
                id(1)
            ),
            format!(
                r#"INSERT INTO "NetworkDeviceNamingRule" (_id, version, "projectId", name, "namePattern", priority, "createdAt")
                   VALUES ('{}', 1, '{PROJECT}', '{name}', '{name}-*', {number}, {created})"#,
                id(2)
            ),
            format!(
                r#"INSERT INTO "StatusPageGroup" (_id, version, "projectId", "statusPageId", name, slug, "order", "createdAt")
                   VALUES ('{}', 1, '{PROJECT}', '{PAGE}', '{name}', '{name}', {number}, {created})"#,
                id(3)
            ),
        ]);
    }
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// The rows of `table` as a read gives them that asks for the columns of `sort`, each its way.
async fn read(service: &PgService, table: &str, sort: &[(&str, &str)]) -> TestResult<Vec<Value>> {
    let table = find_pg_table(table).ok_or("no such table")?;
    let mut find = FindBy::new(
        Map::from_iter([("projectId".to_string(), json!(PROJECT))]),
        InteractionProps::root(),
    );
    find.select = Some(Map::from_iter(
        ["name", "order", "priority", "createdAt"]
            .into_iter()
            .filter(|column| table.find_column(column).is_some())
            .map(|column| (column.to_string(), json!(true))),
    ));
    if !sort.is_empty() {
        let asked = |&(column, way): &(&str, &str)| (column.to_string(), json!(way));
        find.sort = Some(Map::from_iter(sort.iter().map(asked)));
        // A map has its keys in the order of the alphabet: which column goes first is said apart,
        // as the API says it.
        find.sort_keys = Some(
            sort.iter()
                .map(|(column, _)| (*column).to_string())
                .collect(),
        );
    }
    let found = service.find_with(table, find).await?;
    Ok(found.rows.into_iter().map(Value::Object).collect())
}

fn names(rows: &[Value]) -> Vec<&str> {
    rows.iter().filter_map(|row| row["name"].as_str()).collect()
}

/// The names a statement of its own reads in `order`.
async fn read_by_hand(pool: &PgPool, table: &str, order: String) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT name FROM "{table}" ORDER BY {order}"#
    )))
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn of_two_at_one_number_a_list_reads_the_older_first() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    for (table, column, way_up, shown) in [
        (
            "AlertSeverity",
            "order",
            "DESC",
            ["first", "older", "newer", "last"],
        ),
        // It counts down: its highest number is its top.
        (
            "NetworkDeviceNamingRule",
            "priority",
            "ASC",
            ["last", "older", "newer", "first"],
        ),
        // One of the five lists that go by their IDs.
        (
            "StatusPageGroup",
            "order",
            "DESC",
            ["first", "newer", "older", "last"],
        ),
    ] {
        let mut from_end = shown;
        from_end.reverse();
        let way_down = if way_up == "DESC" { "ASC" } else { "DESC" };
        let rows = read(&service, table, &[]).await?;
        assert_eq!(names(&rows), shown, "{table}");
        let rows = read(&service, table, &[(column, way_down)]).await?;
        assert_eq!(names(&rows), shown, "{table} from its top");
        let rows = read(&service, table, &[(column, way_up)]).await?;
        assert_eq!(names(&rows), from_end, "{table} from its end");

        assert_eq!(
            read_by_hand(&pool, table, in_list_order(table)).await?,
            shown,
            "{table} by hand"
        );
        assert_eq!(
            read_by_hand(&pool, table, from_end_of_list(table)).await?,
            from_end,
            "{table} by hand from its end"
        );
    }

    // The arithmetic that gives a dragged row its number has the rows in the order they are read.
    for (table, column, counts) in [
        ("AlertSeverity", "order", SortOrder::Ascending),
        ("NetworkDeviceNamingRule", "priority", SortOrder::Descending),
    ] {
        let rows = read(&service, table, &[]).await?;
        let mut items: Vec<ListOrderItem> = rows
            .iter()
            .map(|row| ListOrderItem {
                id: row["name"].as_str().unwrap_or_default().to_string(),
                value: to_list_order_number(row.get(column)),
                created_at: to_time(row.get("createdAt")),
            })
            .collect();
        items.reverse();
        let sorted = sort_items(&items, counts);
        let sorted: Vec<&str> = sorted.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(sorted, names(&rows), "{table}");
    }

    // A read that says itself which of two is first is given that.
    let newest_first = [("order", "ASC"), ("createdAt", "DESC")];
    let rows = read(&service, "AlertSeverity", &newest_first).await?;
    assert_eq!(names(&rows), ["first", "newer", "older", "last"]);

    // So is one the server asks for itself: the column it names first goes first, and not the one
    // that stands first in the alphabet.
    let columns = [
        ("order", SortDirection::Desc),
        ("createdAt", SortDirection::Asc),
    ];
    let severities = find_pg_table("AlertSeverity").ok_or("no severities")?;
    let query = Map::from_iter([("projectId".to_string(), json!(PROJECT))]);
    let find = FindBy::new(query, InteractionProps::root()).in_order_of(&columns);
    let found = service.find_with(severities, find).await?;
    let rows: Vec<Value> = found.rows.into_iter().map(Value::Object).collect();
    assert_eq!(names(&rows), ["last", "older", "newer", "first"]);
    Ok(())
}
