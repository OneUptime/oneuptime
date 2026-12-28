//! The process's side: the driver, and what its rows say.

use crate::{Bind, Login};
use chrono::NaiveDate;
use oracledb::{Config, Connection, DbType as OracleDbType, OracleTimestamp, ToDbValue};
use ou_database_agent::rows::Cell;
use std::sync::mpsc;

/// The rows of a statement, as they are read.
pub(crate) type Rows<'a> = Box<dyn Iterator<Item = Result<Vec<(String, Cell)>, String>> + 'a>;

/// A connection to a database that is only read.
pub(crate) trait Session {
    fn begin_read_only(&self) -> Result<(), String>;
    fn query(&self, sql: &str, binds: &[Bind]) -> Result<Rows<'_>, String>;
    fn rollback(&self);
    fn close(self);
}

pub(crate) struct LiveSession(Connection);

impl Session for LiveSession {
    fn begin_read_only(&self) -> Result<(), String> {
        let begun = self.0.execute("SET TRANSACTION READ ONLY", &[]);
        begun.map(|_| ()).map_err(|error| error.to_string())
    }

    fn query(&self, sql: &str, binds: &[Bind]) -> Result<Rows<'_>, String> {
        let rows = self.0.query(sql, &bind_refs(binds));
        let rows = rows.map_err(|error| error.to_string())?;
        Ok(Box::new(rows.map(|row| match row {
            Ok(row) => Ok(oracle_row_cells(&row)),
            Err(error) => Err(error.to_string()),
        })))
    }

    fn rollback(&self) {
        let _ = self.0.rollback();
    }

    fn close(mut self) {
        let _ = self.0.close();
    }
}

/// Signs in. The driver itself waits without end for a server that lets it connect and then says
/// nothing.
pub(crate) fn connect(login: Login) -> Result<LiveSession, String> {
    let limit = login.connect_timeout + login.statement_timeout;
    let (opened, opening) = mpsc::channel();
    std::thread::spawn(move || {
        // It is too late, if nobody waits for it any longer.
        let _ = opened.send(open(&login));
    });
    opening.recv_timeout(limit).unwrap_or_else(|_| {
        Err("The Oracle database took too long to let anybody sign in.".to_string())
    })
}

fn open(login: &Login) -> Result<LiveSession, String> {
    let connection = oracledb::connect(config(login)?);
    let connection = connection.map_err(|error| error.to_string())?;
    let limited = connection.set_call_timeout(Some(login.statement_timeout));
    limited.map_err(|error| error.to_string())?;
    Ok(LiveSession(connection))
}

fn config(login: &Login) -> Result<Config, String> {
    Config::default()
        .set_credentials(&login.user, &login.password)
        .set_transport_connect_timeout(Some(login.connect_timeout))
        .set_connect_string(&login.connect_string)
        .map_err(|error| error.to_string())
}

fn bind_refs(binds: &[Bind]) -> Vec<&dyn ToDbValue> {
    binds
        .iter()
        .map(|b| match b {
            Bind::Int(n) => n as &dyn ToDbValue,
            Bind::Text(s) => s as &dyn ToDbValue,
        })
        .collect()
}

fn oracle_row_cells(r: &oracledb::Row) -> Vec<(String, Cell)> {
    let f = |(i, c): (usize, &oracledb::Metadata)| {
        (
            c.name().to_string(),
            oracle_cell_from_source(c.db_type(), &OracleRowCell(r, i)),
        )
    };
    r.columns().iter().enumerate().map(f).collect()
}

enum OracleCellWant {
    Bool,
    F64,
    I64,
    Text,
    Timestamp,
    Bytes,
}

enum OracleCellGot {
    Bool(Option<bool>),
    F64(Option<f64>),
    I64(Option<i64>),
    Text(Option<String>),
    Timestamp(Option<OracleTimestamp>),
    Bytes(Option<Vec<u8>>),
}

trait OracleCellSource {
    fn read(&self, want: OracleCellWant) -> Result<OracleCellGot, ()>;
}

struct OracleRowCell<'a>(&'a oracledb::Row, usize);

impl OracleCellSource for OracleRowCell<'_> {
    fn read(&self, want: OracleCellWant) -> Result<OracleCellGot, ()> {
        let (r, i) = (self.0, self.1);
        match want {
            OracleCellWant::Bool => r.get(i).map(OracleCellGot::Bool).map_err(|_| ()),
            OracleCellWant::F64 => r.get(i).map(OracleCellGot::F64).map_err(|_| ()),
            OracleCellWant::I64 => r.get(i).map(OracleCellGot::I64).map_err(|_| ()),
            OracleCellWant::Text => r.get(i).map(OracleCellGot::Text).map_err(|_| ()),
            OracleCellWant::Timestamp => r.get(i).map(OracleCellGot::Timestamp).map_err(|_| ()),
            OracleCellWant::Bytes => r.get(i).map(OracleCellGot::Bytes).map_err(|_| ()),
        }
    }
}

