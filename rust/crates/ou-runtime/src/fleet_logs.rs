//! The warnings and errors this process logged, as OneUptime Health's Diagnostic Logs and the
//! support bundle show them (Node's `FleetLogStream.hear` and `Logger.recentLogs`).
//!
//! The log (`log_lines`) holds each here inside the call that logs it, and does nothing else.
//! `ou_admin::fleet_logs` sends what is held to Valkey, where every process's lines are read, and
//! reads them here where there is no Valkey. The global Runner sends its own with its check-ins
//! ([`CheckInLines`]).

mod check_in;

pub use check_in::{read_sent_lines, CheckInLines, CHECK_IN_LINES_FIELD};

use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::{Arc, LazyLock};

/// The most lines held, the oldest let go first (`FLEET_LOG_STREAM_MAX_LENGTH`).
pub const MOST_LINES: usize = 2_000;
/// The same of the lines below WARN (`FLEET_LOG_RAISED_STREAM_MAX_LENGTH`).
pub const MOST_RAISED_LINES: usize = 1_000;
/// The most lines that wait to be sent (`FLEET_LOG_MAX_PENDING_LINES`): a process that logs more
/// in the time between would push every other one's out of the stream they share.
pub const MOST_WAITING: usize = 100;
/// The same of the lines below WARN (`FLEET_LOG_MAX_PENDING_RAISED_LINES`).
pub const MOST_WAITING_RAISED: usize = 20;
/// The most of a line's text held: twice what is shown, as it is cut only once its secrets are
/// removed.
const MOST_TEXT: usize = 4_000;

/// A line of the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// When it was logged.
    pub at: DateTime<Utc>,
    /// Its level, as Node names it.
    pub level: &'static str,
    /// Its message and its other fields, without the credentials the log removed.
    pub text: String,
    /// The reference the error answers of the request it was logged in show, if it was in one.
    pub reference: Option<String>,
    /// Another process that sent it, with the stack it logged; none for this process's own.
    pub sent_by: Option<Sender>,
}

impl Line {
    /// A line this process logged. Its text is cut once it is longer than any that is shown.
    pub(crate) fn own(
        at: DateTime<Utc>,
        level: &'static str,
        text: &str,
        reference: Option<String>,
    ) -> Self {
        let end = text.char_indices().nth(MOST_TEXT).map(|(end, _)| end);
        Self {
            at,
            level,
            text: text[..end.unwrap_or(text.len())].to_string(),
            reference,
            sent_by: None,
        }
    }

    /// Whether it is below WARN: such a line is kept only while a log level is raised.
    pub fn is_raised(&self) -> bool {
        !matches!(self.level, "WARN" | "ERROR" | "FATAL")
    }
}

/// The process that sent a line with its check-in: a global probe, or the global Runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sender {
    /// Its role, one of Node's `FleetRole`s.
    pub role: &'static str,
    /// Its host.
    pub replica: String,
    /// The stack of the error it logged.
    pub stack: Option<String>,
}

/// The lines that wait to be sent, and how many did not fit.
#[derive(Debug, Default)]
pub struct Waiting {
    /// Of WARN and worse.
    pub lines: Vec<Arc<Line>>,
    /// Below WARN, logged while this process's log level was raised.
    pub raised: Vec<Arc<Line>>,
    /// The lines of WARN and worse that are not among them.
    pub not_kept: NotKept,
}

/// Lines that could not be kept for the other processes to read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NotKept {
    /// How many.
    pub count: usize,
    /// When the first of them was logged.
    pub since: Option<DateTime<Utc>>,
}

impl NotKept {
    /// Counts `more` as well.
    pub fn add(&mut self, more: Self) {
        self.count = self.count.saturating_add(more.count);
        self.since = match (self.since, more.since) {
            (Some(one), Some(other)) => Some(one.min(other)),
            (one, other) => one.or(other),
        };
    }
}

/// The lines one process holds.
#[derive(Debug, Default)]
pub struct FleetLogs {
    held: Mutex<Held>,
}

#[derive(Debug, Default)]
struct Held {
    own: Kept,
    /// How many of WARN and worse it logged, those that were let go too.
    logged: u64,
    /// Those another process sent, which push none of its own out.
    sent: Kept,
    /// Its own that wait to be sent: none before somebody sends them.
    waiting: Option<Waiting>,
}

#[derive(Debug, Default)]
struct Kept {
    /// Of WARN and worse.
    lines: VecDeque<Arc<Line>>,
    /// Below WARN.
    raised: VecDeque<Arc<Line>>,
}

