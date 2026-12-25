use super::*;

// ============================================================================
// 4. Datadog Compatible Endpoints
// ============================================================================

pub(super) fn extract_datadog_token(
    headers: &HeaderMap,
    allow_tracer_auth: bool,
) -> Option<String> {
    let schemes = if allow_tracer_auth {
        DATADOG_TRACER_KEY_SCHEMES
    } else {
        DATADOG_KEY_SCHEMES
    };
    compatible_key(headers, schemes)
}

pub(super) async fn datadog_root_logs(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    // `/api/v2/logs` at root ONLY handles requests carrying `DD-API-KEY`.
    if header_str(&headers, "dd-api-key")
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    datadog_logs(State(state), headers, body).await
}

pub(super) async fn datadog_logs(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = extract_datadog_token(&headers, false);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Logs)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let entries = datadog_log_entries(&decoded)?;
    let mut unpacked = Unpacked::default();
    unpacked
        .records(entries.len(), 0)
        .map_err(datadog_too_large)?;
    let now = Utc::now();
    let now_ns = datetime_to_unix_nano(now);
    let mut grouped: BTreeMap<(String, String), Vec<OtlpLogRecord>> = BTreeMap::new();

    for entry in entries {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let msg = obj
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let raw_sev = obj
            .get("status")
            .or_else(|| obj.get("level"))
            .and_then(Value::as_str)
            .unwrap_or("info");
        let sev_num = {
            let n = log_severity_number_from_text(raw_sev);
            if n > 0 {
                n
            } else {
                9
            }
        };
        let time_ns = obj
            .get("timestamp")
            .or_else(|| obj.get("date"))
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
                    .map(|dt| datetime_to_unix_nano(dt.with_timezone(&Utc)))
                    .or_else(|| datadog_point_time(Some(v), now).map(datetime_to_unix_nano))
            })
            .unwrap_or(now_ns);
        let service = obj
            .get("service")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let host = obj
            .get("hostname")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let mut attrs = datadog_tags_to_key_values(
            &datadog_tag_list(obj.get("ddtags"), &mut unpacked)?,
            (!host.is_empty()).then_some(host.as_str()),
        );
        if let Some(src) = obj
            .get("ddsource")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            attrs.push(kv_str("datadog.source", src));
        }
        let mut trace_id = String::new();
        let mut span_id = String::new();
        if let Some(dd) = obj.get("dd").and_then(Value::as_object) {
            if let Some(t) = dd.get("trace_id").and_then(Value::as_str) {
                if let Some(hex) = normalize_hex_id(t, 32) {
                    trace_id = hex;
                }
            }
            if let Some(s) = dd.get("span_id").and_then(Value::as_str) {
                if let Some(hex) = normalize_hex_id(s, 16) {
                    span_id = hex;
                }
            }
        }
        // Preserve extra top-level fields as attributes
        for (k, v) in obj {
            if matches!(
                k.as_str(),
                "message"
                    | "status"
                    | "level"
                    | "service"
                    | "hostname"
                    | "ddtags"
                    | "ddsource"
                    | "timestamp"
                    | "date"
            ) {
                continue;
            }
            if let Some(s) = v.as_str() {
                attrs.push(kv_str(k, s));
            } else if !v.is_null() {
                attrs.push(kv_str(k, v.to_string()));
            }
        }
        grouped
            .entry((service, host))
            .or_default()
            .push(OtlpLogRecord {
                time_unix_nano: time_ns,
                observed_time_unix_nano: now_ns,
                severity_number: sev_num,
                severity_text: canonical_severity_text_for_number(sev_num).to_string(),
                body: Some(AnyValue::String(msg)),
                attributes: attrs,
                dropped_attributes_count: 0,
                flags: 0,
                trace_id,
                span_id,
                event_name: String::new(),
            });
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
                        name: "oneuptime-datadog-logs".to_string(),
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
            OverBudget::Dropped,
        )
        .await?;
    }

    Ok((StatusCode::ACCEPTED, Json(json!({}))).into_response())
}

