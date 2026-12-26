//! What the Incoming Email trigger hands a run: every value it promises, each of its type,
//! whatever the email - or the person who tries the workflow out - left away
//! (`IncomingEmailTrigger.ts`).
//!
//! The address of a workflow or a monitor, `workflow-<key>@...` or `monitor-<key>@...`, is a
//! credential: whoever has it can start that workflow or report to that monitor. An email quotes
//! the addresses it was sent to, and a run's log is open to people who may not read those. So
//! their keys are masked before a run is given the email (`MonitorPayloadRedaction.ts`).

use chrono::{DateTime, Utc};
use ou_sandbox::js::date;
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::collections::HashSet;
use uuid::Uuid;

use crate::js;
use crate::redaction::WORKFLOW_LOG_REDACTED_VALUE;

/// The longest text or HTML body a run is handed, in UTF-16 units: a run keeps what it started
/// with in its log.
const MAX_BODY_LENGTH: usize = 1024 * 1024;

const TRUNCATED_SUFFIX: &str = "… [truncated]";

/// How long a key is: a UUID with its dashes.
const KEY_LENGTH: usize = 36;

/// The values a run starts with, from an email delivered to the address of the workflow whose
/// key is `workflow_key`, in lower case (`IncomingEmailWorkflowTrigger.deliverEmail`).
pub(crate) fn delivered_email_values(
    email: &Map<String, Value>,
    workflow_key: &str,
    now: DateTime<Utc>,
) -> Value {
    let values = normalized_values(email, "htmlBody", "receivedAt", now);
    masked(values, &|text| {
        mask_generated_keys(&mask_key(text, workflow_key))
    })
}

/// What the trigger hands the next step: the values of a delivered email, or the few someone
/// typed into Run Workflow (`normalizeReturnValues`).
pub(crate) fn trigger_return_values(values: &Map<String, Value>, now: DateTime<Utc>) -> Value {
    normalized_values(values, "html-body", "received-at", now)
}

/// Every value, from the fields of `source`; an email's HTML body and the time it was received
/// go by other names than the trigger's.
fn normalized_values(
    source: &Map<String, Value>,
    html_body: &str,
    received_at: &str,
    now: DateTime<Utc>,
) -> Value {
    let received_at = source
        .get(received_at)
        .and_then(Value::as_str)
        .and_then(|text| date::iso_string(date::parse(text)))
        .or_else(|| date::iso_string(now.timestamp_millis() as f64));
    json!({
        "from": address_line(source.get("from")),
        "to": address_line(source.get("to")),
        "cc": address_line(source.get("cc")),
        "subject": text(source.get("subject")),
        "body": body(source.get("body")),
        "html-body": body(source.get(html_body)),
        "headers": headers(source.get("headers")),
        "attachments": attachments(source.get("attachments")),
        "received-at": received_at,
    })
}

/// `toText`: a list or an object is no text.
fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(value @ (Value::Number(_) | Value::Bool(_))) => js::value_to_string(value),
        _ => String::new(),
    }
}

/// A body cut to what a run is handed, and saying so (`truncateBody`). One that was cut before,
/// by whoever delivered the email, is left as it is.
fn body(value: Option<&Value>) -> String {
    let body = text(value);
    // Rust drops a character that would be cut in two, so a body may be one unit shorter.
    let was_cut = body
        .strip_suffix(TRUNCATED_SUFFIX)
        .is_some_and(|kept| (MAX_BODY_LENGTH - 1..=MAX_BODY_LENGTH).contains(&js::utf16_len(kept)));
    if was_cut || js::utf16_len(&body) <= MAX_BODY_LENGTH {
        return body;
    }
    let kept = js::utf16_prefix(&body, MAX_BODY_LENGTH);
    format!("{kept}{TRUNCATED_SUFFIX}")
}