impl FleetLogs {
    /// Holds `line`.
    pub fn hold(&self, line: Line) {
        let is_kept = !line.is_raised();
        let is_own = line.sent_by.is_none();
        let line = Arc::new(line);
        let mut held = self.held.lock();
        if is_own && is_kept {
            held.logged = held.logged.saturating_add(1);
        }
        let kept = if is_own {
            &mut held.own
        } else {
            &mut held.sent
        };
        let (lines, most) = if is_kept {
            (&mut kept.lines, MOST_LINES)
        } else {
            (&mut kept.raised, MOST_RAISED_LINES)
        };
        if lines.len() >= most {
            lines.pop_front();
        }
        lines.push_back(Arc::clone(&line));
        if let Some(waiting) = held.waiting.as_mut().filter(|_| is_own) {
            waiting.add(line, is_kept);
        }
    }

    /// Every line held.
    pub fn lines(&self) -> Vec<Arc<Line>> {
        let held = self.held.lock();
        [&held.own, &held.sent]
            .into_iter()
            .flat_map(|kept| kept.lines.iter().chain(&kept.raised))
            .cloned()
            .collect()
    }

    /// How many lines of WARN and worse this process logged, and those after the first `count` as
    /// far as they are still held.
    fn logged_after(&self, count: u64) -> (u64, Vec<Arc<Line>>) {
        let held = self.held.lock();
        let lines = &held.own.lines;
        let later = usize::try_from(held.logged.saturating_sub(count)).unwrap_or(usize::MAX);
        let earlier = lines.len().saturating_sub(later);
        (held.logged, lines.iter().skip(earlier).cloned().collect())
    }

    /// From now on this process's lines wait to be sent, those it logged as it started too.
    pub fn send_from_now_on(&self) {
        let mut held = self.held.lock();
        if held.waiting.is_none() {
            let mut waiting = Waiting::default();
            for line in &held.own.lines {
                waiting.add(Arc::clone(line), true);
            }
            held.waiting = Some(waiting);
        }
    }

    /// Whether a line waits to be sent.
    pub fn has_waiting(&self) -> bool {
        let held = self.held.lock();
        held.waiting.as_ref().is_some_and(|waiting| {
            !waiting.lines.is_empty() || !waiting.raised.is_empty() || waiting.not_kept.count > 0
        })
    }

    /// The lines that wait to be sent: they wait no longer.
    pub fn take_waiting(&self) -> Waiting {
        let mut held = self.held.lock();
        held.waiting
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// Counts lines that were taken and not sent.
    pub fn count_not_kept(&self, lines: NotKept) {
        if let Some(waiting) = &mut self.held.lock().waiting {
            waiting.not_kept.add(lines);
        }
    }
}

impl Waiting {
    fn add(&mut self, line: Arc<Line>, is_kept: bool) {
        let (lines, most) = if is_kept {
            (&mut self.lines, MOST_WAITING)
        } else {
            (&mut self.raised, MOST_WAITING_RAISED)
        };
        if lines.len() < most {
            lines.push(line);
        } else if is_kept {
            self.not_kept.add(NotKept {
                count: 1,
                since: Some(line.at),
            });
        }
    }
}

/// This process's lines.
pub fn this_process() -> &'static FleetLogs {
    static LOGS: LazyLock<FleetLogs> = LazyLock::new(FleetLogs::default);
    &LOGS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(level: &'static str, text: &str) -> Line {
        Line::own(Utc::now(), level, text, None)
    }

    fn texts(lines: &[Arc<Line>]) -> Vec<&str> {
        lines.iter().map(|line| line.text.as_str()).collect()
    }

    #[test]
    fn what_is_held_and_what_waits_stay_bounded_and_the_rest_is_counted() {
        let logs = FleetLogs::default();
        logs.hold(line("WARN", "as it started"));
        logs.send_from_now_on();
        for number in 0..MOST_LINES {
            logs.hold(line("ERROR", &number.to_string()));
            logs.hold(line("DEBUG", &number.to_string()));
        }
        let held = logs.lines();
        assert_eq!(held.len(), MOST_LINES + MOST_RAISED_LINES);
        // The oldest went.
        assert_eq!(held[0].text, "0");
        assert_eq!(held[MOST_LINES].text, "1000");

        let waiting = logs.take_waiting();
        assert_eq!(waiting.lines.len(), MOST_WAITING);
        assert_eq!(waiting.lines[0].text, "as it started");
        assert_eq!(waiting.raised.len(), MOST_WAITING_RAISED);
        assert_eq!(waiting.not_kept.count, MOST_LINES + 1 - MOST_WAITING);
        assert!(waiting.not_kept.since.is_some());
        assert!(!logs.has_waiting());

        // Lines that were taken and could not be sent.
        logs.count_not_kept(waiting.not_kept);
        logs.hold(line("WARN", "after"));
        let waiting = logs.take_waiting();
        assert_eq!(texts(&waiting.lines), ["after"]);
        assert_eq!(waiting.not_kept.count, MOST_LINES + 1 - MOST_WAITING);
    }

    #[test]
    fn a_long_line_is_cut() {
        let line = Line::own(Utc::now(), "WARN", &"é".repeat(MOST_TEXT + 1), None);
        assert_eq!(line.text, "é".repeat(MOST_TEXT));
    }
}