pub(super) async fn datadog_series_v1(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = extract_datadog_token(&headers, false);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Metrics)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let req = datadog_series_to_otlp(&decoded, DatadogSeriesVersion::V1, false)?;
    if !req.resource_metrics.is_empty() {
        ingest_otlp_metrics(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await?;
    }

    Ok((StatusCode::ACCEPTED, Json(json!({ "status": "ok" }))).into_response())
}

pub(super) async fn datadog_series_v2(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = extract_datadog_token(&headers, false);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Metrics)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let is_proto = header_str(&headers, "content-type")
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("protobuf");
    let req = datadog_series_to_otlp(&decoded, DatadogSeriesVersion::V2, is_proto)?;
    if !req.resource_metrics.is_empty() {
        ingest_otlp_metrics(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await?;
    }

    Ok((StatusCode::ACCEPTED, Json(json!({ "errors": [] }))).into_response())
}

/// Which series payload a body is: v1 points are `[time, value]` arrays
/// and its host a field; v2 points are `{"timestamp", "value"}` objects
/// and its host a `{"type": "host"}` resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DatadogSeriesVersion {
    V1,
    V2,
}

/// A Datadog failure as Node answers one: `{"errors": [message]}`.
pub(super) fn datadog_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "errors": [message] }))).into_response()
}

/// The answer to a payload that comes to too much: the Agent drops it.
fn datadog_too_large(err: UnpackedTooLarge) -> Response {
    datadog_error(StatusCode::PAYLOAD_TOO_LARGE, &err.to_string())
}

/// A body that has to be JSON.
fn datadog_json(body: &[u8]) -> Result<Value, Response> {
    read_json(body, &mut Unpacked::default())
        .map_err(datadog_too_large)?
        .ok_or_else(|| datadog_error(StatusCode::BAD_REQUEST, "The body is not valid JSON."))
}

/// The entries of a Datadog log body, as Node's `DatadogIntake.parseLogBody`
/// reads one: a JSON array of logs, or one log; else newline-delimited JSON,
/// a log or an array of them a line, where a line that is neither is passed
/// over, unless no line is. An empty body holds no logs.
pub(super) fn datadog_log_entries(body: &[u8]) -> Result<Vec<Value>, Response> {
    let text = String::from_utf8_lossy(body);
    if text.trim_matches(js_is_space).is_empty() {
        return Ok(Vec::new());
    }
    let mut unpacked = Unpacked::default();
    let mut read =
        |text: &str| read_json(text.as_bytes(), &mut unpacked).map_err(datadog_too_large);
    if let Some(document) = read(&text)? {
        return match document {
            Value::Array(entries) => Ok(entries),
            Value::Object(_) => Ok(vec![document]),
            _ => Err(datadog_error(
                StatusCode::BAD_REQUEST,
                "The body is JSON, but neither a log nor an array of logs.",
            )),
        };
    }
    let mut entries = Vec::new();
    let mut readable = 0usize;
    for line in text
        .split('\n')
        .map(|line| line.trim_matches(js_is_space))
        .filter(|line| !line.is_empty())
    {
        match read(line)? {
            Some(Value::Array(logs)) => {
                readable += 1;
                entries.extend(logs);
            }
            Some(log @ Value::Object(_)) => {
                readable += 1;
                entries.push(log);
            }
            _ => {}
        }
    }
    if readable == 0 {
        return Err(datadog_error(
            StatusCode::BAD_REQUEST,
            "The body is not a JSON log, an array of logs, or NDJSON.",
        ));
    }
    Ok(entries)
}

