//! What a step writes to its run's log while it runs.

use std::ops::Deref;

use chrono::{DateTime, Utc};

/// The lines a step writes, each with the time it wrote it (`RunOptions.log`). It reads as the
/// list of its lines.
#[derive(Debug, Clone, Default)]
pub struct StepLog {
    lines: Vec<String>,
    written_at: Vec<DateTime<Utc>>,
}

impl StepLog {
    /// Writes a line.
    pub fn push(&mut self, line: impl Into<String>) {
        self.lines.push(line.into());
        self.written_at.push(Utc::now());
    }

    /// Writes the lines of `other` with their times.
    pub(crate) fn append(&mut self, mut other: Self) {
        self.lines.append(&mut other.lines);
        self.written_at.append(&mut other.written_at);
    }

    /// The lines with their times.
    pub(crate) fn timed(&self) -> impl Iterator<Item = (DateTime<Utc>, &str)> {
        let lines = self.lines.iter().map(String::as_str);
        self.written_at.iter().copied().zip(lines)
    }
}

impl Extend<String> for StepLog {
    fn extend<I: IntoIterator<Item = String>>(&mut self, lines: I) {
        for line in lines {
            self.push(line);
        }
    }
}

impl Deref for StepLog {
    type Target = [String];

    fn deref(&self) -> &[String] {
        &self.lines
    }
}

/// It equals what the list of its lines equals.
impl<T: ?Sized> PartialEq<T> for StepLog
where
    Vec<String>: PartialEq<T>,
{
    fn eq(&self, other: &T) -> bool {
        self.lines == *other
    }
}
