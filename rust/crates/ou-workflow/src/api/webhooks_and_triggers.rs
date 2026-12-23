//! Public webhook triggers (with 5 verification handshakes), Huntress webhooks, incoming email, and model triggers.

use super::*;

// ============================================================================
// 4. GET|POST|OPTIONS /workflow/trigger/{secretkey} [Public, 50 MiB, 5 Handshakes]
// ============================================================================

/// Recognized verification handshake response (`WebhookVerification.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookHandshakeAnswer {
    /// JSON response body (Event Grid, Slack, Okta).
    Json(Value),
    /// Plain text response body (Microsoft Graph).
    Text(String),
    /// Empty body with CloudEvents response headers (`OPTIONS`).
    CloudEvents {
        /// Echoed validated origin hostname.
        allowed_origin: String,
    },
}

/// Recognizes all 5 webhook verification handshakes (Azure Event Grid, Slack,
/// Microsoft Graph, Okta, and CloudEvents `OPTIONS`) with strict token/hostname validation,
/// as Node's `WebhookVerification.recognize` does: `query` is the request's query as
/// [`express_query`] reads it, and `body` its body as the parsers left it.
pub fn recognize_webhook_handshake(
    method: &Method,
    headers: &HeaderMap,
    query: &Map<String, Value>,
    body: &Value,
) -> Option<WebhookHandshakeAnswer> {
    match *method {
        Method::POST => event_grid_validation(headers, body)
            .or_else(|| slack_url_verification(body))
            .or_else(|| graph_validation(query, body)),
        Method::GET => {
            // 4. Okta event hook verification
            let challenge = node_header_text(headers, "x-okta-verification-challenge")?;
            is_opaque_verification_token(&challenge)
                .then(|| WebhookHandshakeAnswer::Json(json!({ "verification": challenge })))
        }
        Method::OPTIONS => {
            // 5. CloudEvents webhook abuse protection (must NOT be a CORS preflight)
            let preflight = node_header_text(headers, "access-control-request-method").is_some();
            let origin =
                node_header_text(headers, "webhook-request-origin").filter(|_| !preflight)?;
            is_valid_hostname(&origin).then_some(WebhookHandshakeAnswer::CloudEvents {
                allowed_origin: origin,
            })
        }
        _ => None,
    }
}

/// Azure Event Grid's SubscriptionValidation (the first handshake): one event, carrying its
/// validation code.
pub(super) fn event_grid_validation(
    headers: &HeaderMap,
    body: &Value,
) -> Option<WebhookHandshakeAnswer> {
    let kind = node_header_text(headers, "aeg-event-type")?;
    let [event] = body.as_array()?.as_slice() else {
        return None;
    };
    let is_validation = kind == "SubscriptionValidation"
        && event.get("eventType").and_then(Value::as_str)
            == Some("Microsoft.EventGrid.SubscriptionValidationEvent");
    let code = event
        .get("data")?
        .get("validationCode")?
        .as_str()
        .filter(|_| is_validation)?;
    is_opaque_verification_token(code)
        .then(|| WebhookHandshakeAnswer::Json(json!({ "validationResponse": code })))
}

/// The Slack Events API's url_verification (the second handshake).
pub(super) fn slack_url_verification(body: &Value) -> Option<WebhookHandshakeAnswer> {
    let challenge = body.get("challenge")?.as_str()?;
    let is_verification = body.get("type").and_then(Value::as_str) == Some("url_verification");
    (is_verification && is_opaque_verification_token(challenge))
        .then(|| WebhookHandshakeAnswer::Json(json!({ "challenge": challenge })))
}

/// Microsoft Graph's `?validationToken=...` (the third handshake), with a body the parsers
/// left empty. One value: a repeated parameter is read as a list, and is no token.
pub(super) fn graph_validation(
    query: &Map<String, Value>,
    body: &Value,
) -> Option<WebhookHandshakeAnswer> {
    let token = query.get("validationToken")?.as_str()?;
    (is_empty_parsed_body(body) && is_text_verification_token(token))
        .then(|| WebhookHandshakeAnswer::Text(token.to_string()))
}

pub(super) fn is_opaque_verification_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_VERIFICATION_TOKEN_LENGTH
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
        })
}

pub(super) fn is_text_verification_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_VERIFICATION_TOKEN_LENGTH
        && s.trim() == s
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b' ' | b'.'
                        | b'_'
                        | b'~'
                        | b'+'
                        | b'/'
                        | b'='
                        | b':'
                        | b';'
                        | b','
                        | b'('
                        | b')'
                        | b'@'
                        | b'!'
                        | b'?'
                        | b'#'
                        | b'*'
                        | b'$'
                        | b'%'
                        | b'['
                        | b']'
                        | b'{'
                        | b'}'
                        | b'|'
                        | b'^'
                        | b'-'
                )
        })
}

