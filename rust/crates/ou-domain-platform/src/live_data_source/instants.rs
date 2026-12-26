//! The instants in the answer of a PostgreSQL data source, as people read them: in UTC.
//!
//! A query runs in the time zone that the database gives its login, and `row_to_json` writes a
//! `timestamptz` with the hours of that zone.

use chrono::{DateTime, FixedOffset, Utc};
use serde_json::Value;
use sqlx::postgres::PgConnection;
use sqlx::{AssertSqlSafe, Column, Executor, SqlSafeStr, Statement, TypeInfo};

/// The instant a cell tells with the hours of another time zone than UTC.
fn told_elsewhere(cell: &Value) -> Option<DateTime<FixedOffset>> {
    let at = DateTime::parse_from_rfc3339(cell.as_str()?).ok()?;
    (at.offset().local_minus_utc() != 0).then_some(at)
}

/// Puts those of `rows`, the answer to `sql`, in UTC.
///
/// A text may look like one and stays as it is stored: the types of the columns tell. Where the
/// database does not name them, each instant keeps the hours of its zone.
pub(super) async fn in_utc(rows: &mut [Value], sql: &str, connection: &mut PgConnection) {
    let mut cells = rows.iter().filter_map(Value::as_object).flatten();
    if !cells.any(|(_, cell)| told_elsewhere(cell).is_some()) {
        return;
    }
    let sql = AssertSqlSafe(sql).into_sql_str();
    let Ok(statement) = connection.prepare(sql).await else {
        return;
    };
    let columns = statement.columns().iter();
    for column in columns.filter(|column| column.type_info().name() == "TIMESTAMPTZ") {
        for cell in rows.iter_mut().filter_map(|row| row.get_mut(column.name())) {
            if let Some(at) = told_elsewhere(cell) {
                *cell = Value::String(at.with_timezone(&Utc).to_rfc3339());
            }
        }
    }
}
