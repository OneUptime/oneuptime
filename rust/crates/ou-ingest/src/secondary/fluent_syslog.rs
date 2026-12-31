//! Syslog lines (RFC 3164 and RFC 5424) that are posted to `/syslog/v1/logs`.

use super::*;
use crate::wire::{read_json, too_large_http};
use ou_config::js;
use ou_security::request_body::BodyRefusal;
use ou_telemetry::unpacked::{Unpacked, UnpackedTooLarge};

/// What a syslog message says beyond its header (`SyslogEventNormalizer.normalizeParsed`): its
/// vendor's fields and the network event it is. An RFC 3164 tag is part of many vendors' own
/// format, so the content read is the tag and the message. `device_vendor` is the maker of the
/// network device the message is from, when it is known.
pub(super) fn normalize_parsed_syslog(
    msg: &ParsedSyslogMessage,
    device_vendor: Option<&str>,
) -> NormalizedSyslogMessage {
    // The text after the header as the line wrote it; a message read from a probe's own fields
    // has its tag put back in front of it, as Node's probe ingest did.
    let content = msg
        .content
        .clone()
        .or_else(|| match (&msg.version, msg.app_name.as_deref()) {
            (None, Some(app)) if !app.is_empty() => Some(match msg.proc_id.as_deref() {
                Some(pid) if !pid.is_empty() => format!("{app}[{pid}]: {}", msg.message),
                _ => format!("{app}: {}", msg.message),
            }),
            _ => None,
        });
    normalize_syslog(
        &SyslogParseInput {
            message: &msg.message,
            content: content.as_deref(),
            hostname: msg.hostname.as_deref(),
            app_name: msg.app_name.as_deref(),
        },
        device_vendor,
    )
}

/// What a syslog line posted to `/syslog/v1/logs` says, and the network device of the project it
/// names (`SyslogIngestService.readVendorMessage`).
#[derive(Debug, Clone)]
pub(super) struct SyslogReading {
    pub(super) normalized: NormalizedSyslogMessage,
    pub(super) device: Option<SyslogDeviceAttribution>,
}

impl SyslogReading {
    /// A line read with no device to go by.
    #[cfg(test)]
    pub(super) fn without_device(msg: &ParsedSyslogMessage) -> Self {
        Self::with_device(msg, normalize_parsed_syslog(msg, None), None)
    }

    /// A line read, once the device it names is known. A format with no mark of its own is read
    /// again with the device's maker. And this endpoint is also where servers send their syslog:
    /// a server writes the same sshd and kernel lines an access point does, so such a line is a
    /// network event only on the log of a network device. From any other host it keeps its
    /// fields and the event's name, without the domain that would list a server's failed logins
    /// among what happened on the network. A line in a network vendor's own format can only have
    /// come from network equipment, and is an event wherever it came from.
    pub(super) fn with_device(
        msg: &ParsedSyslogMessage,
        mut normalized: NormalizedSyslogMessage,
        device: Option<SyslogDeviceAttribution>,
    ) -> Self {
        match &device {
            Some(found)
                if normalized.parser_id.is_none() && !found.device.vendor_text.is_empty() =>
            {
                normalized = normalize_parsed_syslog(msg, Some(found.device.vendor_text.as_str()));
            }
            None if normalized.parser_id == Some(SyslogParserId::Linux) => {
                normalized
                    .attributes
                    .remove(NetworkEventAttribute::Domain.key());
            }
            _ => {}
        }
        Self { normalized, device }
    }
}

/// A line read with the device of the project it names, found by what it says: a relay posts for
/// many devices from one address. Nothing here may fail a message: a lookup that errors leaves it
/// without a device.
pub(super) async fn read_syslog_message(
    pool: Option<&PgPool>,
    project_id: Option<Uuid>,
    msg: &ParsedSyslogMessage,
) -> SyslogReading {
    let normalized = normalize_parsed_syslog(msg, None);
    let device = match (pool, project_id) {
        (Some(pool), Some(project_id)) => find_syslog_device_in_project(
            pool,
            project_id,
            &normalized.identity,
            normalized.header_hostname.as_deref(),
        )
        .await
        .unwrap_or_else(|error| {
            tracing::error!(%error, "syslog ingest could not match a message to a network device");
            None
        }),
        _ => None,
    };
    SyslogReading::with_device(msg, normalized, device)
}