/// Decodes a Datadog v1 or v2 series payload (JSON or protobuf `MetricPayload` on v2)
/// into a typed [`OtlpMetricsRequest`].
pub(super) fn datadog_series_to_otlp(
    body: &[u8],
    version: DatadogSeriesVersion,
    is_proto: bool,
) -> Result<OtlpMetricsRequest, Response> {
    let now = Utc::now();
    if is_proto && version == DatadogSeriesVersion::V2 {
        return decode_datadog_series_proto(body, now).map_err(|err| match err {
            WireCodecError::UnpackedTooLarge(err) => datadog_too_large(err),
            _ => datadog_error(
                StatusCode::BAD_REQUEST,
                "The body is not a valid Datadog MetricPayload protobuf.",
            ),
        });
    }

    let payload = datadog_json(body)?;
    let entries = match &payload {
        Value::Array(entries) => entries,
        Value::Object(record) => match record.get("series") {
            Some(Value::Array(entries)) => entries,
            _ => return Err(datadog_not_a_series_payload()),
        },
        _ => return Err(datadog_not_a_series_payload()),
    };
    let mut metrics = Vec::new();
    let mut unpacked = Unpacked::default();
    for entry in entries.iter().filter_map(Value::as_object) {
        let metric = datadog_text(entry.get("metric"));
        if metric.is_empty() {
            continue;
        }
        let host = match version {
            DatadogSeriesVersion::V1 => datadog_text(entry.get("host")),
            DatadogSeriesVersion::V2 => datadog_v2_host(entry.get("resources")),
        };
        let unit = datadog_text(entry.get("unit"));
        let attrs = datadog_tags_to_key_values(
            &datadog_tag_list(entry.get("tags"), &mut unpacked)?,
            (!host.is_empty()).then_some(host.as_str()),
        );
        let points = entry.get("points").and_then(Value::as_array);
        unpacked
            .records(points.map_or(0, Vec::len), attributes_bytes(&attrs))
            .map_err(datadog_too_large)?;
        let mut dps = Vec::new();
        for point in points.into_iter().flatten() {
            let (timestamp, value) = match (version, point) {
                (DatadogSeriesVersion::V1, Value::Array(pair)) => (pair.first(), pair.get(1)),
                (DatadogSeriesVersion::V2, Value::Object(point)) => {
                    (point.get("timestamp"), point.get("value"))
                }
                _ => (None, None),
            };
            let (Some(time), Some(value)) = (
                datadog_point_time(timestamp, now),
                datadog_point_value(value),
            ) else {
                continue;
            };
            dps.push(NumberDataPoint {
                attributes: attrs.clone(),
                start_time_unix_nano: 0,
                time_unix_nano: datetime_to_unix_nano(time),
                value: Some(NumberValue::Double(value)),
                exemplars: Vec::new(),
                flags: 0,
            });
        }
        if dps.is_empty() {
            continue;
        }
        let is_count = matches!(
            entry.get("type"),
            Some(Value::Number(n)) if n.as_u64() == Some(1)
        ) || matches!(
            entry.get("type").and_then(Value::as_str),
            Some(s) if s.eq_ignore_ascii_case("count")
        );
        let data = if is_count {
            OtlpMetricData::Sum {
                data_points: dps,
                aggregation_temporality: 1,
                is_monotonic: true,
            }
        } else {
            OtlpMetricData::Gauge(dps)
        };
        metrics.push(OtlpMetric {
            name: metric,
            description: String::new(),
            unit,
            data,
        });
    }
    if metrics.is_empty() {
        return Ok(OtlpMetricsRequest::default());
    }
    Ok(OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: None,
            scope_metrics: vec![ScopeMetrics {
                scope: Some(InstrumentationScope {
                    name: "oneuptime-datadog-series".to_string(),
                    ..InstrumentationScope::default()
                }),
                metrics,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    })
}

pub(super) fn datadog_not_a_series_payload() -> Response {
    datadog_error(
        StatusCode::BAD_REQUEST,
        r#"The body is not a Datadog series payload ({"series": [...]})."#,
    )
}

/// Text as Node's `readText` reads it: trimmed, and "" for anything else.
pub(super) fn datadog_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

/// A v2 series' host: the name of its first `host` resource.
pub(super) fn datadog_v2_host(resources: Option<&Value>) -> String {
    let resources = resources.and_then(Value::as_array);
    resources
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .find_map(|resource| {
            let kind = datadog_text(resource.get("type"));
            let name = datadog_text(resource.get("name"));
            (kind.eq_ignore_ascii_case("host") && !name.is_empty()).then_some(name)
        })
        .unwrap_or_default()
}

/// A tag list as Node's `readTagList` reads one: an array's strings, or
/// `"a:b,c"` split at its commas.
pub(super) fn datadog_tag_list(
    value: Option<&Value>,
    unpacked: &mut Unpacked,
) -> Result<Vec<String>, Response> {
    let copy = |tag: &str| unpacked.copy(tag).map_err(datadog_too_large);
    match value {
        Some(Value::String(text)) => text.split(',').map(copy).collect(),
        Some(Value::Array(tags)) => tags.iter().filter_map(Value::as_str).map(copy).collect(),
        _ => Ok(Vec::new()),
    }
}

/// A point's time as Node's `pointTime` reads it: none, null or 0 is now;
/// a number or text is an epoch time (`datadog_epoch_nanos`); anything else,
/// and a time past what i64 nanoseconds hold, is no time and drops the point.
pub(super) fn datadog_point_time(
    timestamp: Option<&Value>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let text = match timestamp {
        None | Some(Value::Null) => return Some(now),
        Some(Value::Number(number)) => {
            let value = number.as_f64()?;
            if value == 0.0 {
                return Some(now);
            }
            if value < 0.0 {
                return None;
            }
            js::number_to_string(value)
        }
        Some(Value::String(text)) => text.trim().to_string(),
        Some(_) => return None,
    };
    let nanos = datadog_epoch_nanos(&text)?;
    Some(DateTime::from_timestamp_nanos(i64::try_from(nanos).ok()?))
}

/// Nanoseconds since the epoch from digits with an optional fraction, as
/// Node's `epochToUnixNano` reads them: up to 11 whole digits are seconds,
/// up to 14 milliseconds, 17 microseconds and 19 nanoseconds; more, or 0,
/// is no time.
pub(super) fn datadog_epoch_nanos(text: &str) -> Option<i128> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || (text.contains('.') && !digits(fraction)) {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    let fraction_digits: usize = match whole.len() {
        0..=11 => 9,
        12..=14 => 6,
        15..=17 => 3,
        18..=19 => 0,
        _ => return None,
    };
    let scale = 10_i128.pow(u32::try_from(fraction_digits).ok()?);
    let kept: String = fraction.chars().take(fraction_digits).collect();
    let fraction_value = format!("{kept:0<fraction_digits$}");
    let nanos =
        whole.parse::<i128>().unwrap_or(0) * scale + fraction_value.parse::<i128>().unwrap_or(0);
    (nanos != 0).then_some(nanos)
}

/// A point's value as Node's `pointValue` reads it: a number, or text that
/// is one.
pub(super) fn datadog_point_value(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::String(text) => numeric_text_value(text),
        other => other.as_f64(),
    }
}