pub(super) fn is_valid_hostname(s: &str) -> bool {
    if s.is_empty() || s.len() > MAX_VERIFICATION_ORIGIN_LENGTH {
        return false;
    }
    s.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

/// Whether a parsed body has nothing in it, as Node's `WebhookVerification.isEmpty` asks:
/// none, empty text, or an object without a field.
pub(super) fn is_empty_parsed_body(body: &Value) -> bool {
    match body {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

/// qs's `arrayLimit`: a name repeated more often is an object of its values by index.
pub(super) const QS_ARRAY_LIMIT: usize = 20;

/// qs's `parameterLimit`: the parameters past it are not read.
pub(super) const QS_PARAMETER_LIMIT: usize = 1000;

/// A request's query as Express 4's `req.query` holds it, which qs parses (qs 6.17,
/// `allowPrototypes: true`): a repeated name is the list of its values, or past
/// [`QS_ARRAY_LIMIT`] an object of them by index; a name with no `=` is `""`; `+` is a
/// space; a part that is no percent-encoded UTF-8 is kept as it came; and the parts past
/// [`QS_PARAMETER_LIMIT`] are not read.
///
/// Not ported: qs's bracket syntax (`a[b]=c`, `a[]=1`), which nests values in objects
/// and lists. Such a name is kept as it is written.
pub(super) fn express_query(raw: Option<&str>) -> Map<String, Value> {
    qs_parse(raw.unwrap_or_default(), QS_ARRAY_LIMIT)
}

/// qs's `parse` of `text` (see [`express_query`]) with the `arrayLimit` its caller sets.
pub(super) fn qs_parse(text: &str, array_limit: usize) -> Map<String, Value> {
    let mut query = Map::new();
    for part in text.split('&').take(QS_PARAMETER_LIMIT) {
        // qs splits at the first "]=" when there is one, else at the first "=".
        let split_at = part.find("]=").map(|at| at + 1).or_else(|| part.find('='));
        let (name, value) = match split_at {
            Some(at) => (qs_decode(&part[..at]), qs_decode(&part[at + 1..])),
            None => (qs_decode(part), String::new()),
        };
        if name.is_empty() || name == "__proto__" {
            continue;
        }
        let combined = match query.remove(&name) {
            None => Value::String(value),
            Some(Value::Object(mut by_index)) => {
                by_index.insert(by_index.len().to_string(), Value::String(value));
                Value::Object(by_index)
            }
            Some(Value::Array(mut values)) => {
                values.push(Value::String(value));
                if values.len() > array_limit {
                    let by_index = values
                        .into_iter()
                        .enumerate()
                        .map(|(index, value)| (index.to_string(), value));
                    Value::Object(by_index.collect())
                } else {
                    Value::Array(values)
                }
            }
            Some(first) => Value::Array(vec![first, Value::String(value)]),
        };
        query.insert(name, combined);
    }
    query
}

/// qs's decoder: `+` as a space, then `decodeURIComponent`, or the text as it was when
/// that throws.
pub(super) fn qs_decode(text: &str) -> String {
    let spaced = text.replace('+', " ");
    decode_uri_component(&spaced).unwrap_or(spaced)
}

/// `decodeURIComponent`: nothing when it throws - a `%` not followed by two hex digits,
/// or escapes that are no UTF-8.
pub(super) fn decode_uri_component(text: &str) -> Option<String> {
    let raw = text.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut at = 0;
    while at < raw.len() {
        if raw[at] != b'%' {
            bytes.push(raw[at]);
            at += 1;
            continue;
        }
        let hex = std::str::from_utf8(raw.get(at + 1..at + 3)?).ok()?;
        bytes.push(u8::from_str_radix(hex, 16).ok()?);
        at += 3;
    }
    String::from_utf8(bytes).ok()
}

/// StartServer's answer to JSON that does not parse, or whose top level is no object or
/// list (`REQUEST_BODY_REFUSAL_MESSAGES.invalidJson`, Server/Utils/RequestBodyRefusal.ts).
pub(super) const INVALID_JSON_BODY_MESSAGE: &str = "The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again.";

/// StartServer's answer to a form with more fields than its parser reads
/// (`REQUEST_BODY_REFUSAL_MESSAGES.tooManyFields`).
pub(super) const TOO_MANY_FORM_FIELDS_MESSAGE: &str = "The form sent has more fields than OneUptime reads in one request, so this did not finish. Send fewer fields at once, or send the body as JSON.";

/// A body a parser refused, answered as StartServer's error handler answers one: its
/// status and `{ "error": <sentence> }`.
pub(super) fn body_refusal(status: StatusCode, sentence: &str) -> Response {
    (status, Json(json!({ "error": sentence }))).into_response()
}

/// The request's media type: its `Content-Type` without parameters, lower-cased.
pub(super) fn media_type(headers: &HeaderMap) -> String {
    let content_type = node_header_text(headers, "content-type").unwrap_or_default();
    let media_type = content_type.split(';').next().unwrap_or_default();
    media_type.trim().to_ascii_lowercase()
}

/// A request body as Node's parsers leave `req.body`: body-parser's strict JSON for
/// `application/json`, its qs-parsed object for a form, and `{}` for any other type - or,
/// where `reads_text` (the Webhook trigger's `WebhookRequestBody`), the JSON or else the
/// text of a `text/plain` or `application/*+json` body.
///
/// Not ported: body-parser's charsets other than UTF-8 (read here as UTF-8), and the
/// JSON value counts of `RequestBodyJson`, past which Node refuses JSON or keeps it as text.
pub(super) fn parse_request_body(
    headers: &HeaderMap,
    raw: &[u8],
    reads_text: bool,
) -> Result<Value, Response> {
    let media_type = media_type(headers);
    let text = String::from_utf8_lossy(raw);
    if media_type == "application/json" {
        return strict_json_body(&text);
    }
    if media_type == "application/x-www-form-urlencoded" {
        return form_body(&text);
    }
    let is_text = media_type == "text/plain"
        || (media_type.starts_with("application/") && media_type.ends_with("+json"));
    if reads_text && is_text {
        return Ok(webhook_text_body(&text));
    }
    Ok(json!({}))
}

/// body-parser's JSON in its strict mode: an empty body is `{}`, and anything but an
/// object or a list at the top level is refused, as JSON that does not parse is.
pub(super) fn strict_json_body(text: &str) -> Result<Value, Response> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str::<Value>(text) {
        Ok(value) if value.is_object() || value.is_array() => Ok(value),
        _ => Err(body_refusal(
            StatusCode::BAD_REQUEST,
            INVALID_JSON_BODY_MESSAGE,
        )),
    }
}

/// body-parser 1.20's extended form parser: refused past [`QS_PARAMETER_LIMIT`]
/// parameters, and otherwise qs with an `arrayLimit` of the parameter count (at least
/// 100), which no repeated name passes.
pub(super) fn form_body(text: &str) -> Result<Value, Response> {
    let parameters = text.matches('&').count() + 1;
    if parameters > QS_PARAMETER_LIMIT {
        return Err(body_refusal(
            StatusCode::PAYLOAD_TOO_LARGE,
            TOO_MANY_FORM_FIELDS_MESSAGE,
        ));
    }
    Ok(Value::Object(qs_parse(text, parameters.max(100))))
}

/// `WebhookRequestBody.fromText`: the text without its byte order mark, `{}` when blank,
/// and the JSON it holds when that is an object or a list (how Amazon SNS posts JSON as
/// text/plain), else the text as it is.
pub(super) fn webhook_text_body(text: &str) -> Value {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if crate::js::js_trim(text).is_empty() {
        return json!({});
    }
    match serde_json::from_str::<Value>(text) {
        Ok(value) if value.is_object() || value.is_array() => value,
        _ => Value::String(text.to_string()),
    }
}

pub(super) async fn handle_public_webhook_trigger(
    State(state): State<Arc<WorkflowState>>,
    Path(secretkey): Path<String>,
    method: Method,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
    raw_body: Bytes,
) -> Response {
    // The route never matches an empty key, and a key of spaces is looked up as
    // Node's `!secretKey` check lets it be: no workflow has it.
    let wf = match state.store.find_workflow_by_webhook_key(&secretkey).await {
        Ok(Some(w)) => w,
        Ok(None) => {
            return json_err(
                StatusCode::BAD_REQUEST,
                "Workflow not found for the provided secret key.",
            );
        }
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };

    // Refuse signed-webhook triggers (such as Huntress) on the unsigned webhook route!
    if wf
        .trigger_id
        .as_deref()
        .is_some_and(|tid| SIGNED_WEBHOOK_TRIGGER_IDS.contains(&tid))
    {
        return json_err(StatusCode::BAD_REQUEST, SIGNED_WEBHOOK_WORKFLOW_MESSAGE);
    }

    let parsed_body = match parse_request_body(&headers, &raw_body, true) {
        Ok(body) => body,
        Err(refusal) => return refusal,
    };

    let query = express_query(raw_query.as_deref());
    if let Some(handshake) = recognize_webhook_handshake(&method, &headers, &query, &parsed_body) {
        if wf.is_archived {
            return json_err(
                StatusCode::BAD_REQUEST,
                WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE,
            );
        }
        if !wf.is_enabled {
            return json_err(StatusCode::BAD_REQUEST, WORKFLOW_TURNED_OFF_MESSAGE);
        }
        return build_handshake_response(handshake);
    }

    // Plain OPTIONS that is not CloudEvents validation starts nothing.
    if method == Method::OPTIONS {
        return StatusCode::OK.into_response();
    }

    if wf.is_archived {
        return json_err(
            StatusCode::BAD_REQUEST,
            WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE,
        );
    }
    if !wf.is_enabled {
        return json_err(StatusCode::BAD_REQUEST, WORKFLOW_TURNED_OFF_MESSAGE);
    }

    // CRITICAL SECURITY INVARIANT: strip cluster-key headers before passing into workflow data!
    let safe_headers = strip_cluster_key_headers(&headers);
    let return_values = json!({
        "request-headers": safe_headers,
        "request-params": query,
        "request-body": parsed_body
    });

    if let Err(e) = crate::engine::enqueue_workflow_run(
        state.store.as_ref(),
        state.queue.as_ref(),
        ExecuteWorkflowRequest {
            workflow_id: wf.id,
            workflow_log_id: None,
            data: return_values,
            is_test_run: false,
            is_dry_run: false,
            call_chain: Vec::new(),
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
        },
        None,
    )
    .await
    {
        return error_answer(e);
    }

    (StatusCode::OK, Json(json!({ "status": "Scheduled" }))).into_response()
}

pub(super) fn build_handshake_response(answer: WebhookHandshakeAnswer) -> Response {
    let mut resp = match answer {
        WebhookHandshakeAnswer::Json(v) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            v.to_string(),
        )
            .into_response(),
        WebhookHandshakeAnswer::Text(t) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            t,
        )
            .into_response(),
        WebhookHandshakeAnswer::CloudEvents { allowed_origin } => {
            let mut r = StatusCode::OK.into_response();
            let origin = HeaderValue::from_str(&allowed_origin).ok();
            r.headers_mut().extend(
                origin.map(|origin| (HeaderName::from_static("webhook-allowed-origin"), origin)),
            );
            r.headers_mut()
                .insert("webhook-allowed-rate", HeaderValue::from_static("*"));
            r.headers_mut().insert(
                header::ALLOW,
                HeaderValue::from_static("GET, POST, OPTIONS"),
            );
            r
        }
    };
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp
}

