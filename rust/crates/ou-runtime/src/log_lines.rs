//! The lines a process logs, as Node's logger printed them (`LogLine.ts`, #12829): the time, the
//! level and, on a line logged for a request, the reference its error answers show, then the
//! message. With `LOG_FORMAT=json` each line is one JSON object.
//!
//! No line has colours: Docker and Kubernetes keep it as it is printed, and whoever searches it
//! there looks for its level and its reference as words.
//!
//! No line has a credential in it, nor a value that the process was told to keep out
//! ([`without_credential`]): people send their logs to others.

use crate::fleet_logs::{FleetLogs, Line};
use crate::hidden_values::hide_in_field;
use crate::log_level::{log_level_switch, OPERATOR_NOTICE};
use crate::requests::Asked;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_log_redaction::{is_sensitive_log_key, redact_log_string, REDACTED};
use ou_wire::to_error_reference;
use serde_json::Value;
use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::Arc;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::fmt::writer::BoxMakeWriter;
use tracing_subscriber::fmt::MakeWriter as _;
use tracing_subscriber::layer::Context;
use tracing_subscriber::Layer;

/// The fields a JSON line starts with. None of what the program says beside its message takes the
/// place of one: it is in the message.
const OWN_FIELDS: [&str; 7] = [
    "time",
    "level",
    "service",
    "message",
    "reference",
    "requestId",
    "target",
];

/// Prints each line the log lets through, and keeps it for those who look for it elsewhere:
/// OneUptime Health, and the line that says why a request failed.
pub(crate) struct LogLines {
    writer: BoxMakeWriter,
    /// The process's name, `service` in a JSON line. None where the lines are text.
    json_service: Option<&'static str>,
    /// Where OneUptime Health reads this process's warnings and errors.
    held: Option<&'static FleetLogs>,
}

impl LogLines {
    pub(crate) fn new(
        writer: BoxMakeWriter,
        json_service: Option<&'static str>,
        held: Option<&'static FleetLogs>,
    ) -> Self {
        Self {
            writer,
            json_service,
            held,
        }
    }
}

impl<S: Subscriber> Layer<S> for LogLines {
    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
        let line = LogLine::of(event);
        let mut printed = match self.json_service {
            Some(service) => line.json(service),
            None => line.text(),
        };
        printed.push('\n');
        // A log that cannot be written has nowhere to say so.
        let _ = self.writer.make_writer().write_all(printed.as_bytes());

        if line.level == Level::ERROR {
            if let Some(asked) = &line.asked {
                asked.note_error(&line.message);
            }
        }
        let is_held = |_: &&FleetLogs| line.is_for_operator || is_held(line.level);
        if let Some(held) = self.held.filter(is_held) {
            held.hold(line.held());
        }
    }
}

/// Whether OneUptime Health shows a line of `level` that is not marked for the operator: WARN and
/// worse, and those below only while a master admin has raised this process's log level.
fn is_held(level: Level) -> bool {
    level <= Level::WARN
        || log_level_switch().is_some_and(|logs| logs.current_level() != logs.configured_level())
}

/// One line.
struct LogLine {
    at: DateTime<Utc>,
    level: Level,
    /// The part of the program that logged it.
    target: String,
    /// What the program says, and after it what else it names, as `name=value`.
    message: String,
    /// What else it names.
    others: Vec<(String, Value)>,
    /// The request it was logged for.
    asked: Option<Arc<Asked>>,
    request_id: Option<String>,
    reference: Option<String>,
    /// Whether it is written whatever the log level is, for whoever runs OneUptime.
    is_for_operator: bool,
}

impl LogLine {
    fn of(event: &Event<'_>) -> Self {
        let mut said = Said::default();
        event.record(&mut said);
        let asked = Asked::now();
        // A line may name the request it is about itself.
        let request_id = asked
            .as_ref()
            .and_then(|asked| asked.id())
            .map(str::to_string)
            .or(said.request_id);
        Self {
            at: Utc::now(),
            level: *event.metadata().level(),
            target: said
                .target
                .unwrap_or_else(|| event.metadata().target().to_string()),
            message: match (said.message.as_str(), said.fields.trim_start()) {
                ("", fields) => fields.to_string(),
                (message, "") => message.to_string(),
                (message, fields) => format!("{message} {fields}"),
            },
            others: said.others,
            is_for_operator: said.is_for_operator,
            reference: request_id.as_deref().and_then(to_error_reference),
            request_id,
            asked,
        }
    }

