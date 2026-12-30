//! A SQL Server: where a connection string leads and how it signs in, and what the server answers
//! with, as every engine's rows are read. Dataverse's SQL endpoint speaks the same protocol.

mod instance;
mod parameters;
mod session;
mod target;

pub use instance::{instance_port, server_and_instance};
pub use parameters::numbered_parameters;
pub use session::{open, sent_on_to, sign_in_at, NoSession, SqlServerClient};
pub use target::{Place, SqlServerTarget};

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use ou_database_agent::rows::{Cell, Row};
use tiberius::{ColumnData, FromSql};

/// Converts a `tiberius::ColumnData` cell into [`ou_database_agent::rows::Cell`].
pub fn tiberius_cell(data: &ColumnData<'static>) -> Cell {
    match data {
        ColumnData::U8(v) => v.map_or(Cell::Null, |n| Cell::Int(i64::from(n))),
        ColumnData::I16(v) => v.map_or(Cell::Null, |n| Cell::Int(i64::from(n))),
        ColumnData::I32(v) => v.map_or(Cell::Null, |n| Cell::Int(i64::from(n))),
        ColumnData::I64(v) => v.map_or(Cell::Null, Cell::Int),
        ColumnData::F32(v) => v.map_or(Cell::Null, |n| Cell::Float(f64::from(n))),
        ColumnData::F64(v) => v.map_or(Cell::Null, Cell::Float),
        ColumnData::Bit(v) => v.map_or(Cell::Null, Cell::Bool),
        ColumnData::String(v) => v.as_ref().map_or(Cell::Null, |s| Cell::Text(s.to_string())),
        ColumnData::Guid(v) => v.map_or(Cell::Null, |g| Cell::Text(g.to_string().to_uppercase())),
        ColumnData::Binary(v) => v.as_ref().map_or(Cell::Null, |b| Cell::Bytes(b.to_vec())),
        ColumnData::Numeric(v) => v.map_or(Cell::Null, |n| Cell::Float(n.into())),
        ColumnData::Xml(v) => v.as_ref().map_or(Cell::Null, |x| Cell::Text(x.to_string())),
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            NaiveDateTime::from_sql(data)
                .ok()
                .flatten()
                .map_or(Cell::Null, |dt| Cell::Time(dt.and_utc()))
        }
        ColumnData::Date(_) => NaiveDate::from_sql(data)
            .ok()
            .flatten()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map_or(Cell::Null, |dt| Cell::Time(dt.and_utc())),
        ColumnData::Time(_) => NaiveTime::from_sql(data)
            .ok()
            .flatten()
            .map_or(Cell::Null, |t| {
                Cell::Time(NaiveDateTime::new(NaiveDate::default(), t).and_utc())
            }),
        ColumnData::DateTimeOffset(_) => DateTime::<FixedOffset>::from_sql(data)
            .ok()
            .flatten()
            .map_or(Cell::Null, |dt| Cell::Time(dt.with_timezone(&Utc))),
    }
}

