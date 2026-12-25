use super::*;

// ============================================================================
// 3. Splunk HEC (`/services/collector*`)
// ============================================================================

#[derive(Debug, Deserialize, Default)]
pub(super) struct SplunkHecQuery {
    host: Option<String>,
    source: Option<String>,
    sourcetype: Option<String>,
    index: Option<String>,
    channel: Option<String>,
    time: Option<String>,
}

pub(super) fn splunk_json(status: StatusCode, text: &str, code: u32) -> Response {
    (status, Json(json!({ "text": text, "code": code }))).into_response()
}

pub(super) fn splunk_invalid_event(text: &str, code: u32, event_num: usize) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "text": text,
            "code": code,
            "invalid-event-number": event_num,
        })),
    )
        .into_response()
}

pub(super) fn splunk_shed_response(retry_after: u64) -> Response {
    let mut resp = splunk_json(StatusCode::SERVICE_UNAVAILABLE, "Server is busy", 9);
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(retry_after.max(1)));
    resp
}

/// The answer to a request that comes to too much. Splunk has no code of its own for it: 6 says
/// that the data is not as it should be.
fn splunk_too_large(err: UnpackedTooLarge) -> Response {
    splunk_json(StatusCode::PAYLOAD_TOO_LARGE, &err.to_string(), 6)
}

/// The answer to events that were not stored: they are sent again, unless they are too many.
fn splunk_not_stored(refusal: Response) -> Response {
    if refusal.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return refusal;
    }
    splunk_shed_response(5)
}

/// HEC's key, checked as every ingest route's is (`TelemetryIngest`): Node
/// moves it to x-oneuptime-token and refuses it in the guard's own words.
pub(super) async fn authenticate_splunk(
    state: &TelemetryState,
    headers: &HeaderMap,
) -> Result<crate::auth::TelemetryKeyPolicy, Response> {
    let token = compatible_key(headers, SPLUNK_KEY_SCHEMES);
    authenticate_http(
        state.key_store.as_ref(),
        headers,
        token.as_deref(),
        TelemetryIngestSurface::SplunkHec,
    )
    .await
}

pub(super) async fn splunk_hec_health() -> Response {
    splunk_json(StatusCode::OK, "HEC is healthy", 17)
}

