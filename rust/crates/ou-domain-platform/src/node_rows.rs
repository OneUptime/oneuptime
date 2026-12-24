//! Rows of Node's tables as a status page's contents read them (#14031).
//!
//! Each read is one Node's `StatusPageAPI` makes through a service's
//! `findBy` as root: the rows its query reaches (soft-deleted ones never),
//! with the columns its select names and the related rows it names under
//! the relation's name, in its order. TypeORM always reads a row's `_id`,
//! a related row's too; a many-to-one relation with no row behind it reads
//! as `null`, a many-to-many one with none as `[]`, and a related row that
//! is deleted is not read.
//!
//! A row is written for the page as Node's `BaseModel.toJSON` writes it: an
//! ID column (but `_id`, which Node keeps as text) as
//! `{"_type": "ObjectID", "value": ...}`, a color as `{"_type": "Color",
//! ...}`, a date as `{"_type": "DateTime", "value": <ISO 8601 in UTC, to
//! the millisecond>}`, and every other value as it is.

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// A row as read: its columns by name, its related rows under their
/// relation's name.
pub type NodeRow = Map<String, Value>;

/// Node's `LIMIT_PER_PROJECT`: how many rows a read of a page's contents
/// reads at most.
pub const LIMIT_PER_PROJECT: u32 = 10_000;

/// What a read selects of a table: its columns, and its related rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    /// The table read.
    pub table: &'static str,
    /// Its columns read, besides `_id`, which is always read.
    pub columns: &'static [&'static str],
    /// Its related rows read.
    pub related: &'static [Related],
}

/// Related rows a read selects (Node's nested `select`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Related {
    /// A many-to-one relation: the row its key column names.
    One {
        /// The relation's name, which the row is read under.
        name: &'static str,
        /// The column holding the related row's `_id`.
        key: &'static str,
        /// What is read of the related row.
        selection: &'static Selection,
    },
    /// A many-to-many relation: the rows its join table pairs with the row.
    Many {
        /// The relation's name, which the rows are read under.
        name: &'static str,
        /// The join table.
        join_table: &'static str,
        /// Its column holding the row's `_id`.
        owner: &'static str,
        /// Its column holding a related row's `_id`.
        other: &'static str,
        /// What is read of each related row.
        selection: &'static Selection,
    },
}

/// Which way a column orders the rows read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    /// Smallest first (Node's `SortOrder.Ascending`).
    Ascending,
    /// Largest first (Node's `SortOrder.Descending`).
    Descending,
}

/// The order the rows read come in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOrder {
    /// By these columns, then by `_id`.
    By(&'static [(&'static str, Order)]),
    /// As the list people keep in order shows them ([`ou_db_pg::list_order::in_list_order`]).
    AsListed,
}