// ============================================================================
// 5. POST /workflow/huntress-webhook/{secretkey} & /api/huntress/webhook/{secretkey}
// ============================================================================

/// Node's answer when no Huntress workflow has the address (`HUNTRESS_NO_WORKFLOW_MESSAGE`).
pub(super) const HUNTRESS_NO_WORKFLOW_MESSAGE: &str = "No Huntress workflow has this address.";

/// `HUNTRESS_NO_SIGNING_SECRET_MESSAGE` (Server/Utils/Huntress/HuntressWebhookHandler.ts).
pub(super) const HUNTRESS_NO_SIGNING_SECRET_MESSAGE: &str = "A request arrived but was refused, because no signing secret is saved for this workflow yet. In Huntress, open the endpoint's menu (\u{22ef}), choose View Signing Secret, and save it in the workflow's Huntress trigger. Huntress sends the refused request again.";

/// `HUNTRESS_WORKFLOW_OFF_MESSAGE`.
pub(super) const HUNTRESS_WORKFLOW_OFF_MESSAGE: &str = "A request arrived while this workflow is off, so it started nothing. Turn the workflow on: Huntress sends the request again.";

/// `HUNTRESS_NO_BODY_MESSAGE`.
pub(super) const HUNTRESS_NO_BODY_MESSAGE: &str =
    "The request has no JSON body. Huntress sends every event as JSON.";

