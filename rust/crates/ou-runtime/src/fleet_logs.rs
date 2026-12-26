//! The warnings and errors this process logged, as OneUptime Health's Diagnostic Logs and the
//! support bundle show them (Node's `FleetLogStream.hear` and `Logger.recentLogs`).
//!
//! [`Hears`] hears each line the log lets through, inside the call that logs it: it holds the
//! line and does nothing else. `ou_admin::fleet_logs` sends what is held to Valkey, where every
//! process's lines are read, and reads them here where there is no Valkey.

use crate::log_level::log_level_switch;
use chrono::{DateTime, Utc};
use ou_wire::to_error_reference;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::future::Future;
use std::sync::{Arc, LazyLock};
use tracing::field::{Field, Visit};
use tracing::Level;
use tracing_subscriber::layer::Context;
use tracing_subscriber::Layer;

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
    /// Its message and its other fields. Its secrets are still in it, as in the log itself.
    pub text: String,
    /// The reference the error answers of the request it was logged in show, if it was in one.
    pub reference: Option<String>,
    /// Another process that sent it, with the stack it logged; none for this process's own.
    pub sent_by: Option<Sender>,
}

/// The process that sent a line with its check-in: a global probe.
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
        let is_kept = matches!(line.level, "WARN" | "ERROR" | "FATAL");
        let is_own = line.sent_by.is_none();
        let line = Arc::new(line);
        let mut held = self.held.lock();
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

tokio::task_local! {
    static REFERENCE: Option<String>;
}

/// `work` on the request `request_id`: what it logs names the reference the request's error
/// answers show.
pub fn in_request<F: Future>(request_id: Option<&str>, work: F) -> impl Future<Output = F::Output> {
    REFERENCE.scope(request_id.and_then(to_error_reference), work)
}

/// The layer that holds the lines the log lets through: WARN and worse, and those below only
/// while a master admin has raised this process's log level.
pub(crate) struct Hears(pub(crate) &'static FleetLogs);

impl<S: tracing::Subscriber> Layer<S> for Hears {
    fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
        let level = *event.metadata().level();
        let is_raised = || {
            log_level_switch().is_some_and(|logs| logs.current_level() != logs.configured_level())
        };
        if level > Level::WARN && !is_raised() {
            return;
        }
        let mut text = Text::default();
        event.record(&mut text);
        self.0.hold(Line {
            at: Utc::now(),
            level: match level {
                Level::ERROR => "ERROR",
                Level::WARN => "WARN",
                Level::INFO => "INFO",
                _ => "DEBUG",
            },
            reference: REFERENCE
                .try_with(Clone::clone)
                .ok()
                .flatten()
                .or(text.reference.take()),
            text: text.whole(),
            sent_by: None,
        });
    }
}

/// A line's fields as text: the message, then the others as the log writes them.
#[derive(Default)]
struct Text {
    message: String,
    fields: String,
    reference: Option<String>,
}

impl Text {
    fn whole(self) -> String {
        let whole = match (self.message.as_str(), self.fields.trim_start()) {
            ("", fields) => fields.to_string(),
            (message, "") => message.to_string(),
            (message, fields) => format!("{message} {fields}"),
        };
        match whole.char_indices().nth(MOST_TEXT) {
            Some((end, _)) => whole[..end].to_string(),
            None => whole,
        }
    }

    fn add(&mut self, name: &str, value: std::fmt::Arguments<'_>) {
        // Writing to a string cannot fail.
        let _ = match name {
            "message" => self.message.write_fmt(value),
            _ => write!(self.fields, " {name}={value}"),
        };
    }
}

impl Visit for Text {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "request_id" => self.reference = to_error_reference(value),
            name => self.add(name, format_args!("{value}")),
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.add(field.name(), format_args!("{value:?}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::Registry;

    fn line(level: &'static str, text: &str) -> Line {
        Line {
            at: Utc::now(),
            level,
            text: text.to_string(),
            reference: None,
            sent_by: None,
        }
    }

    fn texts(lines: &[Arc<Line>]) -> Vec<&str> {
        lines.iter().map(|line| line.text.as_str()).collect()
    }

    /// What `write` logs is held by the logs returned.
    fn heard(write: impl FnOnce()) -> &'static FleetLogs {
        let logs: &'static FleetLogs = Box::leak(Box::default());
        tracing::subscriber::with_default(Registry::default().with(Hears(logs)), write);
        logs
    }

    #[test]
    fn a_warning_is_held_with_its_fields_and_what_is_below_it_is_not() {
        let logs = heard(|| {
            tracing::info!("nobody asked");
            tracing::warn!(queue = "Worker", jobs = 3, "Jobs wait");
            tracing::error!(error = ?std::io::ErrorKind::TimedOut);
        });
        let lines = logs.lines();
        assert_eq!(
            texts(&lines),
            ["Jobs wait queue=Worker jobs=3", "error=TimedOut"]
        );
        assert_eq!((lines[0].level, lines[1].level), ("WARN", "ERROR"));
        assert_eq!(lines[0].reference, None);
        // Nobody sends them.
        assert!(!logs.has_waiting());
    }

    #[tokio::test]
    async fn a_request_s_line_names_its_reference() {
        let logs: &'static FleetLogs = Box::leak(Box::default());
        let _guard = tracing::subscriber::set_default(Registry::default().with(Hears(logs)));
        in_request(Some("A1B2-C3D4-5678"), async { tracing::warn!("in it") }).await;
        in_request(None, async { tracing::warn!("no id") }).await;
        tracing::error!(request_id = "0011223344", "it panicked");
        let lines = logs.lines();
        assert_eq!(texts(&lines), ["in it", "no id", "it panicked"]);
        let references: Vec<Option<&str>> =
            lines.iter().map(|line| line.reference.as_deref()).collect();
        assert_eq!(references, [Some("a1b2c3d4"), None, Some("00112233")]);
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
        let logs = heard(|| tracing::warn!("{}", "é".repeat(MOST_TEXT + 1)));
        assert_eq!(logs.lines()[0].text.chars().count(), MOST_TEXT);
    }
}