    fn time(&self) -> String {
        self.at.to_rfc3339_opts(SecondsFormat::Millis, true)
    }

    /// `2026-12-04T03:12:09.120Z ERROR [ref 1a2b3c4d] Queue job failed: ...`
    fn text(&self) -> String {
        let mut line = format!("{} {}", self.time(), self.level);
        if let Some(reference) = &self.reference {
            line.push_str(" [ref ");
            line.push_str(reference);
            line.push(']');
        }
        line.push(' ');
        // A terminal obeys a control character, whoever put it into the message.
        for letter in self.message.chars() {
            if letter.is_control() && !matches!(letter, '\n' | '\t') {
                line.extend(letter.escape_default());
            } else {
                line.push(letter);
            }
        }
        line
    }

    /// The same as one JSON object: the message as the text line has it, and what else the line
    /// names in a field each, named as Node named it (`projectId`).
    fn json(&self, service: &str) -> String {
        let mut line = JsonLine::default();
        line.add("time", &self.time().into());
        line.add("level", &self.level.as_str().into());
        line.add("service", &service.into());
        line.add("message", &self.message.as_str().into());
        if let Some(reference) = &self.reference {
            line.add("reference", &reference.as_str().into());
        }
        if let Some(request_id) = &self.request_id {
            line.add("requestId", &request_id.as_str().into());
        }
        line.add("target", &self.target.as_str().into());
        for (name, value) in &self.others {
            let name = camel_case(name);
            if !OWN_FIELDS.contains(&name.as_str()) {
                line.add(&name, value);
            }
        }
        line.ended()
    }

    /// The same as OneUptime Health keeps it.
    fn held(&self) -> Line {
        Line::own(
            self.at,
            match self.level {
                Level::ERROR => "ERROR",
                Level::WARN => "WARN",
                Level::INFO => "INFO",
                // Node had no level below it.
                Level::DEBUG | Level::TRACE => "DEBUG",
            },
            &self.message,
            self.reference.clone(),
        )
    }
}

/// A JSON object in the order its fields are added: whoever reads it raw finds the time first.
#[derive(Default)]
struct JsonLine(String);

impl JsonLine {
    fn add(&mut self, name: &str, value: &Value) {
        self.0.push(if self.0.is_empty() { '{' } else { ',' });
        // Writing to a string cannot fail.
        let _ = write!(self.0, "{}:{value}", Value::from(name));
    }

    fn ended(mut self) -> String {
        self.0.push('}');
        self.0
    }
}

/// `project_id` as `projectId`.
fn camel_case(name: &str) -> String {
    let mut words = name.split('_');
    let mut camel = words.next().unwrap_or_default().to_string();
    for word in words {
        let mut letters = word.chars();
        camel.extend(letters.next().map(|first| first.to_ascii_uppercase()));
        camel.push_str(letters.as_str());
    }
    camel
}

/// What a line says under `name`, with `[REDACTED]` in the place of each value it is to keep out,
/// and of each credential Node's logger knew by the field's name or by its own shape. The values
/// go first: of one that a rule takes for a credential in part, the rest would stay.
pub(crate) fn without_credential(name: &str, value: Value) -> Value {
    if is_sensitive_log_key(name, Some(&value)) {
        return REDACTED.into();
    }
    match hide_in_field(value) {
        Value::String(text) => redact_log_string(&text).into(),
        other => other,
    }
}

/// What an event says: its message, and what else it names.
#[derive(Default)]
struct Said {
    message: String,
    /// The others as text, each with a space before it.
    fields: String,
    others: Vec<(String, Value)>,
    request_id: Option<String>,
    target: Option<String>,
    is_for_operator: bool,
}