/// The severity a syslog line is stored with: its priority's, else what its vendor's format
/// says (a CEF severity, RouterOS's topics), as Node's syslog ingest took it.
pub(super) fn effective_syslog_severity(
    msg: &ParsedSyslogMessage,
    normalized: &NormalizedSyslogMessage,
) -> Option<u16> {
    if msg.priority.is_none() {
        normalized.severity.map(u16::from).or(msg.severity)
    } else {
        msg.severity
    }
}

/// Which device a syslog line that is a network event is about, when nothing matched it to a
/// device: the name the message gives itself, else its header's host name.
pub(super) fn syslog_event_device(normalized: &NormalizedSyslogMessage) -> Option<String> {
    normalized
        .identity
        .hostname
        .clone()
        .or_else(|| normalized.header_hostname.clone())
}

/// What a syslog message is stored with under Node's keys (`SyslogAttribute`): the line as
/// received, what its header says, its priority, the severity and facility the priority gives by
/// code and by name, and its structured data, as written and parameter by parameter.
fn syslog_message_attributes(msg: &ParsedSyslogMessage) -> Map<String, Value> {
    let mut attributes = Map::new();
    let mut put = |key: String, value: String| {
        attributes.insert(key, Value::String(value));
    };
    if !msg.raw.is_empty() {
        put("syslog.raw".to_string(), msg.raw.clone());
    }
    for (key, value) in [
        ("syslog.hostname", &msg.hostname),
        ("syslog.appName", &msg.app_name),
        ("syslog.processId", &msg.proc_id),
        ("syslog.messageId", &msg.msg_id),
    ] {
        if let Some(value) = value.as_deref().filter(|value| !value.is_empty()) {
            put(key.to_string(), value.to_string());
        }
    }
    if let Some(version) = msg.version {
        put("syslog.version".to_string(), version.to_string());
    }
    if let Some(priority) = msg.priority {
        put("syslog.priority".to_string(), priority.to_string());
    }
    if let Some(severity) = msg.severity {
        put("syslog.severity.code".to_string(), severity.to_string());
        put(
            "syslog.severity.name".to_string(),
            syslog_severity_label(severity).to_string(),
        );
    }
    if let Some(facility) = msg.facility {
        put("syslog.facility.code".to_string(), facility.to_string());
        put(
            "syslog.facility.name".to_string(),
            syslog_facility_label(facility).to_string(),
        );
    }
    if let Some(raw) = msg
        .structured_data_raw
        .as_deref()
        .filter(|raw| !raw.is_empty())
    {
        put("syslog.structured.raw".to_string(), raw.to_string());
    }
    for (sd_id, params) in &msg.structured_data {
        for (name, value) in params {
            put(
                syslog_structured_data_attribute_key(sd_id, name),
                value.clone(),
            );
        }
    }
    attributes
}

/// The service a syslog line posted to `/syslog/v1/logs` is stored under, as Node's
/// `resolveServiceName` named it: the `x-oneuptime-service-name` header, else the program that
/// wrote it, else its host, else `Syslog`.
pub(super) fn syslog_service_name(
    service_header: Option<&str>,
    msg: &ParsedSyslogMessage,
) -> String {
    let trimmed = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    service_header
        .map(str::to_string)
        .or_else(|| trimmed(&msg.app_name))
        .or_else(|| trimmed(&msg.hostname))
        .unwrap_or_else(|| "Syslog".to_string())
}