/// Converts a `tiberius::Row` into [`ou_database_agent::rows::Row`].
pub fn tiberius_row(row: &tiberius::Row) -> Row {
    Row {
        cells: row
            .cells()
            .map(|(col, data)| (col.name().to_string(), tiberius_cell(data)))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;
    use tiberius::numeric::Numeric;
    use tiberius::time::{
        Date as TdsDate, DateTime as TdsDateTime, DateTime2 as TdsDateTime2,
        DateTimeOffset as TdsDateTimeOffset, SmallDateTime as TdsSmallDateTime, Time as TdsTime,
    };
    use tiberius::xml::XmlData;
    use tiberius::Uuid;

    #[test]
    fn every_kind_of_cell_is_read_and_an_empty_one_is_null() {
        // Every tiberius::ColumnData variant (both Some and None).
        assert_eq!(tiberius_cell(&ColumnData::U8(Some(5))), Cell::Int(5));
        assert_eq!(tiberius_cell(&ColumnData::U8(None)), Cell::Null);
        assert_eq!(tiberius_cell(&ColumnData::I16(Some(-2))), Cell::Int(-2));
        assert_eq!(tiberius_cell(&ColumnData::I16(None)), Cell::Null);
        assert_eq!(tiberius_cell(&ColumnData::I32(Some(42))), Cell::Int(42));
        assert_eq!(tiberius_cell(&ColumnData::I32(None)), Cell::Null);
        assert_eq!(tiberius_cell(&ColumnData::I64(Some(99))), Cell::Int(99));
        assert_eq!(tiberius_cell(&ColumnData::I64(None)), Cell::Null);
        assert_eq!(tiberius_cell(&ColumnData::F32(Some(1.5))), Cell::Float(1.5));
        assert_eq!(tiberius_cell(&ColumnData::F32(None)), Cell::Null);
        assert_eq!(
            tiberius_cell(&ColumnData::F64(Some(2.25))),
            Cell::Float(2.25)
        );
        assert_eq!(tiberius_cell(&ColumnData::F64(None)), Cell::Null);
        assert_eq!(
            tiberius_cell(&ColumnData::Bit(Some(true))),
            Cell::Bool(true)
        );
        assert_eq!(tiberius_cell(&ColumnData::Bit(None)), Cell::Null);
        assert_eq!(
            tiberius_cell(&ColumnData::String(Some(Cow::Borrowed("ok")))),
            Cell::Text("ok".into())
        );
        assert_eq!(tiberius_cell(&ColumnData::String(None)), Cell::Null);
        let guid = Uuid::nil();
        assert_eq!(
            tiberius_cell(&ColumnData::Guid(Some(guid))),
            Cell::Text(guid.to_string().to_uppercase())
        );
        assert_eq!(tiberius_cell(&ColumnData::Guid(None)), Cell::Null);
        assert_eq!(
            tiberius_cell(&ColumnData::Binary(Some(Cow::Borrowed(&[1, 2])))),
            Cell::Bytes(vec![1, 2])
        );
        assert_eq!(tiberius_cell(&ColumnData::Binary(None)), Cell::Null);
        assert_eq!(
            tiberius_cell(&ColumnData::Numeric(Some(Numeric::new_with_scale(125, 2)))),
            Cell::Float(1.25)
        );
        assert_eq!(tiberius_cell(&ColumnData::Numeric(None)), Cell::Null);
        assert_eq!(
            tiberius_cell(&ColumnData::Xml(Some(Cow::Owned(XmlData::new("<a/>"))))),
            Cell::Text("<a/>".into())
        );
        assert_eq!(tiberius_cell(&ColumnData::Xml(None)), Cell::Null);

        assert!(matches!(
            tiberius_cell(&ColumnData::DateTime(Some(TdsDateTime::new(40000, 300)))),
            Cell::Time(_)
        ));
        assert_eq!(tiberius_cell(&ColumnData::DateTime(None)), Cell::Null);
        assert!(matches!(
            tiberius_cell(&ColumnData::SmallDateTime(Some(TdsSmallDateTime::new(
                40000, 10
            )))),
            Cell::Time(_)
        ));
        assert_eq!(tiberius_cell(&ColumnData::SmallDateTime(None)), Cell::Null);
        let d = TdsDate::new(738_000);
        let t = TdsTime::new(100, 0);
        let dt2 = TdsDateTime2::new(d, t);
        assert!(matches!(
            tiberius_cell(&ColumnData::DateTime2(Some(dt2))),
            Cell::Time(_)
        ));
        assert_eq!(tiberius_cell(&ColumnData::DateTime2(None)), Cell::Null);
        assert!(matches!(
            tiberius_cell(&ColumnData::Date(Some(d))),
            Cell::Time(_)
        ));
        assert_eq!(tiberius_cell(&ColumnData::Date(None)), Cell::Null);
        assert!(matches!(
            tiberius_cell(&ColumnData::Time(Some(t))),
            Cell::Time(_)
        ));
        assert_eq!(tiberius_cell(&ColumnData::Time(None)), Cell::Null);
        assert!(matches!(
            tiberius_cell(&ColumnData::DateTimeOffset(Some(TdsDateTimeOffset::new(
                dt2, 60
            )))),
            Cell::Time(_)
        ));
        assert_eq!(tiberius_cell(&ColumnData::DateTimeOffset(None)), Cell::Null);
    }
}
