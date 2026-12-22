//! Fluent and Syslog (HTTP/UDP/TCP RFC 3164 & 5424) ingestion.

use super::*;
use tokio::sync::Semaphore;
use tokio::time::Instant as TokioInstant;

// ============================================================================
// 1. Fluent (`POST /fluentd/v1/logs`)
// ============================================================================

pub(super) async fn fluent_ingest(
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
        TelemetryIngestSurface::Fluent,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Logs)?;

    let content_type = header_str(&headers, "content-type")
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.contains("msgpack") {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "MessagePack format is not supported on /fluentd/v1/logs. Send JSON, NDJSON, or plain text.",
        ));
    }

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let text = std::str::from_utf8(&decoded)
        .map_err(|_| json_refusal(StatusCode::BAD_REQUEST, "Fluent body must be valid UTF-8."))?;
    let records = parse_fluent_records(&content_type, text)
        .map_err(|msg| json_refusal(StatusCode::BAD_REQUEST, msg))?;

    let now = Utc::now();
    let now_ns = datetime_to_unix_nano(now);
    let mut grouped: BTreeMap<(String, String), Vec<OtlpLogRecord>> = BTreeMap::new();
    let mut total_records = 0usize;
    for rec in records {
        let (svc, host, otlp_rec) = fluent_record_to_otlp_log(rec, now_ns);
        grouped.entry((svc, host)).or_default().push(otlp_rec);
        total_records += 1;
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
                        name: "oneuptime-fluent-ingest".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    log_records,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }
        })
        .collect();
    if !resource_logs.is_empty() {
        let req = OtlpLogsRequest { resource_logs };
        ingest_otlp_logs(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Refused(TelemetryIngestSurface::Fluent),
        )
        .await?;
    }

    Ok((StatusCode::OK, Json(json!({ "ingested": total_records }))).into_response())
}

pub(super) fn parse_fluent_records(content_type: &str, text: &str) -> Result<Vec<Value>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    if content_type.starts_with("text/") {
        return Ok(trimmed
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| json!({ "message": l }))
            .collect());
    }

    if content_type.contains("ndjson") || content_type.contains("json-lines") {
        let mut out = Vec::new();
        for line in trimmed.lines().map(str::trim).filter(|l| !l.is_empty()) {
            match serde_json::from_str::<Value>(line) {
                Ok(v) => out.push(v),
                Err(_) => out.push(json!({ "message": line })),
            }
        }
        return Ok(out);
    }

    // Try single JSON document (object or array)
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        return match val {
            Value::Array(arr) => Ok(arr),
            Value::Object(_) => Ok(vec![val]),
            other => Ok(vec![json!({ "message": other.to_string() })]),
        };
    }

    // Try concatenated JSON stream (Fluent Bit `json_stream` or line-delimited JSON)
    let stream = serde_json::Deserializer::from_str(trimmed).into_iter::<Value>();
    let mut records = Vec::new();
    for item in stream {
        match item {
            Ok(v) => records.push(v),
            Err(_) => {
                return Err(
                    "Invalid JSON body on /fluentd/v1/logs (expected JSON object, array, stream, or NDJSON)."
                        .to_string(),
                );
            }
        }
    }
    Ok(records)
}

pub(super) fn parse_flexible_timestamp_ns(val: Option<&Value>, now_ns: u64) -> u64 {
    match val {
        Some(Value::String(s)) => {
            let t = s.trim();
            if let Ok(dt) = DateTime::parse_from_rfc3339(t) {
                return datetime_to_unix_nano(dt.with_timezone(&Utc));
            }
            if let Ok(num) = t.parse::<f64>() {
                if num.is_finite() && num > 0.0 {
                    return if num >= 1e17 {
                        num as u64
                    } else if num >= 1e14 {
                        (num * 1_000.0) as u64
                    } else if num >= 1e11 {
                        (num * 1_000_000.0) as u64
                    } else {
                        (num * 1_000_000_000.0) as u64
                    };
                }
            }
            now_ns
        }
        Some(Value::Number(n)) => {
            if let Some(num) = n.as_f64().filter(|f| f.is_finite() && *f > 0.0) {
                if num >= 1e17 {
                    num as u64
                } else if num >= 1e14 {
                    (num * 1_000.0) as u64
                } else if num >= 1e11 {
                    (num * 1_000_000.0) as u64
                } else {
                    (num * 1_000_000_000.0) as u64
                }
            } else {
                now_ns
            }
        }
        _ => now_ns,
    }
}

