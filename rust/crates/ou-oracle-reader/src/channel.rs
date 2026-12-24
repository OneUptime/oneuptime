//! What the server and the process that reads a database for it say to each other: a line of JSON
//! for each message.

use crate::{Bind, Login, ENDED};
use chrono::DateTime;
use ou_database_agent::rows::Cell;
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, Read, Write};

/// What the server asks.
#[derive(Serialize, Deserialize)]
pub(crate) enum Ask {
    /// To sign in: before anything else.
    Connect(Login),
    /// The first `max_rows` rows of a statement.
    Query {
        sql: String,
        binds: Vec<Bind>,
        max_rows: usize,
    },
}

/// What it is answered: a statement's rows, then how that ended.
#[derive(Serialize, Deserialize)]
pub(crate) enum Answer {
    Row(Vec<(String, SentCell)>),
    Done,
    Failed(String),
}

/// A [`Cell`] on its way.
#[derive(Serialize, Deserialize)]
pub(crate) enum SentCell {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    /// Its bits: JSON has no word for `NaN`.
    Float(u64),
    Decimal(String),
    Text(String),
    /// Seconds since 1970, and nanoseconds.
    Time(i64, u32),
    Bytes(Vec<u8>),
}

impl From<Cell> for SentCell {
    fn from(cell: Cell) -> Self {
        match cell {
            Cell::Null => Self::Null,
            Cell::Bool(value) => Self::Bool(value),
            Cell::Int(value) => Self::Int(value),
            Cell::UInt(value) => Self::UInt(value),
            Cell::Float(value) => Self::Float(value.to_bits()),
            Cell::Decimal(value) => Self::Decimal(value),
            Cell::Text(value) => Self::Text(value),
            Cell::Time(at) => Self::Time(at.timestamp(), at.timestamp_subsec_nanos()),
            Cell::Bytes(value) => Self::Bytes(value),
        }
    }
}

impl From<SentCell> for Cell {
    fn from(cell: SentCell) -> Self {
        match cell {
            SentCell::Null => Self::Null,
            SentCell::Bool(value) => Self::Bool(value),
            SentCell::Int(value) => Self::Int(value),
            SentCell::UInt(value) => Self::UInt(value),
            SentCell::Float(bits) => Self::Float(f64::from_bits(bits)),
            SentCell::Decimal(value) => Self::Decimal(value),
            SentCell::Text(value) => Self::Text(value),
            SentCell::Time(seconds, nanoseconds) => {
                DateTime::from_timestamp(seconds, nanoseconds).map_or(Self::Null, Self::Time)
            }
            SentCell::Bytes(value) => Self::Bytes(value),
        }
    }
}

/// Writes one message.
pub(crate) fn write(message: &impl Serialize, to: &mut impl Write) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    to.write_all(&line)
}

/// Reads the next answer, and takes its length from `room`, which it has to fit into.
pub(crate) fn read_answer(from: &mut impl BufRead, room: &mut u64) -> Result<Answer, String> {
    let mut line = Vec::new();
    let read = from.take(*room).read_until(b'\n', &mut line);
    *room = room.saturating_sub(line.len() as u64);
    if line.last() == Some(&b'\n') {
        return serde_json::from_slice(&line).map_err(|_| ENDED.to_string());
    }
    Err(if read.is_ok() && *room == 0 {
        "This Oracle database answered with more than can be read at once.".to_string()
    } else {
        ENDED.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_of_cell_arrives_as_it_was_sent() -> Result<(), Box<dyn std::error::Error>> {
        let cells = [
            Cell::Null,
            Cell::Bool(true),
            Cell::Int(i64::MIN),
            Cell::UInt(u64::MAX),
            Cell::Float(0.1),
            Cell::Float(f64::INFINITY),
            Cell::Decimal("12345678901234567890.123".to_string()),
            Cell::Text("a\nb \"c\" \u{e9}\u{1f600}".to_string()),
            Cell::Time(DateTime::from_timestamp(-99_999_999_999, 123_456_789).ok_or("no time")?),
            Cell::Bytes(vec![0, 255]),
        ];
        let mut sent = Vec::new();
        let row = cells
            .iter()
            .cloned()
            .map(|cell| ("c".to_string(), cell.into()));
        write(&Answer::Row(row.collect()), &mut sent)?;
        let nan = vec![("c".to_string(), Cell::Float(f64::NAN).into())];
        write(&Answer::Row(nan), &mut sent)?;
        let (mut from, mut room) = (sent.as_slice(), sent.len() as u64);
        let Answer::Row(read) = read_answer(&mut from, &mut room)? else {
            return Err("no row".into());
        };
        let read: Vec<Cell> = read.into_iter().map(|(_, cell)| cell.into()).collect();
        assert_eq!(read, cells);
        let Answer::Row(read) = read_answer(&mut from, &mut room)? else {
            return Err("no second row".into());
        };
        let mut read = read.into_iter().map(|(_, cell)| Cell::from(cell));
        assert!(matches!(read.next(), Some(Cell::Float(value)) if value.is_nan()));
        assert_eq!(room, 0);
        Ok(())
    }

    #[test]
    fn an_answer_that_is_too_long_or_breaks_off_is_an_error() {
        let long = b"\"Done\"\n\"Done\"\n";
        let mut room = 10;
        let mut from = long.as_slice();
        assert!(matches!(
            read_answer(&mut from, &mut room),
            Ok(Answer::Done)
        ));
        let too_long = read_answer(&mut from, &mut room).err().unwrap_or_default();
        assert!(too_long.contains("more than can be read"), "{too_long}");
        for broken in [&b"\"Don"[..], b"", b"no answer\n"] {
            let mut from = broken;
            let ended = read_answer(&mut from, &mut 1_000).err().unwrap_or_default();
            assert!(ended.contains("ended before it had answered"), "{ended}");
        }
    }
}
