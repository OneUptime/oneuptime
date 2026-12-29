//! What the Dashboard reads of a query's answer: a table's columns with their key, title and
//! type, and a chart's points with their time, value and labels (`SqlResultShaper`).

use chrono::{DateTime, Datelike as _, SecondsFormat, Utc};
use ou_config::js::{number, trim};
use ou_config::js_json::{js_to_string, JsObject, JsValue};
use ou_security::log_parsers::js::js_date_parse;
use serde::{Serialize, Serializer};
use std::collections::HashMap;

/// The names that the column with a chart's time has, in small letters.
const TIME_COLUMNS: [&str; 4] = ["time", "timestamp", "date", "ts"];

/// The name that the column with a chart's number has, in small letters.
const VALUE_COLUMN: &str = "value";

/// What a label says where its cell is empty.
const UNSET: &str = "(unset)";

/// What a cell of bytes says.
const BINARY: &str = "[binary]";

/// About what a cell takes in the memory of an answer, beside its column's name and its text.
const CELL_BYTES: usize = 96;

/// The cell of a row that says nothing of a column.
static NOTHING: Cell = Cell::NULL;

/// A cell of a row, as its source gives it.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Cell {
    /// What JSON can say.
    Json(JsValue),
    /// A point in time.
    Time(DateTime<Utc>),
    /// Bytes that are no text.
    Binary,
}

impl Cell {
    /// An empty one.
    pub(super) const NULL: Self = Self::Json(JsValue::Null);

    pub(super) fn text(text: &str) -> Self {
        Self::Json(text.into())
    }

    pub(super) fn number(number: f64) -> Self {
        Self::Json(JsValue::Number(number))
    }

    /// As the answer says it: a time as JavaScript writes one, a list or an object as its JSON.
    pub(super) fn said(&self) -> JsValue {
        match self {
            Self::Json(value) if value.is_object_like() => {
                serde_json::to_string(value).unwrap_or_default().into()
            }
            Self::Json(value) => value.clone(),
            Self::Time(time) => iso_text(*time).into(),
            Self::Binary => BINARY.into(),
        }
    }

    /// As a label of a series says it.
    pub(super) fn label(&self) -> String {
        match self.said() {
            JsValue::Null => UNSET.to_string(),
            said => js_to_string(&said),
        }
    }

    /// The time that a chart draws it at.
    pub(super) fn time(&self) -> Option<DateTime<Utc>> {
        match self {
            Self::Time(time) => Some(*time),
            Self::Json(JsValue::Number(number)) => time_of_number(*number),
            Self::Json(JsValue::String(text)) => time_of_text(trim(text)),
            _ => None,
        }
    }

    /// The number that a chart draws of it: its own, or the one that its text spells.
    pub(super) fn value(&self) -> Option<f64> {
        let value = match self {
            Self::Json(JsValue::Number(value)) => *value,
            Self::Json(JsValue::String(text)) if !trim(text).is_empty() => number(text),
            _ => return None,
        };
        value.is_finite().then_some(value)
    }

    fn is_null(&self) -> bool {
        matches!(self, Self::Json(JsValue::Null))
    }

    /// The type of a column whose first cell that is not empty it is.
    fn column_type(&self) -> &'static str {
        match self {
            Self::Time(_) => "Date",
            Self::Json(JsValue::Number(_)) => "Number",
            Self::Json(JsValue::Bool(_)) => "Boolean",
            Self::Json(JsValue::Null | JsValue::String(_)) => "Text",
            Self::Json(JsValue::Array(_) | JsValue::Object(_)) | Self::Binary => "Json",
        }
    }
}

/// As its row is counted in memory.
impl Serialize for Cell {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Json(value) => value.serialize(serializer),
            Self::Time(time) => iso_text(*time).serialize(serializer),
            Self::Binary => BINARY.serialize(serializer),
        }
    }
}

/// `time` as JavaScript writes it.
pub(super) fn iso_text(time: DateTime<Utc>) -> String {
    match time.year() {
        0..=9999 => time.to_rfc3339_opts(SecondsFormat::Millis, true),
        year => format!("{year:+07}{}", time.format("-%m-%dT%H:%M:%S%.3fZ")),
    }
}