/// `HUNTRESS_BODY_TOO_LARGE_MESSAGE`.
pub(super) const HUNTRESS_BODY_TOO_LARGE_MESSAGE: &str =
    "The request body is larger than any Huntress event, so it was refused.";

/// `HUNTRESS_INVALID_JSON_MESSAGE`.
pub(super) const HUNTRESS_INVALID_JSON_MESSAGE: &str = "The request body is not valid JSON.";

/// `HUNTRESS_NOT_AN_INCIDENT_REPORT_MESSAGE`.
pub(super) const HUNTRESS_NOT_AN_INCIDENT_REPORT_MESSAGE: &str =
    "Received. Only incident report events start this workflow, so this event changes nothing.";

/// `HUNTRESS_ORGANIZATION_NOT_WATCHED_MESSAGE`.
pub(super) const HUNTRESS_ORGANIZATION_NOT_WATCHED_MESSAGE: &str = "Received. The report's organization is not in this workflow's Only These Organizations, so it started nothing.";

/// `HUNTRESS_DUPLICATE_MESSAGE`.
pub(super) const HUNTRESS_DUPLICATE_MESSAGE: &str =
    "Received before. This event already started the workflow, so it starts nothing more.";

/// `getHuntressUnavailableMessage()`: why an event is refused while the deliveries
/// already seen cannot be checked. Node says it in the installation's own name when it
/// goes by another; this API says OneUptime, as all its sentences do.
pub(super) const HUNTRESS_UNAVAILABLE_MESSAGE: &str =
    "OneUptime cannot take Huntress events right now. Huntress sends this one again.";

/// Where a delivery that started a run is remembered, under its workflow and its id
/// (`HUNTRESS_DELIVERY_CACHE_NAMESPACE`): `<namespace>-<workflow id>:<svix-id>`, the key
/// Node's GlobalCache keeps it under.
pub(super) const HUNTRESS_DELIVERY_CACHE_NAMESPACE: &str = "huntress-workflow-delivery";

/// How long a delivery is remembered (`HUNTRESS_DELIVERY_REMEMBERED_FOR_SECONDS`): longer
/// than Svix sends one again, and than Huntress keeps one to send by hand.
pub(super) const HUNTRESS_DELIVERY_REMEMBERED_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// `HUNTRESS_NOT_STARTED_MESSAGE`: a run that could not be queued for a reason Node does
/// not put in words.
pub(super) const HUNTRESS_NOT_STARTED_MESSAGE: &str =
    "The workflow could not be started. Huntress sends the event again.";

/// The longest secret key Node looks a Huntress workflow up by (`MAX_KEY_LENGTH`).
pub(super) const HUNTRESS_MAX_KEY_LENGTH: usize = 500;