/// Addresses on one line, each once, as an email shows them: "a@example.com, b@example.com"
/// (`toAddressLine`). Text that holds no address is kept as it was typed.
fn address_line(value: Option<&Value>) -> String {
    let typed;
    let (lists, instead) = match value {
        Some(Value::Array(items)) => (items.iter().filter_map(Value::as_str).collect(), ""),
        value => {
            typed = text(value);
            let typed = js::js_trim(&typed);
            (vec![typed], typed)
        }
    };
    let mut seen = HashSet::new();
    let mut addresses: Vec<String> = lists
        .into_iter()
        .flat_map(split_mailboxes)
        .filter_map(address_of_mailbox)
        .collect();
    addresses.retain(|address| seen.insert(address.clone()));
    if addresses.is_empty() {
        return instead.to_string();
    }
    addresses.join(", ")
}

/// A To or Cc header split at each comma or semicolon that is outside quotes, angle brackets and
/// comments (`EmailAddressList.splitMailboxes`).
fn split_mailboxes(header: &str) -> Vec<&str> {
    let mut mailboxes = Vec::new();
    let mut start = 0;
    let (mut in_quotes, mut is_escaped) = (false, false);
    let (mut angles, mut comments) = (0_usize, 0_usize);
    for (at, character) in header.char_indices() {
        if in_quotes {
            match character {
                _ if is_escaped => is_escaped = false,
                '\\' => is_escaped = true,
                '"' => in_quotes = false,
                _ => {}
            }
            continue;
        }
        match character {
            '"' => in_quotes = true,
            '(' => comments += 1,
            ')' => comments = comments.saturating_sub(1),
            '<' => angles += 1,
            '>' => angles = angles.saturating_sub(1),
            ',' | ';' if angles == 0 && comments == 0 => {
                mailboxes.push(&header[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    mailboxes.push(&header[start..]);
    mailboxes
}

/// The address, in lower case, of `Jane <jane@example.com>`, `jane@example.com` or
/// `Group: jane@example.com` (`EmailAddressList.addressOfMailbox`).
fn address_of_mailbox(mailbox: &str) -> Option<String> {
    let mailbox = without_comments(mailbox);
    let mut address = js::js_trim(&mailbox);
    let bracketed = address.strip_suffix('>').and_then(|rest| {
        let open = rest.rfind(['<', '>'])?;
        rest[open..].strip_prefix('<')
    });
    if let Some(bracketed) = bracketed {
        address = bracketed;
    } else if let Some((_, first_of_group)) = address
        .rsplit_once(':')
        .filter(|_| !address.starts_with('"'))
    {
        address = first_of_group;
    }
    let address = js::js_trim(address).to_lowercase();
    let is_allowed = |character: char| {
        !js::is_js_whitespace(character) && !r#"@<>()",;:[]\"#.contains(character)
    };
    let is_address = address.split_once('@').is_some_and(|(name, domain)| {
        [name, domain]
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(is_allowed))
    });
    is_address.then_some(address)
}

/// Each `(comment)` that holds no other comment, as a space.
fn without_comments(mailbox: &str) -> String {
    let mut kept = String::with_capacity(mailbox.len());
    let mut rest = mailbox;
    while let Some((before, after)) = rest.split_once(')') {
        match before.rsplit_once('(') {
            Some((before, _)) => kept.extend([before, " "]),
            None => kept.extend([before, ")"]),
        }
        rest = after;
    }
    kept.push_str(rest);
    kept
}

/// What a value says when it is JSON text, which is how a person types one, or the value itself.
fn read_json(value: Option<&Value>) -> Option<Cow<'_, Value>> {
    match value? {
        Value::String(text) => serde_json::from_str(text).ok().map(Cow::Owned),
        value => Some(Cow::Borrowed(value)),
    }
}

/// The headers, their names in lower case, so that `headers.message-id` works for every sender
/// (`toHeaders`).
fn headers(value: Option<&Value>) -> Map<String, Value> {
    let source = read_json(value);
    let fields = source.as_deref().and_then(Value::as_object);
    let mut headers = Map::new();
    for (name, value) in fields.into_iter().flatten() {
        let name = js::js_trim(name).to_lowercase();
        if !name.is_empty() {
            headers.insert(name, Value::String(text(Some(value))));
        }
    }
    headers
}

/// Each attachment's name, type and size in whole bytes (`toAttachments`).
fn attachments(value: Option<&Value>) -> Vec<Value> {
    let source = read_json(value);
    let items = source.as_deref().and_then(Value::as_array);
    let described = items.into_iter().flatten().filter_map(Value::as_object);
    described
        .map(|attachment| {
            let size = attachment.get("size").map_or(0.0, js::value_to_number);
            let is_size = size.is_finite() && size > 0.0;
            json!({
                "filename": text(attachment.get("filename")),
                "contentType": text(attachment.get("contentType")),
                "size": ou_config::js::json_number(if is_size { size.floor() } else { 0.0 }),
            })
        })
        .collect()
}

/// Every text in `value` as `mask` leaves it, names of fields and all: a header's name comes from
/// outside as its value does (`sweep`).
fn masked(value: Value, mask: &dyn Fn(&str) -> String) -> Value {
    match value {
        Value::String(text) => Value::String(mask(&text)),
        Value::Array(items) => items.into_iter().map(|item| masked(item, mask)).collect(),
        Value::Object(fields) => fields
            .into_iter()
            .map(|(name, value)| (mask(&name), masked(value, mask)))
            .collect(),
        value => value,
    }
}

/// `text` with each copy of `key`, in any case, masked (`redactMonitorSecret`). A key is a UUID,
/// so only ASCII letters have a case that matters.
fn mask_key(text: &str, key: &str) -> String {
    let lowered = text.to_ascii_lowercase();
    let mut masked = String::with_capacity(text.len());
    let mut copied = 0;
    for (at, found) in lowered.match_indices(key) {
        masked.extend([&text[copied..at], WORKFLOW_LOG_REDACTED_VALUE]);
        copied = at + found.len();
    }
    masked.push_str(&text[copied..]);
    masked
}

/// `text` with the key of each `monitor-<key>` and `workflow-<key>` in it masked, whoever it
/// belongs to: one email can be sent to several of them (`redactGeneratedInboundAddressKeys`).
fn mask_generated_keys(text: &str) -> String {
    let bytes = text.as_bytes();
    let is_in_word = |at: usize| {
        let byte = bytes.get(at);
        byte.is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
    };
    let mut masked = String::with_capacity(text.len());
    let mut copied = 0;
    for (dash, _) in text.match_indices('-') {
        let is_prefixed = ["monitor", "workflow"].iter().any(|prefix| {
            dash.checked_sub(prefix.len()).is_some_and(|start| {
                bytes[start..dash].eq_ignore_ascii_case(prefix.as_bytes())
                    && !start.checked_sub(1).is_some_and(is_in_word)
            })
        });
        let (key_start, key_end) = (dash + 1, dash + 1 + KEY_LENGTH);
        let is_key = || {
            let key = bytes.get(key_start..key_end);
            key.is_some_and(|key| Uuid::try_parse_ascii(key).is_ok()) && !is_in_word(key_end)
        };
        if is_prefixed && is_key() {
            masked.extend([&text[copied..key_start], WORKFLOW_LOG_REDACTED_VALUE]);
            copied = key_end;
        }
    }
    masked.push_str(&text[copied..]);
    masked
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";
    const OTHER_KEY: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
    const NOW: &str = "2026-10-01T09:00:00.000Z";

    fn now() -> DateTime<Utc> {
        NOW.parse().unwrap_or_default()
    }

    fn typed(values: Value) -> Value {
        trigger_return_values(values.as_object().unwrap_or(&Map::new()), now())
    }

    fn delivered(email: Value) -> Value {
        delivered_email_values(email.as_object().unwrap_or(&Map::new()), KEY, now())
    }

    #[test]
    fn an_email_and_what_is_typed_in_its_place_give_every_value() {
        let expected = json!({
            "from": "alerts@vendor.example",
            "to": "ops@acme.example, lead@acme.example",
            "cc": "",
            "subject": "Disk space low on db-1",
            "body": "Only 4% left.",
            "html-body": "<p>Only 4% left.</p>",
            "headers": { "message-id": "<abc@vendor.example>", "x-priority": "1", "x-list": "" },
            "attachments": [{ "filename": "graph.png", "contentType": "image/png", "size": 2048 }],
            "received-at": "2026-10-01T08:30:00.000Z",
        });
        let values = delivered(json!({
            "from": "alerts@vendor.example",
            "to": ["ops@acme.example", "lead@acme.example"],
            "cc": [],
            "subject": "Disk space low on db-1",
            "body": "Only 4% left.",
            "htmlBody": "<p>Only 4% left.</p>",
            "headers": { "Message-ID": "<abc@vendor.example>", " X-Priority ": 1, "X-List": [1], " ": "x" },
            "attachments": [
                { "filename": "graph.png", "contentType": "image/png", "size": 2048, "url": "x" },
                "graph.png",
            ],
            "receivedAt": "2026-10-01T10:30:00+02:00",
            "workflowId": "another",
        }));
        assert_eq!(values, expected);
        // The trigger step is handed those values, and hands them on as they are.
        assert_eq!(typed(values), expected);

        // An email's own names are not the trigger's: what is not there is empty, and it was
        // received now.
        let mut nothing = json!({
            "from": "", "to": "", "cc": "", "subject": "", "body": "", "html-body": "",
            "headers": {}, "attachments": [], "received-at": NOW,
        });
        for values in [
            json!({}),
            json!({ "htmlBody": "<p>Hi</p>", "receivedAt": "2026-10-01T08:30:00Z" }),
            json!({ "headers": "To: ops@acme.example", "attachments": "{", "received-at": "just now" }),
            json!({ "subject": { "not": "text" }, "body": ["x"], "headers": ["x"], "attachments": {} }),
        ] {
            assert_eq!(typed(values.clone()), nothing, "{values}");
        }
        nothing["subject"] = json!("42");
        nothing["headers"] = json!({ "x-source": "cron" });
        nothing["attachments"] = json!([{ "filename": "", "contentType": "", "size": 10 }]);
        let as_json_text = json!({
            "subject": 42, "headers": r#"{"X-Source": "cron"}"#, "attachments": r#"[{"size": "10"}]"#,
        });
        assert_eq!(typed(as_json_text), nothing);
    }

    #[test]
    fn an_address_is_found_as_an_email_writes_it() {
        for (header, line) in [
            (
                "Vendor Alerts <Alerts@Vendor.example>",
                "alerts@vendor.example",
            ),
            ("the backup job", "the backup job"),
            ("  spaced out \u{feff}", "spaced out"),
            (
                r#""Doe, Jane" <jane@a.example>, Bob <bob@a.example>"#,
                "jane@a.example, bob@a.example",
            ),
            (
                r#""a \" b, c" <jane@a.example>; bob@a.example;"#,
                "jane@a.example, bob@a.example",
            ),
            ("a@a.example, A@A.EXAMPLE", "a@a.example"),
            (
                "Ops team: a@a.example, b@a.example;",
                "a@a.example, b@a.example",
            ),
            ("undisclosed-recipients:;", "undisclosed-recipients:;"),
            (
                "a@a.example (on call, nights), b@a.example",
                "a@a.example, b@a.example",
            ),
            ("a@a.example (on (call))", "a@a.example (on (call))"),
            ("JOSÉ@A.example", "josé@a.example"),
            ("<<a@a.example>", "a@a.example"),
            ("a@b@a.example", "a@b@a.example"),
        ] {
            assert_eq!(address_line(Some(&json!(header))), line, "{header}");
        }
        let list = json!([
            "Jane <jane@a.example>",
            5,
            "jane@a.example, bob@a.example",
            "nobody"
        ]);
        assert_eq!(address_line(Some(&list)), "jane@a.example, bob@a.example");
        assert_eq!(address_line(Some(&json!(["nobody"]))), "");
    }

    #[test]
    fn a_body_is_cut_to_what_a_run_is_handed_and_only_once() {
        let whole = "a".repeat(MAX_BODY_LENGTH);
        // An emoji is two units long, so one that begins at the last unit is left out whole.
        let last_in_two = format!("{}😀", "a".repeat(MAX_BODY_LENGTH - 1));
        for (long, kept) in [
            (whole.clone(), whole.clone()),
            (format!("{whole}b"), format!("{whole}{TRUNCATED_SUFFIX}")),
            (
                format!("{last_in_two}b"),
                format!("{}{TRUNCATED_SUFFIX}", "a".repeat(MAX_BODY_LENGTH - 1)),
            ),
        ] {
            let once = body(Some(&Value::String(long)));
            assert!(once == kept, "{} units", js::utf16_len(&once));
            assert!(body(Some(&Value::String(once))) == kept, "cut twice");
        }
    }

    #[test]
    fn an_attachments_size_is_a_whole_number_of_bytes() {
        for (size, bytes) in [
            (json!(12.7), json!(12)),
            (json!("12.7"), json!(12)),
            (json!(-1), json!(0)),
            (json!("big"), json!(0)),
            (json!(null), json!(0)),
            (json!(1e300), json!(1e300)),
        ] {
            let list = attachments(Some(&json!([{ "size": size }])));
            assert_eq!(list[0]["size"], bytes, "{size}");
        }
    }

    // A run is handed no address the email was sent to: neither the workflow's own, in whatever
    // case a mail server wrote it and wherever the email quotes it, nor another one's.
    #[test]
    fn no_address_a_run_is_handed_has_its_key() {
        let (upper, domain) = (KEY.to_uppercase(), "in.example.com");
        let values = delivered(json!({
            "from": "alerts@vendor.example",
            "to": [format!("workflow-{KEY}@{domain}"), "ops@acme.example"],
            "cc": [format!("Workflow-{OTHER_KEY}@{domain}"), format!("monitor-{OTHER_KEY}@{domain}")],
            "subject": format!("Re: {upper}"),
            "body": format!("Reply to workflow-{KEY}@{domain} (or MONITOR-{OTHER_KEY})."),
            "htmlBody": format!("<a href=\"mailto:workflow-{KEY}@{domain}\">é</a>"),
            "headers": {
                "Received": format!("by mx.example.com for <WORKFLOW-{upper}@{domain}>"),
                "Return-Path": format!("<bounce+{upper}={domain}@vendor.example>"),
                format!("X-Sent-{KEY}"): "1",
                format!("X-Sent-Monitor-{OTHER_KEY}"): "2",
            },
            "attachments": [{ "filename": format!("workflow-{OTHER_KEY}.txt"), "contentType": KEY }],
        }));
        assert_eq!(
            values,
            json!({
                "from": "alerts@vendor.example",
                "to": "workflow-[REDACTED]@in.example.com, ops@acme.example",
                "cc": "workflow-[REDACTED]@in.example.com, monitor-[REDACTED]@in.example.com",
                "subject": "Re: [REDACTED]",
                "body": "Reply to workflow-[REDACTED]@in.example.com (or MONITOR-[REDACTED]).",
                "html-body": "<a href=\"mailto:workflow-[REDACTED]@in.example.com\">é</a>",
                "headers": {
                    "received": "by mx.example.com for <WORKFLOW-[REDACTED]@in.example.com>",
                    "return-path": "<bounce+[REDACTED]=in.example.com@vendor.example>",
                    "x-sent-[REDACTED]": "1",
                    "x-sent-monitor-[REDACTED]": "2",
                },
                "attachments": [
                    { "filename": "workflow-[REDACTED].txt", "contentType": "[REDACTED]", "size": 0 },
                ],
                "received-at": NOW,
            })
        );
        // What only looks like one is left as it is.
        for text in [
            format!("dataflow-{OTHER_KEY}"),
            format!("my_workflow-{OTHER_KEY}"),
            format!("workflow-{OTHER_KEY}0"),
            format!("workflow {OTHER_KEY}"),
            "workflow-0f8fad5b".to_string(),
            "workflow-".to_string(),
        ] {
            assert_eq!(mask_generated_keys(&text), text);
        }
    }
}
