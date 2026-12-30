//! Counts log lines that whoever reaches the server can cause, so that they do not fill the log.

use parking_lot::Mutex;
use std::time::{Duration, Instant};

const A_MINUTE: Duration = Duration::from_secs(60);

/// When this minute began, and how many lines it has had.
#[derive(Debug, Default)]
pub(super) struct LinesPerMinute(Mutex<Option<(Instant, u32)>>);

impl LinesPerMinute {
    /// Counts one more line, and says which one of its minute it is: the first is 1.
    pub(super) fn count_one(&self) -> u32 {
        self.count_one_at(Instant::now())
    }

    fn count_one_at(&self, now: Instant) -> u32 {
        let mut minute = self.0.lock();
        let (began, lines) = minute
            .filter(|(began, _)| now.duration_since(*began) < A_MINUTE)
            .unwrap_or((now, 0));
        let line = lines.saturating_add(1);
        *minute = Some((began, line));
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_minute_after_its_first_line_the_count_begins_again() {
        let lines = LinesPerMinute::default();
        let began = Instant::now();
        let counted = [0, 1, 59, 60, 61, 119, 120, 500].map(|second| {
            let now = began + Duration::from_secs(second);
            lines.count_one_at(now)
        });
        assert_eq!(counted, [1, 2, 3, 1, 2, 3, 1, 1]);
    }
}