/// The Agent's distribution metrics: decodes protobuf `SketchPayload`
/// (`agent_payload.proto`) into OTLP Summary points, as well as JSON fallback payloads.
pub(super) async fn datadog_sketches(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = extract_datadog_token(&headers, false);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Metrics)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let now = Utc::now();
    let now_ns = datetime_to_unix_nano(now);
    let json = read_json(&decoded, &mut Unpacked::default()).map_err(datadog_too_large)?;
    let req = if let Some(val) = json {
        let mut metrics = Vec::new();
        let mut unpacked = Unpacked::default();
        if let Some(sketches) = val.get("sketches").and_then(Value::as_array) {
            for sk in sketches {
                unpacked.records(1, 0).map_err(datadog_too_large)?;
                let metric = sk
                    .get("metric")
                    .and_then(Value::as_str)
                    .unwrap_or("dd.sketch");
                let avg = sk.get("avg").and_then(Value::as_f64).unwrap_or(0.0);
                let host = sk.get("host").and_then(Value::as_str);
                let tags = datadog_tag_list(sk.get("tags"), &mut unpacked)?;
                let attrs = datadog_tags_to_key_values(&tags, host);
                metrics.push(OtlpMetric {
                    name: metric.to_string(),
                    description: String::new(),
                    unit: String::new(),
                    data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                        attributes: attrs,
                        start_time_unix_nano: 0,
                        time_unix_nano: now_ns,
                        value: Some(NumberValue::Double(avg)),
                        exemplars: Vec::new(),
                        flags: 0,
                    }]),
                });
            }
        }
        if metrics.is_empty() {
            OtlpMetricsRequest::default()
        } else {
            OtlpMetricsRequest {
                resource_metrics: vec![ResourceMetrics {
                    resource: None,
                    scope_metrics: vec![ScopeMetrics {
                        scope: Some(InstrumentationScope {
                            name: "oneuptime-datadog-sketches".to_string(),
                            ..InstrumentationScope::default()
                        }),
                        metrics,
                        schema_url: String::new(),
                    }],
                    schema_url: String::new(),
                }],
            }
        }
    } else {
        match decode_datadog_sketches_proto(&decoded, now) {
            Err(WireCodecError::UnpackedTooLarge(err)) => return Err(datadog_too_large(err)),
            sketches => sketches.unwrap_or_default(),
        }
    };

    if !req.resource_metrics.is_empty() {
        ingest_otlp_metrics(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await?;
    }
    Ok((StatusCode::ACCEPTED, Json(json!({}))).into_response())
}

