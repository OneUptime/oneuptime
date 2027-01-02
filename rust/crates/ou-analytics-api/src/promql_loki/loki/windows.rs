//! The windows a range aggregation counts its logs in, and what the logs of each add up to where
//! ClickHouse counts them (`LogQLEngine.countRangeAtSource`).

use ou_db_ch::Statement;
use serde_json::Value;

use super::parser::LogQLRangeAgg;
use crate::promql_loki::PromEvalError;

const NANOSECONDS_PER_MILLISECOND: i128 = 1_000_000;

/// How far from 1970 a window may be, the years 1824 to 2116: ClickHouse counts the nanoseconds
/// between two such times in 64 bits.
const FARTHEST_MS: i64 = i64::MAX / 1_000_000 / 2;

/// The windows of a range aggregation: `(t - range - offset, t - offset]` at each time `t` it is
/// worked out at, which are a step apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Windows {
    /// The first window begins after this time.
    origin_ms: i64,
    /// The last window ends with this time.
    end_ms: i64,
    range_ms: i64,
    step_ms: i64,
    count: usize,
}

impl Windows {
    /// Those of `range` at `times_ms`.
    pub(super) fn of(range: &LogQLRangeAgg, times_ms: &[i64]) -> Result<Self, PromEvalError> {
        let end_of = |time_ms: Option<&i64>| {
            let time_ms = time_ms.copied().unwrap_or_default();
            time_ms.saturating_sub(range.offset_ms)
        };
        let end_ms = end_of(times_ms.last());
        // No log was written before 1970: a window that begins earlier holds no other logs.
        let range_ms = range.range_ms.min(end_ms).max(1);
        let origin_ms = end_of(times_ms.first()).saturating_sub(range_ms);
        if origin_ms < -FARTHEST_MS || end_ms > FARTHEST_MS {
            return Err(PromEvalError::BadData(
                "the query reads logs of a time too far from now".to_string(),
            ));
        }
        Ok(Self {
            origin_ms,
            end_ms,
            range_ms,
            step_ms: match times_ms {
                [first, second, ..] => second.saturating_sub(*first).max(1),
                // There is no second window.
                _ => range_ms,
            },
            count: times_ms.len(),
        })
    }

    /// The time the windows are in, in nanoseconds since 1970: after the first, up to and with the
    /// second.
    pub(super) fn bounds_ns(self) -> (i128, i128) {
        (nanoseconds(self.origin_ms), nanoseconds(self.end_ms))
    }

    /// How long after the start of the first window a log was written, in SQL: 0 for the
    /// first nanosecond that is in it.
    fn since_origin(self) -> String {
        let origin = nanoseconds(self.origin_ms);
        format!("(toInt64(timeUnixNano) - ({origin}) - 1)")
    }

    /// Leaves out the logs between two windows, where there is time between them.
    pub(super) fn append_filter(self, stmt: &mut Statement) {
        if self.step_ms > self.range_ms {
            let (step, range) = (nanoseconds(self.step_ms), nanoseconds(self.range_ms));
            stmt.push_sql(&format!(" AND {} % {step} < {range}", self.since_origin()));
        }
    }

    /// Adds the columns `started` and `ended`: how many windows had started, and how many had
    /// ended, when a log was written. It is in those that had started and not ended.
    ///
    /// So logs are counted between two edges of windows, not between two full minutes: every
    /// window is made of whole counts, wherever it begins, and there are at most two counts for
    /// each window.
    pub(super) fn append_columns(self, stmt: &mut Statement) {
        let since = self.since_origin();
        let (step, range) = (nanoseconds(self.step_ms), nanoseconds(self.range_ms));
        let count = self.count;
        stmt.push_sql(&format!(
            "toUInt32(least(intDiv({since}, {step}) + 1, {count})) AS started, \
             toUInt32(if({since} < {range}, 0, \
             least(intDiv({since} - {range}, {step}) + 1, {count}))) AS ended"
        ));
    }
}

fn nanoseconds(ms: i64) -> i128 {
    i128::from(ms) * NANOSECONDS_PER_MILLISECOND
}

/// How many logs, and how many bytes their lines have.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Tally {
    pub(super) lines: f64,
    pub(super) bytes: f64,
}

/// The logs of one series: how many come at a window, and how many go.
#[derive(Debug, Default)]
pub(super) struct SeriesTally {
    changes: Vec<(usize, Tally)>,
}

impl SeriesTally {
    /// Adds the logs of a row, counted by [`Windows::append_columns`].
    pub(super) fn add(&mut self, row: &Value) {
        let window = |name: &str| {
            let window = row.get(name).and_then(Value::as_u64)?;
            usize::try_from(window).ok()
        };
        let amount = |name: &str| row.get(name).and_then(Value::as_f64).unwrap_or_default();
        if let (Some(first), Some(after)) = (window("ended"), window("started")) {
            let (lines, bytes) = (amount("lines"), amount("bytes"));
            self.changes.push((first, Tally { lines, bytes }));
            let (lines, bytes) = (-lines, -bytes);
            self.changes.push((after, Tally { lines, bytes }));
        }
    }

    /// The windows that hold logs, by their place, with what their logs add up to. All of it is
    /// whole numbers, so what goes leaves nothing behind.
    pub(super) fn windows(mut self) -> Vec<(usize, Tally)> {
        self.changes.sort_unstable_by_key(|(window, _)| *window);
        let mut windows = Vec::new();
        let mut now = Tally::default();
        let mut changes = self.changes.iter().peekable();
        while let Some((window, change)) = changes.next() {
            now.lines += change.lines;
            now.bytes += change.bytes;
            let until = changes.peek().map_or(*window, |(next, _)| *next);
            if now.lines > 0.0 {
                windows.extend((*window..until).map(|window| (window, now)));
            }
        }
        windows
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn logs_are_in_the_windows_between_their_counts() {
        let mut series = SeriesTally::default();
        // Windows 0 to 2, 1 to 3, none, and 5 alone.
        for (ended, started, lines, bytes) in [
            (0, 3, 2.0, 20.0),
            (1, 4, 1.0, 7.0),
            (5, 5, 9.0, 9.0),
            (5, 6, 4.0, 40.0),
        ] {
            series.add(&json!({
                "ended": ended, "started": started, "lines": lines, "bytes": bytes,
            }));
        }
        let expected = [
            (0, 2.0, 20.0),
            (1, 3.0, 27.0),
            (2, 3.0, 27.0),
            (3, 1.0, 7.0),
            (5, 4.0, 40.0),
        ];
        assert_eq!(
            series.windows(),
            expected.map(|(window, lines, bytes)| (window, Tally { lines, bytes }))
        );
    }
}