pub(super) async fn splunk_hec_events(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    Query(query): Query<SplunkHecQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let policy = authenticate_splunk(&state, &headers).await?;

    // Refused when every signal it may carry is shed, counted under the first.
    if let (Some(logs), Some(metrics)) = (
        state
            .shedding
            .check_shed_refusal(&policy.project_id, IngestSignal::Logs),
        state
            .shedding
            .check_shed_refusal(&policy.project_id, IngestSignal::Metrics),
    ) {
        logs.count(refused_key(&policy));
        return Ok(splunk_shed_response(
            logs.retry_after_seconds.max(metrics.retry_after_seconds),
        ));
    }

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let text = String::from_utf8_lossy(&decoded);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(splunk_json(StatusCode::BAD_REQUEST, "No data", 5));
    }
    Unpacked::default()
        .json(trimmed.as_bytes())
        .map_err(splunk_too_large)?;

    let events: Vec<Value> = if trimmed.starts_with('[') {
        match js_json::from_str::<Vec<Value>>(trimmed) {
            Ok(arr) if arr.is_empty() => {
                return Ok(splunk_json(StatusCode::BAD_REQUEST, "No data", 5))
            }
            Ok(arr) => arr,
            Err(_) => return Ok(splunk_invalid_event("Invalid data format", 6, 0)),
        }
    } else {
        let (events, refusal) = js_json::documents(trimmed);
        if refusal.is_some() {
            return Ok(splunk_invalid_event("Invalid data format", 6, events.len()));
        }
        events
    };

    let now = Utc::now();
    let now_ns = datetime_to_unix_nano(now);
    let mut log_records: Vec<OtlpLogRecord> = Vec::new();
    let mut metrics: Vec<OtlpMetric> = Vec::new();
    let mut unpacked = Unpacked::default();

    for (idx, item) in events.into_iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Ok(splunk_invalid_event("Invalid data format", 6, idx));
        };
        let Some(ev_field) = obj.get("event") else {
            return Ok(splunk_invalid_event("Event field is required", 12, idx));
        };
        let is_blank = match ev_field {
            Value::Null => true,
            Value::String(s) => s.trim().is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::Object(m) => m.is_empty(),
            _ => false,
        };
        if is_blank {
            return Ok(splunk_invalid_event("Event field cannot be blank", 13, idx));
        }

        let time_ns = obj
            .get("time")
            .and_then(splunk_timestamp_ns)
            .unwrap_or(now_ns);

        let mut attrs: Vec<KeyValue> = Vec::new();
        if let Some(h) = obj
            .get("host")
            .and_then(Value::as_str)
            .or(query.host.as_deref())
            .filter(|s| !s.is_empty())
        {
            attrs.push(kv_str("host.name", h));
        }
        if let Some(s) = obj
            .get("source")
            .and_then(Value::as_str)
            .or(query.source.as_deref())
            .filter(|s| !s.is_empty())
        {
            attrs.push(kv_str("com.splunk.source", s));
        }
        if let Some(st) = obj
            .get("sourcetype")
            .and_then(Value::as_str)
            .or(query.sourcetype.as_deref())
            .filter(|s| !s.is_empty())
        {
            attrs.push(kv_str("com.splunk.sourcetype", st));
        }
        if let Some(ix) = obj
            .get("index")
            .and_then(Value::as_str)
            .or(query.index.as_deref())
            .filter(|s| !s.is_empty())
        {
            attrs.push(kv_str("com.splunk.index", ix));
        }
        if let Some(ch) = query.channel.as_deref().filter(|s| !s.is_empty()) {
            attrs.push(kv_str("com.splunk.channel", ch));
        }
        // Every event has its own copy of what the query names.
        unpacked
            .records(1, attributes_bytes(&attrs))
            .map_err(splunk_too_large)?;

        let fields = obj.get("fields").and_then(Value::as_object);
        if ev_field.as_str() == Some("metric") {
            // Preserve all non-metric fields as datapoint attributes
            if let Some(fmap) = fields {
                for (k, v) in fmap {
                    if k == "metric_name" || k == "_value" || k.starts_with("metric_name:") {
                        continue;
                    }
                    if let Some(s) = v.as_str() {
                        attrs.push(kv_str(k, s));
                    } else if !v.is_null() {
                        attrs.push(kv_str(k, v.to_string()));
                    }
                }
            }
            let measurements = splunk_measurements(fields);
            unpacked
                .records(measurements.len(), attributes_bytes(&attrs))
                .map_err(splunk_too_large)?;
            for (name, value) in measurements {
                metrics.push(OtlpMetric {
                    name,
                    description: String::new(),
                    unit: String::new(),
                    data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                        attributes: attrs.clone(),
                        start_time_unix_nano: 0,
                        time_unix_nano: time_ns,
                        value: Some(NumberValue::Double(value)),
                        exemplars: Vec::new(),
                        flags: 0,
                    }]),
                });
            }
        } else {
            // Preserve all custom `fields` and nested `event` object keys as attributes
            let mut sev_hint: Option<String> = None;
            if let Some(fmap) = fields {
                for (k, v) in fmap {
                    if sev_hint.is_none()
                        && matches!(k.as_str(), "level" | "severity" | "lvl" | "log_level")
                    {
                        sev_hint = v.as_str().map(ToString::to_string);
                    }
                    if let Some(s) = v.as_str() {
                        attrs.push(kv_str(k, s));
                    } else if !v.is_null() {
                        attrs.push(kv_str(k, v.to_string()));
                    }
                }
            }
            let body_text = match ev_field {
                Value::String(s) => s.clone(),
                Value::Object(m) => {
                    for (k, v) in m {
                        if matches!(k.as_str(), "message" | "msg" | "log") {
                            continue;
                        }
                        if sev_hint.is_none()
                            && matches!(k.as_str(), "level" | "severity" | "lvl" | "log_level")
                        {
                            sev_hint = v.as_str().map(ToString::to_string);
                        }
                        if let Some(s) = v.as_str() {
                            attrs.push(kv_str(k, s));
                        } else if !v.is_null() {
                            attrs.push(kv_str(k, v.to_string()));
                        }
                    }
                    m.get("message")
                        .or_else(|| m.get("msg"))
                        .or_else(|| m.get("log"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| ev_field.to_string())
                }
                other => other.to_string(),
            };
            let sev_num = sev_hint
                .as_deref()
                .map(log_severity_number_from_text)
                .filter(|&n| n > 0)
                .unwrap_or(9);
            log_records.push(OtlpLogRecord {
                time_unix_nano: time_ns,
                observed_time_unix_nano: now_ns,
                severity_number: sev_num,
                severity_text: canonical_severity_text_for_number(sev_num).to_string(),
                body: Some(AnyValue::String(body_text)),
                attributes: attrs,
                dropped_attributes_count: 0,
                flags: 0,
                trace_id: String::new(),
                span_id: String::new(),
                event_name: String::new(),
            });
        }
    }

    if !log_records.is_empty() {
        let req = OtlpLogsRequest {
            resource_logs: vec![ResourceLogs {
                resource: None,
                scope_logs: vec![ScopeLogs {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-splunk-hec".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    log_records,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
        };
        ingest_otlp_logs(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await
        .map_err(splunk_not_stored)?;
    }
    if !metrics.is_empty() {
        let req = OtlpMetricsRequest {
            resource_metrics: vec![ResourceMetrics {
                resource: None,
                scope_metrics: vec![ScopeMetrics {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-splunk-hec".to_string(),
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
        .await
        .map_err(splunk_not_stored)?;
    }

    Ok(splunk_json(StatusCode::OK, "Success", 0))
}

pub(super) fn splunk_timestamp_ns(val: &Value) -> Option<u64> {
    let secs = match val {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if !secs.is_finite() || secs <= 0.0 {
        return None;
    }
    Some((secs * 1_000_000_000.0) as u64)
}

/// A metric event's measurements as Node's `measurementsOf` and
/// `readMetricValue` read them: `metric_name` with `_value`, then each
/// `metric_name:<name>` with its own value. A name is trimmed and a blank
/// one passed over; a value is a number, or numeric text of at most 64
/// characters ("42", "0.5", "1e3"); "NaN", "+Inf" and anything else are no
/// value.
pub(super) fn splunk_measurements(fields: Option<&Map<String, Value>>) -> Vec<(String, f64)> {
    let Some(fields) = fields else {
        return Vec::new();
    };
    let single = fields
        .get("metric_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| (name, fields.get("_value")));
    let prefixed = fields.iter().filter_map(|(key, value)| {
        let name = key.strip_prefix("metric_name:")?.trim();
        (!name.is_empty()).then_some((name, Some(value)))
    });
    single
        .into_iter()
        .chain(prefixed)
        .filter_map(|(name, value)| Some((name.to_string(), splunk_metric_value(value?)?)))
        .collect()
}

pub(super) fn splunk_metric_value(value: &Value) -> Option<f64> {
    match value {
        Value::String(text) => (text.trim().len() <= 64)
            .then(|| numeric_text_value(text))
            .flatten(),
        other => other.as_f64(),
    }
}

/// The number `text` (trimmed) writes, when it is one as Node's NUMBER_TEXT
/// / NUMERIC_TEXT reads numbers, `[+-]?(\d+(\.\d*)?|\.\d+)([eE][+-]?\d+)?`,
/// and finite.
pub(super) fn numeric_text_value(text: &str) -> Option<f64> {
    let text = text.trim();
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (unsigned, None),
    };
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mantissa_ok =
        digits(whole) && digits(fraction) && !(whole.is_empty() && fraction.is_empty());
    let exponent_ok = exponent.is_none_or(|exponent| {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        !exponent.is_empty() && digits(exponent)
    });
    (mantissa_ok && exponent_ok)
        .then(|| text.parse::<f64>().ok())
        .flatten()
        .filter(|value| value.is_finite())
}

pub(super) async fn splunk_hec_raw(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    Query(query): Query<SplunkHecQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let policy = authenticate_splunk(&state, &headers).await?;
    if let Some(shed) = state
        .shedding
        .check_shed_refusal(&policy.project_id, IngestSignal::Logs)
    {
        shed.count(refused_key(&policy));
        return Ok(splunk_shed_response(shed.retry_after_seconds));
    }

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let text = String::from_utf8_lossy(&decoded);
    let now_ns = datetime_to_unix_nano(Utc::now());
    let query_time_ns = query
        .time
        .as_deref()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|secs| secs.is_finite() && *secs > 0.0)
        .map(|secs| (secs * 1_000_000_000.0) as u64)
        .unwrap_or(now_ns);
    let mut attrs: Vec<KeyValue> = Vec::new();
    if let Some(h) = query.host.filter(|s| !s.is_empty()) {
        attrs.push(kv_str("host.name", h));
    }
    if let Some(s) = query.source.filter(|s| !s.is_empty()) {
        attrs.push(kv_str("com.splunk.source", s));
    }
    if let Some(st) = query.sourcetype.filter(|s| !s.is_empty()) {
        attrs.push(kv_str("com.splunk.sourcetype", st));
    }
    if let Some(ix) = query.index.filter(|s| !s.is_empty()) {
        attrs.push(kv_str("com.splunk.index", ix));
    }
    if let Some(ch) = query.channel.filter(|s| !s.is_empty()) {
        attrs.push(kv_str("com.splunk.channel", ch));
    }

    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    Unpacked::default()
        .records(lines.len(), attributes_bytes(&attrs))
        .map_err(splunk_too_large)?;
    let log_records: Vec<OtlpLogRecord> = lines
        .into_iter()
        .map(|line| {
            let first = line
                .split(|c: char| !c.is_ascii_alphanumeric())
                .find(|w| !w.is_empty())
                .unwrap_or("");
            let sev_num = {
                let n = log_severity_number_from_text(first);
                if n > 0 {
                    n
                } else {
                    9
                }
            };
            OtlpLogRecord {
                time_unix_nano: query_time_ns,
                observed_time_unix_nano: now_ns,
                severity_number: sev_num,
                severity_text: canonical_severity_text_for_number(sev_num).to_string(),
                body: Some(AnyValue::String(line.to_string())),
                attributes: attrs.clone(),
                dropped_attributes_count: 0,
                flags: 0,
                trace_id: String::new(),
                span_id: String::new(),
                event_name: String::new(),
            }
        })
        .collect();

    if !log_records.is_empty() {
        let req = OtlpLogsRequest {
            resource_logs: vec![ResourceLogs {
                resource: None,
                scope_logs: vec![ScopeLogs {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-splunk-hec-raw".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    log_records,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
        };
        ingest_otlp_logs(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await
        .map_err(splunk_not_stored)?;
    }

    Ok(splunk_json(StatusCode::OK, "Success", 0))
}

// ============================================================================
// 5. Sentry (`POST /sentry/api/{sentryProjectId}/{envelope,store}`)
// ============================================================================

#[derive(Debug, Deserialize, Default)]
pub(super) struct SentryQuery {
    sentry_key: Option<String>,
}

/// The key of a Sentry SDK's request: `X-Sentry-Auth: Sentry sentry_key=<key>, ...`
/// (server SDKs), else `?sentry_key=<key>` (browser SDKs, so a report is a
/// simple request with no CORS preflight); a key in OneUptime's own headers
/// wins, as on every compatible endpoint.
pub(super) fn extract_sentry_key(headers: &HeaderMap, query: &SentryQuery) -> Option<String> {
    oneuptime_header_key(headers).or_else(|| {
        sentry_auth_key(headers)
            .or_else(|| query.sentry_key.as_deref().and_then(usable_key))
            .map(|key| normalize_key(&key))
    })
}

/// `sentry_key` among the comma-separated pairs of `X-Sentry-Auth`, after an
/// optional leading `Sentry` word, any case.
pub(super) fn sentry_auth_key(headers: &HeaderMap) -> Option<String> {
    let header = header_str(headers, "x-sentry-auth")?.trim();
    let pairs = match header.get(..6) {
        Some(word) if word.eq_ignore_ascii_case("sentry") => {
            let rest = header[6..].trim_start();
            if rest.len() < header.len() - 6 {
                rest
            } else {
                header
            }
        }
        _ => header,
    };
    pairs.split(',').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        // The first sentry_key pair decides, even when it holds no key.
        name.trim()
            .eq_ignore_ascii_case("sentry_key")
            .then(|| usable_key(value))
    })?
}

pub(super) async fn resolve_sentry_materialize_context(
    pool: &PgPool,
    project_id: &str,
    resource: Option<&OtlpResource>,
    pinned_service: Option<&str>,
    header_service: Option<&str>,
    now: DateTime<Utc>,
) -> (Option<OtlpResource>, RowMaterializeContext) {
    let override_svc = pinned_service
        .or(header_service)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let effective_res = match (resource, override_svc) {
        (Some(res), None) => Some(res.clone()),
        (Some(res), Some(svc)) => {
            let mut out = res.clone();
            out.attributes.retain(|kv| kv.key != "service.name");
            out.attributes.push(kv_str("service.name", svc));
            Some(out)
        }
        (None, Some(svc)) => Some(OtlpResource {
            attributes: vec![kv_str("service.name", svc)],
            dropped_attributes_count: 0,
        }),
        (None, None) => None,
    };

    let mut res_map = BTreeMap::new();
    if let Some(ref res) = effective_res {
        for kv in &res.attributes {
            res_map.insert(kv.key.clone(), kv.value.to_attr_string());
        }
    }
    let explicit_service_name = res_map
        .get("service.name")
        .cloned()
        .filter(|s| !s.trim().is_empty());
    let service_name = explicit_service_name
        .clone()
        .unwrap_or_else(|| UNKNOWN_SERVICE_NAME.to_string());

    let mut primary_entity_id = project_id.to_string();
    let mut retention_days = DEFAULT_TELEMETRY_RETENTION_DAYS;
    if let Some(ref svc_name) = explicit_service_name {
        if Uuid::parse_str(project_id).is_ok() {
            let store = PgTelemetryServiceStore::new(pool.clone());
            let found = match store.find_service(project_id, svc_name).await {
                Ok(Some(res)) => Some(res),
                Ok(None) => store.create_service(project_id, svc_name).await.ok(),
                Err(_) => None,
            };
            if let Some(res) = found {
                primary_entity_id = res.service_id;
                // The service's own days count only while `telemetry-retention` is active
                // (`applyRetentionOverrideEdition`).
                let own_days = RetentionOverrides {
                    resource_days: res.retain_telemetry_data_for_days,
                    ..RetentionOverrides::default()
                }
                .counted()
                .resource_days;
                if let Some(days) = own_days.filter(|&d| d > 0) {
                    retention_days = days;
                }
            }
        }
    }

    let (entity_keys, scalar_entity_keys) = extract_resource_entity_keys(project_id, &res_map);
    let mut resource_stamps = BTreeMap::new();
    resource_stamps.insert(
        "oneuptime.service.id".to_string(),
        primary_entity_id.clone(),
    );
    resource_stamps.insert("oneuptime.service.name".to_string(), service_name);
    let ctx = RowMaterializeContext {
        project_id: project_id.to_string(),
        primary_entity_id,
        primary_entity_type: SERVICE_ENTITY_TYPE.to_string(),
        entity_keys,
        scalar_entity_keys,
        resource_stamps,
        retention_days,
        now,
    };
    (effective_res, ctx)
}

pub(super) async fn write_sentry_decoded(
    state: &TelemetryState,
    policy: &crate::auth::TelemetryKeyPolicy,
    headers: &HeaderMap,
    decoded: &DecodedSentryPayload,
    payload_bytes: u64,
) -> Result<(), Response> {
    let otlp_handles_pg_exceptions = state
        .otlp_service
        .as_ref()
        .is_some_and(|svc| svc.service_resolver.pg_pool().is_some());

    if otlp_handles_pg_exceptions || state.pg_pool.is_none() {
        if !decoded.traces.resource_spans.is_empty() {
            ingest_otlp_traces(
                state,
                policy,
                headers,
                &decoded.traces,
                payload_bytes,
                OverBudget::Dropped,
            )
            .await?;
        }
        if !decoded.logs.resource_logs.is_empty() {
            ingest_otlp_logs(
                state,
                policy,
                headers,
                &decoded.logs,
                payload_bytes,
                OverBudget::Dropped,
            )
            .await?;
        }
        if !decoded.profiles.resource_profiles.is_empty() {
            ingest_otlp_profiles(
                state,
                policy,
                headers,
                &decoded.profiles,
                payload_bytes,
                OverBudget::Dropped,
            )
            .await?;
        }
        return Ok(());
    }

    let Some(pool) = state.pg_pool.as_ref() else {
        return Ok(());
    };
    let svc_hdr = service_name_header(headers);
    let now = Utc::now();

    if !decoded.traces.resource_spans.is_empty() {
        let mut span_rows = Vec::new();
        let mut exc_pairs: Vec<(ExceptionItemV3, OccurrenceFingerprints)> = Vec::new();
        for rs in &decoded.traces.resource_spans {
            let (effective_res, ctx) = resolve_sentry_materialize_context(
                pool,
                &policy.project_id,
                rs.resource.as_ref(),
                policy.pinned_service_name.as_deref(),
                svc_hdr,
                now,
            )
            .await;
            for ss in &rs.scope_spans {
                for sp in &ss.spans {
                    let mut row = span_to_row(sp, effective_res.as_ref(), ss.scope.as_ref(), &ctx);
                    if !apply_span_repairs(&mut row) {
                        continue;
                    }
                    let extracted = extract_exceptions_with_fingerprints_from_span(
                        &row,
                        None,
                        "",
                        now,
                        ctx.retention_days,
                    );
                    exc_pairs.extend(extracted);
                    if let Ok(val) = serde_json::to_value(&row) {
                        span_rows.push(val);
                    }
                }
            }
        }

        let exc_payloads = resolve_exception_items_in_pg(pool, &mut exc_pairs, &[]).await;

        if state.otlp_service.is_some() {
            ingest_otlp_traces(
                state,
                policy,
                headers,
                &decoded.traces,
                payload_bytes,
                OverBudget::Dropped,
            )
            .await?;
        } else if count_batch(
            budget_gate(state),
            &policy.project_id,
            &policy.id,
            BudgetSignal::Traces,
            payload_bytes,
            OverBudget::Dropped,
        )
        .await?
        .is_some()
        {
            let exc_json: Vec<Value> = exc_pairs
                .into_iter()
                .filter_map(|(row, _)| serde_json::to_value(&row).ok())
                .collect();
            write_rows_http(state.ingest_buffer.as_ref(), "SpanItemV3", &span_rows).await?;
            write_rows_http(state.ingest_buffer.as_ref(), "ExceptionItemV3", &exc_json).await?;
        }

        if !exc_payloads.is_empty() {
            if let Err(err) =
                save_or_update_telemetry_exceptions_batch(pool, &exc_payloads, now).await
            {
                tracing::warn!(
                    project_id = %policy.project_id,
                    count = exc_payloads.len(),
                    error = %err,
                    "Failed to upsert TelemetryException issues from Sentry traces"
                );
            }
        }
    }

    if !decoded.logs.resource_logs.is_empty() {
        let mut log_rows = Vec::new();
        let mut exc_pairs: Vec<(ExceptionItemV3, OccurrenceFingerprints)> = Vec::new();
        let mut exc_stored_only: Vec<Vec<String>> = Vec::new();
        for rl in &decoded.logs.resource_logs {
            let (effective_res, ctx) = resolve_sentry_materialize_context(
                pool,
                &policy.project_id,
                rl.resource.as_ref(),
                policy.pinned_service_name.as_deref(),
                svc_hdr,
                now,
            )
            .await;
            for sl in &rl.scope_logs {
                for record in &sl.log_records {
                    let mut row =
                        log_record_to_row(record, effective_res.as_ref(), sl.scope.as_ref(), &ctx);
                    apply_special_log_parsers(&mut row, record.time_unix_nano > 0);
                    if let Some((exc, fps, stored_only)) = extract_exception_from_log_with_stored(
                        &row,
                        &row,
                        "",
                        now,
                        ctx.retention_days,
                    ) {
                        exc_pairs.push((exc, fps));
                        exc_stored_only.push(stored_only);
                    }
                    if let Ok(val) = serde_json::to_value(&row) {
                        log_rows.push(val);
                    }
                }
            }
        }

        let exc_payloads =
            resolve_exception_items_in_pg(pool, &mut exc_pairs, &exc_stored_only).await;

        if state.otlp_service.is_some() {
            ingest_otlp_logs(
                state,
                policy,
                headers,
                &decoded.logs,
                payload_bytes,
                OverBudget::Dropped,
            )
            .await?;
        } else if count_batch(
            budget_gate(state),
            &policy.project_id,
            &policy.id,
            BudgetSignal::Logs,
            payload_bytes,
            OverBudget::Dropped,
        )
        .await?
        .is_some()
        {
            let exc_json: Vec<Value> = exc_pairs
                .into_iter()
                .filter_map(|(row, _)| serde_json::to_value(&row).ok())
                .collect();
            write_rows_http(state.ingest_buffer.as_ref(), "LogItemV3", &log_rows).await?;
            write_rows_http(state.ingest_buffer.as_ref(), "ExceptionItemV3", &exc_json).await?;
        }

        if !exc_payloads.is_empty() {
            if let Err(err) =
                save_or_update_telemetry_exceptions_batch(pool, &exc_payloads, now).await
            {
                tracing::warn!(
                    project_id = %policy.project_id,
                    count = exc_payloads.len(),
                    error = %err,
                    "Failed to upsert TelemetryException issues from Sentry logs"
                );
            }
        }
    }

    if !decoded.profiles.resource_profiles.is_empty() {
        ingest_otlp_profiles(
            state,
            policy,
            headers,
            &decoded.profiles,
            payload_bytes,
            OverBudget::Dropped,
        )
        .await?;
    }

    Ok(())
}

pub(super) async fn sentry_envelope(
    State(state): State<TelemetryState>,
    Path(_sentry_project_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<SentryQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let key = extract_sentry_key(&headers, &query);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        key.as_deref(),
        TelemetryIngestSurface::Sentry,
    )
    .await?;

    // Refused when every signal it may carry is shed, counted under the first.
    if let (Some(traces), Some(_), Some(_)) = (
        state
            .shedding
            .check_shed_refusal(&policy.project_id, IngestSignal::Traces),
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Logs),
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Profiles),
    ) {
        traces.count(refused_key(&policy));
        return Err(shed_refusal_with_message(
            traces.retry_after_seconds,
            traces.message,
        ));
    }

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let parsed = parse_sentry_envelope(&decoded).map_err(sentry_failure)?;
    write_sentry_decoded(&state, &policy, &headers, &parsed, decoded.len() as u64).await?;

    Ok(sentry_answer(parsed.event_id))
}

pub(super) async fn sentry_store(
    State(state): State<TelemetryState>,
    Path(_sentry_project_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<SentryQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let key = extract_sentry_key(&headers, &query);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        key.as_deref(),
        TelemetryIngestSurface::Sentry,
    )
    .await?;
    // Refused when every signal it may carry is shed, counted under the first.
    if let (Some(traces), Some(_)) = (
        state
            .shedding
            .check_shed_refusal(&policy.project_id, IngestSignal::Traces),
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Logs),
    ) {
        traces.count(refused_key(&policy));
        return Err(shed_refusal_with_message(
            traces.retry_after_seconds,
            traces.message,
        ));
    }

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let ev = read_json(&decoded, &mut Unpacked::default())
        .map_err(|err| sentry_failure(err.into()))?
        .filter(Value::is_object)
        .ok_or_else(|| sentry_failure("The body is not a JSON event.".to_string().into()))?;
    Unpacked::default()
        .records(sentry_records(&ev), 0)
        .map_err(|err| sentry_failure(err.into()))?;
    let event_id = sentry_event_id_or_new(&ev);

    let mut parsed = DecodedSentryPayload {
        event_id: Some(event_id.clone()),
        ..DecodedSentryPayload::default()
    };
    translate_sentry_event_value(&ev, None, Utc::now(), &mut parsed);
    write_sentry_decoded(&state, &policy, &headers, &parsed, decoded.len() as u64).await?;

    Ok(sentry_answer(Some(event_id)))
}

pub(super) fn sentry_failure(refusal: BodyRefusal) -> Response {
    let body = json!({ "detail": refusal.to_string() });
    (refusal.status(), Json(body)).into_response()
}

pub(super) fn sentry_answer(event_id: Option<String>) -> Response {
    let body = event_id.map_or_else(|| json!({}), |id| json!({ "id": id }));
    (StatusCode::OK, Json(body)).into_response()
}

pub(super) fn sentry_event_id(value: Option<&Value>) -> Option<String> {
    normalize_hex_id(value?.as_str()?, 32)
}

pub(super) fn sentry_event_id_or_new(event: &Value) -> String {
    sentry_event_id(event.get("event_id")).unwrap_or_else(|| Uuid::new_v4().simple().to_string())
}

/// How many records an item holds: itself, and the logs or the spans it lists.
fn sentry_records(item: &Value) -> usize {
    let listed = |list: &str| item.get(list).and_then(Value::as_array).map_or(0, Vec::len);
    1 + listed("items") + listed("spans")
}

pub(super) fn parse_sentry_envelope(bytes: &[u8]) -> Result<DecodedSentryPayload, BodyRefusal> {
    let first_nl = bytes
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(bytes.len());
    let mut json = Unpacked::default();
    let env_hdr = read_json(&bytes[..first_nl], &mut json)?
        .filter(Value::is_object)
        .ok_or_else(|| "The envelope header (its first line) is not a JSON object.".to_string())?;
    let now = Utc::now();
    let mut parsed = DecodedSentryPayload {
        event_id: sentry_event_id(env_hdr.get("event_id")),
        ..DecodedSentryPayload::default()
    };

    let mut pos = (first_nl + 1).min(bytes.len());
    let mut item_number = 0usize;
    let mut deferred_profiles: Vec<(Value, bool)> = Vec::new();
    let mut unpacked = Unpacked::default();
    while pos < bytes.len() {
        while pos < bytes.len() && (bytes[pos] == b'\n' || bytes[pos] == b'\r') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let hdr_end = bytes[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |i| pos + i);
        item_number += 1;
        let item_hdr = read_json(&bytes[pos..hdr_end], &mut json)?
            .filter(Value::is_object)
            .ok_or_else(|| format!("The header of item {item_number} is not a JSON object."))?;
        pos = (hdr_end + 1).min(bytes.len());

        let item_type = item_hdr.get("type").and_then(Value::as_str).unwrap_or("");
        let payload_slice = if let Some(len) = item_hdr.get("length").and_then(Value::as_u64) {
            let end = usize::try_from(len)
                .ok()
                .and_then(|len| pos.checked_add(len))
                .filter(|&e| e <= bytes.len())
                .ok_or_else(|| {
                    format!(
                        "Item {item_number} says it is {len} bytes long, past the end of the envelope."
                    )
                })?;
            let slice = &bytes[pos..end];
            pos = end;
            slice
        } else {
            let line_end = bytes[pos..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(bytes.len(), |i| pos + i);
            let slice = &bytes[pos..line_end];
            pos = (line_end + 1).min(bytes.len());
            slice
        };

        let Some(item_json @ Value::Object(_)) = read_json(payload_slice, &mut json)? else {
            continue;
        };
        // Everything in the envelope has its own copy of the release and the environment its
        // header names.
        unpacked.records(sentry_records(&item_json), first_nl)?;
        match item_type {
            "event" => {
                parsed
                    .event_id
                    .get_or_insert_with(|| sentry_event_id_or_new(&item_json));
                translate_sentry_event_value(&item_json, Some(&env_hdr), now, &mut parsed);
            }
            "transaction" => {
                parsed
                    .event_id
                    .get_or_insert_with(|| sentry_event_id_or_new(&item_json));
                let mut tx_val = item_json;
                if let Some(obj) = tx_val.as_object_mut() {
                    obj.entry("type".to_string())
                        .or_insert_with(|| Value::String("transaction".to_string()));
                }
                translate_sentry_event_value(&tx_val, Some(&env_hdr), now, &mut parsed);
            }
            "span" => translate_sentry_span_item(&item_json, Some(&env_hdr), now, &mut parsed),
            "profile" => deferred_profiles.push((item_json, false)),
            "profile_chunk" => deferred_profiles.push((item_json, true)),
            "log" => translate_sentry_log_item(&item_json, Some(&env_hdr), now, &mut parsed),
            "check_in" => translate_sentry_check_in(&item_json, Some(&env_hdr), now, &mut parsed),
            "feedback" | "user_report" => {
                translate_sentry_feedback(&item_json, Some(&env_hdr), now, &mut parsed);
            }
            _ => {}
        }
    }

    // Translate deferred profiles AFTER all transactions so transaction_id -> (trace_id, span_id) correlates.
    for (prof_json, is_chunk) in deferred_profiles {
        translate_sentry_profile_item(&prof_json, is_chunk, Some(&env_hdr), now, &mut parsed);
    }

    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn sentry_auth_key_and_envelope_parser_cover_all_item_types_and_errors() {
        // sentry_auth_key variants: with Sentry prefix, without prefix, no space after Sentry, missing
        let mut h = HeaderMap::new();
        h.insert(
            "x-sentry-auth",
            HeaderValue::from_static("sentry_key=abc123"),
        );
        assert_eq!(sentry_auth_key(&h).as_deref(), Some("abc123"));
        h.insert(
            "x-sentry-auth",
            HeaderValue::from_static("SentryX, sentry_key=xyz"),
        );
        assert_eq!(sentry_auth_key(&h).as_deref(), Some("xyz"));
        assert_eq!(
            extract_sentry_key(
                &HeaderMap::new(),
                &SentryQuery {
                    sentry_key: Some("qkey".to_string())
                }
            )
            .as_deref(),
            Some("qkey")
        );

        // Multi-item envelope covering event, transaction, log, check_in, feedback, unknown, non-json payload
        let log_body = r#"{"items":[{"body":"hello","level":"warn"}]}"#;
        let envelope = format!(
            "{{\"event_id\":\"11223344556677889900aabbccddeeff\"}}\n\
             {{\"type\":\"transaction\"}}\n\
             {{\"transaction\":\"GET /x\"}}\n\
             {{\"type\":\"log\",\"length\":{}}}\n\
             {}\n\
             {{\"type\":\"check_in\"}}\n\
             {{\"monitor_slug\":\"nightly\",\"status\":\"ok\"}}\n\
             {{\"type\":\"feedback\"}}\n\
             {{\"message\":\"nice\"}}\n\
             {{\"type\":\"session\"}}\n\
             {{\"sid\":\"1\"}}\n\
             {{\"type\":\"attachment\"}}\n\
             not-json\n",
            log_body.len(),
            log_body
        );
        let parsed = parse_sentry_envelope(envelope.as_bytes());
        assert!(parsed.is_ok());
        if let Ok(p) = parsed {
            assert_eq!(p.traces.resource_spans.len(), 1);
            assert_eq!(p.logs.resource_logs.len(), 3);
        }

        // Error cases: invalid item header, truncated item length
        let bad_hdr = b"{}\nnot-json\n{}\n";
        assert!(parse_sentry_envelope(bad_hdr).is_err());
        let bad_len = b"{}\n{\"type\":\"event\",\"length\":9999}\n{}\n";
        assert!(parse_sentry_envelope(bad_len).is_err());
    }
}