pub(super) async fn datadog_check_run(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = extract_datadog_token(&headers, false);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Metrics)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let val = datadog_json(&decoded)?;
    let checks: Vec<Value> = match val {
        Value::Array(arr) => arr,
        Value::Object(_) => vec![val],
        _ => {
            return Err(datadog_error(
                StatusCode::BAD_REQUEST,
                "The body is not a Datadog check run, nor an array of them.",
            ))
        }
    };
    let now = Utc::now();
    let mut unpacked = Unpacked::default();
    let metrics = checks
        .into_iter()
        .map(|chk| {
            unpacked.records(1, 0).map_err(datadog_too_large)?;
            let name = chk
                .get("check")
                .and_then(Value::as_str)
                .unwrap_or("service");
            let status_num = chk.get("status").and_then(Value::as_f64).unwrap_or(0.0);
            let time = datadog_point_time(chk.get("timestamp"), now).unwrap_or(now);
            let mut attrs = datadog_tags_to_key_values(
                &datadog_tag_list(chk.get("tags"), &mut unpacked)?,
                chk.get("host_name").and_then(Value::as_str),
            );
            if let Some(msg) = chk
                .get("message")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                attrs.push(kv_str("datadog.check.message", msg));
            }
            Ok(OtlpMetric {
                name: format!("datadog.check.{name}"),
                description: String::new(),
                unit: String::new(),
                data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                    attributes: attrs,
                    start_time_unix_nano: 0,
                    time_unix_nano: datetime_to_unix_nano(time),
                    value: Some(NumberValue::Double(status_num)),
                    exemplars: Vec::new(),
                    flags: 0,
                }]),
            })
        })
        .collect::<Result<Vec<_>, Response>>()?;

    if !metrics.is_empty() {
        let req = OtlpMetricsRequest {
            resource_metrics: vec![ResourceMetrics {
                resource: None,
                scope_metrics: vec![ScopeMetrics {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-datadog-check".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    metrics,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
        };
        ingest_otlp_metrics(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await?;
    }

    Ok((StatusCode::ACCEPTED, Json(json!({ "status": "ok" }))).into_response())
}

/// The Agent's key check: `{ valid: true }` behind the ingest guard, whose
/// refusals are its own. The Agent puts its key in the query here (`?api_key=`),
/// and nowhere else.
pub(super) async fn datadog_validate(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
) -> Result<Response, Response> {
    let token = extract_datadog_token(&headers, false).or_else(|| {
        let (_, key) = query.iter().find(|(name, _)| name == "api_key")?;
        usable_key(key).map(|key| normalize_key(&key))
    });
    authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    Ok((StatusCode::OK, Json(json!({ "valid": true }))).into_response())
}

pub(super) async fn datadog_accept_metadata(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let token = extract_datadog_token(&headers, false);
    authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    Ok((StatusCode::ACCEPTED, Json(json!({}))).into_response())
}

pub(super) async fn datadog_accept_stats(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let token = extract_datadog_token(&headers, false);
    authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

/// Which traces route a request came in on: what it may authenticate with
/// and how a batch taken is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DatadogTracesRoute {
    /// `/api/v0.2/traces`, the Agent's: DD-API-KEY only.
    Agent,
    /// `/v0.3/traces`, a tracer's: answered with "OK\n".
    TracerV03,
    /// `/v0.4/traces` and `/v0.5/traces`: answered with the sampling rates
    /// by service, none.
    Tracer,
}

impl DatadogTracesRoute {
    /// Node's answer to a batch taken (DatadogIngestService).
    fn taken(self) -> Response {
        match self {
            Self::Agent => (StatusCode::ACCEPTED, Json(json!({}))).into_response(),
            Self::TracerV03 => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "OK\n",
            )
                .into_response(),
            Self::Tracer => {
                (StatusCode::OK, Json(json!({ "rate_by_service": {} }))).into_response()
            }
        }
    }
}

pub(super) async fn datadog_agent_traces(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    handle_datadog_traces(state, headers, body, DatadogTracesRoute::Agent).await
}

pub(super) async fn datadog_tracer_traces_v03(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    handle_datadog_traces(state, headers, body, DatadogTracesRoute::TracerV03).await
}

pub(super) async fn datadog_tracer_traces(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    handle_datadog_traces(state, headers, body, DatadogTracesRoute::Tracer).await
}

/// Datadog traces: decodes Protobuf (`AgentPayload` + `IdxTracerPayload` on `/api/v0.2/traces`),
/// MessagePack (v0.3/v0.4/v0.5), and JSON into typed OTLP spans routed through the unified pipeline.
pub(super) async fn handle_datadog_traces(
    state: TelemetryState,
    headers: HeaderMap,
    body: Bytes,
    route: DatadogTracesRoute,
) -> Result<Response, Response> {
    let allow_tracer_auth = route != DatadogTracesRoute::Agent;
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = extract_datadog_token(&headers, allow_tracer_auth);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Traces)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let content_type = header_str(&headers, "content-type").unwrap_or("");
    let is_agent = route == DatadogTracesRoute::Agent;
    let is_v05 = header_str(&headers, "x-datadog-trace-version").is_some_and(|v| v.contains("0.5"));
    let otlp_traces =
        decode_datadog_traces_payload(content_type, &decoded, is_agent, is_v05, Utc::now())
            .map_err(datadog_too_large)?;

    if !otlp_traces.resource_spans.is_empty() {
        ingest_otlp_traces(
            &state,
            &policy,
            &headers,
            &otlp_traces,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await?;
    }

    Ok(route.taken())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{KeyType, TelemetryKeyPolicy};
    use axum::http::HeaderValue;

    #[tokio::test]
    async fn datadog_logs_and_helpers_cover_timestamps_trace_ids_and_extra_fields(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (state, keys, buffer, _, _) = TelemetryState::in_memory();
        keys.upsert_key(TelemetryKeyPolicy {
            id: "k-dd".to_string(),
            project_id: "p-dd".to_string(),
            secret_key: "dd-secret".to_string(),
            key_type: KeyType::Server,
            enabled: true,
            expired: false,
            pinned_service_name: None,
            allowed_origins: vec![],
            requests_per_minute_limit: None,
            vercel_webhook_secret: None,
        });
        let logs = json!([
            {
                "message": "order failed",
                "status": "unknown-level",
                "timestamp": "2026-05-01T12:00:00Z",
                "service": "checkout",
                "hostname": "web-1",
                "ddtags": "env:prod,tier:api",
                "ddsource": "nodejs",
                "dd": {
                    "trace_id": "0123456789abcdef0123456789abcdef",
                    "span_id": "0123456789abcdef"
                },
                "http_status": 502,
                "region": "us-east-1",
                "ignored_null": null
            },
            {
                "message": "second entry",
                "date": 1_700_000_000_000i64,
                "service": "checkout"
            }
        ]);
        let mut headers = HeaderMap::new();
        headers.insert("dd-api-key", HeaderValue::from_static("dd-secret"));
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        let resp = datadog_logs(State(state), headers, Bytes::from(logs.to_string()))
            .await
            .map_err(|_| "datadog_logs failed")?;
        assert_eq!(resp.status(), StatusCode::ACCEPTED);
        let rows = buffer.rows_for_table("LogItemV3");
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .any(|r| r.get("traceId") == Some(&json!("0123456789abcdef0123456789abcdef"))));
        Ok(())
    }
}