pub(super) fn syslog_to_otlp_record(
    msg: &ParsedSyslogMessage,
    reading: &SyslogReading,
    service_header: Option<&str>,
    received_at: DateTime<Utc>,
) -> (String, String, OtlpLogRecord) {
    let log_time = resolve_posted_log_time(msg, received_at);
    let normalized = &reading.normalized;
    let severity = effective_syslog_severity(msg, normalized);
    let (sev_text, sev_num) = syslog_severity_to_otel(severity);

    // What the message says goes in first (its vendor's fields, `cef.*`, the event), then the
    // network device it names, and what ingest read of the header over both.
    let mut attributes = normalized.attributes.clone();
    if let Some(found) = &reading.device {
        // The attributes that put a log on its network device's pages.
        attributes.insert(
            "networkDevice.id".to_string(),
            Value::String(found.device.id.to_string()),
        );
        attributes.insert(
            "syslog.matchedBy".to_string(),
            Value::String(found.matched_by.as_str().to_string()),
        );
        if !found.device.name.is_empty() {
            attributes.insert(
                "networkDevice.name".to_string(),
                Value::String(found.device.name.clone()),
            );
        }
    }
    attributes.extend(syslog_message_attributes(msg));
    if let Some((key, device_time)) = log_time.device_time_attribute() {
        attributes.insert(key, Value::String(device_time));
    }
    if let Some(ref h) = msg.hostname {
        attributes.insert("host.name".to_string(), Value::String(h.clone()));
    }
    // Which device an event is about, in words: its name here, else the name it gives itself.
    // Only on what already is a network event: a server's sshd line carries an event's name
    // without being one (see `SyslogReading::with_device`), and must stay that way.
    if network_event_name(&attributes).is_some() {
        let event_device = reading
            .device
            .as_ref()
            .map(|found| found.device.name.clone())
            .filter(|name| !name.is_empty())
            .or_else(|| syslog_event_device(normalized));
        mark_network_event(&mut attributes, event_device.as_deref());
    }
    let attrs: Vec<KeyValue> = attributes
        .into_iter()
        .filter_map(|(key, value)| match value {
            Value::String(text) => Some(kv_str(key, text)),
            _ => None,
        })
        .collect();

    let svc = syslog_service_name(service_header, msg);
    let host = msg.hostname.clone().unwrap_or_default();
    (
        svc,
        host,
        OtlpLogRecord {
            time_unix_nano: datetime_to_unix_nano(log_time.time),
            observed_time_unix_nano: datetime_to_unix_nano(received_at),
            severity_number: i32::from(sev_num),
            severity_text: sev_text.to_string(),
            body: Some(AnyValue::String(msg.message.clone())),
            attributes: attrs,
            dropped_attributes_count: 0,
            flags: 0,
            trace_id: String::new(),
            span_id: String::new(),
            event_name: String::new(),
        },
    )
}

/// The log severity a syslog severity is stored as (`mapSeverity`): Node's
/// `SYSLOG_TO_OTEL_SEVERITY` for 0 to 7 ([`map_syslog_severity`]), and Unspecified (0) for a
/// line that says none.
pub(super) fn syslog_severity_to_otel(sev: Option<u16>) -> (&'static str, u8) {
    match sev
        .and_then(|code| u8::try_from(code).ok())
        .filter(|code| *code <= 7)
    {
        Some(code) => {
            let (_, text, number) = map_syslog_severity(code);
            (text, u8::try_from(number).unwrap_or(0))
        }
        None => ("Unspecified", 0),
    }
}

/// What a field of a message's structured data takes beside the message's own text.
const SYSLOG_FIELD_BYTES: usize = 128;

/// What a request that holds no syslog message is answered, in Node's words.
const NO_SYSLOG_MESSAGES_MESSAGE: &str = "No syslog messages found in request.";

/// The syslog messages of a request: JSON as the guide sends it, or lines of text. A compressed
/// body may hold lines whatever type its sender gives it.
fn read_syslog_messages(
    headers: &HeaderMap,
    text: &str,
) -> Result<Vec<ParsedSyslogMessage>, Response> {
    let header = |name: &str| header_str(headers, name).unwrap_or("").to_ascii_lowercase();
    let mut messages = Vec::new();
    let mut unpacked = Unpacked::default();
    let sent = read_json(text.as_bytes(), &mut Unpacked::default()).map_err(too_large_http)?;
    match sent {
        Some(sent @ (Value::Array(_) | Value::Object(_))) => {
            push_syslog(&sent, &mut messages, &mut unpacked)
        }
        _ if !text.is_empty()
            && header("content-type").contains("json")
            && header("content-encoding").is_empty() =>
        {
            return Err(BodyRefusal::NotJson.into_response());
        }
        _ => push_syslog_lines(text, &mut messages, &mut unpacked),
    }
    .map_err(too_large_http)?;
    if messages.is_empty() {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            NO_SYSLOG_MESSAGES_MESSAGE,
        ));
    }
    Ok(messages)
}