/// Node's `HuntressWebhookHandler.handle`, for both Huntress addresses: the verified event
/// read as Node reads it, an event that is no incident report, or one from an
/// organization the trigger leaves out, answered without a run, and each delivery
/// remembered in the shared store so that one sent again starts nothing more.
/// Each request's outcome is recorded on the workflow (`lastWebhookRequestAt`,
/// `lastWebhookError`, `lastWebhookErrorAt`, throttled per 60s for repeated errors),
/// and a blocked project is refused with HTTP 403.
pub(super) async fn handle_huntress_webhook(
    State(state): State<Arc<WorkflowState>>,
    Path(secretkey): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    // Node's raw body is what StartServer's JSON parser keeps, and only that parser keeps
    // one: it refuses JSON that does not parse before the handler runs.
    let raw_text = String::from_utf8_lossy(&raw_body);
    let raw_text = if media_type(&headers) == "application/json" {
        if let Err(refusal) = strict_json_body(&raw_text) {
            return refusal;
        }
        raw_text
    } else {
        Default::default()
    };

    let secret_key = crate::js::js_trim(&secretkey);
    if secret_key.is_empty() || crate::js::utf16_len(secret_key) > HUNTRESS_MAX_KEY_LENGTH {
        return json_err(StatusCode::NOT_FOUND, HUNTRESS_NO_WORKFLOW_MESSAGE);
    }
    let wf = match state.store.find_workflow_by_webhook_key(secret_key).await {
        Ok(Some(w))
            if !w.is_archived && w.trigger_id.as_deref() == Some("huntress-incident-report") =>
        {
            w
        }
        Ok(_) => return json_err(StatusCode::NOT_FOUND, HUNTRESS_NO_WORKFLOW_MESSAGE),
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };

    let now = Utc::now();

    let Some(signing_secret) = wf
        .webhook_signing_secret
        .as_deref()
        .filter(|s| !s.is_empty())
    else {
        record_huntress_error(&state, &wf.id, HUNTRESS_NO_SIGNING_SECRET_MESSAGE, now).await;
        return json_err(StatusCode::UNAUTHORIZED, HUNTRESS_NO_SIGNING_SECRET_MESSAGE);
    };

    if raw_text.is_empty() {
        record_huntress_error(&state, &wf.id, HUNTRESS_NO_BODY_MESSAGE, now).await;
        return json_err(StatusCode::BAD_REQUEST, HUNTRESS_NO_BODY_MESSAGE);
    }
    if crate::js::utf16_len(&raw_text) > HUNTRESS_MAX_BODY_BYTES {
        record_huntress_error(&state, &wf.id, HUNTRESS_BODY_TOO_LARGE_MESSAGE, now).await;
        return json_err(
            StatusCode::PAYLOAD_TOO_LARGE,
            HUNTRESS_BODY_TOO_LARGE_MESSAGE,
        );
    }

    // The signature is checked over the raw body, before it is parsed.
    let message_id =
        match verify_huntress_signature(signing_secret, &headers, &raw_text, now.timestamp()) {
            Ok(message_id) => message_id,
            Err(sentence) => {
                record_huntress_error(&state, &wf.id, sentence, now).await;
                return json_err(StatusCode::UNAUTHORIZED, sentence);
            }
        };

    // `JSON.parse(rawBody)`, which refuses the byte order mark the parser before it read past.
    let Ok(body) = serde_json::from_str::<Value>(&raw_text) else {
        record_huntress_error(&state, &wf.id, HUNTRESS_INVALID_JSON_MESSAGE, now).await;
        return json_err(StatusCode::BAD_REQUEST, HUNTRESS_INVALID_JSON_MESSAGE);
    };
    let report = match crate::huntress::parse_webhook(&body) {
        ParsedWebhook::IncidentReport(report) => report,
        ParsedWebhook::Invalid(reason) => {
            record_huntress_error(&state, &wf.id, &reason, now).await;
            return json_err(StatusCode::BAD_REQUEST, &reason);
        }
        ParsedWebhook::NotAnIncidentReport(event_type) => {
            record_huntress_accepted(&state, &wf.id, now).await;
            return huntress_answer(json!({
                "received": true,
                "eventType": event_type,
                "message": HUNTRESS_NOT_AN_INCIDENT_REPORT_MESSAGE,
            }));
        }
    };
    let event = report.trigger_event();
    if !report.is_watched_by(wf.trigger_arguments.get("organizations")) {
        record_huntress_accepted(&state, &wf.id, now).await;
        return huntress_answer(json!({
            "received": true,
            "event": event,
            "reportId": report.report_id,
            "skipped": true,
            "message": HUNTRESS_ORGANIZATION_NOT_WATCHED_MESSAGE,
        }));
    }

    // Off pauses the trigger: Huntress sends the event again, and it gets through once
    // the workflow is on. Checked after the signature, so a request that is not
    // Huntress's learns nothing about the workflow.
    if !wf.is_enabled {
        record_huntress_error(&state, &wf.id, HUNTRESS_WORKFLOW_OFF_MESSAGE, now).await;
        return json_err(
            StatusCode::SERVICE_UNAVAILABLE,
            HUNTRESS_WORKFLOW_OFF_MESSAGE,
        );
    }

    // Each delivery starts the workflow once, on whichever replica it reaches: Svix sends
    // again what was not answered in time, and Huntress can resend an event by hand.
    let delivery_key = format!("{HUNTRESS_DELIVERY_CACHE_NAMESPACE}-{}:{message_id}", wf.id);
    let delivery = match state
        .huntress_deliveries
        .acquire(&delivery_key, HUNTRESS_DELIVERY_REMEMBERED_FOR)
        .await
    {
        Ok(Some(delivery)) => delivery,
        Ok(None) => {
            record_huntress_accepted(&state, &wf.id, now).await;
            return huntress_answer(json!({
                "received": true,
                "event": event,
                "reportId": report.report_id,
                "duplicate": true,
                "message": HUNTRESS_DUPLICATE_MESSAGE,
            }));
        }
        Err(error) => {
            tracing::error!(workflow_id = %wf.id, %message_id, %error, "Could not check whether a Huntress delivery already started its workflow");
            return json_err(
                StatusCode::SERVICE_UNAVAILABLE,
                HUNTRESS_UNAVAILABLE_MESSAGE,
            );
        }
    };

    // Blocked project: refuse with 403 and forget delivery, without writing webhook error
    // (matches Node's `HuntressWebhookHandler.handle` catching `ProjectBlockedException`).
    let is_blocked = match state.store.is_project_blocked(&wf.project_id).await {
        Ok(true) => true,
        Ok(false) => match &state.auth_resolver {
            Some(resolver) => matches!(
                resolver.get_project(&wf.project_id).await,
                Ok(Some(project)) if project.is_blocked
            ),
            None => false,
        },
        Err(_) => false,
    };
    if is_blocked {
        if let Err(error) = state.huntress_deliveries.release(&delivery).await {
            tracing::error!(%error, "Could not forget a Huntress delivery for a blocked project");
        }
        return json_err(
            StatusCode::FORBIDDEN,
            crate::run_queue::PROJECT_BLOCKED_MESSAGE,
        );
    }

    let received_at = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    if let Err(e) = crate::engine::enqueue_workflow_run(
        state.store.as_ref(),
        state.queue.as_ref(),
        ExecuteWorkflowRequest {
            workflow_id: wf.id.clone(),
            workflow_log_id: None,
            data: report.delivery_values(&received_at),
            is_test_run: false,
            is_dry_run: false,
            call_chain: Vec::new(),
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
        },
        None,
    )
    .await
    {
        // Not started: the delivery Huntress sends again must start it (forgetDelivery).
        if let Err(error) = state.huntress_deliveries.release(&delivery).await {
            tracing::error!(%error, "Could not forget a Huntress delivery that started nothing");
        }
        if let WorkflowError::ProjectBlocked(sentence) = e {
            return json_err(StatusCode::FORBIDDEN, &sentence);
        }
        let sentence = match e {
            WorkflowError::BadData(sentence) => sentence,
            _ => HUNTRESS_NOT_STARTED_MESSAGE.to_string(),
        };
        record_huntress_error(&state, &wf.id, &sentence, now).await;
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, &sentence);
    }

    record_huntress_accepted(&state, &wf.id, now).await;

    huntress_answer(json!({
        "received": true,
        "event": event,
        "reportId": report.report_id,
        "status": "Scheduled",
    }))
}

