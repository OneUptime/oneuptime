//! The rows of PostgreSQL, MySQL and Microsoft SQL Server, with each cell as the drivers of
//! Node's connectors read it (`pg-types`, `mysql2`, `tedious`): what is a number, a time or
//! bytes, and what stays the text that its database prints.

use super::answer::Cell;
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use ou_config::js::{is_safe_integer, number};
use ou_config::js_json::{from_str, JsValue};
use sqlx::mysql::MySqlRow;
use sqlx::postgres::PgRow;
use sqlx::{Column as _, Row as _, TypeInfo as _};
use tiberius::{ColumnData, FromSql as _, Row as SqlServerRow};

/// A row's cells under the names of their columns, in the order of the query.
pub(super) type NamedCells = Vec<(String, Cell)>;

/// How deep PostgreSQL nests a list (`MAXDIM`).
const MOST_DIMENSIONS: usize = 6;

/// A row that PostgreSQL sent as text, or the texts of `SHOW` and `EXPLAIN` in either form.
pub(super) fn postgres_row(row: &PgRow) -> NamedCells {
    let cells = row.columns().iter().enumerate().map(|(place, column)| {
        let sent = row.try_get_raw(place).ok();
        let cell = match sent.and_then(|sent| sent.as_bytes().ok()) {
            Some(text) => postgres_cell(column.type_info().name(), &String::from_utf8_lossy(text)),
            None => Cell::NULL,
        };
        (column.name().to_string(), cell)
    });
    cells.collect()
}

/// A cell from PostgreSQL's text of it. Its 64 bit numbers and its decimals stay texts, as a
/// number of JavaScript does not hold all their digits.
fn postgres_cell(type_name: &str, text: &str) -> Cell {
    match type_name {
        "BOOL" => Cell::Json(JsValue::Bool(text == "t")),
        "INT2" | "INT4" | "OID" | "FLOAT4" | "FLOAT8" => Cell::number(number(text)),
        "DATE" | "TIMESTAMP" | "TIMESTAMPTZ" => time_or_text(text),
        "JSON" | "JSONB" => json_or_text(text),
        "BYTEA" => Cell::Binary,
        // Its elements stand apart by another sign.
        "BOX[]" => Cell::text(text),
        "NUMERIC[]" => postgres_list("FLOAT8", text),
        _ => match type_name.strip_suffix("[]") {
            Some(element) => postgres_list(element, text),
            None => Cell::text(text),
        },
    }
}

/// A list from PostgreSQL's text of it, `{1,NULL,"a, b"}`, which holds lists too: `{{1,2},{3,4}}`.
fn postgres_list(element: &str, text: &str) -> Cell {
    read_postgres_list(element, text).map_or_else(|| Cell::text(text), Cell::Json)
}

fn read_postgres_list(element: &str, text: &str) -> Option<JsValue> {
    // One that does not begin at 1 says so first: `[0:1]={1,2}`.
    let mut signs = text.get(text.find('{')?..)?.chars().peekable();
    let mut open: Vec<Vec<JsValue>> = Vec::new();
    loop {
        match signs.next()? {
            '{' if open.len() == MOST_DIMENSIONS => return None,
            '{' => open.push(Vec::new()),
            '}' => {
                let list = JsValue::Array(open.pop()?);
                match open.last_mut() {
                    Some(outer) => outer.push(list),
                    None => return Some(list),
                }
            }
            ',' => {}
            '"' => {
                let mut quoted = String::new();
                loop {
                    match signs.next()? {
                        '"' => break,
                        '\\' => quoted.push(signs.next()?),
                        sign => quoted.push(sign),
                    }
                }
                open.last_mut()?
                    .push(postgres_cell(element, &quoted).said());
            }
            first => {
                let mut bare = String::from(first);
                while let Some(sign) = signs.next_if(|sign| !matches!(sign, ',' | '}')) {
                    bare.push(sign);
                }
                open.last_mut()?.push(if bare == "NULL" {
                    JsValue::Null
                } else {
                    postgres_cell(element, &bare).said()
                });
            }
        }
    }
}

