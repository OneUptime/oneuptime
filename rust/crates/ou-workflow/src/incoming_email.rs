//! Incoming Email trigger return-value normalization and cross-resource inbound
//! address bearer secret redaction (`IncomingEmailTrigger.ts`,
//! `MonitorPayloadRedaction.ts:redactGeneratedInboundAddressKeys`, `A5-T6-04`).

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

use crate::js;
use crate::redaction::WORKFLOW_LOG_REDACTED_VALUE;

/// Maximum length (in UTF-16 code units, matching Node's `string.length`) of
/// `body` or `html-body` handed to a workflow run (`MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH`).
pub const MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH: usize = 1024 * 1024;

/// Suffix appended when `body` or `html-body` exceeds [`MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH`].
pub const INCOMING_EMAIL_TRIGGER_TRUNCATED_SUFFIX: &str = "… [truncated]";

/// Default inbound address prefixes carrying bearer UUID credentials (`monitor-<uuid>`, `workflow-<uuid>`).
pub const GENERATED_INBOUND_ADDRESS_PREFIXES: &[&str] = &["monitor", "workflow"];

/// Normalizes incoming-email trigger arguments/payload into the canonical return-value
/// contract (`IncomingEmailTrigger.normalizeReturnValues`):
/// - `from`, `to`, `cc`: comma-separated lowercase address lines (`""` if absent)
/// - `subject`: plain string (`""` if absent)
/// - `body`, `html-body`: truncated at 1 MiB with `"… [truncated]"`
/// - `headers`: JSON object with trimmed lowercase header names and string values
/// - `attachments`: JSON array of `{ "filename", "contentType", "size" }`
/// - `received-at`: ISO-8601 UTC timestamp string (defaults to current UTC time)
pub fn normalize_incoming_email_trigger_values(values: &Map<String, Value>) -> Map<String, Value> {
    normalize_incoming_email_trigger_values_at(values, Utc::now())
}