impl Said {
    fn add(&mut self, field: &Field, value: Value) {
        let value = without_credential(field.name(), value);
        let text = match &value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        match field.name() {
            "message" => self.message = text,
            // Its reference stands before the message.
            "request_id" => self.request_id = Some(text).filter(|id| !id.is_empty()),
            // What lets the line through says nothing to who reads it.
            OPERATOR_NOTICE => self.is_for_operator = true,
            // What a library that logs through the `log` crate says of its line.
            "log.target" => self.target = Some(text),
            name if name.starts_with("log.") => {}
            name => {
                let name = name.trim_start_matches("r#");
                // Writing to a string cannot fail.
                let _ = write!(self.fields, " {name}={text}");
                self.others.push((name.to_string(), value));
            }
        }
    }
}

impl Visit for Said {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.add(field, value.into());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.add(field, value.into());
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.add(field, value.into());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.add(field, value.into());
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.add(field, value.into());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.add(field, format!("{value:?}").into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_level::filter_of_lines;
    use crate::testing::PrintedLog;
    use crate::{build_runtime_router, log_filter_directives, RuntimeState};
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::response::{IntoResponse as _, Response};
    use axum::routing::post;
    use axum::{Json, Router};
    use ou_wire::{build_error_response, ErrorField, ExceptionCode, HEADER_REQUEST_ID};
    use serde_json::json;
    use tower::ServiceExt as _;
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::Registry;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The lines of a request that fails, as text and as JSON. The doctors' tests read them.
    const PRINTED: &str = include_str!("../tests/fixtures/printed_lines.json");

    /// What `log` prints: text or, with the name of a process, its JSON.
    fn printed(json_service: Option<&'static str>, log: impl FnOnce()) -> Vec<String> {
        let printed = PrintedLog::default();
        let listening = printed.listen(json_service);
        log();
        drop(listening);
        printed.lines()
    }

    /// The line without its time, which is when it was logged.
    fn without_time(line: &str) -> Result<String, Box<dyn std::error::Error>> {
        let (before, line) = match line.strip_prefix(r#"{"time":""#) {
            Some(rest) => (r#"{"time":""#, rest),
            None => ("", line),
        };
        let (time, rest) = line.split_at_checked(24).ok_or("no time")?;
        DateTime::parse_from_rfc3339(time)?;
        Ok(format!("{before}{rest}"))
    }

    #[tokio::test]
    async fn the_lines_of_a_failed_request_are_those_the_doctors_read() -> TestResult {
        async fn fails() -> Response {
            tracing::error!(
                project_id = "5e1f0c8a-0000-4000-8000-000000000001",
                "connection refused by smtp.example.com:587"
            );
            let answer = build_error_response(
                ExceptionCode::ServerException,
                "",
                ErrorField::Message,
                None,
                Some("1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d"),
                None,
            );
            (StatusCode::INTERNAL_SERVER_ERROR, Json(answer.body)).into_response()
        }
        let state = RuntimeState::new("api", "OneUptime", "18.8.0", "sha");
        state.gate().open();
        let routes = Router::new().route("/api/smtp-config/test", post(fails));
        let app = build_runtime_router(state, routes);

        let fixture: Value = serde_json::from_str(PRINTED)?;
        for (format, service) in [("text", None), ("json", Some("api"))] {
            let log = PrintedLog::default();
            let _listening = log.listen(service);
            let request = Request::post("/api/smtp-config/test")
                .header(HEADER_REQUEST_ID, "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d")
                .body(Body::empty())?;
            app.clone().oneshot(request).await?;
            let printed = log.lines();
            let expected: Vec<String> = serde_json::from_value(fixture[format].clone())?;
            assert_eq!(printed.len(), expected.len(), "{printed:?}");
            for (printed, expected) in printed.iter().zip(&expected) {
                assert_eq!(without_time(printed)?, without_time(expected)?);
            }
        }
        Ok(())
    }

    #[test]
    fn what_else_a_line_names_is_in_its_message_and_as_json_in_a_field_each() -> TestResult {
        let log = || {
            tracing::warn!(
                queue = "Worker",
                jobs = 3,
                is_full = true,
                monitor_id = "m-1",
                time = "never",
                "Jobs wait"
            );
            tracing::info!(request_id = "0011223344", error = ?std::io::ErrorKind::TimedOut);
            tracing::debug!("not at INFO");
        };
        let text = printed(None, log);
        let said = [
            "Jobs wait queue=Worker jobs=3 is_full=true monitor_id=m-1 time=never",
            "error=TimedOut",
        ];
        let lines: Vec<String> = text
            .iter()
            .map(|line| without_time(line))
            .collect::<Result<_, _>>()?;
        assert_eq!(
            lines,
            [
                format!(" WARN {}", said[0]),
                format!(" INFO [ref 00112233] {}", said[1])
            ]
        );

        let mut lines = Vec::new();
        for line in printed(Some("probe"), log) {
            let mut line: Value = serde_json::from_str(&line)?;
            let time = line["time"].take();
            DateTime::parse_from_rfc3339(time.as_str().ok_or("no time")?)?;
            lines.push(line);
        }
        let target = "ou_runtime::log_lines::tests";
        assert_eq!(
            lines,
            [
                json!({
                    "time": null, "level": "WARN", "service": "probe", "message": said[0],
                    "target": target, "queue": "Worker", "jobs": 3, "isFull": true,
                    "monitorId": "m-1",
                }),
                json!({
                    "time": null, "level": "INFO", "service": "probe", "message": said[1],
                    "reference": "00112233", "requestId": "0011223344", "target": target,
                    "error": "TimedOut",
                }),
            ]
        );
        Ok(())
    }

    #[test]
    fn no_line_holds_a_credential() -> TestResult {
        let log = || {
            tracing::error!(
                error = "error connecting to postgres://oneuptime:hunter2@db.example.com:5432/x",
                api_key = "k-93bb",
                code = 493_817,
                tried = 3,
                "https://hooks.example.com/in?token=s3cr3t refused Bearer ab12.cd34.ef56"
            );
            tracing::error!(
                error = "connect ECONNREFUSED 203.0.113.5:443",
                code = 502,
                tried = 3,
                "The form's webhook could not be reached"
            );
        };
        let said = [
            "https://hooks.example.com/in?token=[REDACTED] refused Bearer [REDACTED] \
             error=error connecting to postgres://oneuptime:[REDACTED]@db.example.com:5432/x \
             api_key=[REDACTED] code=[REDACTED] tried=3",
            "The form's webhook could not be reached error=connect ECONNREFUSED 203.0.113.5:443 \
             code=502 tried=3",
        ];
        let lines: Vec<String> = printed(None, log)
            .iter()
            .map(|line| without_time(line))
            .collect::<Result<_, _>>()?;
        assert_eq!(lines, said.map(|said| format!(" ERROR {said}")));

        let lines: Vec<Value> = printed(Some("api"), log)
            .iter()
            .map(|line| serde_json::from_str(line))
            .collect::<Result<_, _>>()?;
        assert_eq!(lines.len(), 2);
        for (line, (said, fields)) in lines.iter().zip(said.iter().zip([
            json!([
                "error connecting to postgres://oneuptime:[REDACTED]@db.example.com:5432/x",
                "[REDACTED]",
                "[REDACTED]",
                3
            ]),
            json!(["connect ECONNREFUSED 203.0.113.5:443", null, 502, 3]),
        ])) {
            assert_eq!(line["message"], *said);
            assert_eq!(
                json!([line["error"], line["apiKey"], line["code"], line["tried"]]),
                fields
            );
        }
        Ok(())
    }

    #[test]
    fn a_terminal_obeys_nothing_a_message_holds() -> TestResult {
        let lines = printed(None, || {
            tracing::warn!("\u{1b}[31mred\u{7}\n\tand its cause")
        });
        assert_eq!(lines.len(), 2);
        assert_eq!(without_time(&lines[0])?, r" WARN \u{1b}[31mred\u{7}");
        assert_eq!(lines[1], "\tand its cause");
        Ok(())
    }

    #[test]
    fn a_line_for_the_operator_is_written_at_every_level_but_off() {
        let log = || {
            tracing::debug!("a detail");
            tracing::info!("all is well");
            tracing::info!(operator_notice = true, "a migration runs");
            tracing::warn!("a queue is long");
            tracing::warn!(operator_notice = true, calls = 2, "calls were refused");
            tracing::error!("it failed");
        };
        let every = [
            "DEBUG a detail",
            "INFO all is well",
            "INFO a migration runs",
            "WARN a queue is long",
            "WARN calls were refused calls=2",
            "ERROR it failed",
        ];
        let levels: [(&str, &[usize]); 5] = [
            ("DEBUG", &[]),
            ("INFO", &[0]),
            ("WARN", &[0, 1]),
            ("ERROR", &[0, 1, 3]),
            ("OFF", &[0, 1, 2, 3, 4, 5]),
        ];
        for (level, left_out) in levels {
            let (directives, _) = log_filter_directives(None, Some(level));
            for json_service in [None, Some("probe")] {
                let printed = PrintedLog::default();
                let writer = printed.clone();
                let writer = BoxMakeWriter::new(move || writer.clone());
                let logs: &'static FleetLogs = Box::leak(Box::default());
                let (_switch, filter) = filter_of_lines(&directives);
                let lines = LogLines::new(writer, json_service, Some(logs)).with_filter(filter);
                let subscriber = Registry::default().with(lines);
                tracing::subscriber::with_default(subscriber, log);

                let expected: Vec<&str> = (0..every.len())
                    .filter(|at| !left_out.contains(at))
                    .map(|at| every[at])
                    .collect();
                let printed: Vec<String> = printed
                    .lines()
                    .iter()
                    .map(|line| match serde_json::from_str::<Value>(line) {
                        Ok(line) => [&line["level"], &line["message"]]
                            .map(|part| part.as_str().unwrap_or_default().to_string())
                            .join(" "),
                        Err(_) => line.get(24..).unwrap_or_default().trim_start().to_string(),
                    })
                    .collect();
                assert_eq!(printed, expected, "{level}");

                // OneUptime Health holds the warnings, the errors and what is for the operator,
                // the last apart from the others.
                let mut held: Vec<String> = logs
                    .lines()
                    .iter()
                    .map(|line| format!("{} {}", line.level, line.text))
                    .collect();
                held.sort();
                let is_shown =
                    |line: &&str| !matches!(*line, "DEBUG a detail" | "INFO all is well");
                let mut expected: Vec<&str> = expected.into_iter().filter(is_shown).collect();
                expected.sort_unstable();
                assert_eq!(held, expected, "{level}");
            }
        }
    }

    #[tokio::test]
    async fn one_uptime_health_holds_the_warnings_and_errors_with_their_references() {
        let logs: &'static FleetLogs = Box::leak(Box::default());
        let lines = LogLines::new(BoxMakeWriter::new(std::io::sink), None, Some(logs));
        let listening = tracing::subscriber::set_default(Registry::default().with(lines));
        tracing::info!("nobody asked");
        tracing::warn!(queue = "Worker", jobs = 3, "Jobs wait");
        tracing::error!(error = ?std::io::ErrorKind::TimedOut);
        tracing::error!(request_id = "A1B2-C3D4-5678", "it panicked");
        drop(listening);
        let held = logs.lines();
        let read: Vec<(&str, &str, Option<&str>)> = held
            .iter()
            .map(|line| (line.level, line.text.as_str(), line.reference.as_deref()))
            .collect();
        assert_eq!(
            read,
            [
                ("WARN", "Jobs wait queue=Worker jobs=3", None),
                ("ERROR", "error=TimedOut", None),
                ("ERROR", "it panicked", Some("a1b2c3d4")),
            ]
        );
        // Nobody sends them.
        assert!(!logs.has_waiting());
    }
}
