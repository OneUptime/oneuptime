//! What a request to `/email/send` names its email's recipients and files with,
//! against Node's readers (`fixtures/node_email_body`, written by running Node's
//! `EmailRecipients.ts`, `EmailAttachment.ts` and `Email.ts` with ts-node).

use ou_notifications::email_address::{new_email, read_email_address, read_email_addresses};
use ou_notifications::email_service::read_email_attachments;
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const READINGS: &str = include_str!("../fixtures/node_email_body/readings.json");

/// The fixture's `{"$repeat": [text, times]}`, written out.
fn expand(value: &Value) -> Value {
    match value {
        Value::Object(fields) => match fields.get("$repeat").and_then(Value::as_array) {
            Some(repeat) => {
                let text = repeat.first().and_then(Value::as_str).unwrap_or_default();
                let times = repeat.get(1).and_then(Value::as_u64).unwrap_or_default();
                Value::String(text.repeat(usize::try_from(times).unwrap_or_default()))
            }
            None => Value::Object(
                fields
                    .iter()
                    .map(|(name, value)| (name.clone(), expand(value)))
                    .collect(),
            ),
        },
        Value::Array(items) => Value::Array(items.iter().map(expand).collect()),
        other => other.clone(),
    }
}

#[test]
fn recipients_are_read_as_nodes_readers_read_them() -> TestResult {
    let readings: Value = serde_json::from_str(READINGS)?;
    let cases = readings["addresses"].as_array().ok_or("no addresses")?;
    assert_eq!(cases.len(), 12);
    for case in cases {
        let input = &case[0];
        assert_eq!(json!(read_email_addresses(Some(input))), case[1], "{case}");
        assert_eq!(json!(read_email_address(Some(input))), case[2], "{case}");
    }
    assert!(read_email_addresses(None).is_empty());
    assert_eq!(read_email_address(None), None);
    Ok(())
}

#[test]
fn attachments_are_read_as_nodes_reader_reads_them() -> TestResult {
    let readings: Value = serde_json::from_str(READINGS)?;
    let cases = readings["attachments"].as_array().ok_or("no attachments")?;
    assert_eq!(cases.len(), 19);
    for case in cases {
        let ours: Vec<Value> = read_email_attachments(Some(&expand(&case[0])))
            .into_iter()
            .map(|file| {
                json!({
                    "fileName": file.file_name,
                    "mimeType": file.mime_type,
                    "contentBase64": file.base64,
                })
            })
            .collect();
        assert_eq!(Value::Array(ours), case[1], "{}", case[0]);
    }
    assert!(read_email_attachments(None).is_empty());
    Ok(())
}

#[test]
fn a_posted_address_is_read_as_nodes_email_reads_it() -> TestResult {
    let readings: Value = serde_json::from_str(READINGS)?;
    let reading = |result: Result<String, String>| match result {
        Ok(address) => json!({ "address": address }),
        Err(message) => json!({ "refused": message, "exception": "BadDataException" }),
    };
    assert_eq!(reading(new_email(None)), readings["newEmail"]["undefined"]);
    let cases = readings["newEmail"]["values"]
        .as_array()
        .ok_or("no values")?;
    assert_eq!(cases.len(), 20);
    for case in cases {
        assert_eq!(reading(new_email(Some(&case[0]))), case[1], "{case}");
    }
    Ok(())
}