/// Same as [`normalize_incoming_email_trigger_values`] with an explicit fallback timestamp `now`.
pub fn normalize_incoming_email_trigger_values_at(
    values: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Map<String, Value> {
    let from_raw = values.get("from").or_else(|| values.get("emailFrom"));
    let to_raw = values
        .get("to")
        .or_else(|| values.get("emailTo"))
        .or_else(|| values.get("emailToAddresses"));
    let cc_raw = values
        .get("cc")
        .or_else(|| values.get("emailCc"))
        .or_else(|| values.get("emailCcAddresses"));
    let subject_raw = values.get("subject").or_else(|| values.get("emailSubject"));
    let body_raw = values.get("body").or_else(|| values.get("emailBody"));
    let html_body_raw = values
        .get("html-body")
        .or_else(|| values.get("htmlBody"))
        .or_else(|| values.get("emailHtmlBody"));
    let headers_raw = values.get("headers").or_else(|| values.get("emailHeaders"));
    let attachments_raw = values
        .get("attachments")
        .or_else(|| values.get("emailAttachments"));
    let received_at_raw = values
        .get("received-at")
        .or_else(|| values.get("receivedAt"))
        .or_else(|| values.get("emailReceivedAt"));

    let received_at = parse_timestamp(received_at_raw).unwrap_or(now);

    let mut out = Map::new();
    out.insert("from".to_owned(), Value::String(to_address_line(from_raw)));
    out.insert("to".to_owned(), Value::String(to_address_line(to_raw)));
    out.insert("cc".to_owned(), Value::String(to_address_line(cc_raw)));
    out.insert("subject".to_owned(), Value::String(to_text(subject_raw)));
    out.insert("body".to_owned(), Value::String(to_body(body_raw)));
    out.insert(
        "html-body".to_owned(),
        Value::String(to_body(html_body_raw)),
    );
    out.insert("headers".to_owned(), Value::Object(to_headers(headers_raw)));
    out.insert(
        "attachments".to_owned(),
        Value::Array(to_attachments(attachments_raw)),
    );
    out.insert(
        "received-at".to_owned(),
        Value::String(received_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
    );
    out
}

/// Truncates an email body to [`MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH`] UTF-16 units,
/// appending [`INCOMING_EMAIL_TRIGGER_TRUNCATED_SUFFIX`]. Idempotent on already-truncated text.
pub fn truncate_incoming_email_body(text: &str) -> String {
    let total = js::utf16_len(text);
    if total <= MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH {
        return text.to_owned();
    }
    let suffix_len = js::utf16_len(INCOMING_EMAIL_TRIGGER_TRUNCATED_SUFFIX);
    if text.ends_with(INCOMING_EMAIL_TRIGGER_TRUNCATED_SUFFIX)
        && total <= MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH.saturating_add(suffix_len)
    {
        return text.to_owned();
    }
    format!(
        "{}{}",
        js::utf16_prefix(text, MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH),
        INCOMING_EMAIL_TRIGGER_TRUNCATED_SUFFIX
    )
}

/// Redacts all generated inbound bearer address UUIDs matching `\b(<prefix>)-<uuid>\b`
/// (case-insensitive) across every string in `value`, replacing each UUID with `[REDACTED]`
/// while preserving the prefix and domain (`MonitorPayloadRedaction.redactGeneratedInboundAddressKeys`).
pub fn redact_generated_inbound_address_keys(value: &Value, prefixes: &[&str]) -> Value {
    if prefixes.is_empty() {
        return value.clone();
    }
    match value {
        Value::String(s) => Value::String(redact_generated_inbound_address_keys_str(s, prefixes)),
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|item| redact_generated_inbound_address_keys(item, prefixes))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(
                    k.clone(),
                    redact_generated_inbound_address_keys(v, prefixes),
                );
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Redacts all `\b(<prefix>)-<uuid>\b` occurrences in `text` (case-insensitive).
pub fn redact_generated_inbound_address_keys_str(text: &str, prefixes: &[&str]) -> String {
    if prefixes.is_empty() || text.len() < 38 {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out: Option<String> = None;
    let mut last_copied = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        if i > 0 && is_word_byte(bytes[i - 1]) {
            i += 1;
            continue;
        }
        let mut matched: Option<(usize, usize)> = None;
        for &prefix in prefixes {
            if prefix.is_empty() {
                continue;
            }
            let p_len = prefix.len();
            let uuid_start = i + p_len + 1;
            let end = uuid_start + 36;
            if end > bytes.len() {
                continue;
            }
            if bytes[i..i + p_len].eq_ignore_ascii_case(prefix.as_bytes())
                && bytes[i + p_len] == b'-'
                && is_uuid_slice(&bytes[uuid_start..end])
                && (end == bytes.len() || !is_word_byte(bytes[end]))
            {
                matched = Some((p_len, end));
                break;
            }
        }

        if let Some((p_len, end)) = matched {
            let buf = out.get_or_insert_with(|| String::with_capacity(text.len()));
            buf.push_str(&text[last_copied..i + p_len]);
            buf.push('-');
            buf.push_str(WORKFLOW_LOG_REDACTED_VALUE);
            last_copied = end;
            i = end;
        } else {
            i += 1;
        }
    }

    match out {
        Some(mut buf) => {
            buf.push_str(&text[last_copied..]);
            buf
        }
        None => text.to_owned(),
    }
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_uuid_slice(bytes: &[u8]) -> bool {
    if bytes.len() != 36 {
        return false;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn to_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn to_body(value: Option<&Value>) -> String {
    truncate_incoming_email_body(&to_text(value))
}

fn to_address_line(value: Option<&Value>) -> String {
    if let Some(Value::Array(items)) = value {
        let mut addresses = Vec::new();
        let mut seen = HashSet::new();
        for item in items {
            if let Some(s) = item.as_str() {
                for addr in parse_email_address_list(s) {
                    if seen.insert(addr.clone()) {
                        addresses.push(addr);
                    }
                }
            }
        }
        return addresses.join(", ");
    }

    let text = to_text(value);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let addresses = parse_email_address_list(trimmed);
    if addresses.is_empty() {
        trimmed.to_owned()
    } else {
        addresses.join(", ")
    }
}

/// Parses RFC 5322 address list headers (`"Doe, Jane" <jane@example.com>, bob@example.com`),
/// lowercasing and deduplicating in order (`EmailAddressList.ts`).
fn parse_email_address_list(header: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut angle_depth = 0usize;
    let mut comment_depth = 0usize;

    for ch in header.chars() {
        if in_quotes {
            current.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
            }
            continue;
        }
        if ch == '"' {
            in_quotes = true;
            current.push(ch);
            continue;
        }
        if ch == '(' {
            comment_depth += 1;
        } else if ch == ')' && comment_depth > 0 {
            comment_depth -= 1;
        } else if ch == '<' {
            angle_depth += 1;
        } else if ch == '>' && angle_depth > 0 {
            angle_depth -= 1;
        }
        if (ch == ',' || ch == ';') && angle_depth == 0 && comment_depth == 0 {
            parts.push(std::mem::take(&mut current));
            continue;
        }
        current.push(ch);
    }
    parts.push(current);

    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for part in parts {
        if let Some(addr) = address_of_mailbox(&part) {
            if seen.insert(addr.clone()) {
                result.push(addr);
            }
        }
    }
    result
}

fn address_of_mailbox(mailbox: &str) -> Option<String> {
    let stripped = strip_parenthesized_comments(mailbox);
    let mut text = stripped.trim();
    if text.is_empty() {
        return None;
    }

    if let Some(close) = text.rfind('>') {
        if text[close + 1..].trim().is_empty() {
            if let Some(open) = text[..close].rfind('<') {
                text = text[open + 1..close].trim();
            }
        }
    } else if !text.starts_with('"') {
        if let Some(colon) = text.rfind(':') {
            text = text[colon + 1..].trim();
        }
    }

    let addr = text.to_ascii_lowercase();
    is_bare_email_address(&addr).then_some(addr)
}

fn strip_parenthesized_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut depth = 0usize;
    for ch in input.chars() {
        match ch {
            '(' => {
                if depth == 0 {
                    out.push(' ');
                }
                depth += 1;
            }
            ')' if depth > 0 => {
                depth -= 1;
            }
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn is_bare_email_address(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    let disallowed = |c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '<' | '>' | '(' | ')' | '"' | ',' | ';' | ':' | '[' | ']' | '\\'
            )
    };
    !local.chars().any(disallowed) && !domain.chars().any(disallowed)
}

fn to_headers(value: Option<&Value>) -> Map<String, Value> {
    let Some(val) = value else {
        return Map::new();
    };
    match val {
        Value::Object(map) => normalize_header_map(map),
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Map::new();
            }
            if let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(trimmed) {
                return normalize_header_map(&parsed);
            }
            parse_raw_rfc822_headers(raw)
        }
        _ => Map::new(),
    }
}

fn normalize_header_map(map: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (name, val) in map {
        let key = name.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        out.insert(key, Value::String(to_text(Some(val))));
    }
    out
}

/// Parses raw multi-line RFC 822 email header text (`Key: Value\r\n...`) into a lowercase
/// key-value JSON map, supporting folded continuation lines.
fn parse_raw_rfc822_headers(raw: &str) -> Map<String, Value> {
    let mut out = Map::new();
    let mut current_key: Option<String> = None;
    for line in raw.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            current_key = None;
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(ref key) = current_key {
                let continuation = line.trim();
                if !continuation.is_empty() {
                    if let Some(Value::String(existing)) = out.get_mut(key) {
                        if !existing.is_empty() {
                            existing.push(' ');
                        }
                        existing.push_str(continuation);
                    }
                }
            }
            continue;
        }
        if let Some((name, val)) = line.split_once(':') {
            let key = name.trim().to_ascii_lowercase();
            if !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic() && b != b':') {
                let value = val.trim().to_owned();
                out.insert(key.clone(), Value::String(value));
                current_key = Some(key);
                continue;
            }
        }
        current_key = None;
    }
    out
}

