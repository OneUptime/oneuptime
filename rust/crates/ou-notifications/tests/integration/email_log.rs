//! What Node writes of an email to its logs (`fixtures/node_email_log/readings.json`,
//! from `ab85-gen-email-log.js`): Node's own `EmailStatusMessage`,
//! `MailService.getProjectLogSubject`, `StatusPageSubscriberUnsubscribe.redactCredentials`,
//! `ServerEmailLogRecorder` and `ServerEmailLogWriter.toRow`, and `new Email`, run with
//! ts-node over the same texts. A text JSON could not hold (half of a surrogate pair)
//! is written as U+FFFD, as Node's UTF-8 encoder writes it.

use ou_notifications::email_address::to_email;
use ou_notifications::email_log::{
    clip_text, is_kept_in_server_email_log, project_log_subject, redact_subscription_credentials,
    scrub_for_server_email_log, sent_without_images_status_message, server_email_log_row,
    to_email_status_message, without_recipient, ServerEmailLogFacts, EMAIL_DELIVERY_NOT_TRACKED,
    EMAIL_DELIVERY_NOT_TRACKED_IN_SHORT, EMAIL_SENT_STATUS_MESSAGE,
    MAX_EMAIL_STATUS_MESSAGE_LENGTH,
};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const READINGS: &str = include_str!("../fixtures/node_email_log/readings.json");

/// The project every project's email in the fixture is for.
const PROJECT_ID: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

/// A value the generator wrote, with `{"undefined": true}` for JavaScript's `undefined`.
fn optional(value: &Value) -> Option<&str> {
    value.as_str()
}

/// Rust's `None` as the generator writes `undefined`.
fn written(value: Option<String>) -> Value {
    value.map_or_else(|| json!({ "undefined": true }), Value::String)
}

fn field<'a>(case: &'a Value, name: &str) -> &'a Value {
    case.get(name).unwrap_or(&Value::Null)
}

fn text<'a>(case: &'a Value, name: &str) -> Result<&'a str, String> {
    field(case, name)
        .as_str()
        .ok_or(format!("{case}: no {name}"))
}

fn cases<'a>(readings: &'a Value, kind: &str) -> Result<&'a Vec<Value>, String> {
    readings
        .get(kind)
        .and_then(Value::as_array)
        .ok_or(format!("no {kind} readings"))
}

struct Differences(Vec<String>);

impl Differences {
    fn compare(&mut self, what: &str, rust: Value, node: &Value) {
        if &rust != node {
            self.0.push(format!("{what}\n  rust {rust}\n  node {node}"));
        }
    }
}

#[test]
fn an_emails_status_and_logs_are_written_as_nodes() -> TestResult {
    let readings: Value = serde_json::from_str(READINGS)?;
    let mut differences = Differences(Vec::new());

    let constants = field(&readings, "constants");
    differences.compare(
        "constants",
        json!({
            "EMAIL_SENT_STATUS_MESSAGE": EMAIL_SENT_STATUS_MESSAGE,
            "EMAIL_DELIVERY_NOT_TRACKED": EMAIL_DELIVERY_NOT_TRACKED,
            "EMAIL_DELIVERY_NOT_TRACKED_IN_SHORT": EMAIL_DELIVERY_NOT_TRACKED_IN_SHORT,
            "MAX_EMAIL_STATUS_MESSAGE_LENGTH": MAX_EMAIL_STATUS_MESSAGE_LENGTH,
        }),
        constants,
    );

    for case in cases(&readings, "scrub")? {
        let value = text(case, "text")?;
        differences.compare(
            &format!("scrub {value:?}"),
            written(scrub_for_server_email_log(Some(value))),
            field(case, "scrubbed"),
        );
    }

    for case in cases(&readings, "clip")? {
        let value = text(case, "text")?;
        differences.compare(
            &format!("statusMessage {value:?}"),
            json!(to_email_status_message(value)),
            field(case, "statusMessage"),
        );
        differences.compare(
            &format!("sentWithoutImages {value:?}"),
            json!(sent_without_images_status_message(value)),
            field(case, "sentWithoutImages"),
        );
        let by_length = field(case, "byLength")
            .as_object()
            .ok_or(format!("{case}: no byLength"))?;
        for (length, clipped) in by_length {
            differences.compare(
                &format!("clip {length} {value:?}"),
                json!(clip_text(value, length.parse()?)),
                clipped,
            );
        }
    }

    for case in cases(&readings, "sentWithoutImages")? {
        let value = text(case, "text")?;
        differences.compare(
            &format!("sentWithoutImages {value:?}"),
            json!(sent_without_images_status_message(value)),
            field(case, "message"),
        );
    }

    for case in cases(&readings, "redact")? {
        let value = text(case, "text")?;
        differences.compare(
            &format!("redact {value:?}"),
            json!(redact_subscription_credentials(value)),
            field(case, "redacted"),
        );
    }

    for case in cases(&readings, "projectLogSubject")? {
        let subject = text(case, "subject")?;
        let logged = optional(field(case, "projectLogSubject"));
        differences.compare(
            &format!("projectLogSubject {subject:?} {logged:?}"),
            json!(project_log_subject(subject, logged)),
            field(case, "answer"),
        );
    }

    for case in cases(&readings, "isKept")? {
        let flag = |name: &str| field(case, name).as_bool().unwrap_or_default();
        differences.compare(
            &format!("isKept {case}"),
            json!(is_kept_in_server_email_log(
                flag("isServerSettings"),
                flag("hasProject"),
                flag("isSent"),
            )),
            field(case, "kept"),
        );
    }

    for case in cases(&readings, "withoutRecipient")? {
        // An empty address, which `new Email` never makes, is passed as it is.
        let recipient = match text(case, "recipient")? {
            "" => String::new(),
            written => to_email(written)?,
        };
        let value = text(case, "text")?;
        differences.compare(
            &format!("withoutRecipient {recipient:?} {value:?}"),
            json!(without_recipient(value, &recipient)),
            field(case, "answer"),
        );
    }

    let rows = cases(&readings, "toRow")?;
    for case in rows {
        let facts = ServerEmailLogFacts {
            is_server_settings: true,
            to_email: to_email("Person@Example.com")?,
            subject: optional(field(case, "subject")).map(str::to_string),
            template_type: optional(field(case, "templateType")).map(str::to_string),
            project_id: field(case, "hasProject")
                .as_bool()
                .unwrap_or_default()
                .then(|| PROJECT_ID.to_string()),
            is_sent: field(case, "isSent").as_bool().unwrap_or_default(),
            status_message: optional(field(case, "statusMessage")).map(str::to_string),
        };
        differences.compare(
            &format!("toRow {case}"),
            Value::Object(server_email_log_row(&facts)),
            field(case, "row"),
        );
    }

    for case in cases(&readings, "emailRefusal")? {
        let value = text(case, "value")?;
        let rust = match to_email(value) {
            Ok(address) => json!({ "value": value, "ok": address }),
            Err(message) => json!({ "value": value, "error": message }),
        };
        differences.compare(&format!("new Email {value:?}"), rust, case);
    }

    assert!(
        differences.0.is_empty(),
        "{} differ:\n{}",
        differences.0.len(),
        differences.0.join("\n")
    );
    assert!(rows.len() >= 320);
    Ok(())
}
