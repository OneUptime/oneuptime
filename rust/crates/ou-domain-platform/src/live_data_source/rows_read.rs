//! The rows and the points of the answer to a live query, read up to a number and a size.

use super::answer::{point, time_series, Cell, Rows};
use chrono::{DateTime, Utc};
use ou_config::js_json::{JsObject, JsValue};
use ou_config::TextRoom;
use ou_runtime::answer_memory;
use serde::{Serialize, Serializer};

/// How much memory an answer may take, and what to select when it takes more.
#[derive(Debug)]
struct Limit {
    megabytes: usize,
    /// How often the answer is there at the same time.
    copies: usize,
    fewer: &'static str,
    or_smaller: &'static str,
}

/// They are there as they were read, and in the shape of the answer.
static OF_ROWS: Limit = Limit {
    megabytes: 64,
    copies: 2,
    fewer: "fewer rows",
    or_smaller: "fewer rows or columns, or shorter values",
};

/// Every point says the labels of its series again: this is room for the thirty that servers of
/// metrics allow a series, at each point that a chart draws.
static OF_POINTS: Limit = Limit {
    megabytes: 128,
    copies: 1,
    fewer: "fewer series",
    or_smaller: "fewer series or labels, or shorter ones",
};

/// The memory that an answer takes.
#[derive(Debug)]
struct Room {
    limit: &'static Limit,
    room: TextRoom,
    /// Why no more of the answer is read, and none of it is told.
    refusal: Option<String>,
}

impl Room {
    fn new(limit: &'static Limit) -> Self {
        Self {
            limit,
            room: TextRoom::of_megabytes(limit.megabytes),
            refusal: None,
        }
    }

    /// Takes the room for `part`, and answers whether there is that much.
    fn take(&mut self, part: &impl Serialize) -> bool {
        let is_taken = self.room.take_value(part).is_ok();
        self.hold(if is_taken {
            self.room.taken()
        } else {
            usize::MAX
        })
    }

    /// Whether there is room for `bytes` in all.
    fn hold(&mut self, bytes: usize) -> bool {
        let limit = self.limit;
        if bytes > limit.megabytes * 1024 * 1024 {
            self.refusal = Some(format!(
                "The query's answer takes more than {} MB of memory. Select {}.",
                limit.megabytes, limit.or_smaller
            ));
        } else if answer_memory::hold(bytes * limit.copies).is_err() {
            self.refusal = Some(format!(
                "OneUptime is answering many large requests right now. Try again in a moment, or \
                 select {}.",
                limit.fewer
            ));
        }
        self.refusal.is_none()
    }
}

/// The rows of an answer that are read so far.
#[derive(Debug)]
pub(super) struct RowsRead {
    rows: Rows,
    most: usize,
    room: Room,
}

impl RowsRead {
    /// At most `most` rows. That there are more is told by the next one.
    pub(super) fn up_to(most: usize) -> Self {
        Self::under(Rows::default(), most)
    }

    /// At most `most` rows, under the columns that `rows` has already.
    pub(super) fn under(rows: Rows, most: usize) -> Self {
        Self {
            rows,
            most,
            room: Room::new(&OF_ROWS),
        }
    }

    /// Keeps `row`, and answers whether another one is to be read.
    pub(super) fn keep(&mut self, row: Vec<(String, Cell)>) -> bool {
        self.rows.are_cut = self.rows.len() == self.most;
        if self.rows.are_cut || !self.room.take(&AsObject(&row)) {
            return false;
        }
        self.rows.push(row);
        // Rows that differ in their columns take more in a table than they did.
        self.room.hold(self.rows.table_bytes())
    }

    /// Whether they are too large, or the answers to other requests hold the memory for them.
    pub(super) fn are_refused(&self) -> bool {
        self.room.refusal.is_some()
    }

    /// The rows.
    ///
    /// # Errors
    /// When they [are refused](Self::are_refused).
    pub(super) fn into_rows(self) -> Result<Rows, String> {
        self.room.refusal.map_or(Ok(self.rows), Err)
    }
}

/// The points of a chart that are read so far.
#[derive(Debug)]
pub(super) struct Points {
    points: Vec<JsValue>,
    most: usize,
    room: Room,
    /// Whether the query answers with more than these.
    pub(super) are_cut: bool,
}

impl Points {
    /// At most `most` points. That there are more is told by the next one.
    pub(super) fn up_to(most: usize) -> Self {
        Self {
            points: Vec::new(),
            most,
            room: Room::new(&OF_POINTS),
            are_cut: false,
        }
    }

