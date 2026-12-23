//! What an email hands to the workflow it was sent to: the values its
//! Incoming Email trigger promises the next step
//! (`IncomingEmailWorkflowDelivery.getEmail`,
//! `IncomingEmailTrigger.getReturnValues`), without the address of any
//! workflow or monitor in them.
//!
//! The email is the queued job the inbound email webhook wrote: `emailFrom`,
//! `emailTo`, `emailSubject` and `emailBody` are text, `emailToAddresses` and
//! `emailCcAddresses` lists of addresses, `emailBodyHtml`, `emailHeaders` and
//! `attachments` are there when the email has them.

use super::parse_optional_timestamp;
use crate::criteria::js_number;
use crate::incoming_request::{iso_time, redact_monitor_secret, REDACTED};
use chrono::{DateTime, Utc};
use ou_config::js::{is_whitespace, trim, utf16_prefix};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The longest text or HTML body a run is handed, in UTF-16 units as
/// JavaScript counts them (`MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH`).
const MAX_BODY_LENGTH: usize = 1024 * 1024;

/// What a body that was cut ends with.
const TRUNCATED_SUFFIX: &str = "… [truncated]";

/// How the generated addresses on the inbound email domain begin: an Incoming
/// Email monitor's and a workflow's. The key that follows lets anyone send to
/// them.
const GENERATED_ADDRESS_PREFIXES: [&str; 2] = ["monitor-", "workflow-"];

/// The length of a key: a UUID with its dashes.
const KEY_LENGTH: usize = 36;

/// The values the run of the workflow with the key `workflow_secret_key`
/// starts with. Every value is there and of its type, so a step that reads
/// one always gets something: missing text is "", headers `{}`, attachments
/// `[]`, and an address list is one line of text.
///
/// A run and its log can be read by people who may not read the address, so
/// the key is masked wherever the email holds it, and so is the key of every
/// other workflow and monitor the email was sent to.
pub fn build_workflow_trigger_email(
    email: &Value,
    workflow_secret_key: &str,
    now: DateTime<Utc>,
) -> Value {
    let text = |name: &str| text_of(email.get(name));
    let list = |name: &str| email.get(name).and_then(Value::as_array);
    let from = text("emailFrom");
    let from_addresses = parse_addresses(&from);
    let to = match list("emailToAddresses") {
        Some(addresses) if !addresses.is_empty() => addresses_of_list(addresses),
        _ => parse_addresses(&text("emailTo")),
    };
    let cc = list("emailCcAddresses").map_or_else(Vec::new, |list| addresses_of_list(list));
    let received_at = parse_optional_timestamp(email.get("receivedAt")).unwrap_or(now);

    let values = json!({
        // Text that names no address is kept as it is.
        "from": if from_addresses.is_empty() {
            trim(&from).to_string()
        } else {
            from_addresses.join(", ")
        },
        "to": to.join(", "),
        "cc": cc.join(", "),
        "subject": text("emailSubject"),
        "body": cut_body(&text("emailBody")),
        "html-body": cut_body(&text("emailBodyHtml")),
        "headers": headers_of(email.get("emailHeaders")),
        "attachments": attachments_of(email.get("attachments")),
        "received-at": iso_time(received_at),
    });
    mask_generated_addresses(redact_monitor_secret(&values, workflow_secret_key))
}

/// `value` as text; what is neither text, a number nor a yes/no is "".
fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.as_f64().map(js_number).unwrap_or_default(),
        Some(Value::Bool(answer)) => answer.to_string(),
        _ => String::new(),
    }
}

/// `body`, cut where it is longer than a run may be handed.
fn cut_body(body: &str) -> String {
    let kept = utf16_prefix(body, MAX_BODY_LENGTH);
    if kept.len() == body.len() {
        body.to_string()
    } else {
        format!("{kept}{TRUNCATED_SUFFIX}")
    }
}