/// A row that MySQL or MariaDB sent as text.
pub(super) fn mysql_row(row: &MySqlRow) -> NamedCells {
    let cells = row.columns().iter().enumerate().map(|(place, column)| {
        let sent = row.try_get_unchecked::<Option<Vec<u8>>, _>(place);
        let cell = match sent.ok().flatten() {
            Some(sent) => mysql_cell(column.type_info().name(), &sent),
            None => Cell::NULL,
        };
        (column.name().to_string(), cell)
    });
    cells.collect()
}

fn mysql_cell(type_name: &str, sent: &[u8]) -> Cell {
    let text = String::from_utf8_lossy(sent);
    match type_name.split(' ').next().unwrap_or_default() {
        "BOOLEAN" | "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "BIGINT" | "YEAR" | "FLOAT"
        | "DOUBLE" => {
            let value = number(&text);
            let is_whole = !text.contains(['.', 'e', 'E']);
            if is_whole && !is_safe_integer(value) {
                // A number of JavaScript does not hold all its digits.
                Cell::text(&text)
            } else {
                Cell::number(value)
            }
        }
        "DATE" | "DATETIME" | "TIMESTAMP" => time_or_text(&text),
        "JSON" => json_or_text(&text),
        "BIT" | "BINARY" | "VARBINARY" | "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB"
        | "GEOMETRY" => Cell::Binary,
        _ => Cell::text(&text),
    }
}

/// A row of Microsoft SQL Server.
pub(super) fn sql_server_row(row: &SqlServerRow) -> NamedCells {
    let cells = row.cells();
    let cells = cells.map(|(column, sent)| (column.name().to_string(), sql_server_cell(sent)));
    cells.collect()
}

fn sql_server_cell(sent: &ColumnData<'static>) -> Cell {
    let number = |value: Option<f64>| value.map_or(Cell::NULL, Cell::number);
    let time =
        |time: Option<NaiveDateTime>| time.map_or(Cell::NULL, |time| Cell::Time(time.and_utc()));
    match sent {
        ColumnData::U8(value) => number(value.map(f64::from)),
        ColumnData::I16(value) => number(value.map(f64::from)),
        ColumnData::I32(value) => number(value.map(f64::from)),
        // A number of JavaScript does not hold all its digits.
        ColumnData::I64(value) => value.map_or(Cell::NULL, |value| Cell::text(&value.to_string())),
        ColumnData::F32(value) => number(value.map(f64::from)),
        ColumnData::F64(value) => number(*value),
        ColumnData::Numeric(value) => number(value.map(f64::from)),
        ColumnData::Bit(value) => Cell::Json(value.map_or(JsValue::Null, JsValue::Bool)),
        ColumnData::String(value) => value.as_deref().map_or(Cell::NULL, Cell::text),
        ColumnData::Guid(value) => value.map_or(Cell::NULL, |value| {
            Cell::text(&value.to_string().to_uppercase())
        }),
        ColumnData::Xml(value) => {
            (value.as_ref()).map_or(Cell::NULL, |value| Cell::text(&value.to_string()))
        }
        ColumnData::Binary(value) => value.as_ref().map_or(Cell::NULL, |_| Cell::Binary),
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            time(NaiveDateTime::from_sql(sent).ok().flatten())
        }
        ColumnData::Date(_) => {
            let day = NaiveDate::from_sql(sent).ok().flatten();
            time(day.map(|day| day.and_time(NaiveTime::MIN)))
        }
        ColumnData::Time(_) => {
            let of_day = NaiveTime::from_sql(sent).ok().flatten();
            time(of_day.map(|of_day| NaiveDate::default().and_time(of_day)))
        }
        ColumnData::DateTimeOffset(_) => {
            let time = DateTime::<FixedOffset>::from_sql(sent).ok().flatten();
            time.map_or(Cell::NULL, |time| Cell::Time(time.with_timezone(&Utc)))
        }
    }
}

/// A date or a time as a database prints it; one without a zone is read in UTC. What is none that
/// has a place in a calendar, `infinity` or `0000-00-00`, stays a text.
fn time_or_text(text: &str) -> Cell {
    let zoned = DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f%#z");
    let time = zoned.map(|time| time.with_timezone(&Utc)).or_else(|_| {
        let time = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f");
        let time = time.or_else(|_| {
            let day = NaiveDate::parse_from_str(text, "%Y-%m-%d");
            day.map(|day| day.and_time(NaiveTime::MIN))
        });
        time.map(|time| time.and_utc())
    });
    time.map_or_else(|_| Cell::text(text), Cell::Time)
}

