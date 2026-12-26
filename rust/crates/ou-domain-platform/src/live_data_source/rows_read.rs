//! The rows that a project's database answers a live query with, read up to a number and a size.

use ou_config::TextRoom;
use ou_runtime::answer_memory;
use serde_json::Value;

/// What the rows of one answer may take in memory, in MB.
const MAX_ROWS_MB: usize = 64;

/// How often they are there at the same time: as they were read, and in the shape of the answer.
const COPIES: usize = 2;

/// The rows of an answer that are read so far.
pub(super) struct RowsRead {
    rows: Vec<Value>,
    most: usize,
    room: TextRoom,
    /// Why no more of them are read, and none is told.
    refusal: Option<String>,
}

impl RowsRead {
    /// At most `most` rows.
    pub(super) fn up_to(most: usize) -> Self {
        Self {
            rows: Vec::new(),
            most,
            room: TextRoom::of_megabytes(MAX_ROWS_MB),
            refusal: None,
        }
    }

    /// Keeps `row`, and answers whether another one is to be read.
    pub(super) fn keep(&mut self, row: Value) -> bool {
        if self.room.take_value(&row).is_err() {
            self.refusal = Some(format!(
                "The query's answer takes more than {MAX_ROWS_MB} MB of memory. Select fewer rows \
                 or columns, or shorter values."
            ));
            return false;
        }
        if answer_memory::hold(self.room.taken() * COPIES).is_err() {
            self.refusal = Some(
                "OneUptime is answering many large requests right now. Try again in a moment, or \
                 select fewer rows."
                    .to_string(),
            );
            return false;
        }
        self.rows.push(row);
        self.rows.len() < self.most
    }

    /// Those kept so far, unless none is told.
    pub(super) fn kept(&mut self) -> &mut [Value] {
        match self.refusal {
            Some(_) => &mut [],
            None => &mut self.rows,
        }
    }

    /// The rows.
    ///
    /// # Errors
    /// When they are too large, or the answers to other requests hold the memory for them.
    pub(super) fn into_rows(self) -> Result<Vec<Value>, String> {
        match self.refusal {
            Some(refusal) => Err(refusal),
            None => Ok(self.rows),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_rows_of_an_answer_are_read_up_to_a_number_and_a_size() -> Result<(), String> {
        // 1 MB each.
        let row = || json!({ "note": "x".repeat(1024 * 1024) });
        let mut few = RowsRead::up_to(2);
        assert!(few.keep(row()));
        assert!(!few.keep(row()));
        assert_eq!(few.into_rows()?, [row(), row()]);

        let mut many = RowsRead::up_to(1_000);
        let kept = (0..1_000).take_while(|_| many.keep(row())).count();
        assert!((MAX_ROWS_MB - 4..MAX_ROWS_MB).contains(&kept), "{kept}");
        let refused = many.into_rows().err();
        assert_eq!(
            refused.as_deref(),
            Some(
                "The query's answer takes more than 64 MB of memory. Select fewer rows or \
                 columns, or shorter values."
            )
        );
        Ok(())
    }
}
