//! The warnings and errors a process sends with its check-in, as it has no Valkey of its own: a
//! global probe, or the global Runner (Node's `CheckInLogLineSender` and `parseCheckInLogLines`).

use super::{FleetLogs, Line, Sender};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use ou_log_redaction::redact_log_string;
use serde_json::{json, Value};

/// The field of a check-in they are in (`CHECK_IN_LOG_LINES_FIELD`).
pub const CHECK_IN_LINES_FIELD: &str = "recentLogLines";
/// The most of one check-in: the last ones (`CHECK_IN_LOG_LINES_MAX`).
const MOST_SENT: usize = 50;
/// The most characters of a message (`FLEET_LOG_MAX_MESSAGE_LENGTH`).
const MOST_MESSAGE: usize = 2_000;
/// The same of a stack (`FLEET_LOG_MAX_STACK_LENGTH`).
const MOST_STACK: usize = 4_000;
/// The same of the name of a host (`FLEET_LOG_MAX_REPLICA_LENGTH`).
const MOST_HOSTNAME: usize = 255;
/// The same of a reference. Those of our own have eight.
const MOST_REFERENCE: usize = 128;
/// How old a line that was sent may be: Diagnostic Logs shows a day.
const OLDEST: TimeDelta = TimeDelta::days(1);
/// How far the clock of its process may be ahead of the server's.
const MOST_AHEAD: TimeDelta = TimeDelta::minutes(5);

/// What the check-ins of this process say of its log: what it logged since the last one that was
/// answered. The lines of one that was not are in the next.
#[derive(Debug)]
pub struct CheckInLines {
    logs: &'static FleetLogs,
    /// How many lines it had logged when it read those of the last check-in that was answered.
    answered: u64,
    /// The same of the check-in on its way.
    on_its_way: Option<u64>,
}

impl CheckInLines {
    /// Of a process whose lines are in `logs`.
    pub fn of(logs: &'static FleetLogs) -> Self {
        Self {
            logs,
            answered: 0,
            on_its_way: None,
        }
    }

    /// The lines of a check-in from the host `hostname`; none when there is none to send.
    pub fn read(&mut self, hostname: &str) -> Option<Value> {
        let (logged, lines) = self.logs.logged_after(self.answered);
        self.on_its_way = Some(logged);
        let hostname = hostname.trim();
        if lines.is_empty() || hostname.is_empty() {
            return None;
        }
        let last = &lines[lines.len().saturating_sub(MOST_SENT)..];
        let lines: Vec<Value> = last
            .iter()
            .map(|line| {
                json!({
                    "time": line.at.to_rfc3339_opts(SecondsFormat::Millis, true),
                    "level": line.level,
                    "reference": line.reference,
                    "message": shortened(&line.text, MOST_MESSAGE),
                    "stack": null,
                })
            })
            .collect();
        Some(json!({ "hostname": shortened(hostname, MOST_HOSTNAME), "lines": lines }))
    }

    /// The check-in that was read for last was answered: the next has only what is logged later.
    pub fn were_taken(&mut self) {
        if let Some(logged) = self.on_its_way.take() {
            self.answered = logged;
        }
    }
}

/// The lines a process of the role `role` sent with its check-in, which has them in `sent`: of
/// the last day, and without the credentials the log removes from a line of its own.
pub fn read_sent_lines(role: &'static str, sent: &Value, now: DateTime<Utc>) -> Vec<Line> {
    let hostname = sent["hostname"].as_str().map_or("", str::trim);
    let Some(lines) = sent["lines"].as_array().filter(|_| !hostname.is_empty()) else {
        return Vec::new();
    };
    let replica = shortened(hostname, MOST_HOSTNAME);
    let last = &lines[lines.len().saturating_sub(MOST_SENT)..];
    last.iter()
        .filter_map(|line| read_sent_line(role, &replica, line, now))
        .collect()
}

fn read_sent_line(
    role: &'static str,
    replica: &str,
    line: &Value,
    now: DateTime<Utc>,
) -> Option<Line> {
    let at = DateTime::parse_from_rfc3339(line["time"].as_str()?.trim())
        .ok()?
        .with_timezone(&Utc);
    let age = now.signed_duration_since(at);
    if age > OLDEST || age < -MOST_AHEAD {
        return None;
    }
    let level = match line["level"].as_str()?.trim().to_ascii_uppercase().as_str() {
        "FATAL" => "FATAL",
        "ERROR" => "ERROR",
        "WARN" | "WARNING" => "WARN",
        "INFO" => "INFO",
        "DEBUG" => "DEBUG",
        _ => return None,
    };
    let text = |key: &str, most: usize| {
        let text = line[key].as_str()?;
        Some(shortened(&redact_log_string(text), most))
    };
    Some(Line {
        at,
        level,
        text: text("message", MOST_MESSAGE)?,
        reference: line["reference"]
            .as_str()
            .map(str::trim)
            .filter(|reference| !reference.is_empty() && reference.len() <= MOST_REFERENCE)
            .map(str::to_string),
        sent_by: Some(Sender {
            role,
            replica: replica.to_string(),
            stack: text("stack", MOST_STACK).filter(|stack| !stack.is_empty()),
        }),
    })
}