pub(super) async fn record_huntress_accepted(
    state: &WorkflowState,
    workflow_id: &str,
    now: DateTime<Utc>,
) {
    if let Err(error) = state.store.record_webhook_accepted(workflow_id, now).await {
        tracing::error!(%workflow_id, %error, "HuntressWebhookHandler: could not record lastWebhookRequestAt");
    }
}

pub(super) async fn record_huntress_error(
    state: &WorkflowState,
    workflow_id: &str,
    message: &str,
    now: DateTime<Utc>,
) {
    if let Err(error) = state
        .store
        .record_webhook_error(workflow_id, message, now)
        .await
    {
        tracing::error!(%workflow_id, %error, "HuntressWebhookHandler: could not record lastWebhookError");
    }
}

/// A Huntress request that was handled: answered 200, so Svix does not send it again.
pub(super) fn huntress_answer(body: Value) -> Response {
    (StatusCode::OK, Json(body)).into_response()
}

/// How far from now a Standard Webhooks signature may be dated
/// (`STANDARD_WEBHOOK_TOLERANCE_IN_SECONDS`).
pub(super) const STANDARD_WEBHOOK_TOLERANCE_SECS: i64 = 5 * 60;

/// The longest signature header Node reads (`MAX_HEADER_LENGTH`).
pub(super) const STANDARD_WEBHOOK_MAX_HEADER_LENGTH: usize = 4096;

/// Node's `StandardWebhookSignature.verify` of a Huntress request
/// (Server/Utils/Webhook/StandardWebhookSignature.ts): the id of the message it verified,
/// or the sentence that says why it is refused. Standard Webhooks only: a request signed
/// any other way - with no id and no timestamp, which could be replayed for ever - is a
/// request with no signature.
pub(super) fn verify_huntress_signature(
    secret: &str,
    headers: &HeaderMap,
    body: &str,
    now_secs: i64,
) -> Result<String, &'static str> {
    let id = standard_webhook_header(headers, ["svix-id", "webhook-id"]);
    let timestamp = standard_webhook_header(headers, ["svix-timestamp", "webhook-timestamp"]);
    let signature = standard_webhook_header(headers, ["svix-signature", "webhook-signature"]);
    let (Some(id), Some(timestamp), Some(signature)) = (id, timestamp, signature) else {
        return Err("The request has no webhook signature. Its svix-id, svix-timestamp and svix-signature headers are missing.");
    };
    // TIMESTAMP_PATTERN: /^[0-9]{1,15}$/, which any i64 holds.
    if timestamp.len() > 15 || !timestamp.bytes().all(|b| b.is_ascii_digit()) {
        return Err("The request's signature timestamp is not a number of seconds.");
    }
    let signed_at: i64 = timestamp.parse().unwrap_or_default();
    if (now_secs - signed_at).abs() > STANDARD_WEBHOOK_TOLERANCE_SECS {
        return Err("The request was signed more than five minutes from now. Check that this server's clock is right; a replayed request is refused this way too.");
    }
    let Some(key) = decode_standard_webhook_secret(secret) else {
        return Err("The saved signing secret is not a valid webhook secret.");
    };
    let expected = {
        use base64::Engine as _;
        let message = format!("{id}.{timestamp}.{body}");
        base64::engine::general_purpose::STANDARD.encode(hmac_sha256(&key, message.as_bytes()))
    };
    for part in signature.split(' ') {
        if let Some(("v1", presented)) = part.split_once(',') {
            if presented.len() == expected.len()
                && bool::from(presented.as_bytes().ct_eq(expected.as_bytes()))
            {
                return Ok(id);
            }
        }
    }
    Err("The request's signature does not match the signing secret. Copy the endpoint's signing secret from Huntress again.")
}