/// The headers under their lower-cased names: a header name has no case, and
/// the Webhook trigger hands its headers over the same way.
fn headers_of(headers: Option<&Value>) -> Map<String, Value> {
    let Some(Value::Object(headers)) = headers else {
        return Map::new();
    };
    headers
        .iter()
        .map(|(name, value)| (trim(name).to_lowercase(), json!(text_of(Some(value)))))
        .filter(|(name, _)| !name.is_empty())
        .collect()
}

/// Each attachment's name, type and size in whole bytes.
fn attachments_of(attachments: Option<&Value>) -> Vec<Value> {
    let attachments = attachments.and_then(Value::as_array);
    attachments
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .map(|attachment| {
            let size = attachment.get("size").and_then(Value::as_f64);
            json!({
                "filename": text_of(attachment.get("filename")),
                "contentType": text_of(attachment.get("contentType")),
                // A size below 0 is read as 0.
                "size": size.unwrap_or_default() as u64,
            })
        })
        .collect()
}

/// Every address in the texts of `list`, once each.
fn addresses_of_list(list: &[Value]) -> Vec<String> {
    let mut addresses: Vec<String> = Vec::new();
    for text in list.iter().filter_map(Value::as_str) {
        for address in parse_addresses(text) {
            if !addresses.contains(&address) {
                addresses.push(address);
            }
        }
    }
    addresses
}

/// Every address in `header`, a header that lists mailboxes, in the order
/// written, lower-cased and once each (`EmailAddressList.parse`).
fn parse_addresses(header: &str) -> Vec<String> {
    let mut addresses: Vec<String> = Vec::new();
    for mailbox in split_mailboxes(header) {
        if let Some(address) = address_of_mailbox(&mailbox) {
            if !addresses.contains(&address) {
                addresses.push(address);
            }
        }
    }
    addresses
}

/// `header` split at each comma and semicolon that is outside quotes, angle
/// brackets and comments: `"Doe, Jane" <jane@example.com>` is one mailbox.
fn split_mailboxes(header: &str) -> Vec<String> {
    let mut mailboxes = Vec::new();
    let mut current = String::new();
    let mut is_in_quotes = false;
    let mut is_escaped = false;
    let mut angle_depth = 0_usize;
    let mut comment_depth = 0_usize;
    for character in header.chars() {
        if is_in_quotes {
            is_in_quotes = is_escaped || character != '"';
            is_escaped = !is_escaped && character == '\\';
        } else {
            match character {
                '"' => is_in_quotes = true,
                '(' => comment_depth += 1,
                ')' => comment_depth = comment_depth.saturating_sub(1),
                '<' => angle_depth += 1,
                '>' => angle_depth = angle_depth.saturating_sub(1),
                ',' | ';' if angle_depth == 0 && comment_depth == 0 => {
                    mailboxes.push(std::mem::take(&mut current));
                    continue;
                }
                _ => {}
            }
        }
        current.push(character);
    }
    mailboxes.push(current);
    mailboxes
}

/// The address of `Jane <jane@example.com>`, `jane@example.com (Jane)` or
/// `Group: jane@example.com`, if `mailbox` names one.
fn address_of_mailbox(mailbox: &str) -> Option<String> {
    let text = without_comments(mailbox);
    let text = trim(&text);
    let bracketed = text.strip_suffix('>').and_then(|text| {
        let (before, address) = text.rsplit_once(['<', '>'])?;
        text[before.len()..].starts_with('<').then_some(address)
    });
    let address = match bracketed {
        Some(address) => address,
        // The first mailbox of a group comes after the group's name.
        None if !text.starts_with('"') => text.rsplit_once(':').map_or(text, |(_, last)| last),
        None => text,
    };
    let address = trim(address).to_lowercase();
    let (local_part, domain) = address.split_once('@')?;
    let is_plain = |part: &str| {
        !part.is_empty()
            && !part.contains(|character: char| {
                is_whitespace(character) || r#"@<>()",;:[]\"#.contains(character)
            })
    };
    (is_plain(local_part) && is_plain(domain)).then_some(address)
}