fn to_attachments(value: Option<&Value>) -> Vec<Value> {
    let owned_parsed: Option<Value>;
    let items: &[Value] = match value {
        Some(Value::Array(arr)) => arr.as_slice(),
        Some(Value::String(raw)) => {
            owned_parsed = serde_json::from_str::<Value>(raw).ok();
            match owned_parsed.as_ref().and_then(Value::as_array) {
                Some(arr) => arr.as_slice(),
                None => return Vec::new(),
            }
        }
        _ => return Vec::new(),
    };

    let mut out = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let size = obj
            .get("size")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| {
                        v.as_f64()
                            .filter(|f| f.is_finite() && *f > 0.0)
                            .map(|f| f as u64)
                    })
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
            })
            .unwrap_or(0);
        out.push(json!({
            "filename": to_text(obj.get("filename")),
            "contentType": to_text(obj.get("contentType")),
            "size": size,
        }));
    }
    out
}

fn parse_timestamp(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let raw = value?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(raw) {
        return Some(dt.with_timezone(&Utc));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn normalizes_camel_case_and_raw_headers_and_caps_bodies() {
        let fixed_now = Utc
            .with_ymd_and_hms(2026, 5, 1, 12, 0, 0)
            .single()
            .unwrap_or_else(Utc::now);
        let huge_html = "h".repeat(MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH + 50);
        let raw = json!({
            "from": "\"Doe, Jane\" <Jane@Example.COM>",
            "to": ["Ops <ops@example.com>", "alerts@example.com", "ops@example.com"],
            "cc": ["Team <team@example.com>; lead@example.com"],
            "subject": "Incident #42",
            "body": "Plain text body",
            "htmlBody": huge_html,
            "headers": "Message-ID: <abc@example.com>\r\nX-Custom-Header: first\r\n  second\r\n",
            "attachments": [
                { "filename": "report.pdf", "contentType": "application/pdf", "size": 1024 },
                "not-an-object"
            ],
            "receivedAt": "2026-05-01T10:30:00Z"
        });
        let map = raw.as_object().cloned().unwrap_or_default();
        let norm = normalize_incoming_email_trigger_values_at(&map, fixed_now);

        assert_eq!(norm["from"], json!("jane@example.com"));
        assert_eq!(norm["to"], json!("ops@example.com, alerts@example.com"));
        assert_eq!(norm["cc"], json!("team@example.com, lead@example.com"));
        assert_eq!(norm["subject"], json!("Incident #42"));
        assert_eq!(norm["body"], json!("Plain text body"));
        let html_str = norm["html-body"].as_str().unwrap_or_default();
        assert!(html_str.ends_with(INCOMING_EMAIL_TRIGGER_TRUNCATED_SUFFIX));
        assert_eq!(
            html_str.len(),
            MAX_INCOMING_EMAIL_TRIGGER_BODY_LENGTH + INCOMING_EMAIL_TRIGGER_TRUNCATED_SUFFIX.len()
        );
        // Idempotent second pass does not double-truncate.
        let norm2 = normalize_incoming_email_trigger_values_at(&norm, fixed_now);
        assert_eq!(norm2["html-body"], norm["html-body"]);
        assert_eq!(
            norm["headers"],
            json!({
                "message-id": "<abc@example.com>",
                "x-custom-header": "first second"
            })
        );
        assert_eq!(
            norm["attachments"],
            json!([{ "filename": "report.pdf", "contentType": "application/pdf", "size": 1024 }])
        );
        assert_eq!(norm["received-at"], json!("2026-05-01T10:30:00.000Z"));
        assert!(norm.get("htmlBody").is_none());
        assert!(norm.get("receivedAt").is_none());
    }

    #[test]
    fn redacts_cross_resource_monitor_and_workflow_bearer_keys() {
        let monitor_uuid = "11111111-2222-3333-4444-555555555555";
        let other_wf_uuid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let payload = json!({
            "to": format!("workflow-{other_wf_uuid}@inbound.example.com, MONITOR-{monitor_uuid}@inbound.example.com"),
            "headers": {
                "delivered-to": format!("monitor-{monitor_uuid}@inbound.example.com"),
                "x-note": format!("prefix_workflow-{other_wf_uuid} stays untouched because underscore is a word char")
            },
            "body": format!("Forwarded to workflow-{other_wf_uuid}@inbound.example.com and monitor-{monitor_uuid}")
        });
        let redacted =
            redact_generated_inbound_address_keys(&payload, GENERATED_INBOUND_ADDRESS_PREFIXES);
        let serialized = redacted.to_string();
        assert!(!serialized.contains(monitor_uuid));
        assert_eq!(
            redacted["to"],
            json!(
                "workflow-[REDACTED]@inbound.example.com, MONITOR-[REDACTED]@inbound.example.com"
            )
        );
        assert_eq!(
            redacted["headers"]["delivered-to"],
            json!("monitor-[REDACTED]@inbound.example.com")
        );
        assert!(redacted["headers"]["x-note"]
            .as_str()
            .is_some_and(|s| s.contains(&format!("prefix_workflow-{other_wf_uuid}"))));
        assert_eq!(
            redacted["body"],
            json!("Forwarded to workflow-[REDACTED]@inbound.example.com and monitor-[REDACTED]")
        );
    }
}