/// Seconds or milliseconds since 1970, told apart by how many they are. Fewer are no time.
fn time_of_number(number: f64) -> Option<DateTime<Utc>> {
    let milliseconds = if number >= 1e12 {
        number
    } else if number >= 1e9 {
        number * 1000.0
    } else {
        return None;
    };
    DateTime::from_timestamp_millis(milliseconds as i64)
}

/// A time as a database or an API writes it, one without a zone in UTC, or such a number.
fn time_of_text(text: &str) -> Option<DateTime<Utc>> {
    let is_number = (9..=19).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    if is_number {
        time_of_number(number(text))
    } else {
        js_date_parse(text)
    }
}

/// A point of a chart, and the labels of its series when that has some.
pub(super) fn point(time: DateTime<Utc>, value: f64, labels: JsObject) -> JsValue {
    let mut point = JsObject::from([
        ("timestamp", iso_text(time).into()),
        ("value", JsValue::Number(value)),
    ]);
    if !labels.is_empty() {
        point.insert("attributes".to_string(), labels.into());
    }
    point.into()
}

/// The answer that a chart, a value and a gauge read (`AggregatedResult`).
pub(super) fn time_series(points: Vec<JsValue>, are_cut: bool) -> JsValue {
    JsObject::from([
        ("data", JsValue::Array(points)),
        ("truncated", JsValue::Bool(are_cut)),
    ])
    .into()
}

/// Rows under their columns, which stand in the order they were first seen in.
#[derive(Debug, Default)]
pub(super) struct Rows {
    columns: Vec<String>,
    places: HashMap<String, usize>,
    /// What a row takes that has a cell in every column.
    bytes_of_a_row: usize,
    /// How many columns there may be. What comes after them is left out.
    most_columns: Option<usize>,
    rows: Vec<Vec<Cell>>,
    /// Whether there are more rows than these.
    pub(super) are_cut: bool,
    /// The column that says only when the query was read, the same in every row. A table with
    /// column settings leaves it out until it is asked for (#22006).
    pub(super) query_time_column: Option<&'static str>,
}

impl Rows {
    pub(super) fn with_columns_up_to(most: usize) -> Self {
        Self {
            most_columns: Some(most),
            ..Self::default()
        }
    }

    /// The place of the column `name`, which is a new one when no row had it so far.
    pub(super) fn place_of(&mut self, name: &str) -> Option<usize> {
        if let Some(&place) = self.places.get(name) {
            return Some(place);
        }
        let place = self.columns.len();
        if self.most_columns.is_some_and(|most| place >= most) {
            return None;
        }
        self.columns.push(name.to_string());
        self.places.insert(name.to_string(), place);
        self.bytes_of_a_row += name.len() + CELL_BYTES;
        Some(place)
    }