/// Adds the messages `sent` holds, as Node's `normalizeMessages` found them: the lines of a
/// text, and what a list or an object's `messages`, `message` or `syslog` holds.
fn push_syslog(
    sent: &Value,
    messages: &mut Vec<ParsedSyslogMessage>,
    unpacked: &mut Unpacked,
) -> Result<(), UnpackedTooLarge> {
    match sent {
        Value::String(text) => push_syslog_lines(text, messages, unpacked)?,
        Value::Array(items) => {
            for item in items {
                push_syslog(item, messages, unpacked)?;
            }
        }
        Value::Object(fields) => {
            let list = |name: &str| fields.get(name).filter(|value| value.is_array());
            let text = |name: &str| fields.get(name).filter(|value| value.is_string());
            let held = list("messages")
                .or_else(|| text("message"))
                .or_else(|| list("syslog"))
                .or_else(|| text("syslog"));
            if let Some(held) = held {
                push_syslog(held, messages, unpacked)?;
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
    Ok(())
}

/// Adds the message of each line of `text` that is not blank, counted in `unpacked` before.
fn push_syslog_lines(
    text: &str,
    messages: &mut Vec<ParsedSyslogMessage>,
    unpacked: &mut Unpacked,
) -> Result<(), UnpackedTooLarge> {
    for line in text.lines().map(js::trim).filter(|line| !line.is_empty()) {
        // Every field of its structured data becomes an attribute.
        let fields = line.bytes().filter(|byte| matches!(byte, b'=' | b'['));
        unpacked.records(1, fields.count() * SYSLOG_FIELD_BYTES)?;
        messages.extend(parse_syslog_message(line));
    }
    Ok(())
}

pub(super) async fn syslog_http_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = read_oneuptime_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Syslog,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Logs)?;

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;
    let mut messages = 0;
    let read = async {
        let text = String::from_utf8_lossy(&decoded);
        let (logs, held) = read_syslog(&state, &policy.project_id, &headers, &text).await?;
        messages = held;
        Ok(Some(logs))
    };
    ingest_otlp_logs(
        &state,
        &policy,
        &headers,
        read,
        decoded.len() as u64,
        OverBudget::Refused(TelemetryIngestSurface::Syslog),
    )
    .await?;
    Ok((StatusCode::OK, Json(json!({ "ingested": messages }))).into_response())
}

/// The logs that a request's syslog messages are, and how many messages it holds.
async fn read_syslog(
    state: &TelemetryState,
    project_id: &str,
    headers: &HeaderMap,
    text: &str,
) -> Result<(OtlpLogsRequest, usize), Response> {
    let received_at = Utc::now();
    let mut grouped: BTreeMap<(String, String), Vec<OtlpLogRecord>> = BTreeMap::new();
    let read = || read_syslog_messages(headers, text);
    let messages = out_of_the_way(text.len(), read).await?;

    // Each message with the network device of the project it names, if the project has it.
    let project_id = Uuid::parse_str(project_id.trim()).ok();
    let named_service = service_name_header(headers);
    let mut turns = Turns::start();
    for parsed in &messages {
        turns.next().await;
        let reading = read_syslog_message(state.pg_pool.as_ref(), project_id, parsed).await;
        let (svc, host, rec) =
            syslog_to_otlp_record(parsed, &reading, named_service.as_deref(), received_at);
        grouped.entry((svc, host)).or_default().push(rec);
    }

    let resource_logs: Vec<ResourceLogs> = grouped
        .into_iter()
        .map(|((svc, host), log_records)| {
            let mut res_attrs = Vec::new();
            if !svc.is_empty() {
                res_attrs.push(kv_str("service.name", svc));
            }
            if !host.is_empty() {
                res_attrs.push(kv_str("host.name", host));
            }
            ResourceLogs {
                resource: (!res_attrs.is_empty()).then_some(OtlpResource {
                    attributes: res_attrs,
                    dropped_attributes_count: 0,
                }),
                scope_logs: vec![ScopeLogs {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-syslog".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    log_records,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }
        })
        .collect();

    Ok((OtlpLogsRequest { resource_logs }, messages.len()))
}
