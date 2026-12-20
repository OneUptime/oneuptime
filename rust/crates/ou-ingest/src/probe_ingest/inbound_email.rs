use super::*;

/// Node's refusal of an email addressed to nothing on the inbound domain.
pub const INVALID_INBOUND_EMAIL_RECIPIENT_MESSAGE: &str = "Invalid recipient. The email was not sent to the address of a monitor or a workflow on the inbound email domain.";

/// An address on the inbound domain, and its local part, read as Node's
/// IncomingEmailMonitorAddress.parseRecipient reads it: the address in the
/// first `<...>` that holds no other bracket, else the whole text, in lower
/// case; the local part before its last `@` must be a well-formed custom
/// name, which generated `monitor-<id>` names are, or a workflow's
/// `workflow-<id>`. Node also sorts them into those kinds for the job; that
/// is not ported, the job gets the address and its local part.
pub(super) fn inbound_recipient(text: &str, inbound_domain: &str) -> Option<(String, String)> {
    let bracketed = text.match_indices('<').find_map(|(start, _)| {
        let rest = &text[start + 1..];
        let end = rest.find(['<', '>'])?;
        (end > 0 && rest[end..].starts_with('>')).then(|| &rest[..end])
    });
    let address = bracketed.unwrap_or(text).trim().to_lowercase();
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
    let (from, to, cc, subject, text_body, html_body, raw_headers, envelope_to) =
        if ct.to_ascii_lowercase().contains("multipart/form-data") {
            match parse_multipart_form(ct, &body, 20) {
                Ok(mp) => {
                    let env_to = mp
                        .field("envelope")
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .and_then(|v| v.get("to").and_then(Value::as_array).cloned())
                        .map(|arr| {
                            arr.into_iter()
                                .filter_map(|v| v.as_str().map(ToString::to_string))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    (
                        mp.field("from").unwrap_or("").to_string(),
                        mp.field("to").unwrap_or("").to_string(),
                        mp.field("cc").unwrap_or("").to_string(),
                        mp.field("subject").unwrap_or("").to_string(),
                        mp.field("text").unwrap_or("").to_string(),
                        mp.field("html").unwrap_or("").to_string(),
                        mp.field("headers").unwrap_or("").to_string(),
                        env_to,
                    )
                }
                Err(err) => return json_error(StatusCode::BAD_REQUEST, err.to_string()),
            }
        } else if let Ok(v) = serde_json::from_slice::<Value>(&body) {
            let env_to = v
                .get("envelope")
                .and_then(|e| {
                    e.as_str()
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .or_else(|| Some(e.clone()))
                })
                .and_then(|ev| ev.get("to").and_then(Value::as_array).cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|item| item.as_str().map(ToString::to_string))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            (
                v.get("from")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                v.get("to")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                v.get("cc")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                v.get("subject")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                v.get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                v.get("html")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                v.get("headers")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                env_to,
            )
        } else {
            return json_error(StatusCode::BAD_REQUEST, "Malformed inbound email payload.");
        };

    let inbound_domain = domain.trim().to_lowercase();
    let candidate_addrs: Vec<String> = if !envelope_to.is_empty() {
        envelope_to
    } else {
        to.split(',')
            .chain(cc.split(','))
            .map(ToString::to_string)
            .collect()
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
            "emailFrom": from,
            "emailTo": to,
            "emailSubject": subject,
            "emailBody": text_body,
            "emailBodyHtml": html_body,
            "emailHeaders": raw_headers,
            "emailReceivedAt": received_at,
            "receivedAt": received_at,
        });
        if let Some(obj) = payload.as_object_mut() {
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