/// Node's `readHeader`: the first of `names` the request sent, trimmed, that is not empty
/// and not longer than [`STANDARD_WEBHOOK_MAX_HEADER_LENGTH`].
pub(super) fn standard_webhook_header(headers: &HeaderMap, names: [&str; 2]) -> Option<String> {
    names.iter().find_map(|name| {
        node_header_text(headers, name).filter(|text| {
            !text.is_empty() && crate::js::utf16_len(text) <= STANDARD_WEBHOOK_MAX_HEADER_LENGTH
        })
    })
}

/// Node's `StandardWebhookSignature.decodeSecret`: the secret without its `whsec_`
/// prefix, matching `/^[A-Za-z0-9+/]+={0,2}$/` within 1,024 characters, read as
/// `Buffer.from(text, "base64")` reads it (padding optional, spare bits dropped), and
/// 16 to 512 bytes long.
pub(super) fn decode_standard_webhook_secret(secret: &str) -> Option<Vec<u8>> {
    let trimmed = crate::js::js_trim(secret);
    let encoded = trimmed.strip_prefix("whsec_").unwrap_or(trimmed);
    let digits = encoded.trim_end_matches('=');
    let is_base64 = !digits.is_empty()
        && encoded.len() - digits.len() <= 2
        && encoded.len() <= 1024
        && digits
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
    if !is_base64 {
        return None;
    }
    let mut key = Vec::with_capacity(digits.len() * 3 / 4);
    let (mut bits, mut bit_count) = (0u32, 0u32);
    for digit in digits.bytes() {
        let sextet = match digit {
            b'A'..=b'Z' => digit - b'A',
            b'a'..=b'z' => digit - b'a' + 26,
            b'0'..=b'9' => digit - b'0' + 52,
            b'+' => 62,
            _ => 63,
        };
        bits = (bits << 6) | u32::from(sextet);
        bit_count += 6;
        if bit_count >= 8 {
            bit_count -= 8;
            key.push((bits >> bit_count) as u8);
            bits &= (1 << bit_count) - 1;
        }
    }
    (16..=512).contains(&key.len()).then_some(key)
}

/// HMAC-SHA256 of `message` under `key`.
pub(super) fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    ou_crypto::hmac_sha256_bytes(key, message)
}

// ============================================================================
// 6. POST /workflow/incoming-email/trigger [cluster-key]
// ============================================================================

pub(super) async fn handle_incoming_email_delivery(
    State(state): State<Arc<WorkflowState>>,
    RawQuery(raw_query): RawQuery,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    answer(deliver_email(&state, raw_query.as_deref(), &headers, peer, &raw_body).await)
}

/// `{ "status": <IncomingEmailTriggerDeliveryStatus> }`.
pub(super) fn delivery_status(status: &str) -> Response {
    (StatusCode::OK, Json(json!({ "status": status }))).into_response()
}

/// `IncomingEmailWorkflowTrigger.deliverEmail`, at `INCOMING_EMAIL_TRIGGER_DELIVERY_PATH`:
/// an address that cannot be a workflow's is no workflow, before the email is asked for.
/// Normalizes the trigger return values (`IncomingEmailTrigger.getReturnValues`), masks the
/// receiving workflow's own secret key, and redacts all other generated `monitor-<uuid>` and
/// `workflow-<uuid>` inbound address keys before enqueueing (`A5-T6-04`).
pub(super) async fn deliver_email(
    state: &WorkflowState,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let body = parse_request_body(headers, raw_body, false)?;
    verify_cluster_key(state, headers, peer, raw_query).await?;
    let secret_key = match body.get("secretKey") {
        Some(Value::String(key)) => crate::js::js_trim(key).to_lowercase(),
        _ => String::new(),
    };
    if !is_uuid(&secret_key) {
        return Ok(delivery_status("NoWorkflow"));
    }
    let Some(email) = body.get("email").and_then(Value::as_object) else {
        return Err(bad_request("The email to deliver is missing."));
    };
    let workflow = state
        .store
        .find_workflow_by_incoming_email_key(&secret_key)
        .await
        .map_err(error_answer)?;
    let Some(wf) = workflow else {
        return Ok(delivery_status("NoWorkflow"));
    };
    if wf.trigger_id.as_deref() != Some("incoming-email") {
        return Ok(delivery_status("NotIncomingEmailTrigger"));
    }
    if wf.is_archived {
        return Ok(delivery_status("WorkflowArchived"));
    }
    if !wf.is_enabled {
        return Ok(delivery_status("WorkflowDisabled"));
    }

    // Normalize fields to IncomingEmailTrigger's contract, mask this workflow's secret key,
    // and redact every other generated monitor-<uuid> / workflow-<uuid> address key.
    let normalized =
        Value::Object(crate::incoming_email::normalize_incoming_email_trigger_values(email));
    let masked_self = crate::redaction::redact_secrets_from_json(&normalized, &[secret_key]);
    let masked = crate::incoming_email::redact_generated_inbound_address_keys(
        &masked_self,
        crate::incoming_email::GENERATED_INBOUND_ADDRESS_PREFIXES,
    );
    enqueue_run(state, run_request(wf.id, masked)).await?;
    Ok(delivery_status("Scheduled"))
}

// ============================================================================
// 7. POST /workflow/model/{projectId}/{modelId}/{type} [cluster-key]
// ============================================================================

/// A record event as its route names it: `/workflow/model/<projectId>/<model>/<event>`.
pub(super) struct RecordEvent {
    project_id: String,
    model_id: String,
    event: String,
}