    /// Keeps a point of the series with these labels, and answers whether another one is to be
    /// read.
    pub(super) fn keep(&mut self, time: DateTime<Utc>, value: f64, labels: &JsObject) -> bool {
        if self.points.len() == self.most {
            self.are_cut = true;
            return false;
        }
        let point = point(time, value, labels.clone());
        let has_room = self.room.take(&point);
        self.points.push(point);
        has_room
    }

    /// The answer that a chart reads.
    ///
    /// # Errors
    /// When the points are too large, or the answers to other requests hold the memory for them.
    pub(super) fn into_time_series(self) -> Result<JsValue, String> {
        match self.room.refusal {
            Some(refusal) => Err(refusal),
            None => Ok(time_series(self.points, self.are_cut)),
        }
    }
}

/// A row as the object that it is counted as.
struct AsObject<'a>(&'a [(String, Cell)]);

impl Serialize for AsObject<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(name, cell)| (name, cell)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TOO_LARGE: &str = "The query's answer takes more than 64 MB of memory. Select fewer \
                             rows or columns, or shorter values.";

    #[test]
    fn the_rows_of_an_answer_are_read_up_to_a_number_and_a_size() -> Result<(), String> {
        // 1 MB each.
        let row = || vec![("note".to_string(), Cell::text(&"x".repeat(1024 * 1024)))];
        let mut few = RowsRead::up_to(2);
        assert!(few.keep(row()));
        assert!(few.keep(row()));
        assert!(!few.keep(row()));
        assert!(!few.are_refused());
        let few = few.into_rows()?;
        assert_eq!((few.len(), few.are_cut), (2, true));

        let mut many = RowsRead::up_to(1_000);
        let kept = (0..1_000).take_while(|_| many.keep(row())).count();
        assert!((60..64).contains(&kept), "{kept}");
        assert!(many.are_refused());
        assert_eq!(many.into_rows().err().as_deref(), Some(TOO_LARGE));
        Ok(())
    }

    /// Every row of a table has a cell in every column, also in those that only others have.
    #[test]
    fn rows_without_a_column_in_common_are_a_table_up_to_the_same_size() -> Result<(), String> {
        let read = |rows: usize, columns: usize| {
            let mut read = RowsRead::up_to(1_000);
            let row = |row: usize| {
                let cells = (0..columns).map(|column| (format!("r{row}c{column}"), Cell::NULL));
                cells.collect()
            };
            let kept = (0..rows).take_while(|n| read.keep(row(*n))).count();
            (kept, read.into_rows())
        };
        let (kept, few) = read(2, 1);
        assert_eq!(kept, 2);
        assert_eq!(
            few?.into_table()["rows"],
            json!([{ "r0c0": null, "r1c0": null }, { "r0c0": null, "r1c0": null }])
        );
        // The next row is not read any more.
        let (kept, many) = read(1_000, 100);
        assert!((60..90).contains(&kept), "{kept}");
        assert_eq!(many.err().as_deref(), Some(TOO_LARGE));
        Ok(())
    }

    #[test]
    fn the_points_of_an_answer_are_read_up_to_a_number_and_a_size() -> Result<(), String> {
        let time = DateTime::<Utc>::UNIX_EPOCH;
        let mut few = Points::up_to(2);
        let none = JsObject::new();
        assert!(few.keep(time, 1.0, &none));
        assert!(few.keep(time, 2.0, &none));
        assert!(!few.keep(time, 3.0, &none));
        let at = "1970-01-01T00:00:00.000Z";
        assert_eq!(
            few.into_time_series()?,
            json!({
                "data": [{ "timestamp": at, "value": 1 }, { "timestamp": at, "value": 2 }],
                "truncated": true,
            })
        );

        // The thirty labels that most servers of metrics allow a series, at each point.
        let series = |labels: usize| -> JsObject {
            let label = |n| (format!("label_of_a_series_{n}"), "x".repeat(40).into());
            (0..labels).map(label).collect()
        };
        let read = |labels: usize| {
            let (series, mut points) = (series(labels), Points::up_to(11_000));
            let kept = (0..11_000).take_while(|_| points.keep(time, 1.0, &series));
            (kept.count(), points.into_time_series().err())
        };
        assert_eq!(read(30), (11_000, None));
        let (kept, refused) = read(300);
        assert!(kept < 2_000, "{kept}");
        assert_eq!(
            refused.as_deref(),
            Some(
                "The query's answer takes more than 128 MB of memory. Select fewer series or \
                 labels, or shorter ones."
            )
        );
        Ok(())
    }
}