/// `mailbox` with each comment that holds no other comment gone.
fn without_comments(mailbox: &str) -> String {
    let mut kept = String::with_capacity(mailbox.len());
    let mut rest = mailbox;
    while let Some((before, comment)) = rest.split_once('(') {
        kept.push_str(before);
        match comment.split_once(['(', ')']) {
            Some((inside, after)) if comment[inside.len()..].starts_with(')') => {
                kept.push(' ');
                rest = after;
            }
            _ => {
                kept.push('(');
                rest = comment;
            }
        }
    }
    kept.push_str(rest);
    kept
}

/// `value` with the key of every generated address in it masked, in its texts
/// and names (`redactGeneratedInboundAddressKeys`).
fn mask_generated_addresses(value: Value) -> Value {
    match value {
        Value::String(text) => Value::String(mask_keys(text)),
        Value::Array(items) => items.into_iter().map(mask_generated_addresses).collect(),
        Value::Object(fields) => fields
            .into_iter()
            .map(|(name, value)| (mask_keys(name), mask_generated_addresses(value)))
            .collect(),
        other => other,
    }
}

/// `text` with each `monitor-<key>` and `workflow-<key>` that is a word of its
/// own, in any case, as `monitor-[REDACTED]`.
fn mask_keys(mut text: String) -> String {
    for prefix in GENERATED_ADDRESS_PREFIXES {
        let lowered = text.to_ascii_lowercase();
        let keys: Vec<usize> = lowered
            .match_indices(prefix)
            .map(|(start, _)| (start, start + prefix.len()))
            .filter(|(start, key)| {
                let is_word = |byte: Option<&u8>| {
                    byte.is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
                };
                let end = key + KEY_LENGTH;
                !is_word(lowered.as_bytes()[..*start].last())
                    && !is_word(lowered.as_bytes().get(end))
                    && lowered
                        .get(*key..end)
                        .is_some_and(|key| Uuid::try_parse(key).is_ok())
            })
            .map(|(_, key)| key)
            .collect();
        for key in keys.into_iter().rev() {
            text.replace_range(key..key + KEY_LENGTH, REDACTED);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN_KEY: &str = "AbCdEf12-3456-7890-aBcD-Ef1234567890";
    const OTHER_KEY: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    const MONITOR_KEY: &str = "99999999-8888-7777-6666-555555555555";

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_781_524_800, 0).unwrap_or_default()
    }

    /// Each email as the ingest writes it, with what the Node server handed its workflow.
    #[test]
    fn a_workflow_gets_every_value_its_trigger_promises() {
        let emails = [
            (
                json!({
                    "emailFrom": "\"Alerts, Ops\" <ALERTS@Vendor.Example>",
                    "emailTo": format!("workflow-{OWN_KEY}@in.example"),
                    "emailToAddresses": [
                        format!("workflow-{}@in.example", OWN_KEY.to_lowercase()),
                        format!("Shop <monitor-{MONITOR_KEY}@in.example>"),
                        "ops@example.com",
                        "OPS@example.com",
                    ],
                    "emailCcAddresses": [format!("workflow-{OTHER_KEY}@in.example"), "team@example.com"],
                    "emailSubject": format!("Down: monitor-{MONITOR_KEY}"),
                    "emailBody": format!("Forwarded by workflow-{}@in.example", OWN_KEY.to_uppercase()),
                    "emailBodyHtml": format!("<p>{OWN_KEY}</p>"),
                    "emailHeaders": {
                        "Message-ID": "<1@vendor.example>",
                        "Delivered-To": format!("workflow-{OWN_KEY}@in.example"),
                        "X-Retries": 2,
                        "x-Original-To": format!("Monitor-{MONITOR_KEY}@in.example"),
                    },
                    "attachments": [
                        { "filename": format!("workflow-{OTHER_KEY}.txt"), "contentType": "text/plain", "size": 128 },
                        { "filename": "log.gz", "size": 12.7 },
                    ],
                    "receivedAt": "2026-06-15T13:59:00.5+02:00",
                }),
                json!({
                    "from": "alerts@vendor.example",
                    "to": "workflow-[REDACTED]@in.example, monitor-[REDACTED]@in.example, ops@example.com",
                    "cc": "workflow-[REDACTED]@in.example, team@example.com",
                    "subject": "Down: monitor-[REDACTED]",
                    "body": "Forwarded by workflow-[REDACTED]@in.example",
                    "html-body": "<p>[REDACTED]</p>",
                    "headers": {
                        "message-id": "<1@vendor.example>",
                        "delivered-to": "workflow-[REDACTED]@in.example",
                        "x-retries": "2",
                        "x-original-to": "Monitor-[REDACTED]@in.example",
                    },
                    "attachments": [
                        { "filename": "workflow-[REDACTED].txt", "contentType": "text/plain", "size": 128 },
                        { "filename": "log.gz", "contentType": "", "size": 12 },
                    ],
                    "received-at": "2026-06-15T11:59:00.500Z",
                }),
            ),
            // No address in From and To, and only the fields an email always has.
            (
                json!({
                    "emailFrom": "Mail Delivery Subsystem ",
                    "emailTo": "undisclosed-recipients:;",
                    "emailToAddresses": [],
                    "emailSubject": "",
                    "emailBody": "",
                    "receivedAt": "2026-06-15T11:59:00.123456789Z",
                }),
                json!({
                    "from": "Mail Delivery Subsystem",
                    "to": "",
                    "cc": "",
                    "subject": "",
                    "body": "",
                    "html-body": "",
                    "headers": {},
                    "attachments": [],
                    "received-at": "2026-06-15T11:59:00.123Z",
                }),
            ),
            // A key is masked in an address of its own, not in part of a longer word; headers
            // and attachments of another kind are none.
            (
                json!({
                    "emailFrom": "a@example.com, B <b@example.com>; a@example.com",
                    "emailTo": "Team: c@example.com, d@example.com;",
                    "emailSubject": format!(
                        "xmonitor-{MONITOR_KEY} monitor-{MONITOR_KEY}0 monitor-{MONITOR_KEY}-1"
                    ),
                    "emailBody": "héllo",
                    "emailHeaders": "X-Raw: 1",
                    "attachments": "none",
                    "receivedAt": "2026-06-15T11:59:00Z",
                }),
                json!({
                    "from": "a@example.com, b@example.com",
                    "to": "c@example.com, d@example.com",
                    "cc": "",
                    "subject": format!(
                        "xmonitor-{MONITOR_KEY} monitor-{MONITOR_KEY}0 monitor-[REDACTED]-1"
                    ),
                    "body": "héllo",
                    "html-body": "",
                    "headers": {},
                    "attachments": [],
                    "received-at": "2026-06-15T11:59:00.000Z",
                }),
            ),
        ];
        for (email, values) in emails {
            assert_eq!(
                build_workflow_trigger_email(&email, OWN_KEY, now()),
                values,
                "{email}"
            );
        }
    }

    #[test]
    fn an_email_without_a_time_was_received_now() {
        let values = build_workflow_trigger_email(&json!({}), OWN_KEY, now());
        assert_eq!(values["received-at"], "2026-06-15T12:00:00.000Z");
    }

    #[test]
    fn a_body_longer_than_a_run_may_be_handed_is_cut() {
        // Two UTF-16 units each, and four bytes.
        let longest = "\u{1f600}".repeat(MAX_BODY_LENGTH / 2);
        for (body, handed_over) in [
            (longest.clone(), longest.clone()),
            (
                format!("{longest}x"),
                format!("{longest}{TRUNCATED_SUFFIX}"),
            ),
        ] {
            let email = json!({ "emailBody": body, "emailBodyHtml": body });
            let values = build_workflow_trigger_email(&email, OWN_KEY, now());
            assert!(values["body"] == handed_over.as_str());
            assert!(values["html-body"] == handed_over.as_str());
        }
    }
}
