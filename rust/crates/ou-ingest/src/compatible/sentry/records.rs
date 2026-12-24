//! What Sentry's SDKs send that becomes a log: logs, the check-ins of jobs and what people say.

use super::envelope::Translation;
use super::events::{event_attributes, trace_of};
use super::values::{
    hex_id, string_of, text_of, trimmed_text_of, typed_attributes, typed_text, whole_number,
};
use super::*;
use crate::otlp_fields::{first_text, stated_unix_nano, text_attributes};

const INFO_SEVERITY: i32 = 9;
const ERROR_SEVERITY: i32 = 17;

impl Translation {
    /// Logs, a list or one alone.
    pub(super) fn log_item(&mut self, item: &Value) -> Result<(), UnpackedTooLarge> {
        let logs = match &item["items"] {
            Value::Array(logs) => logs.as_slice(),
            _ => std::slice::from_ref(item),
        };
        for log in logs.iter().filter(|log| log.is_object()) {
            let attributes = &log["attributes"];
            let severity = whole_number(&log["severity_number"])
                .and_then(|number| i32::try_from(number).ok())
                .filter(|number| (1..=24).contains(number))
                .unwrap_or_else(|| severity_from_word(string_of(&log["level"])));
            let trace = match hex_id(&log["trace_id"], 32) {
                Some(trace_id) => {
                    let parent = || {
                        let id = typed_text(attributes, "sentry.trace.parent_span_id");
                        normalize_hex_id(&id, 16)
                    };
                    let span_id = hex_id(&log["span_id"], 16).or_else(parent);
                    (trace_id, span_id.unwrap_or_default())
                }
                None => Default::default(),
            };
            let record = OtlpLogRecord {
                time_unix_nano: stated_unix_nano(&log["timestamp"]).unwrap_or(self.now_ns),
                ..self.log(
                    severity,
                    text_of(&log["body"]),
                    trace,
                    typed_attributes(attributes),
                )
            };
            self.add_log(self.attribute_origin(attributes), record)?;
        }
        Ok(())
    }

    /// What a watched job says of itself: that it runs, that it ended or that it failed.
    pub(super) fn check_in(&mut self, check_in: &Value) -> Result<(), UnpackedTooLarge> {
        let slug = string_of(&check_in["monitor_slug"]);
        if slug.is_empty() {
            return Ok(());
        }
        let said = string_of(&check_in["status"]).to_lowercase();
        let status = first_text([said.as_str(), "unknown"]);
        let severity = match status.as_str() {
            "error" | "timeout" | "missed" => ERROR_SEVERITY,
            _ => INFO_SEVERITY,
        };
        let config = &check_in["monitor_config"];
        let schedule = &config["schedule"];
        let interval = whole_number(&schedule["value"]).filter(|every| *every > 0);
        let schedule_text = match (string_of(&schedule["type"]), interval) {
            ("interval", Some(every)) if !string_of(&schedule["unit"]).is_empty() => {
                format!("{every} {}", string_of(&schedule["unit"]))
            }
            ("interval", _) => String::new(),
            _ => trimmed_text_of(&schedule["value"]),
        };
        let mut attributes: Vec<KeyValue> = text_attributes([
            ("sentry.monitor.slug", slug),
            ("sentry.check_in.status", &status),
            (
                "sentry.check_in.id",
                &hex_id(&check_in["check_in_id"], 32).unwrap_or_default(),
            ),
            ("sentry.monitor.schedule", &schedule_text),
            (
                "sentry.monitor.schedule.type",
                &string_of(&schedule["type"]).to_lowercase(),
            ),
            ("sentry.monitor.timezone", string_of(&config["timezone"])),
        ])
        .collect();
        let duration = check_in["duration"].as_f64().filter(|took| *took >= 0.0);
        attributes.extend(duration.map(|took| KeyValue {
            key: "sentry.check_in.duration".to_string(),
            value: AnyValue::Double(took),
        }));
        for name in ["checkin_margin", "max_runtime"] {
            let minutes = whole_number(&config[name]).and_then(|value| i64::try_from(value).ok());
            attributes.extend(minutes.map(|minutes| KeyValue {
                key: format!("sentry.monitor.{name}"),
                value: AnyValue::Int(minutes),
            }));
        }
        let body = format!("Check-in {slug}: {status}");
        let (trace_id, _) = trace_of(check_in);
        let log = self.log(severity, body, (trace_id, String::new()), attributes);
        self.add_log(self.event_origin(check_in), log)
    }

    /// What a person wrote in Sentry's feedback form.
    pub(super) fn feedback(&mut self, event: &Value) -> Result<(), UnpackedTooLarge> {
        let feedback = &event["contexts"]["feedback"];
        let message = text_of(&feedback["message"]);
        if js::trim(&message).is_empty() {
            return Ok(());
        }
        let event_id = self.event_id_of(event);
        let mut attributes = writer_attributes(
            &feedback["name"],
            &feedback["contact_email"],
            &feedback["associated_event_id"],
        );
        attributes.extend(text_attributes([
            ("sentry.feedback.url", string_of(&feedback["url"])),
            ("sentry.feedback.source", string_of(&feedback["source"])),
            (
                "sentry.feedback.replay_id",
                &hex_id(&feedback["replay_id"], 32).unwrap_or_default(),
            ),
        ]));
        attributes.extend(event_attributes(event, &event_id));
        let log = OtlpLogRecord {
            time_unix_nano: stated_unix_nano(&event["timestamp"]).unwrap_or(self.now_ns),
            ..self.log(INFO_SEVERITY, message, trace_of(event), attributes)
        };
        self.add_log(self.event_origin(event), log)
    }

    /// What a person wrote about an error, as older SDKs send it.
    pub(super) fn user_report(&mut self, report: &Value) -> Result<(), UnpackedTooLarge> {
        let comments = text_of(&report["comments"]);
        if js::trim(&comments).is_empty() {
            return Ok(());
        }
        let attributes = writer_attributes(&report["name"], &report["email"], &report["event_id"]);
        let log = self.log(INFO_SEVERITY, comments, Default::default(), attributes);
        self.add_log(self.event_origin(&Value::Null), log)
    }
}

/// Who wrote, and about which event.
fn writer_attributes(name: &Value, email: &Value, event_id: &Value) -> Vec<KeyValue> {
    text_attributes([
        ("sentry.feedback.name", string_of(name)),
        ("sentry.feedback.contact_email", string_of(email)),
        (
            "sentry.feedback.associated_event_id",
            &hex_id(event_id, 32).unwrap_or_default(),
        ),
    ])
    .collect()
}