pub(super) async fn handle_model_trigger(
    State(state): State<Arc<WorkflowState>>,
    Path((project_id, model_id, event)): Path<(String, String, String)>,
    OriginalUri(uri): OriginalUri,
    RawQuery(raw_query): RawQuery,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let record_event = RecordEvent {
        project_id,
        model_id,
        event,
    };
    let uri = uri.to_string();
    let triggered = model_trigger(
        &state,
        &record_event,
        &uri,
        raw_query.as_deref(),
        (&headers, peer),
        &raw_body,
    );
    answer(triggered.await)
}

/// `OnTriggerBaseModel.init` and `initTrigger`. Node has a route for each table and event
/// whose `enableWorkflowOn` gives it the trigger, and none for anything else, which its
/// default route answers before any cluster key is asked for. It answers `Triggered`
/// before it starts the runs, so a run that could not be started is only logged.
///
/// Unlike Node, a private incident, alert or episode - or a record of one - is refused
/// here with a 403 before any workflow is asked about (#8914): Node leaves that to the
/// service that reports the event and to the trigger step itself.
pub(super) async fn model_trigger(
    state: &WorkflowState,
    record_event: &RecordEvent,
    uri: &str,
    raw_query: Option<&str>,
    (headers, peer): (&HeaderMap, Option<IpAddr>),
    raw_body: &[u8],
) -> Result<Response, Response> {
    let body = parse_request_body(headers, raw_body, false)?;
    let event = record_event.event.as_str();
    let table = match event {
        "on-create" | "on-update" | "on-delete" => find_model_table(&record_event.model_id, event),
        _ => None,
    };
    let Some(table) = table else {
        return Err(json_err(
            StatusCode::NOT_FOUND,
            &format!("Page not found - {uri}"),
        ));
    };
    verify_cluster_key(state, headers, peer, raw_query).await?;

    let data = body.get("data");
    let record_is_private_flag = data
        .and_then(|data| data.get("isPrivate"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let record_is_private_in_store = match data
        .and_then(|data| data.get("_id"))
        .and_then(Value::as_str)
    {
        Some(id) => {
            state
                .model_store
                .is_private_record(table.table_name, id)
                .await
        }
        None => false,
    };
    if (record_is_private_flag && PRIVATE_RECORD_TABLES.contains(&table.table_name))
        || record_is_private_in_store
    {
        return Err(json_err(
            StatusCode::FORBIDDEN,
            &workflow_private_record_refusal(table.singular_name),
        ));
    }

    let delivery = RecordDelivery {
        create_or_update_trigger: (event != "on-delete"
            && has_workflow_trigger(table, "on-create-or-update"))
        .then(|| format!("{}-on-create-or-update", record_event.model_id)),
        data,
        is_part_of_create: body.get("isPartOfCreate") == Some(&Value::Bool(true)),
        table,
    };
    start_record_runs(state, record_event, &delivery).await;
    Ok((StatusCode::OK, Json(json!({ "status": "Triggered" }))).into_response())
}

/// What a record event hands the workflows it starts.
pub(super) struct RecordDelivery<'a> {
    /// The table's `on-create-or-update` trigger, when it has one and the event is a
    /// create or an update.
    create_or_update_trigger: Option<String>,
    /// `req.body.data`, as it came.
    data: Option<&'a Value>,
    /// `req.body.isPartOfCreate === true`: an update made while creating the record.
    is_part_of_create: bool,
    table: &'static PgTableDescriptor,
}

/// The rest of `initTrigger`: every enabled workflow of the project on the event's trigger
/// (or the table's create-or-update one) is started with `{ data }` - and `what-happened`
/// for create-or-update - except a create-or-update workflow on an update made while
/// creating, and an update its `listen-on` does not watch. Each run is queued even when
/// another fails, as `Promise.all` starts them all; failures are logged.
pub(super) async fn start_record_runs(
    state: &WorkflowState,
    record_event: &RecordEvent,
    delivery: &RecordDelivery<'_>,
) {
    let event = record_event.event.as_str();
    let mut trigger_ids = vec![format!("{}-{event}", record_event.model_id)];
    trigger_ids.extend(delivery.create_or_update_trigger.clone());
    let workflows = match state
        .store
        .find_workflows_by_triggers(&record_event.project_id, &trigger_ids)
        .await
    {
        Ok(workflows) => workflows,
        Err(error) => {
            tracing::error!(project_id = %record_event.project_id, %error, "Could not find the workflows a record event starts");
            return;
        }
    };
    for wf in workflows {
        let is_create_or_update = delivery.create_or_update_trigger.is_some()
            && wf.trigger_id == delivery.create_or_update_trigger;
        if is_create_or_update && event == "on-update" && delivery.is_part_of_create {
            continue;
        }
        if event == "on-update"
            && !is_update_watched(&wf.trigger_arguments, delivery.data, delivery.table)
        {
            continue;
        }
        let mut values = Map::new();
        if let Some(data) = delivery.data {
            values.insert("data".to_string(), data.clone());
        }
        if is_create_or_update {
            let what_happened = if event == "on-create" {
                "created"
            } else {
                "updated"
            };
            values.insert("what-happened".to_string(), Value::from(what_happened));
        }
        let workflow_id = wf.id.clone();
        if let Err(refusal) = enqueue_run(state, run_request(wf.id, Value::Object(values))).await {
            tracing::error!(%workflow_id, status = %refusal.status(), "Could not start a workflow on a record event");
        }
    }
}