fn json_or_text(text: &str) -> Cell {
    from_str(text).map_or_else(|_| Cell::text(text), Cell::Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use tiberius::numeric::Numeric;
    use tiberius::time::{Date, DateTime2, DateTimeOffset, Time};
    use tiberius::xml::XmlData;

    /// What a table says of `cell`, and the type its column has.
    fn told(cell: Cell) -> (Value, Value) {
        let mut rows = super::super::answer::Rows::default();
        rows.push(vec![("it".to_string(), cell)]);
        let table = Value::from(rows.into_table());
        (
            table["rows"][0]["it"].clone(),
            table["columns"][0]["type"].clone(),
        )
    }

    #[test]
    fn a_cell_of_postgresql_reads_as_node_postgres_read_it() {
        for (type_name, text, value, kind) in [
            ("BOOL", "t", json!(true), "Boolean"),
            ("BOOL", "f", json!(false), "Boolean"),
            ("INT4", "-7", json!(-7), "Number"),
            ("FLOAT8", "1.5e-07", json!(1.5e-7), "Number"),
            ("FLOAT8", "NaN", json!(null), "Number"),
            (
                "INT8",
                "9007199254740993",
                json!("9007199254740993"),
                "Text",
            ),
            ("NUMERIC", "12.50", json!("12.50"), "Text"),
            ("TEXT", "", json!(""), "Text"),
            ("?", "shipped", json!("shipped"), "Text"),
            ("INTERVAL", "01:30:00", json!("01:30:00"), "Text"),
            ("BYTEA", "\\x0102", json!("[binary]"), "Json"),
            (
                "TIMESTAMPTZ",
                "2026-12-25 09:00:00.5+00",
                json!("2026-12-25T09:00:00.500Z"),
                "Date",
            ),
            (
                "TIMESTAMP",
                "2026-12-25 09:00:00",
                json!("2026-12-25T09:00:00.000Z"),
                "Date",
            ),
            (
                "DATE",
                "2026-12-25",
                json!("2026-12-25T00:00:00.000Z"),
                "Date",
            ),
            ("DATE", "infinity", json!("infinity"), "Text"),
            (
                "JSONB",
                r#"{"b": 1, "a": [2]}"#,
                json!(r#"{"b":1,"a":[2]}"#),
                "Json",
            ),
            ("JSON", "7", json!(7), "Number"),
            (
                "INT4[]",
                "{{1,2},{3,NULL}}",
                json!("[[1,2],[3,null]]"),
                "Json",
            ),
            ("INT4[]", "[0:1]={1,2}", json!("[1,2]"), "Json"),
            ("INT8[]", "{1}", json!(r#"["1"]"#), "Json"),
            ("NUMERIC[]", "{1.50}", json!("[1.5]"), "Json"),
            (
                "TEXT[]",
                r#"{a,"b, \"c\"","NULL",NULL}"#,
                json!(r#"["a","b, \"c\"","NULL",null]"#),
                "Json",
            ),
            ("TEXT[]", "{}", json!("[]"), "Json"),
            (
                "DATE[]",
                "{2026-12-25}",
                json!(r#"["2026-12-25T00:00:00.000Z"]"#),
                "Json",
            ),
            ("BOX[]", "{(1,1),(0,0)}", json!("{(1,1),(0,0)}"), "Text"),
            // What no PostgreSQL prints.
            ("INT4[]", "{1", json!("{1"), "Text"),
            ("INT4[]", "{{{{{{{", json!("{{{{{{{"), "Text"),
        ] {
            let read = told(postgres_cell(type_name, text));
            assert_eq!(read, (value, json!(kind)), "{type_name} {text}");
        }
    }

    #[test]
    fn a_cell_of_mysql_reads_as_mysql2_read_it() {
        for (type_name, text, value, kind) in [
            ("INT", "42", json!(42), "Number"),
            ("BIGINT UNSIGNED", "42", json!(42), "Number"),
            (
                "BIGINT",
                "9007199254740993",
                json!("9007199254740993"),
                "Text",
            ),
            ("DOUBLE", "1.5e300", json!(1.5e300), "Number"),
            ("FLOAT", "7.12345", json!(7.12345), "Number"),
            ("DECIMAL", "9.90", json!("9.90"), "Text"),
            ("VARCHAR", "web-01", json!("web-01"), "Text"),
            ("TIME", "10:20:30", json!("10:20:30"), "Text"),
            (
                "DATE",
                "2026-12-25",
                json!("2026-12-25T00:00:00.000Z"),
                "Date",
            ),
            ("DATE", "0000-00-00", json!("0000-00-00"), "Text"),
            (
                "DATETIME",
                "2026-12-25 09:00:00.250",
                json!("2026-12-25T09:00:00.250Z"),
                "Date",
            ),
            (
                "TIMESTAMP",
                "2026-12-25 09:00:00",
                json!("2026-12-25T09:00:00.000Z"),
                "Date",
            ),
            ("JSON", r#"{"a":1}"#, json!(r#"{"a":1}"#), "Json"),
            ("JSON", "{bad", json!("{bad"), "Text"),
            ("BLOB", "\u{1}", json!("[binary]"), "Json"),
            ("GEOMETRY", "\u{1}", json!("[binary]"), "Json"),
        ] {
            let read = told(mysql_cell(type_name, text.as_bytes()));
            assert_eq!(read, (value, json!(kind)), "{type_name} {text}");
        }
    }

    #[test]
    fn a_cell_of_sql_server_reads_as_tedious_read_it() {
        // 25 December 2026.
        let day = || Date::new(739_974);
        let nine = || Time::new(9 * 3600 * 10_000_000, 7);
        let xml = XmlData::new("<a/>");
        for (sent, value, kind) in [
            (ColumnData::U8(Some(7)), json!(7), "Number"),
            (ColumnData::I16(Some(-3)), json!(-3), "Number"),
            (ColumnData::I32(Some(99)), json!(99), "Number"),
            (
                ColumnData::I64(Some(9_007_199_254_740_993)),
                json!("9007199254740993"),
                "Text",
            ),
            (ColumnData::F32(Some(1.5)), json!(1.5), "Number"),
            (ColumnData::F64(Some(2.25)), json!(2.25), "Number"),
            (
                ColumnData::Numeric(Some(Numeric::new_with_scale(1250, 2))),
                json!(12.5),
                "Number",
            ),
            (ColumnData::Bit(Some(true)), json!(true), "Boolean"),
            (
                ColumnData::String(Some("web-01".into())),
                json!("web-01"),
                "Text",
            ),
            (
                ColumnData::Guid(Some(uuid::Uuid::from_u128(0xabc))),
                json!("00000000-0000-0000-0000-000000000ABC"),
                "Text",
            ),
            (
                ColumnData::Xml(Some(std::borrow::Cow::Owned(xml))),
                json!("<a/>"),
                "Text",
            ),
            (
                ColumnData::Binary(Some(vec![1].into())),
                json!("[binary]"),
                "Json",
            ),
            (
                ColumnData::Date(Some(day())),
                json!("2026-12-25T00:00:00.000Z"),
                "Date",
            ),
            (
                ColumnData::Time(Some(nine())),
                json!("1970-01-01T09:00:00.000Z"),
                "Date",
            ),
            (
                ColumnData::DateTime2(Some(DateTime2::new(day(), nine()))),
                json!("2026-12-25T09:00:00.000Z"),
                "Date",
            ),
            (
                ColumnData::DateTimeOffset(Some(DateTimeOffset::new(
                    DateTime2::new(day(), nine()),
                    60,
                ))),
                json!("2026-12-25T09:00:00.000Z"),
                "Date",
            ),
            (ColumnData::I64(None), json!(null), "Text"),
            (ColumnData::DateTime(None), json!(null), "Text"),
            (ColumnData::SmallDateTime(None), json!(null), "Text"),
            (ColumnData::Binary(None), json!(null), "Text"),
        ] {
            let read = told(sql_server_cell(&sent));
            assert_eq!(read, (value, json!(kind)), "{sent:?}");
        }
    }
}
