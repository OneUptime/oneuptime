use super::*;

/// Node's refusal of an email addressed to nothing on the inbound domain.
pub const INVALID_INBOUND_EMAIL_RECIPIENT_MESSAGE: &str = "Invalid recipient. The email was not sent to the address of a monitor or a workflow on the inbound email domain.";

/// Extracts the bare lowercased address from `"Display Name <user@example.com>"`,
/// `"<user@example.com>"`, or `"user@example.com"` (matching `SendGridInboundProvider.extractEmailAddress`).
fn extract_email_address(email: &str) -> String {
    let bracketed = email.match_indices('<').find_map(|(start, _)| {
        let rest = &email[start + 1..];
        let end = rest.find(['<', '>'])?;
        (end > 0 && rest[end..].starts_with('>')).then(|| &rest[..end])
    });
    bracketed.unwrap_or(email).trim().to_ascii_lowercase()
}

fn split_mailboxes(header: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut angle_depth: usize = 0;
    let mut comment_depth: usize = 0;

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
        match ch {
            '(' => comment_depth += 1,
            ')' if comment_depth > 0 => comment_depth -= 1,
            '<' => angle_depth += 1,
            '>' if angle_depth > 0 => angle_depth -= 1,
            ',' | ';' if angle_depth == 0 && comment_depth == 0 => {
                parts.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    parts.push(current);
    parts
}

fn strip_parenthesized_comments(input: &str) -> String {
    let mut s = input.to_string();
    loop {
        let mut out = String::with_capacity(s.len());
        let mut changed = false;
        let bytes = s.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'(' {
                let rest = &s[i + 1..];
                if let Some(close) = rest.find(['(', ')']) {
                    if rest.as_bytes()[close] == b')' {
                        out.push(' ');
                        i += close + 2;
                        changed = true;
                        continue;
                    }
                }
            }
            let Some(ch) = s[i..].chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
        }
        s = out;
        if !changed {
            break;
        }
    }
    s
}

fn is_bare_email_address(candidate: &str) -> bool {
    let Some((local, domain)) = candidate.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    let is_disallowed = |c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '@' | '<' | '>' | '(' | ')' | '"' | ',' | ';' | ':' | '[' | ']' | '\\'
            )
    };
    !local.chars().any(is_disallowed) && !domain.chars().any(is_disallowed)
}

fn address_of_mailbox(mailbox: &str) -> Option<String> {
    let cleaned = strip_parenthesized_comments(mailbox);
    let mut text = cleaned.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(without_close) = text.strip_suffix('>') {
        if let Some(open) = without_close.rfind('<') {
            let inner = &without_close[open + 1..];
            if !inner.contains(['<', '>']) {
                text = inner.trim();
            }
        }
    } else if !text.starts_with('"') {
        if let Some(colon) = text.rfind(':') {
            text = text[colon + 1..].trim();
        }
    }
    let address = text.to_ascii_lowercase();
    is_bare_email_address(&address).then_some(address)
}

/// Parses an RFC 5322 address list header (`To`, `Cc`, or envelope recipients) into
/// deduplicated lowercased bare addresses, preserving order (`EmailAddressList.parse`).
fn parse_email_address_list(header: &str) -> Vec<String> {
    let mut addresses = Vec::new();
    for mailbox in split_mailboxes(header) {
        if let Some(addr) = address_of_mailbox(&mailbox) {
            if !addresses.contains(&addr) {
                addresses.push(addr);
            }
        }
    }
    addresses
}

