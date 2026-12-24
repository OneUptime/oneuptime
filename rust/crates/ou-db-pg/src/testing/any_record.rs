//! A record of any kind, for the tests that go over all of them.

use super::TestingError;
use crate::query::is_virtual_column;
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use ou_testkit::quote_pg_ident;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The record `id` of `table` in `project`, as JSON that PostgreSQL reads, with a value in each
/// column `is_filled` asks for: another than its default, and a reference names a record of the
/// same `id`.
pub fn any_record(
    table: &PgTableDescriptor,
    id: Uuid,
    project: Uuid,
    is_filled: impl Fn(&PgColumnDescriptor) -> bool,
) -> Map<String, Value> {
    let mut row: Map<String, Value> = table
        .columns()
        .iter()
        // Worked out on every read, and stored nowhere.
        .filter(|column| !is_virtual_column(table.table_name, column.name))
        .filter(|column| column.name != "deletedAt" && is_filled(column))
        .map(|column| (column.name.to_string(), any_value(column, id)))
        .collect();
    row.insert("_id".to_string(), json!(id));
    // The database asks for it, and OneUptime writes it.
    row.insert("version".to_string(), json!(1));
    if let Some(column) = table.tenant_column.filter(|column| *column != "_id") {
        row.insert(column.to_string(), json!(project));
    }
    // The database lets no rule with conditions of its own be on under its old switch.
    if row.contains_key("criteria") && row.contains_key("isEnabled") {
        row.insert("isEnabled".to_string(), json!(false));
    }
    row
}

fn any_value(column: &PgColumnDescriptor, id: Uuid) -> Value {
    let default = column.default_value;
    let words = column.allowed_values();
    if let Some(word) = words
        .iter()
        .find(|word| Some(**word) != default)
        .or(words.first())
    {
        return json!(word);
    }
    match (column.sql_type, column.column_type.unwrap_or_default()) {
        // Words of a list the schema keeps beside its columns.
        (_, "Custom Field Type") => json!("Text"),
        (_, "Monitor Type") => json!("Website"),
        (_, "Workflow Status") => json!("Success"),
        ("uuid", _) | (_, "Object ID") => json!(id),
        ("timestamptz", _) => json!("2026-12-17T10:11:12.345Z"),
        ("boolean", _) => json!(default != Some("true")),
        ("int4" | "integer" | "smallint" | "bigint", _) => {
            json!(if default == Some("7") { 8 } else { 7 })
        }
        ("decimal", _) => json!(7.5),
        ("bytea", _) => json!("\\x68656c6c6f"),
        ("jsonb", "Monitor Steps") => {
            json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [] } })
        }
        ("jsonb", _) => json!({ "key": "value" }),
        // Short, and another in each record: some are unique.
        _ => json!(id.to_string()[..6]),
    }
}

/// Stores `row` in `table` as it is, without asking for the records it names.
pub async fn store_record(
    pool: &PgPool,
    table: &str,
    row: &Map<String, Value>,
) -> Result<(), TestingError> {
    let columns: Vec<String> = row.keys().map(|column| quote_pg_ident(column)).collect();
    let (table, columns) = (quote_pg_ident(table), columns.join(", "));
    let sql = format!(
        "INSERT INTO {table} ({columns}) SELECT {columns} FROM jsonb_populate_record(NULL::{table}, $1)"
    );
    let mut transaction = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *transaction)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(Value::Object(row.clone()))
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}