/// `text`, or its first `most` characters and that there were more (`truncateFleetLogText`).
fn shortened(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}\u{2026} (truncated)", &text[..end]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet_logs::MOST_LINES;

    fn line(level: &'static str, text: &str) -> Line {
        Line::own(Utc::now(), level, text, None)
    }

    /// The messages of what a check-in sends.
    fn messages(sent: Option<&Value>) -> Vec<&str> {
        sent.and_then(|sent| sent["lines"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|line| line["message"].as_str())
            .collect()
    }

    #[test]
    fn a_check_in_sends_what_was_logged_since_the_last_answered_one() {
        let logs: &'static FleetLogs = Box::leak(Box::default());
        let mut lines = CheckInLines::of(logs);
        assert_eq!(lines.read("runner-1"), None);

        logs.hold(line("WARN", "as it started"));
        logs.hold(line("DEBUG", "in detail"));
        logs.hold(Line {
            sent_by: Some(Sender {
                role: "probe",
                replica: "probe-1".to_string(),
                stack: None,
            }),
            ..line("ERROR", "of a probe")
        });
        let sent = lines.read(" runner-1 ");
        assert_eq!(messages(sent.as_ref()), ["as it started"]);
        assert_eq!(
            sent.as_ref().map(|sent| &sent["hostname"]),
            Some(&json!("runner-1"))
        );

        // Nobody answered it: the next has its lines too.
        logs.hold(line("ERROR", "then this"));
        let sent = lines.read("runner-1");
        assert_eq!(messages(sent.as_ref()), ["as it started", "then this"]);

        // This one is answered. What was logged while it was on its way is in the next.
        logs.hold(line("WARN", "meanwhile"));
        lines.were_taken();
        assert_eq!(
            messages(lines.read("runner-1").as_ref()),
            ["meanwhile"],
            "after an answer"
        );
        lines.were_taken();
        assert_eq!(lines.read("runner-1"), None);

        // A host without a name sends nothing, and an answer to what was not read takes nothing.
        lines.were_taken();
        lines.were_taken();
        logs.hold(line("WARN", "at last"));
        assert_eq!(lines.read(" "), None);
        assert_eq!(messages(lines.read("runner-1").as_ref()), ["at last"]);
    }

    #[test]
    fn a_check_in_sends_the_last_fifty_and_no_more_than_is_still_held() {
        let logs: &'static FleetLogs = Box::leak(Box::default());
        let mut lines = CheckInLines::of(logs);
        for number in 0..MOST_LINES + 10 {
            logs.hold(line("WARN", &number.to_string()));
        }
        let sent = lines.read("runner-1");
        let last: Vec<String> = (1_960..2_010).map(|number| number.to_string()).collect();
        assert_eq!(messages(sent.as_ref()), last);
        lines.were_taken();
        logs.hold(line("WARN", &"é".repeat(MOST_MESSAGE + 1)));
        let cut = format!("{}… (truncated)", "é".repeat(MOST_MESSAGE));
        assert_eq!(messages(lines.read("runner-1").as_ref()), [cut.as_str()]);
    }

    #[test]
    fn what_was_sent_is_read_as_it_was_logged() {
        let logs: &'static FleetLogs = Box::leak(Box::default());
        // A check-in names the time to the millisecond.
        let now =
            DateTime::from_timestamp_millis(Utc::now().timestamp_millis()).unwrap_or_default();
        let logged = Line {
            at: now,
            reference: Some("1a2b3c4d".to_string()),
            ..line("ERROR", "it failed")
        };
        logs.hold(logged.clone());
        let sent = CheckInLines::of(logs).read("runner-1").unwrap_or_default();
        let sender = |stack: Option<&str>| {
            Some(Sender {
                role: "runner",
                replica: "runner-1".to_string(),
                stack: stack.map(str::to_string),
            })
        };
        assert_eq!(
            read_sent_lines("runner", &sent, now),
            [Line {
                sent_by: sender(None),
                ..logged
            }]
        );

        // As Node's Runner and probe send theirs.
        let at = |minutes: i64| {
            let at = now + TimeDelta::minutes(minutes);
            at.to_rfc3339_opts(SecondsFormat::Millis, true)
        };
        let sent = json!({ "hostname": " runner-1 ", "lines": [
            "not a line",
            { "time": "never", "level": "ERROR", "message": "when?" },
            { "time": at(-60 * 24 - 1), "level": "ERROR", "message": "of yesterday" },
            { "time": at(6), "level": "ERROR", "message": "of tomorrow" },
            { "time": at(0), "level": "TRACE", "message": "no such level" },
            { "time": at(0), "level": "WARN" },
            { "time": at(4), "level": "warning", "reference": " ", "message": "password=for-nobody" },
            { "time": at(0), "level": "FATAL", "reference": "1a2b3c4d", "message": "it ended",
              "stack": "Error: Bearer for-nobody-0123456789\n    at run" },
        ] });
        let read = read_sent_lines("runner", &sent, now);
        let said: Vec<_> = read
            .iter()
            .map(|line| (line.level, line.text.as_str(), line.reference.as_deref()))
            .collect();
        assert_eq!(
            said,
            [
                ("WARN", "password=[REDACTED]", None),
                ("FATAL", "it ended", Some("1a2b3c4d")),
            ]
        );
        assert_eq!(read[0].sent_by, sender(None));
        assert_eq!(
            read[1].sent_by,
            sender(Some("Error: Bearer [REDACTED]\n    at run"))
        );

        for nothing in [
            json!(null),
            json!([]),
            json!({ "hostname": "runner-1" }),
            json!({ "hostname": " ", "lines": sent["lines"] }),
        ] {
            let read = read_sent_lines("runner", &nothing, now);
            assert!(read.is_empty(), "{nothing}");
        }
    }
}