/// What a row read must hold: the clauses of Node's query, each as
/// Node's `QueryHelper` writes it.
#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    /// The column holds this ID.
    Is(&'static str, Uuid),
    /// The column holds one of these IDs (`QueryHelper.any`); with none,
    /// no row is read.
    IsAnyOf(&'static str, Vec<Uuid>),
    /// The column holds this flag.
    Flag(&'static str, bool),
    /// The column is not set (`QueryHelper.isNull`).
    IsNull(&'static str),
    /// The column is not true: false, or not set - how Node's privacy
    /// filters read `isPrivate` for a reader outside the project.
    IsNotTrue(&'static str),
    /// A many-to-many relation pairs the row with one of these IDs.
    Pairs {
        /// The join table.
        join_table: &'static str,
        /// Its column holding the row's `_id`.
        owner: &'static str,
        /// Its column holding the related row's `_id`.
        other: &'static str,
        /// The related rows, any of which will do.
        ids: Vec<Uuid>,
    },
    /// The column is at or before this moment (`QueryHelper.lessThanEqualTo`).
    AtOrBefore(&'static str, DateTime<Utc>),
    /// The column is at or after this moment (`QueryHelper.greaterThanEqualTo`).
    AtOrAfter(&'static str, DateTime<Utc>),
    /// The column is at or before this moment, or not set
    /// (`QueryHelper.lessThanEqualToOrNull`).
    AtOrBeforeOrUnset(&'static str, DateTime<Utc>),
    /// The column is after this moment, or not set (`QueryHelper.greaterThanOrNull`).
    AfterOrUnset(&'static str, DateTime<Utc>),
    /// The column is at or after this moment, or not set (`QueryHelper.greaterThanEqualToOrNull`).
    AtOrAfterOrUnset(&'static str, DateTime<Utc>),
    /// The column is within these moments, both included (`QueryHelper.inBetween`).
    Within(&'static str, DateTime<Utc>, DateTime<Utc>),
    /// Node's `IncidentStatusPageScope` filter in SQL (applied before `LIMIT`):
    /// when `only_show_scoped` is true, requires `isScopedToStatusPages = true` AND
    /// a matching `"IncidentStatusPage"` row for `status_page_id`; otherwise requires
    /// `isScopedToStatusPages = false` OR a matching `"IncidentStatusPage"` row.
    IncidentScope {
        /// Status page being rendered.
        status_page_id: Uuid,
        /// Whether the status page only shows incidents explicitly scoped to it.
        only_show_scoped: bool,
    },
}

/// One read of a page's contents.
#[derive(Debug, Clone, PartialEq)]
pub struct ContentRead {
    /// What it reads.
    pub selection: &'static Selection,
    /// What the rows read hold.
    pub filters: Vec<Filter>,
    /// Their order.
    pub order: ReadOrder,
    /// How many it reads at most; `None` for all of them (Node's `findAllBy`).
    pub limit: Option<u32>,
}

impl ContentRead {
    /// A read of what `selection` names of the rows `filters` reach, in
    /// `order`, at most [`LIMIT_PER_PROJECT`] of them.
    pub fn of(
        selection: &'static Selection,
        filters: Vec<Filter>,
        order: &'static [(&'static str, Order)],
    ) -> Self {
        Self {
            selection,
            filters,
            order: ReadOrder::By(order),
            limit: Some(LIMIT_PER_PROJECT),
        }
    }

    /// The same of a list people keep in order - states, statuses, rules, a page's groups and
    /// resources - as the list shows them.
    pub fn of_list(selection: &'static Selection, filters: Vec<Filter>) -> Self {
        Self {
            order: ReadOrder::AsListed,
            ..Self::of(selection, filters, &[])
        }
    }
}

/// Node's default order for a read that names none: newest first.
pub const NEWEST_FIRST: &[(&str, Order)] = &[("createdAt", Order::Descending)];

/// A read's rows as Node writes them (`BaseModel.toJSONArray`).
pub fn rows_json(selection: &Selection, rows: &[NodeRow]) -> Value {
    Value::Array(rows.iter().map(|row| row_json(selection, row)).collect())
}

/// A read's row as Node writes it (`BaseModel.toJSON`).
pub fn row_json(selection: &Selection, row: &NodeRow) -> Value {
    let mut written = Map::new();
    for column in std::iter::once(&"_id").chain(selection.columns) {
        if let Some(value) = row.get(*column) {
            written.insert(
                (*column).to_string(),
                column_json(selection.table, column, value),
            );
        }
    }
    for related in selection.related {
        let (name, selection) = match related {
            Related::One {
                name, selection, ..
            }
            | Related::Many {
                name, selection, ..
            } => (*name, *selection),
        };
        let value = match row.get(name) {
            Some(Value::Object(one)) => row_json(selection, one),
            Some(Value::Array(many)) => Value::Array(
                many.iter()
                    .filter_map(Value::as_object)
                    .map(|one| row_json(selection, one))
                    .collect(),
            ),
            _ => Value::Null,
        };
        written.insert(name.to_string(), value);
    }
    Value::Object(written)
}

/// A column's value as Node writes it, by the column's type.
fn column_json(table: &str, column: &str, value: &Value) -> Value {
    if value.is_null() || column == "_id" {
        return value.clone();
    }
    let column_type = ou_db_pg::find_table(table)
        .and_then(|descriptor| ou_db_pg::find_column(descriptor, column))
        .and_then(|descriptor| descriptor.column_type);
    match column_type {
        Some("Object ID") => typed("ObjectID", value.clone()),
        Some("Color") => typed("Color", value.clone()),
        Some("Date") => typed("DateTime", Value::String(iso_date(value))),
        _ => value.clone(),
    }
}

/// `{"_type": kind, "value": value}`.
pub fn typed(kind: &str, value: Value) -> Value {
    json!({ "_type": kind, "value": value })
}

/// An ID as Node writes an `ObjectID`.
pub fn object_id(id: &str) -> Value {
    typed("ObjectID", Value::String(id.to_string()))
}

/// A moment as Node writes a `Date`.
pub fn date_time(at: DateTime<Utc>) -> Value {
    typed(
        "DateTime",
        Value::String(at.to_rfc3339_opts(SecondsFormat::Millis, true)),
    )
}

/// A moment PostgreSQL wrote as JSON, as JavaScript's `toISOString` writes
/// it: in UTC, to the millisecond.
fn iso_date(value: &Value) -> String {
    let text = value.as_str().unwrap_or_default();
    DateTime::parse_from_rfc3339(text)
        .map(|at| {
            at.with_timezone(&Utc)
                .to_rfc3339_opts(SecondsFormat::Millis, true)
        })
        .unwrap_or_else(|_| text.to_string())
}

/// A row's text column, or `""`.
pub fn text<'a>(row: &'a NodeRow, column: &str) -> &'a str {
    row.get(column).and_then(Value::as_str).unwrap_or_default()
}

/// A row's flag, `false` unless set and true.
pub fn flag(row: &NodeRow, column: &str) -> bool {
    row.get(column).and_then(Value::as_bool) == Some(true)
}

/// A row's related row, when it has one.
pub fn related<'a>(row: &'a NodeRow, name: &str) -> Option<&'a NodeRow> {
    row.get(name).and_then(Value::as_object)
}

/// A row's ID column as a UUID, when it holds one.
pub fn id(row: &NodeRow, column: &str) -> Option<Uuid> {
    Uuid::parse_str(text(row, column)).ok()
}

/// A row's numeric column, when it holds one.
pub fn number(row: &NodeRow, column: &str) -> Option<f64> {
    row.get(column).and_then(Value::as_f64)
}

/// A row's timestamp column parsed from RFC 3339, when it holds one.
pub fn timestamp(row: &NodeRow, column: &str) -> Option<DateTime<Utc>> {
    let raw = row.get(column).and_then(Value::as_str)?;
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}