    /// Adds a row. Of two cells with one name the last one counts.
    pub(super) fn push(&mut self, cells: Vec<(String, Cell)>) {
        let mut row = Vec::with_capacity(cells.len());
        for (name, cell) in cells {
            let Some(place) = self.place_of(&name) else {
                continue;
            };
            if row.len() <= place {
                row.resize(place + 1, Cell::NULL);
            }
            row[place] = cell;
        }
        self.rows.push(row);
    }

    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }

    /// About what they take in a table, where every row has a cell in every column.
    pub(super) fn table_bytes(&self) -> usize {
        self.bytes_of_a_row.saturating_mul(self.rows.len())
    }

    /// The answer that a table reads (`DataSourceTableResult`).
    pub(super) fn into_table(self) -> JsValue {
        let is_empty = self.rows.is_empty();
        let columns = self.columns.iter().filter(|_| !is_empty).enumerate();
        let columns = columns.map(|(place, name)| {
            let mut cells = self.rows.iter().filter_map(|row| row.get(place));
            let first = cells.find(|cell| !cell.is_null()).unwrap_or(&NOTHING);
            let mut column = JsObject::from([
                ("key", name.as_str().into()),
                ("title", name.as_str().into()),
                ("type", first.column_type().into()),
            ]);
            if self.query_time_column == Some(name.as_str()) {
                column.insert("isQueryTime".to_string(), JsValue::Bool(true));
            }
            column.into()
        });
        let rows = self.rows.iter().map(|row| {
            let cells = self.columns.iter().enumerate().map(|(place, name)| {
                let cell = row.get(place).unwrap_or(&NOTHING);
                (name.clone(), cell.said())
            });
            cells.collect::<JsObject>().into()
        });
        JsObject::from([
            ("columns", JsValue::Array(columns.collect())),
            ("rows", JsValue::Array(rows.collect())),
            ("truncated", JsValue::Bool(self.are_cut)),
        ])
        .into()
    }

    /// The answer that a chart reads: a point for each row that has a time and a number, with
    /// every other column as a label of its series.
    ///
    /// # Errors
    /// When there are rows, and no column with a time or none with a number.
    pub(super) fn into_time_series(self) -> Result<JsValue, String> {
        let Some(first) = self.rows.first() else {
            return Ok(time_series(Vec::new(), false));
        };
        let named = |names: &[&str]| {
            let mut columns = self.columns.iter();
            columns.position(|column| names.contains(&column.to_lowercase().as_str()))
        };
        let got = self.columns.join(", ");
        let time = named(&TIME_COLUMNS).ok_or_else(|| {
            format!(
                "Time-series queries must return a time column named one of: {}. Got columns: \
                 {got}. Use the Table widget for non-time-series results.",
                TIME_COLUMNS.join(", ")
            )
        })?;
        let is_number = |(place, cell): (usize, &Cell)| {
            let is_number = matches!(cell, Cell::Json(JsValue::Number(_)));
            place != time && (is_number || cell.value().is_some())
        };
        let value = named(&[VALUE_COLUMN])
            .or_else(|| first.iter().enumerate().position(is_number))
            .ok_or_else(|| {
                format!(
                    "Time-series queries must return a numeric column (name it \
                     \"{VALUE_COLUMN}\"). Got columns: {got}."
                )
            })?;
        let labels: Vec<(usize, &String)> = (self.columns.iter().enumerate())
            .filter(|(place, _)| ![time, value].contains(place))
            .collect();
        let points = self.rows.iter().filter_map(|row| {
            let cell = |place: usize| row.get(place).unwrap_or(&NOTHING);
            let label = |&(place, name): &(usize, &String)| {
                (name.clone(), JsValue::String(cell(place).label()))
            };
            let labels = labels.iter().map(label).collect();
            Some(point(cell(time).time()?, cell(value).value()?, labels))
        });
        Ok(time_series(points.collect(), self.are_cut))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn time(text: &str) -> Option<String> {
        Cell::text(text).time().map(iso_text)
    }

    /// A query's rows, each with its cells in the order they are given in.
    fn rows<const N: usize>(rows: &[[(&str, Cell); N]]) -> Rows {
        let mut read = Rows::default();
        for row in rows {
            let cells = row
                .iter()
                .map(|(name, cell)| (name.to_string(), cell.clone()));
            read.push(cells.collect());
        }
        read
    }

    #[test]
    fn a_time_is_read_as_databases_and_apis_write_it() {
        let nine = Some("2026-12-25T09:00:00.000Z".to_string());
        for text in [
            "2026-12-25 09:00:00",
            "2026-12-25T09:00:00",
            "2026-12-25T09:00:00Z",
            "2026-12-25T10:00:00+01:00",
            " 1798189200 ",
            "1798189200000",
        ] {
            assert_eq!(time(text), nine, "{text}");
        }
        assert_eq!(
            time("2026-12-25"),
            Some("2026-12-25T00:00:00.000Z".to_string())
        );
        assert_eq!(
            time("2026-12-25 09:00:00.123456"),
            Some("2026-12-25T09:00:00.123Z".to_string())
        );
        for text in ["", "checkout", "123456789", "2026-13-01"] {
            assert_eq!(time(text), None, "{text}");
        }
        for number in [0.0, -1.0, 42.0, f64::NAN, f64::INFINITY] {
            assert_eq!(Cell::number(number).time(), None, "{number}");
        }
        assert_eq!(
            Cell::number(1_798_189_200.5).time().map(iso_text),
            Some("2026-12-25T09:00:00.500Z".to_string())
        );
        let far = DateTime::from_timestamp(253_402_300_800, 0).map(iso_text);
        assert_eq!(far, Some("+010000-01-01T00:00:00.000Z".to_string()));
    }

    #[test]
    fn the_time_and_the_number_are_found_in_the_order_of_the_query() -> Result<(), String> {
        let at = || Cell::text("2026-12-25 09:00:00");
        let answer = rows(&[[
            ("region", Cell::text("eu")),
            ("Time", at()),
            ("orders", Cell::text("7.50")),
            ("errors", Cell::number(3.0)),
            ("host", Cell::NULL),
        ]])
        .into_time_series()?;
        // Its labels keep that order too: they name the series.
        assert_eq!(
            serde_json::to_string(&answer).map_err(|error| error.to_string())?,
            r#"{"data":[{"timestamp":"2026-12-25T09:00:00.000Z","value":7.5,"attributes":{"region":"eu","errors":"3","host":"(unset)"}}],"truncated":false}"#
        );

        let named = rows(&[[
            ("orders", Cell::number(7.0)),
            ("VALUE", Cell::number(3.0)),
            ("TS", at()),
        ]]);
        let answer = named.into_time_series()?;
        assert_eq!(answer["data"][0]["value"], json!(3));

        for (row, said) in [
            (
                [("made", at()), ("n", Cell::number(1.0))],
                "Time-series queries must return a time column named one of: time, timestamp, \
                 date, ts. Got columns: made, n. Use the Table widget for non-time-series \
                 results.",
            ),
            (
                [("time", at()), ("region", Cell::text("eu"))],
                "Time-series queries must return a numeric column (name it \"value\"). Got \
                 columns: time, region.",
            ),
        ] {
            assert_eq!(rows(&[row]).into_time_series().err().as_deref(), Some(said));
        }
        let none = Rows::default().into_time_series()?;
        assert_eq!(none, json!({ "data": [], "truncated": false }));
        Ok(())
    }

    #[test]
    fn a_table_says_what_kind_each_column_is_of() {
        let at = DateTime::from_timestamp(1_798_189_200, 0).map_or(Cell::NULL, Cell::Time);
        let list = Cell::Json(JsValue::Array(vec![JsValue::Number(1.0), "a".into()]));
        let mut read = Rows::with_columns_up_to(6);
        read.push(vec![("late".to_string(), Cell::NULL)]);
        read.push(vec![
            ("late".to_string(), Cell::number(1.5)),
            ("is_paid".to_string(), Cell::Json(JsValue::Bool(true))),
            ("made".to_string(), at),
            ("tags".to_string(), list),
            ("key".to_string(), Cell::Binary),
            ("late".to_string(), Cell::number(2.5)),
            ("note".to_string(), Cell::text("ok")),
            ("left out".to_string(), Cell::text("as the seventh")),
        ]);
        let column = |name: &str, kind: &str| json!({ "key": name, "title": name, "type": kind });
        assert_eq!(
            read.into_table(),
            json!({
                "columns": [
                    column("late", "Number"),
                    column("is_paid", "Boolean"),
                    column("made", "Date"),
                    column("tags", "Json"),
                    column("key", "Json"),
                    column("note", "Text"),
                ],
                "rows": [
                    {
                        "late": null, "is_paid": null, "made": null, "tags": null,
                        "key": null, "note": null,
                    },
                    {
                        "late": 2.5, "is_paid": true, "made": "2026-12-25T09:00:00.000Z",
                        "tags": "[1,\"a\"]", "key": "[binary]", "note": "ok",
                    },
                ],
                "truncated": false,
            })
        );
        assert_eq!(
            Rows::default().into_table(),
            json!({ "columns": [], "rows": [], "truncated": false })
        );
    }
}
