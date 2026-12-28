//! The parts a read says its source and its widget with (Node's `ReadTableWords`): a count, a
//! moment, a window, and the cells of a table made of the rows the model is told. A template is
//! one of the Dashboard's (`AIReadTableWords`, `AIActionWords`), whole, as it looks them up.

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

use super::{Column, Shown};
use crate::setup_actions::words::{term, PluralTemplate, Sentence, SentenceValue};
use crate::tool_serialize::{iso, Row};

/// A count, written the reader's way (`countFigure`).
pub fn figure(count: impl TryInto<i64>) -> SentenceValue {
    SentenceValue::Figure(count.try_into().unwrap_or(i64::MAX))
}

/// A count in words of its own, such as "2 responders" (`countedValue`).
pub fn counted(plural: PluralTemplate, count: usize) -> SentenceValue {
    let count = i64::try_from(count).unwrap_or(i64::MAX);
    SentenceValue::List(vec![Sentence::counting(plural, count, Vec::new())])
}

/// A moment, written in the reader's language and time.
pub fn moment(at: DateTime<Utc>) -> SentenceValue {
    SentenceValue::Moment(iso(at))
}

/// A window's ends (`windowValues`).
pub fn window(start: DateTime<Utc>, end: DateTime<Utc>) -> Vec<(&'static str, SentenceValue)> {
    vec![("start", moment(start)), ("end", moment(end))]
}

/// A window alone, as the line under a table (`windowSentence`).
pub fn window_line(start: DateTime<Utc>, end: DateTime<Utc>) -> Sentence {
    Sentence::of("{{start}} – {{end}}", window(start, end))
}

/// Yes or No, as a cell.
pub fn yes_or_no(value: bool) -> Shown {
    term(if value { "Yes" } else { "No" }).into()
}

/// The field `key` of a row, as it was read; null for one the row has not.
pub fn field(row: &Row, key: &str) -> Value {
    row.iter()
        .find(|(name, _)| *name == key)
        .map_or(Value::Null, |(_, value)| value.clone())
}

/// A table's cells: the fields of `rows` that `columns` name, as they were read.
pub fn cells_of(rows: &[Row], columns: &[Column]) -> Vec<Vec<Shown>> {
    cells_with(rows, columns, |_, value| value.into())
}

/// [`cells_of`], each as `shown` says a column's value.
pub fn cells_with(
    rows: &[Row],
    columns: &[Column],
    shown: impl Fn(&str, Value) -> Shown,
) -> Vec<Vec<Shown>> {
    rows.iter()
        .map(|row| {
            columns
                .iter()
                .map(|column| shown(column.key(), field(row, column.key())))
                .collect()
        })
        .collect()
}

/// What is stored, by the name the Dashboard has for it among `names` (stored, then named); as
/// it is stored when it has none.
pub fn named(stored: Value, names: &[(&str, &'static str)]) -> Shown {
    match names
        .iter()
        .find(|(known, _)| stored.as_str() == Some(known))
    {
        Some((_, name)) => term(name).into(),
        None => stored.into(),
    }
}

/// Several names in one cell, one after another; none for no names.
pub fn joined(names: Value) -> Shown {
    let Value::Array(names) = names else {
        return names.into();
    };
    let names: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
    Some(names.join(", "))
        .filter(|names| !names.is_empty())
        .map_or(Value::Null, Value::String)
        .into()
}

/// The fields of `row` the Dashboard draws of a record in a list.
pub fn item(row: &Row, drawn: &[&str]) -> Value {
    let fields: Map<String, Value> = row
        .iter()
        .filter(|(name, value)| drawn.contains(name) && !value.is_null())
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect();
    Value::Object(fields)
}