pub(super) fn fluent_record_to_otlp_log(
    record: Value,
    now_ns: u64,
) -> (String, String, OtlpLogRecord) {
    match record {
        Value::Object(mut obj) => {
            let body = obj
                .remove("message")
                .or_else(|| obj.remove("log"))
                .or_else(|| obj.remove("msg"))
                .map(|v| json_value_to_string(&v))
                .unwrap_or_else(|| Value::Object(obj.clone()).to_string());
            let raw_sev = obj
                .get("level")
                .or_else(|| obj.get("severity"))
                .or_else(|| obj.get("log_level"))
                .or_else(|| obj.get("lvl"))
                .or_else(|| obj.get("priority"))
                .or_else(|| obj.get("status"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let sev_num = {
                let n = if !raw_sev.is_empty() {
                    log_severity_number_from_text(raw_sev)
                } else {
                    let first = body
                        .trim_start()
                        .split(|c: char| !c.is_ascii_alphanumeric())
                        .find(|w| !w.is_empty())
                        .unwrap_or("");
                    log_severity_number_from_text(first)
                };
                if n > 0 {
                    n
                } else {
                    9
                }
            };
            let time_ns = parse_flexible_timestamp_ns(
                obj.get("time")
                    .or_else(|| obj.get("timestamp"))
                    .or_else(|| obj.get("@timestamp"))
                    .or_else(|| obj.get("date"))
                    .or_else(|| obj.get("ts")),
                now_ns,
            );
            let service = obj
                .get("service")
                .or_else(|| obj.get("service_name"))
                .or_else(|| obj.get("serviceName"))
                .or_else(|| obj.get("app"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let host = obj
                .get("host")
                .or_else(|| obj.get("hostname"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let attrs: Vec<KeyValue> = flatten_string_map(&obj)
                .into_iter()
                .map(|(k, v)| kv_str(k, json_value_to_string(&v)))
                .collect();
            (
                service,
                host,
                OtlpLogRecord {
                    time_unix_nano: time_ns,
                    observed_time_unix_nano: now_ns,
                    severity_number: sev_num,
                    severity_text: canonical_severity_text_for_number(sev_num).to_string(),
                    body: Some(AnyValue::String(body)),
                    attributes: attrs,
                    dropped_attributes_count: 0,
                    flags: 0,
                    trace_id: String::new(),
                    span_id: String::new(),
                    event_name: String::new(),
                },
            )
        }
        other => (
            String::new(),
            String::new(),
            OtlpLogRecord {
                time_unix_nano: now_ns,
                observed_time_unix_nano: now_ns,
                severity_number: 9,
                severity_text: "Information".to_string(),
                body: Some(AnyValue::String(json_value_to_string(&other))),
                attributes: Vec::new(),
                dropped_attributes_count: 0,
                flags: 0,
                trace_id: String::new(),
                span_id: String::new(),
                event_name: String::new(),
            },
        ),
    }
}

// ============================================================================
// 2. Syslog (`POST /syslog/v1/logs` + UDP/TCP RFC 3164 & RFC 5424 Listener)
// ============================================================================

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

/// What a syslog message is stored with under Node's keys (`SyslogAttribute`), whichever way
/// it arrived: the line as received, what its header says, its priority, its severity and
/// facility by code and by name, and its structured data, as written and parameter by
/// parameter. `severity` is the severity the log says it has.
pub fn syslog_message_attributes(
    msg: &ParsedSyslogMessage,
    severity: Option<u16>,
) -> Map<String, Value> {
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
    if let Some(severity) = severity {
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
    now_ns: u64,
) -> (String, String, OtlpLogRecord) {
    let time_ns = msg.timestamp.map(datetime_to_unix_nano).unwrap_or(now_ns);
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
    // Node's keys, with the severity the line's priority gives, as its `buildAttributes` did.
    attributes.extend(syslog_message_attributes(msg, msg.severity));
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
            time_unix_nano: time_ns,
            observed_time_unix_nano: now_ns,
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

/// Converts a `ParsedSyslogMessage` to a canonical 26-column ClickHouse `LogItemV3` JSON row
/// via `ou_monitor::probe_flow_syslog::syslog_message_to_log_item_v3_row` (`#14428`).
pub fn syslog_to_log_row(project_id: &str, msg: &ParsedSyslogMessage) -> Value {
    let now = Utc::now();
    let time = msg.timestamp.unwrap_or(now);
    let normalized = normalize_parsed_syslog(msg, None);
    let facility = u8::try_from(msg.facility.unwrap_or(1)).unwrap_or(1);
    let severity =
        u8::try_from(effective_syslog_severity(msg, &normalized).unwrap_or(6)).unwrap_or(6);
    // What the message says goes in first, and what ingest read of the header over it, under
    // Node's keys, with the severity the log is stored with.
    let mut attrs = normalized.attributes.clone();
    attrs.extend(syslog_message_attributes(msg, Some(u16::from(severity))));
    if let Some(ref h) = msg.hostname {
        if !h.is_empty() {
            attrs.insert("host.name".to_string(), Value::String(h.clone()));
        }
    }
    if let Some(ref app) = msg.app_name {
        if !app.is_empty() {
            attrs.insert("service.name".to_string(), Value::String(app.clone()));
        }
    }
    mark_network_event(&mut attrs, syslog_event_device(&normalized).as_deref());

    let parsed_uuid = Uuid::parse_str(project_id.trim()).ok();
    let mut row = syslog_message_to_log_item_v3_row(
        parsed_uuid.unwrap_or_else(Uuid::nil),
        project_id,
        "Service",
        &msg.message,
        facility,
        severity,
        attrs,
        time,
        now,
        DEFAULT_SYSLOG_RETENTION_DAYS,
    );
    // Preserve non-UUID synthetic project IDs used in unit tests verbatim.
    if parsed_uuid.is_none() {
        if let Some(obj) = row.as_object_mut() {
            obj.insert(
                "projectId".to_string(),
                Value::String(project_id.to_string()),
            );
        }
    }
    row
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

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let text = String::from_utf8_lossy(&decoded);
    let now_ns = datetime_to_unix_nano(Utc::now());
    let mut grouped: BTreeMap<(String, String), Vec<OtlpLogRecord>> = BTreeMap::new();
    let mut total = 0usize;
    let mut parsed_lines: Vec<ParsedSyslogMessage> = Vec::new();

    // Accept either JSON array/object carrying syslog lines or raw newline-delimited syslog lines
    if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(text.trim()) {
        for item in arr {
            let line = item
                .as_str()
                .map(ToString::to_string)
                .or_else(|| {
                    item.get("message")
                        .or_else(|| item.get("raw"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .unwrap_or_else(|| item.to_string());
            if let Some(parsed) = parse_syslog_message(&line) {
                parsed_lines.push(parsed);
            }
        }
    } else {
        parsed_lines.extend(text.lines().filter_map(parse_syslog_message));
    }

    // Each line with the network device of the project it names, if the project has it.
    let project_id = Uuid::parse_str(policy.project_id.trim()).ok();
    for parsed in &parsed_lines {
        let reading = read_syslog_message(state.pg_pool.as_ref(), project_id, parsed).await;
        let (svc, host, rec) =
            syslog_to_otlp_record(parsed, &reading, service_name_header(&headers), now_ns);
        grouped.entry((svc, host)).or_default().push(rec);
        total += 1;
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

    if !resource_logs.is_empty() {
        let req = OtlpLogsRequest { resource_logs };
        ingest_otlp_logs(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Refused(TelemetryIngestSurface::Syslog),
        )
        .await?;
    }
    Ok((StatusCode::OK, Json(json!({ "ingested": total }))).into_response())
}

/// Maximum single TCP syslog line or RFC 6587 octet-counted frame length (1 MiB).
pub const MAX_SYSLOG_LINE_BYTES: usize = 1024 * 1024;
/// Default number of parsed TCP syslog rows buffered before flushing to ClickHouse.
pub const DEFAULT_SYSLOG_TCP_FLUSH_BATCH_ROWS: usize = 500;
/// Default maximum time buffered TCP syslog rows wait before flushing to ClickHouse.
pub const DEFAULT_SYSLOG_TCP_FLUSH_INTERVAL: Duration = Duration::from_secs(1);
/// Default idle timeout after which a silent TCP syslog connection is closed.
pub const DEFAULT_SYSLOG_TCP_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// Default maximum concurrent TCP syslog connections accepted by [`SyslogListener::serve_tcp`].
pub const DEFAULT_SYSLOG_TCP_MAX_CONNECTIONS: usize = 1024;

/// UDP and TCP Syslog listener supporting RFC 3164 & RFC 5424 (including RFC 6587 octet counting).
#[derive(Clone)]
pub struct SyslogListener {
    pub(super) project_id: String,
    pub(super) buffer: Arc<dyn IngestBuffer>,
    pub(super) max_line_bytes: usize,
    pub(super) tcp_flush_batch_rows: usize,
    pub(super) tcp_flush_interval: Duration,
    pub(super) tcp_idle_timeout: Duration,
    pub(super) tcp_max_connections: usize,
}

impl std::fmt::Debug for SyslogListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyslogListener")
            .field("project_id", &self.project_id)
            .field("buffered_bytes", &self.buffer.buffered_bytes())
            .field("max_line_bytes", &self.max_line_bytes)
            .field("tcp_flush_batch_rows", &self.tcp_flush_batch_rows)
            .field("tcp_flush_interval", &self.tcp_flush_interval)
            .field("tcp_idle_timeout", &self.tcp_idle_timeout)
            .field("tcp_max_connections", &self.tcp_max_connections)
            .finish()
    }
}

impl SyslogListener {
    /// Creates a `SyslogListener` targeting `project_id` and `buffer`.
    pub fn new(project_id: impl Into<String>, buffer: Arc<dyn IngestBuffer>) -> Self {
        Self {
            project_id: project_id.into(),
            buffer,
            max_line_bytes: MAX_SYSLOG_LINE_BYTES,
            tcp_flush_batch_rows: DEFAULT_SYSLOG_TCP_FLUSH_BATCH_ROWS,
            tcp_flush_interval: DEFAULT_SYSLOG_TCP_FLUSH_INTERVAL,
            tcp_idle_timeout: DEFAULT_SYSLOG_TCP_IDLE_TIMEOUT,
            tcp_max_connections: DEFAULT_SYSLOG_TCP_MAX_CONNECTIONS,
        }
    }

    /// Overrides the maximum single TCP syslog line or octet-counted frame length.
    pub fn with_max_line_bytes(mut self, max_line_bytes: usize) -> Self {
        self.max_line_bytes = max_line_bytes.max(1);
        self
    }

    /// Overrides the number of buffered TCP syslog rows that trigger an immediate flush.
    pub fn with_tcp_flush_batch_rows(mut self, batch_rows: usize) -> Self {
        self.tcp_flush_batch_rows = batch_rows.max(1);
        self
    }

    /// Overrides the periodic flush interval for persistent TCP syslog connections.
    pub fn with_tcp_flush_interval(mut self, interval: Duration) -> Self {
        self.tcp_flush_interval = interval.max(Duration::from_millis(1));
        self
    }

    /// Overrides the idle read timeout for TCP syslog connections.
    pub fn with_tcp_idle_timeout(mut self, timeout: Duration) -> Self {
        self.tcp_idle_timeout = timeout.max(Duration::from_millis(1));
        self
    }

    /// Overrides the maximum concurrent TCP syslog connections accepted by [`Self::serve_tcp`].
    pub fn with_tcp_max_connections(mut self, max_connections: usize) -> Self {
        self.tcp_max_connections = max_connections.max(1);
        self
    }

    /// Processes a single UDP datagram containing one or more syslog lines.
    pub async fn handle_udp_datagram(&self, datagram: &[u8]) -> Result<usize, WireCodecError> {
        let text = String::from_utf8_lossy(datagram);
        let mut rows = Vec::new();
        for line in text.lines() {
            if let Some(parsed) = parse_syslog_message(line) {
                rows.push(syslog_to_log_row(&self.project_id, &parsed));
            }
        }
        let count = rows.len();
        write_ch_rows(self.buffer.as_ref(), "LogItemV3", &rows).await?;
        Ok(count)
    }

    /// Runs a UDP receive loop on `socket` until `shutdown` signals.
    pub async fn serve_udp(
        &self,
        socket: UdpSocket,
        mut shutdown: tokio::sync::oneshot::Receiver<()>,
    ) -> std::io::Result<()> {
        let mut buf = vec![0u8; 65_536];
        loop {
            tokio::select! {
                _ = &mut shutdown => return Ok(()),
                recv = socket.recv_from(&mut buf) => {
                    let (n, _) = recv?;
                    let _ = self.handle_udp_datagram(&buf[..n]).await;
                }
            }
        }
    }

    /// Handles a single TCP syslog stream supporting RFC 6587 octet-counting and LF framing.
    ///
    /// Lines and frames are bounded to `max_line_bytes` and flushed incrementally by batch size
    /// (`tcp_flush_batch_rows`) or flush interval (`tcp_flush_interval`) so persistent syslog
    /// forwarders deliver logs in near real time without unbounded memory accumulation.
    pub async fn handle_tcp_stream<S: AsyncRead + Unpin>(
        &self,
        stream: S,
    ) -> Result<usize, WireCodecError> {
        let mut reader = BufReader::new(stream);
        let mut rows: Vec<Value> = Vec::new();
        let mut total_flushed: usize = 0;
        let mut flush_deadline: Option<TokioInstant> = None;
        let mut idle_deadline = TokioInstant::now() + self.tcp_idle_timeout;

        loop {
            let has_bytes = if let Some(flush_at) = flush_deadline {
                let wait_until = flush_at.min(idle_deadline);
                tokio::select! {
                    res = reader.fill_buf() => {
                        let buf = res.map_err(|e| WireCodecError::Decompression(e.to_string()))?;
                        !buf.is_empty()
                    }
                    () = tokio::time::sleep_until(wait_until) => {
                        total_flushed += self.flush_syslog_rows(&mut rows).await?;
                        flush_deadline = None;
                        if wait_until >= idle_deadline {
                            break;
                        }
                        continue;
                    }
                }
            } else {
                match tokio::time::timeout_at(idle_deadline, reader.fill_buf()).await {
                    Ok(res) => {
                        let buf = res.map_err(|e| WireCodecError::Decompression(e.to_string()))?;
                        !buf.is_empty()
                    }
                    Err(_) => break,
                }
            };
            if !has_bytes {
                break;
            }
            idle_deadline = TokioInstant::now() + self.tcp_idle_timeout;

            let Some(line) =
                read_next_tcp_syslog_frame(&mut reader, self.max_line_bytes, self.tcp_idle_timeout)
                    .await?
            else {
                break;
            };

            if let Some(parsed) = parse_syslog_message(&line) {
                rows.push(syslog_to_log_row(&self.project_id, &parsed));
                if flush_deadline.is_none() {
                    flush_deadline = Some(TokioInstant::now() + self.tcp_flush_interval);
                }
                if rows.len() >= self.tcp_flush_batch_rows {
                    total_flushed += self.flush_syslog_rows(&mut rows).await?;
                    flush_deadline = None;
                }
            }
        }

        if !rows.is_empty() {
            total_flushed += self.flush_syslog_rows(&mut rows).await?;
        }
        Ok(total_flushed)
    }

    async fn flush_syslog_rows(&self, rows: &mut Vec<Value>) -> Result<usize, WireCodecError> {
        if rows.is_empty() {
            return Ok(0);
        }
        let count = rows.len();
        write_ch_rows(self.buffer.as_ref(), "LogItemV3", rows).await?;
        rows.clear();
        Ok(count)
    }

    /// Serves TCP syslog connections on `listener` until `shutdown` signals,
    /// bounding concurrent connections to `tcp_max_connections`.
    pub async fn serve_tcp(
        self: Arc<Self>,
        listener: TcpListener,
        mut shutdown: tokio::sync::oneshot::Receiver<()>,
    ) -> std::io::Result<()> {
        let permits = Arc::new(Semaphore::new(self.tcp_max_connections.max(1)));
        loop {
            tokio::select! {
                _ = &mut shutdown => return Ok(()),
                accepted = listener.accept() => {
                    let (stream, _) = accepted?;
                    let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                        drop(stream);
                        continue;
                    };
                    let this = Arc::clone(&self);
                    tokio::spawn(async move {
                        let _permit = permit;
                        let _ = this.handle_tcp_stream(stream).await;
                    });
                }
            }
        }
    }
}

async fn read_next_tcp_syslog_frame<S: AsyncRead + Unpin>(
    reader: &mut BufReader<S>,
    max_line_bytes: usize,
    idle_timeout: Duration,
) -> Result<Option<String>, WireCodecError> {
    let buf = reader
        .fill_buf()
        .await
        .map_err(|e| WireCodecError::Decompression(e.to_string()))?;
    if buf.is_empty() {
        return Ok(None);
    }

    // RFC 6587 octet-counted frame: `<digits> <payload>` (only when the declared
    // count is within `max_line_bytes`; larger leading numbers like `"2000000 x\n"`
    // fall through to bounded LF line framing so neither valid numeric lines nor
    // oversized headers can allocate unbounded memory).
    let octet_header = if buf[0].is_ascii_digit() {
        buf.iter().take(16).position(|&b| b == b' ').and_then(|sp| {
            std::str::from_utf8(&buf[..sp])
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|&len| len <= max_line_bytes)
                .map(|len| (sp, len))
        })
    } else {
        None
    };

    if let Some((sp, frame_len)) = octet_header {
        reader.consume(sp + 1);
        let mut frame = vec![0u8; frame_len];
        tokio::time::timeout(idle_timeout, reader.read_exact(&mut frame))
            .await
            .map_err(|_| {
                WireCodecError::Decompression("syslog TCP stream timed out mid-frame".to_string())
            })?
            .map_err(|e| WireCodecError::Decompression(e.to_string()))?;
        return Ok(Some(String::from_utf8_lossy(&frame).into_owned()));
    }

    // Non-transparent LF framing with strict byte cap and UTF-8 validation.
    let mut line = Vec::new();
    loop {
        let available = tokio::time::timeout(idle_timeout, reader.fill_buf())
            .await
            .map_err(|_| {
                WireCodecError::Decompression("syslog TCP stream timed out mid-line".to_string())
            })?
            .map_err(|e| WireCodecError::Decompression(e.to_string()))?;
        if available.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                String::from_utf8(line)
                    .map(Some)
                    .map_err(|e| WireCodecError::Decompression(e.to_string()))
            };
        }
        if let Some(nl) = available.iter().position(|&b| b == b'\n') {
            let take = nl + 1;
            if line.len().saturating_add(take) > max_line_bytes {
                return Err(WireCodecError::TooLarge {
                    max_bytes: max_line_bytes,
                });
            }
            line.extend_from_slice(&available[..take]);
            reader.consume(take);
            return String::from_utf8(line)
                .map(Some)
                .map_err(|e| WireCodecError::Decompression(e.to_string()));
        }
        let take = available.len();
        if line.len().saturating_add(take) > max_line_bytes {
            return Err(WireCodecError::TooLarge {
                max_bytes: max_line_bytes,
            });
        }
        line.extend_from_slice(available);
        reader.consume(take);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    #[tokio::test]
    async fn fluent_timestamp_parser_and_syslog_tcp_reader_cover_edge_cases() {
        assert_eq!(
            parse_flexible_timestamp_ns(Some(&json!("1e18")), 9),
            1_000_000_000_000_000_000
        );
        assert_eq!(
            parse_flexible_timestamp_ns(Some(&json!("1e15")), 9),
            1_000_000_000_000_000_000
        );
        assert_eq!(
            parse_flexible_timestamp_ns(Some(&json!("1e12")), 9),
            1_000_000_000_000_000_000
        );
        assert_eq!(
            parse_flexible_timestamp_ns(Some(&json!("1700000000")), 9),
            1_700_000_000_000_000_000
        );
        assert_eq!(parse_flexible_timestamp_ns(Some(&json!("bad")), 9), 9);
        assert_eq!(
            parse_flexible_timestamp_ns(Some(&json!(1e18_f64)), 9),
            1_000_000_000_000_000_000
        );
        assert_eq!(
            parse_flexible_timestamp_ns(Some(&json!(1e15_f64)), 9),
            1_000_000_000_000_000_000
        );
        assert_eq!(
            parse_flexible_timestamp_ns(Some(&json!(1e12_f64)), 9),
            1_000_000_000_000_000_000
        );
        assert_eq!(
            parse_flexible_timestamp_ns(Some(&json!(1_700_000_000_i64)), 9),
            1_700_000_000_000_000_000
        );
        assert_eq!(parse_flexible_timestamp_ns(Some(&json!(-5)), 9), 9);

        // RFC 6587 octet-counted, LF-framed without trailing newline, oversized line refusal, invalid UTF-8
        let mut r_eof = BufReader::new(std::io::Cursor::new(b"".as_slice()));
        assert_eq!(
            read_next_tcp_syslog_frame(&mut r_eof, 64, Duration::from_secs(1))
                .await
                .ok(),
            Some(None)
        );
        let mut r_no_nl = BufReader::new(std::io::Cursor::new(b"<14>hello".as_slice()));
        assert_eq!(
            read_next_tcp_syslog_frame(&mut r_no_nl, 64, Duration::from_secs(1))
                .await
                .ok(),
            Some(Some("<14>hello".to_string()))
        );
        let mut r_too_big =
            BufReader::new(std::io::Cursor::new(b"<14>0123456789abcdef\n".as_slice()));
        assert!(matches!(
            read_next_tcp_syslog_frame(&mut r_too_big, 8, Duration::from_secs(1)).await,
            Err(WireCodecError::TooLarge { max_bytes: 8 })
        ));
        let mut r_big_no_nl = BufReader::new(std::io::Cursor::new(b"0123456789abcdef".as_slice()));
        assert!(matches!(
            read_next_tcp_syslog_frame(&mut r_big_no_nl, 8, Duration::from_secs(1)).await,
            Err(WireCodecError::TooLarge { max_bytes: 8 })
        ));
    }
}