fn oracle_cell_from_source(db_type: &OracleDbType, src: &dyn OracleCellSource) -> Cell {
    if db_type == oracledb::DB_TYPE_BOOLEAN {
        return match src.read(OracleCellWant::Bool) {
            Ok(OracleCellGot::Bool(Some(v))) => Cell::Bool(v),
            _ => Cell::Null,
        };
    }
    if db_type == oracledb::DB_TYPE_BINARY_FLOAT || db_type == oracledb::DB_TYPE_BINARY_DOUBLE {
        return match src.read(OracleCellWant::F64) {
            Ok(OracleCellGot::F64(Some(v))) => Cell::Float(v),
            _ => Cell::Null,
        };
    }
    if db_type == oracledb::DB_TYPE_BINARY_INTEGER {
        return match src.read(OracleCellWant::I64) {
            Ok(OracleCellGot::I64(Some(v))) => Cell::Int(v),
            _ => Cell::Null,
        };
    }
    if db_type == oracledb::DB_TYPE_NUMBER {
        if let Ok(OracleCellGot::I64(opt)) = src.read(OracleCellWant::I64) {
            return opt.map_or(Cell::Null, Cell::Int);
        }
        if let Ok(OracleCellGot::F64(opt)) = src.read(OracleCellWant::F64) {
            return opt.map_or(Cell::Null, Cell::Float);
        }
        return match src.read(OracleCellWant::Text) {
            Ok(OracleCellGot::Text(Some(v))) => Cell::Decimal(v),
            _ => Cell::Null,
        };
    }
    if db_type == oracledb::DB_TYPE_DATE
        || db_type == oracledb::DB_TYPE_TIMESTAMP
        || db_type == oracledb::DB_TYPE_TIMESTAMP_LTZ
        || db_type == oracledb::DB_TYPE_TIMESTAMP_TZ
    {
        if let Ok(OracleCellGot::Timestamp(Some(ts))) = src.read(OracleCellWant::Timestamp) {
            let dt = NaiveDate::from_ymd_opt(
                i32::from(ts.year()),
                u32::from(ts.month()),
                u32::from(ts.day()),
            )
            .and_then(|d| {
                d.and_hms_nano_opt(
                    u32::from(ts.hour()),
                    u32::from(ts.minute()),
                    u32::from(ts.second()),
                    ts.nanoseconds(),
                )
            });
            if let Some(dt) = dt {
                return Cell::Time(dt.and_utc());
            }
        }
    }
    if let Ok(OracleCellGot::Text(opt)) = src.read(OracleCellWant::Text) {
        return opt.map_or(Cell::Null, Cell::Text);
    }
    if let Ok(OracleCellGot::Bytes(opt)) = src.read(OracleCellWant::Bytes) {
        return opt.map_or(Cell::Null, Cell::Bytes);
    }
    Cell::Null
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn login(connect_string: String) -> Login {
        Login {
            user: "reader".to_string(),
            password: "secret".to_string(),
            connect_string,
            connect_timeout: Duration::from_millis(500),
            statement_timeout: Duration::from_millis(500),
        }
    }

    #[test]
    fn a_server_nobody_reaches_is_an_error() -> TestResult {
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        // The driver rests a second after the last address as well, before it says so.
        let patient = Login {
            statement_timeout: Duration::from_secs(20),
            ..login(format!("127.0.0.1:{port}/ORCL"))
        };
        let words = connect(patient).err().ok_or("connected")?;
        assert!(
            !words.is_empty() && !words.contains("too long"),
            "{words:?}"
        );
        Ok(())
    }

    #[test]
    fn a_server_that_says_nothing_is_given_up() -> TestResult {
        let silent = TcpListener::bind("127.0.0.1:0")?;
        let started = Instant::now();
        let given_up = connect(login(format!("{}/ORCL", silent.local_addr()?))).err();
        let words = given_up.ok_or("connected")?;
        assert!(words.contains("too long"), "{words}");
        assert!(started.elapsed() < Duration::from_secs(10));
        Ok(())
    }

    #[test]
    fn a_login_and_its_values_become_the_drivers() {
        assert!(config(&login("198.51.100.1:1521/ORCL".to_string())).is_ok());
        assert!(config(&login("(DESCRIPTION=(".to_string())).is_err());
        let binds = [Bind::Int(7), Bind::Text("abc".to_string())];
        assert_eq!(bind_refs(&binds).len(), 2);
    }

    struct FakeCellSource {
        b: Result<Option<bool>, ()>,
        f: Result<Option<f64>, ()>,
        i: Result<Option<i64>, ()>,
        s: Result<Option<String>, ()>,
        ts: Result<Option<OracleTimestamp>, ()>,
        bytes: Result<Option<Vec<u8>>, ()>,
    }

    impl FakeCellSource {
        fn all_err() -> Self {
            Self {
                b: Err(()),
                f: Err(()),
                i: Err(()),
                s: Err(()),
                ts: Err(()),
                bytes: Err(()),
            }
        }
    }

    impl OracleCellSource for FakeCellSource {
        fn read(&self, want: OracleCellWant) -> Result<OracleCellGot, ()> {
            match want {
                OracleCellWant::Bool => self.b.map(OracleCellGot::Bool),
                OracleCellWant::F64 => self.f.map(OracleCellGot::F64),
                OracleCellWant::I64 => self.i.map(OracleCellGot::I64),
                OracleCellWant::Text => self.s.clone().map(OracleCellGot::Text),
                OracleCellWant::Timestamp => self.ts.map(OracleCellGot::Timestamp),
                OracleCellWant::Bytes => self.bytes.clone().map(OracleCellGot::Bytes),
            }
        }
    }

    #[test]
    fn oracle_cell_from_source_maps_every_db_type_and_fallback(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let b = FakeCellSource {
            b: Ok(Some(true)),
            ..FakeCellSource::all_err()
        };
        assert_eq!(
            oracle_cell_from_source(oracledb::DB_TYPE_BOOLEAN, &b),
            Cell::Bool(true)
        );
        assert_eq!(
            oracle_cell_from_source(oracledb::DB_TYPE_BOOLEAN, &FakeCellSource::all_err()),
            Cell::Null
        );

        let f = FakeCellSource {
            f: Ok(Some(3.5)),
            ..FakeCellSource::all_err()
        };
        assert_eq!(
            oracle_cell_from_source(oracledb::DB_TYPE_BINARY_FLOAT, &f),
            Cell::Float(3.5)
        );
        assert_eq!(
            oracle_cell_from_source(oracledb::DB_TYPE_BINARY_DOUBLE, &f),
            Cell::Float(3.5)
        );

        let bi = FakeCellSource {
            i: Ok(Some(42)),
            ..FakeCellSource::all_err()
        };
        assert_eq!(
            oracle_cell_from_source(oracledb::DB_TYPE_BINARY_INTEGER, &bi),
            Cell::Int(42)
        );

        // NUMBER chain: i64 -> f64 -> Decimal -> Null.
        assert_eq!(
            oracle_cell_from_source(oracledb::DB_TYPE_NUMBER, &bi),
            Cell::Int(42)
        );
        assert_eq!(
            oracle_cell_from_source(oracledb::DB_TYPE_NUMBER, &f),
            Cell::Float(3.5)
        );
        let dec = FakeCellSource {
            s: Ok(Some("12345678901234567890.123".into())),
            ..FakeCellSource::all_err()
        };
        assert_eq!(
            oracle_cell_from_source(oracledb::DB_TYPE_NUMBER, &dec),
            Cell::Decimal("12345678901234567890.123".into())
        );
        assert_eq!(
            oracle_cell_from_source(oracledb::DB_TYPE_NUMBER, &FakeCellSource::all_err()),
            Cell::Null
        );

        // DATE / TIMESTAMP / LTZ / TZ.
        let ts = FakeCellSource {
            ts: Ok(Some(OracleTimestamp::new_utc_timestamp(
                2026, 5, 12, 10, 20, 30, 500,
            )?)),
            ..FakeCellSource::all_err()
        };
        for ty in [
            oracledb::DB_TYPE_DATE,
            oracledb::DB_TYPE_TIMESTAMP,
            oracledb::DB_TYPE_TIMESTAMP_LTZ,
            oracledb::DB_TYPE_TIMESTAMP_TZ,
        ] {
            assert!(matches!(oracle_cell_from_source(ty, &ts), Cell::Time(_)));
        }
        let null_ts = FakeCellSource {
            ts: Ok(None),
            ..FakeCellSource::all_err()
        };
        assert_eq!(
            oracle_cell_from_source(oracledb::DB_TYPE_DATE, &null_ts),
            Cell::Null
        );

        // Timestamp error falls through to text / bytes / null.
        let fallback_text = FakeCellSource {
            s: Ok(Some("fallback".into())),
            ..FakeCellSource::all_err()
        };
        assert_eq!(
            oracle_cell_from_source(oracledb::DB_TYPE_TIMESTAMP, &fallback_text),
            Cell::Text("fallback".into())
        );

        let raw = FakeCellSource {
            bytes: Ok(Some(vec![1, 2, 3])),
            ..FakeCellSource::all_err()
        };
        assert_eq!(
            oracle_cell_from_source(oracledb::DB_TYPE_RAW, &raw),
            Cell::Bytes(vec![1, 2, 3])
        );
        assert_eq!(
            oracle_cell_from_source(oracledb::DB_TYPE_RAW, &FakeCellSource::all_err()),
            Cell::Null
        );
        Ok(())
    }
}