fn merge_email_address_lists(lists: &[&[String]]) -> Vec<String> {
    let mut out = Vec::new();
    for list in lists {
        for addr in *list {
            let norm = addr.trim().to_ascii_lowercase();
            if !norm.is_empty() && !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    out
}

/// Parses SendGrid's `envelope` field (JSON string or JSON object), supporting both
/// string and array forms of `envelope.to` (`SendGridInboundProvider.parseEnvelopeRecipients`).
fn parse_envelope_recipients(raw_envelope: Option<&Value>) -> Vec<String> {
    let owned;
    let env = match raw_envelope {
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(parsed) => {
                owned = parsed;
                &owned
            }
            Err(_) => return Vec::new(),
        },
        Some(other) => other,
        None => return Vec::new(),
    };
    let Some(obj) = env.as_object() else {
        return Vec::new();
    };
    match obj.get("to") {
        Some(Value::String(s)) => parse_email_address_list(s),
        Some(Value::Array(arr)) => {
            let mut merged = Vec::new();
            for item in arr {
                if let Some(s) = item.as_str() {
                    for addr in parse_email_address_list(s) {
                        if !merged.contains(&addr) {
                            merged.push(addr);
                        }
                    }
                }
            }
            merged
        }
        _ => Vec::new(),
    }
}

/// Parses RFC 5322 raw headers string (including folded continuation lines starting with
/// space or tab) into a key-value JSON object (`SendGridInboundProvider.parseHeaders`).
fn parse_rfc5322_headers(raw_headers: &str) -> Option<Map<String, Value>> {
    if raw_headers.is_empty() {
        return None;
    }
    let mut headers: Map<String, Value> = Map::new();
    let mut folding_into: Option<String> = None;

    for line in raw_headers.split('\n') {
        let starts_ws = line.starts_with(' ') || line.starts_with('\t');
        if starts_ws {
            if let Some(ref key) = folding_into {
                let continuation = line.trim();
                if !continuation.is_empty() {
                    let existing = headers
                        .get(key)
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let joined = if existing.is_empty() {
                        continuation.to_string()
                    } else {
                        format!("{existing} {continuation}")
                    };
                    headers.insert(key.clone(), Value::String(joined));
                }
            }
            continue;
        }
        if let Some(colon_idx) = line.find(':') {
            if colon_idx > 0 {
                let key = line[..colon_idx].trim().to_string();
                let value = line[colon_idx + 1..].trim().to_string();
                headers.insert(key.clone(), Value::String(value));
                folding_into = Some(key);
                continue;
            }
        }
        folding_into = None;
    }

    (!headers.is_empty()).then_some(headers)
}

fn parse_i64_value(val: Option<&Value>) -> i64 {
    match val {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn parse_attachments(
    attachments_count: Option<&Value>,
    attachment_info: Option<&Value>,
) -> Option<Vec<Value>> {
    let count = parse_i64_value(attachments_count);
    if count <= 0 {
        return None;
    }
    let owned;
    let info_obj = match attachment_info {
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(parsed) => {
                owned = parsed;
                owned.as_object()?
            }
            Err(_) => return None,
        },
        Some(Value::Object(map)) => map,
        _ => return None,
    };

    let mut out = Vec::new();
    for info_val in info_obj.values() {
        let Some(info) = info_val.as_object() else {
            continue;
        };
        let filename = info
            .get("filename")
            .and_then(|v| match v {
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_else(|| "unknown".to_string());
        let content_type = info
            .get("type")
            .and_then(|v| match v {
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_else(|| "application/octet-stream".to_string());
        let size = parse_i64_value(info.get("content-length"));
        out.push(json!({
            "filename": filename,
            "contentType": content_type,
            "size": size,
        }));
    }
    (!out.is_empty()).then_some(out)
}

/// An address on the inbound domain, and its local part, read as Node's
/// IncomingEmailMonitorAddress.parseRecipient reads it: the address in the
/// first `<...>` that holds no other bracket, else the whole text, in lower
/// case; the local part before its last `@` must be a well-formed custom
/// name, which generated `monitor-<id>` names are, or a workflow's
/// `workflow-<id>`. Node also sorts them into those kinds for the job; that
/// is not ported, the job gets the address and its local part.
pub(super) fn inbound_recipient(text: &str, inbound_domain: &str) -> Option<(String, String)> {
    let address = extract_email_address(text);
    let (local, domain) = address.rsplit_once('@')?;
    let accepted = is_custom_local_part(local) || is_workflow_local_part(local.trim());
    (accepted && domain == inbound_domain).then(|| (address.clone(), local.to_string()))
}

/// Node's isStructurallyValidLocalPart: at most 64 characters of
/// `[a-z0-9._-]`, starting and ending with a letter or digit, no `..`.
pub(super) fn is_custom_local_part(local: &str) -> bool {
    let is_edge = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let bytes = local.as_bytes();
    let is_name_byte = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(b);
    local.len() <= 64
        && is_edge(bytes.first())
        && is_edge(bytes.last())
        && bytes.iter().all(is_name_byte)
        && !local.contains("..")
}

/// Node's IncomingEmailTrigger local part: `workflow-` and a whole UUID.
pub(super) fn is_workflow_local_part(local: &str) -> bool {
    local.strip_prefix("workflow-").is_some_and(|id| {
        let lengths = id.split('-').map(str::len);
        lengths.eq([8, 4, 4, 4, 12]) && id.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit())
    })
}

struct ParsedSendGridFields {
    raw_from: String,
    raw_to: String,
    raw_cc: String,
    subject: String,
    text_body: String,
    html_body: Option<String>,
    parsed_headers: Option<Map<String, Value>>,
    envelope_to: Vec<String>,
    attachments: Option<Vec<Value>>,
}

fn extract_sendgrid_fields(ct: &str, body: &[u8]) -> Result<ParsedSendGridFields, String> {
    if ct.to_ascii_lowercase().contains("multipart/form-data") {
        let mp = parse_multipart_form(ct, body, 20).map_err(|err| err.to_string())?;
        let env_val = mp.field("envelope").map(|s| Value::String(s.to_string()));
        let att_count_val = mp
            .field("attachments")
            .map(|s| Value::String(s.to_string()));
        let att_info_val = mp
            .field("attachment-info")
            .map(|s| Value::String(s.to_string()));
        return Ok(ParsedSendGridFields {
            raw_from: mp.field("from").unwrap_or("").to_string(),
            raw_to: mp.field("to").unwrap_or("").to_string(),
            raw_cc: mp.field("cc").unwrap_or("").to_string(),
            subject: mp.field("subject").unwrap_or("").to_string(),
            text_body: mp.field("text").unwrap_or("").to_string(),
            html_body: mp.field("html").map(ToString::to_string),
            parsed_headers: parse_rfc5322_headers(mp.field("headers").unwrap_or("")),
            envelope_to: parse_envelope_recipients(env_val.as_ref()),
            attachments: parse_attachments(att_count_val.as_ref(), att_info_val.as_ref()),
        });
    }
    let v = serde_json::from_slice::<Value>(body)
        .map_err(|_| "Malformed inbound email payload.".to_string())?;
    let parsed_headers = match v.get("headers") {
        Some(Value::String(s)) => parse_rfc5322_headers(s),
        Some(Value::Object(map)) if !map.is_empty() => Some(map.clone()),
        _ => None,
    };
    Ok(ParsedSendGridFields {
        raw_from: v
            .get("from")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        raw_to: v
            .get("to")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        raw_cc: v
            .get("cc")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        subject: v
            .get("subject")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        text_body: v
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        html_body: v.get("html").and_then(Value::as_str).map(ToString::to_string),
        parsed_headers,
        envelope_to: parse_envelope_recipients(v.get("envelope")),
        attachments: parse_attachments(v.get("attachments"), v.get("attachment-info")),
    })
}

// ============================================================================
// 5. SendGrid Incoming Email (`POST /incoming-email/sendgrid/{secret}`)
// ============================================================================

pub(super) async fn incoming_email_sendgrid(
    State(state): State<ProbeIngestState>,
    Path(path_secret): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let cfg = state.inbound_email.read().clone();
    let Some(domain) = cfg.domain.filter(|d| !d.trim().is_empty()) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Inbound email is not configured. Please set INBOUND_EMAIL_DOMAIN.",
        );
    };
    let Some(webhook_secret) = cfg
        .webhook_secret
        .filter(|s| !is_shipped_secret_value(Some(s)))
    else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Incoming email is not ready: set INBOUND_EMAIL_WEBHOOK_SECRET to a long random value.",
        );
    };
    if !ct_eq_bytes(path_secret.as_bytes(), webhook_secret.as_bytes()) {
        return json_error(
            StatusCode::FORBIDDEN,
            "The webhook URL does not end with this server's INBOUND_EMAIL_WEBHOOK_SECRET.",
        );
    }

    let ct = header_str(&headers, "content-type").unwrap_or("");
    let fields = match extract_sendgrid_fields(ct, &body) {
        Ok(f) => f,
        Err(msg) => return json_error(StatusCode::BAD_REQUEST, msg),
    };

    let email_from = extract_email_address(&fields.raw_from);
    let email_to = extract_email_address(&fields.raw_to);
    let email_to_addresses = parse_email_address_list(&fields.raw_to);
    let email_cc_addresses = parse_email_address_list(&fields.raw_cc);

    let inbound_domain = domain.trim().to_ascii_lowercase();
    let candidate_addrs: Vec<String> = if !fields.envelope_to.is_empty() {
        fields.envelope_to
    } else {
        let header_addrs = merge_email_address_lists(&[&email_to_addresses, &email_cc_addresses]);
        if !header_addrs.is_empty() {
            header_addrs
        } else if !email_to.is_empty() {
            vec![email_to.clone()]
        } else {
            Vec::new()
        }
    };
    let mut matched_recipients: Vec<(String, String)> = Vec::new();
    for addr in &candidate_addrs {
        // Node's parseRecipients keeps each recipient once.
        let recipient = inbound_recipient(addr, &inbound_domain);
        let is_new = |(_, local): &(String, String)| {
            !matched_recipients
                .iter()
                .any(|(_, seen)| seen.trim() == local.trim())
        };
        if let Some(recipient) = recipient.filter(is_new) {
            matched_recipients.push(recipient);
        }
    }

    if matched_recipients.is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            INVALID_INBOUND_EMAIL_RECIPIENT_MESSAGE,
        );
    }

    let received_at = Utc::now().to_rfc3339();
    for (recipient, local) in matched_recipients {
        let mut payload = json!({
            "recipient": recipient,
            "localPart": local,
            "emailFrom": email_from,
            "emailTo": email_to,
            "emailToAddresses": email_to_addresses,
            "emailCcAddresses": email_cc_addresses,
            "emailSubject": fields.subject,
            "emailBody": fields.text_body,
            "emailReceivedAt": received_at,
            "receivedAt": received_at,
        });
        if let Some(obj) = payload.as_object_mut() {
            if let Some(ref html) = fields.html_body {
                obj.insert("emailBodyHtml".to_string(), Value::String(html.clone()));
            }
            if let Some(ref hdrs) = fields.parsed_headers {
                obj.insert("emailHeaders".to_string(), Value::Object(hdrs.clone()));
            }
            if let Some(ref atts) = fields.attachments {
                obj.insert("attachments".to_string(), Value::Array(atts.clone()));
            }
            let trimmed_local = local.trim();
            if let Some(secret_key) = trimmed_local
                .strip_prefix("monitor-")
                .filter(|id| Uuid::parse_str(id).is_ok())
            {
                obj.insert(
                    "secretKey".to_string(),
                    Value::String(secret_key.to_string()),
                );
            } else if let Some(workflow_key) = trimmed_local
                .strip_prefix("workflow-")
                .filter(|id| Uuid::parse_str(id).is_ok())
            {
                obj.insert(
                    "workflowSecretKey".to_string(),
                    Value::String(workflow_key.to_string()),
                );
            } else {
                obj.insert(
                    "customLocalPart".to_string(),
                    Value::String(trimmed_local.to_string()),
                );
            }
        }
        // Align onto QueueName::MonitorIngest with job name `incoming-email-ingest` (#14020).
        let job = ingest_job(extra_ingest_jobs::INCOMING_EMAIL_INGEST, payload);
        if state.job_enqueuer.enqueue(&job).await.is_err() {
            return queue_unavailable_503();
        }
    }

    let mut resp = (
        StatusCode::OK,
        Json(json!({
            "status": "accepted",
            "message": "Email queued for processing",
        })),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sendgrid_parsers_handle_display_names_lists_folded_headers_attachments_and_string_envelope()
    {
        assert_eq!(
            extract_email_address("Alerts Bot <ALERTS@Example.COM>"),
            "alerts@example.com"
        );
        assert_eq!(
            parse_email_address_list(
                "\"Doe, Jane\" <Jane@Example.com>, Ops Team: a@example.com; b@example.com (On-Call); a@example.com"
            ),
            vec![
                "jane@example.com".to_string(),
                "a@example.com".to_string(),
                "b@example.com".to_string(),
            ]
        );
        // String envelope.to (SendGrid single recipient form) & array envelope.to
        assert_eq!(
            parse_envelope_recipients(Some(&json!(
                r#"{"to":"monitor-11111111-1111-4111-8111-111111111111@inbound.example.com","from":"x@y.com"}"#
            ))),
            vec!["monitor-11111111-1111-4111-8111-111111111111@inbound.example.com".to_string()]
        );
        assert_eq!(
            parse_envelope_recipients(Some(&json!({"to": ["A@b.com", "Name <c@d.com>"]}))),
            vec!["a@b.com".to_string(), "c@d.com".to_string()]
        );

        let raw_hdrs = "Received: from mx1.example.com\r\n\tby mx2.example.com at 10:00:00\r\nReferences: <a@b>\r\n <c@d>\r\nX-Alert-Severity: P1\r\n";
        let hdrs = parse_rfc5322_headers(raw_hdrs);
        let expected = json!({
            "Received": "from mx1.example.com by mx2.example.com at 10:00:00",
            "References": "<a@b> <c@d>",
            "X-Alert-Severity": "P1"
        });
        assert_eq!(hdrs.map(Value::Object), Some(expected));

        let att_info = json!(r#"{"attachment1":{"filename":"report.pdf","type":"application/pdf","content-length":"2048"}}"#);
        let atts = parse_attachments(Some(&json!("1")), Some(&att_info));
        assert_eq!(
            atts,
            Some(vec![json!({
                "filename": "report.pdf",
                "contentType": "application/pdf",
                "size": 2048
            })])
        );
        assert_eq!(parse_attachments(Some(&json!("0")), Some(&att_info)), None);
    }
}
