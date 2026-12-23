//! Pyroscope profile ingestion and specialized telemetry feeds.

use super::*;
use host_collector::opamp::{
    describe_agent, exchange_with_host_collector, opamp_error_response, opamp_instance_uid_text,
    report_full_state_response, DesiredConfig, HostCollectorAgentState, INSTANCE_UID_MESSAGE,
    NO_HOST_NAME_MESSAGE,
};

// ============================================================================
// 5. Pyroscope (`POST /pyroscope/ingest` & `/pyroscope/push.v1.PusherService/Push`)
// ============================================================================

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct PyroscopeQuery {
    pub(super) name: Option<String>,
    pub(super) format: Option<String>,
    pub(super) spy_name: Option<String>,
    pub(super) from: Option<String>,
    pub(super) until: Option<String>,
}

/// The key of a Pyroscope push: one of OneUptime's own headers, else the
/// `Authorization` header's (`mapAuthorizationToIngestToken`).
pub(super) fn extract_pyroscope_token(headers: &HeaderMap) -> Option<String> {
    read_oneuptime_token(headers).or_else(|| pyroscope_authorization_key(headers))
}

/// The key in `Authorization` as Node's Pyroscope route reads it
/// (`extractIngestTokenFromAuthorizationHeader`): a Bearer token; of Basic
/// credentials the password or the user name, the first that is a UUID,
/// else the first that is given.
pub(super) fn pyroscope_authorization_key(headers: &HeaderMap) -> Option<String> {
    // Node's `^(\S+)\s+(\S.*)$` on the trimmed value: a scheme, then
    // credentials, which the trim leaves ending in other than a space.
    let auth = header_str(headers, "authorization")?.trim();
    let (scheme, credentials) = auth.split_once(char::is_whitespace)?;
    let credentials = credentials.trim();
    match scheme.to_ascii_lowercase().as_str() {
        "bearer" => Some(credentials.to_string()),
        "basic" => {
            let decoded =
                String::from_utf8_lossy(&decode_base64_like_node(credentials)).into_owned();
            let candidates: Vec<&str> = match decoded.split_once(':') {
                Some((user, pass)) => vec![pass, user],
                None => vec![decoded.as_str()],
            }
            .into_iter()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .collect();
            candidates
                .iter()
                .find(|value| is_uuid(value))
                .or(candidates.first())
                .map(ToString::to_string)
        }
        _ => None,
    }
}

fn map_pyroscope_decode_error(err: PyroscopeDecodeError) -> Response {
    match err {
        PyroscopeDecodeError::TooLarge => {
            json_refusal(StatusCode::PAYLOAD_TOO_LARGE, PYROSCOPE_TOO_LARGE_MESSAGE)
        }
        PyroscopeDecodeError::Invalid(msg) => json_refusal(StatusCode::BAD_REQUEST, msg),
    }
}

/// Decodes the outer HTTP `Content-Encoding` for Pyroscope routes, enforcing
/// `max_compressed_decoded` on compressed encodings and returning
/// `(decoded_bytes, decompressed_bytes_spent)` so callers deduct HTTP-layer
/// decompression from the per-request 64 MiB budget (`GHSA-cp58-wc9q-qv53`).
fn decode_pyroscope_http_body(
    headers: &HeaderMap,
    raw: &[u8],
    max_compressed_decoded: usize,
) -> Result<(Vec<u8>, usize), Response> {
    let encoding = header_str(headers, "content-encoding")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let is_identity = encoding.is_empty() || encoding == "identity";
    let decoded_limit = if is_identity {
        LARGE_BODY_LIMIT
    } else {
        max_compressed_decoded
    };
    let decoded =
        decode_http_body(headers, raw, LARGE_BODY_LIMIT, decoded_limit, false).map_err(|err| {
            match err {
                WireCodecError::TooLarge { .. } if !is_identity => {
                    json_refusal(StatusCode::PAYLOAD_TOO_LARGE, PYROSCOPE_TOO_LARGE_MESSAGE)
                }
                other => map_wire_codec_error(other),
            }
        })?;
    let spent = if is_identity { 0 } else { decoded.len() };
    Ok((decoded, spent))
}

pub(super) async fn pyroscope_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    Query(query): Query<PyroscopeQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = extract_pyroscope_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Pyroscope,
    )
    .await?;
    // Pyroscope's surface carries profiles (`SURFACE_SIGNALS`).
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Profiles)?;

    let format = query.format.as_deref().unwrap_or("").trim().to_string();
    if format.eq_ignore_ascii_case("jfr") {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            JFR_UNSUPPORTED_MESSAGE,
        ));
    }

    let (parsed_app, parsed_labels) =
        parse_pyroscope_app_name(query.name.as_deref().unwrap_or("unknown-service"));
    let app_name = if parsed_app.is_empty() {
        "unknown-service".to_string()
    } else {
        parsed_app
    };
    let spy = query.spy_name.as_deref().unwrap_or("pyroscope").to_string();
    let headers_for_decode = headers.clone();
    let now = Utc::now();
    let now_ns = datetime_to_unix_nano(now);
    let from_unix_nano = parse_pyroscope_time_param(query.from.as_deref(), now_ns);
    let until_unix_nano = parse_pyroscope_time_param(query.until.as_deref(), now_ns);

    // Offload synchronous decompression + multipart/pprof/folded decoding off Tokio
    // worker threads (matching Node's Pyroscope translation worker pool, #12286).
    let (otlp_profiles, sample_count, raw_profile_len) = tokio::task::spawn_blocking(move || {
        let (decoded, http_spent) = decode_pyroscope_http_body(
            &headers_for_decode,
            &body,
            MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
        )?;
        let mut budget_remaining =
            MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES.saturating_sub(http_spent);

        let content_type = header_str(&headers_for_decode, "content-type").unwrap_or("");
        let raw_profile = if content_type
            .to_ascii_lowercase()
            .contains("multipart/form-data")
        {
            let mp =
                parse_multipart_form(content_type, &decoded, 4).map_err(map_wire_codec_error)?;
            mp.files
                .into_iter()
                .next()
                .map(|f| f.bytes)
                .ok_or_else(|| {
                    json_refusal(
                        StatusCode::BAD_REQUEST,
                        "Multipart Pyroscope upload missing profile file.",
                    )
                })?
        } else {
            decoded
        };

        let raw_len = raw_profile.len() as u64;
        let (otlp_profiles, sample_count) = decode_pyroscope_payload_to_otlp_bounded(
            &PyroscopeDecodeInput {
                service_name: &app_name,
                spy_name: &spy,
                format_hint: &format,
                extra_labels: &parsed_labels,
                raw: &raw_profile,
                max_profile_bytes: MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
                from_unix_nano,
                until_unix_nano,
                now,
            },
            &mut budget_remaining,
        )
        .map_err(map_pyroscope_decode_error)?;
        Ok::<_, Response>((otlp_profiles, sample_count, raw_len))
    })
    .await
    .map_err(|_| {
        json_refusal(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Pyroscope profile decode task failed.",
        )
    })??;

    ingest_otlp_profiles(
        &state,
        &policy,
        &headers,
        &otlp_profiles,
        raw_profile_len,
        OverBudget::Refused(TelemetryIngestSurface::Pyroscope),
    )
    .await?;

    Ok((StatusCode::OK, Json(json!({ "samples": sample_count }))).into_response())
}

pub(super) async fn pyroscope_push_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let content_type = header_str(&headers, "content-type")
        .unwrap_or("application/proto")
        .to_ascii_lowercase();
    let is_json = content_type.contains("json");

    if state.shedding.is_ingestion_disabled() {
        return Ok(pyroscope_push_ok(is_json));
    }

    let token = extract_pyroscope_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Pyroscope,
    )
    .await?;
    // Pyroscope's surface carries profiles (`SURFACE_SIGNALS`).
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Profiles)?;

    let headers_for_decode = headers.clone();
    let now = Utc::now();

    // Offload synchronous decompression + push envelope & per-sample pprof decoding
    // off Tokio worker threads, enforcing BOTH the 32 MiB per-profile ceiling AND the
    // 64 MiB aggregate per-request budget before ingesting any sample (GHSA-cp58-wc9q-qv53).
    let decoded_profiles = tokio::task::spawn_blocking(move || {
        let (mut decoded, http_spent) = decode_pyroscope_http_body(
            &headers_for_decode,
            &body,
            MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES,
        )?;
        let mut budget_remaining =
            MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES.saturating_sub(http_spent);

        // Handle raw gzipped PushRequest envelopes sent without HTTP Content-Encoding
        // (matching Node's `PyroscopeProfiles.translatePush`).
        if !is_json && is_gzip_magic(&decoded) {
            let (inflated, env_spent) = decompress_pyroscope_if_needed(
                &decoded,
                MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
                budget_remaining,
            )
            .map_err(map_pyroscope_decode_error)?;
            budget_remaining = budget_remaining.saturating_sub(env_spent);
            decoded = inflated;
        }

        let series_profiles = if is_json {
            parse_pyroscope_push_json(&decoded)
        } else {
            parse_pyroscope_push_proto(&decoded)
        }
        .map_err(|msg| json_refusal(StatusCode::BAD_REQUEST, msg))?;

        let mut out = Vec::with_capacity(series_profiles.len());
        for (svc_name, extra_labels, raw_profile) in series_profiles {
            if raw_profile.is_empty() {
                continue;
            }
            match decode_pyroscope_payload_to_otlp_bounded(
                &PyroscopeDecodeInput {
                    service_name: &svc_name,
                    spy_name: "pyroscope-push",
                    format_hint: "",
                    extra_labels: &extra_labels,
                    raw: &raw_profile,
                    max_profile_bytes: MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
                    from_unix_nano: None,
                    until_unix_nano: None,
                    now,
                },
                &mut budget_remaining,
            ) {
                Ok((otlp_req, _)) => {
                    out.push((otlp_req, raw_profile.len() as u64));
                }
                Err(PyroscopeDecodeError::TooLarge) => {
                    return Err(map_pyroscope_decode_error(PyroscopeDecodeError::TooLarge));
                }
                Err(PyroscopeDecodeError::Invalid(_)) => {}
            }
        }
        Ok::<_, Response>(out)
    })
    .await
    .map_err(|_| {
        json_refusal(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Pyroscope push decode task failed.",
        )
    })??;

    for (otlp_req, raw_len) in decoded_profiles {
        ingest_otlp_profiles(
            &state,
            &policy,
            &headers,
            &otlp_req,
            raw_len,
            OverBudget::Refused(TelemetryIngestSurface::Pyroscope),
        )
        .await?;
    }

    Ok(pyroscope_push_ok(is_json))
}

pub(super) fn pyroscope_push_ok(is_json: bool) -> Response {
    if is_json {
        (StatusCode::OK, Json(json!({}))).into_response()
    } else {
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/proto")],
            Bytes::new(),
        )
            .into_response()
    }
}

pub(super) type PyroscopePushItem = (String, Vec<(String, String)>, Vec<u8>);

fn resolve_push_series_identity(labels: Vec<(String, String)>) -> (String, Vec<(String, String)>) {
    let raw_name = labels
        .iter()
        .find(|(k, v)| k == "service_name" && !v.trim().is_empty())
        .or_else(|| {
            labels
                .iter()
                .find(|(k, v)| k == "app_name" && !v.trim().is_empty())
        })
        .or_else(|| {
            labels
                .iter()
                .find(|(k, v)| k == "__name__" && is_legacy_pyroscope_app_name(v))
        })
        .map(|(_, v)| v.as_str());

    let (svc, parsed_labels) = match raw_name {
        Some(raw) => {
            let (clean, extracted) = parse_pyroscope_app_name(raw);
            let name = if clean.is_empty() {
                "unknown-service".to_string()
            } else {
                clean
            };
            (name, extracted)
        }
        None => ("unknown-service".to_string(), Vec::new()),
    };

    let mut extra: Vec<(String, String)> = labels
        .into_iter()
        .filter(|(k, _)| k != "service_name" && k != "app_name" && !k.is_empty())
        .collect();
    for (k, v) in parsed_labels {
        if !extra.iter().any(|(ek, _)| ek == &k) {
            extra.push((k, v));
        }
    }
    (svc, extra)
}

pub(super) fn parse_pyroscope_push_json(bytes: &[u8]) -> Result<Vec<PyroscopePushItem>, String> {
    let val: Value =
        serde_json::from_slice(bytes).map_err(|_| "invalid Connect JSON push".to_string())?;
    let mut out = Vec::new();
    if let Some(series) = val.get("series").and_then(Value::as_array) {
        for s in series {
            let mut raw_labels = Vec::new();
            if let Some(labels) = s.get("labels").and_then(Value::as_array) {
                for l in labels {
                    let Some(k) = l.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(v) = l.get("value").and_then(Value::as_str) else {
                        continue;
                    };
                    raw_labels.push((k.to_string(), v.to_string()));
                }
            }
            let (svc, extra) = resolve_push_series_identity(raw_labels);
            if let Some(samples) = s.get("samples").and_then(Value::as_array) {
                for samp in samples {
                    if let Some(b64) = samp.get("rawProfile").and_then(Value::as_str) {
                        if let Ok(raw) = BASE64_STD.decode(b64) {
                            out.push((svc.clone(), extra.clone(), raw));
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Decodes Connect/Protobuf `push.v1.PushRequest` (`series` = field 1;
/// `RawProfileSeries`: `labels` = 1, `samples` = 2; `LabelPair`: `name` = 1, `value` = 2;
/// `RawSample`: `raw_profile` = 1).
pub(super) fn parse_pyroscope_push_proto(bytes: &[u8]) -> Result<Vec<PyroscopePushItem>, String> {
    parse_pyroscope_push_proto_wire(bytes).map_err(|e| e.to_string())
}

pub(super) fn parse_pyroscope_push_proto_wire(
    bytes: &[u8],
) -> Result<Vec<PyroscopePushItem>, WireCodecError> {
    let mut reader = ProtoReader::new(bytes);
    let mut out = Vec::new();
    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        if field == 1 && wt == 2 {
            let mut series = reader.read_submessage()?;
            let mut raw_labels = Vec::new();
            let mut raws = Vec::new();
            while series.has_remaining() {
                let (sf, swt) = series.read_tag()?;
                match (sf, swt) {
                    (1, 2) => {
                        let mut lbl = series.read_submessage()?;
                        let mut k = String::new();
                        let mut v = String::new();
                        while lbl.has_remaining() {
                            let (lf, lwt) = lbl.read_tag()?;
                            match (lf, lwt) {
                                (1, 2) => k = lbl.read_string()?,
                                (2, 2) => v = lbl.read_string()?,
                                _ => lbl.skip_field(lwt)?,
                            }
                        }
                        if !k.is_empty() {
                            raw_labels.push((k, v));
                        }
                    }
                    (2, 2) => {
                        let mut sample = series.read_submessage()?;
                        while sample.has_remaining() {
                            let (rf, rwt) = sample.read_tag()?;
                            if rf == 1 && rwt == 2 {
                                raws.push(sample.read_bytes()?.to_vec());
                            } else {
                                sample.skip_field(rwt)?;
                            }
                        }
                    }
                    _ => series.skip_field(swt)?,
                }
            }
            let (svc, extra) = resolve_push_series_identity(raw_labels);
            for raw in raws {
                out.push((svc.clone(), extra.clone(), raw));
            }
        } else {
            reader.skip_field(wt)?;
        }
    }
    Ok(out)
}

// ============================================================================
// 6. Specialized Feeds
// ============================================================================

pub(super) async fn change_events_ingest(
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
        TelemetryIngestSurface::ChangeEvents,
    )
    .await?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let val: Value = serde_json::from_slice(&decoded)
        .map_err(|_| json_refusal(StatusCode::BAD_REQUEST, "Change events body must be JSON."))?;

    let candidates = match val {
        Value::Array(_) | Value::Object(_) => extract_change_event_entries(&val),
        _ => {
            return Err(json_refusal(
                StatusCode::BAD_REQUEST,
                "Expected JSON object or array of change events.",
            ))
        }
    };

    // `ChangeEventsIngestService.ingestChangeEvents`: at most 100 events, none is refused.
    let candidates: Vec<_> = candidates
        .into_iter()
        .take(MAX_CHANGE_EVENTS_PER_REQUEST)
        .collect();
    if candidates.is_empty() {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "No change events found in request body. Send { \"events\": [ { \"title\": \"...\" } ] }.",
        ));
    }

    let header_service = header_str(&headers, "x-oneuptime-service-name");
    let now = Utc::now();
    let mut rows = Vec::new();
    let mut skipped = 0usize;
    // Each service a batch names is found (or created) once, as Node's
    // `telemetryServiceFromName`: the event is filed under it, kept as long as its metrics.
    let mut services: HashMap<String, (ChangeEventEntityRef, i64)> = HashMap::new();

    for ev in candidates {
        let Some(parsed) = parse_change_event_entry(ev) else {
            skipped += 1;
            continue;
        };
        let service_name = resolve_change_event_service_name(
            ev,
            header_service,
            policy.pinned_service_name.as_deref(),
        );
        let (entity, retention_days) = if service_name.is_empty() {
            // A serviceless event is a project-wide marker, with the flat default retention.
            (None, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS)
        } else {
            let filed = match services.get(&service_name) {
                Some(filed) => filed.clone(),
                None => {
                    let filed =
                        change_event_service(&state, &policy.project_id, &service_name).await?;
                    services.insert(service_name.clone(), filed.clone());
                    filed
                }
            };
            (Some(filed.0), filed.1)
        };
        let mut sys_attrs = BTreeMap::new();
        sys_attrs.insert("oneuptime.change.source".to_string(), "api".to_string());
        let db_row = build_change_event_db_row(
            &parsed,
            &policy.project_id,
            entity.as_ref(),
            retention_days,
            Some(&sys_attrs),
            now,
        );
        rows.push(db_row);
    }

    if rows.is_empty() {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "No valid change events in request body \u{2014} every entry needs a non-empty title.",
        ));
    }

    write_rows_http(state.ingest_buffer.as_ref(), "ChangeEventV1", &rows).await?;

    Ok((
        StatusCode::OK,
        Json(json!({ "ingested": rows.len(), "skipped": skipped })),
    )
        .into_response())
}

/// The service `service_name` names in `project_id`, found or created as the OTLP ingest
/// files telemetry, and how many days its change events are kept: its metrics' retention
/// (`resolveTelemetryRetentionInDays` with the `metrics` pillar). An ingest wired without the
/// OTLP service cannot file the event under a service, and refuses it rather than store it
/// on none.
pub(super) async fn change_event_service(
    state: &TelemetryState,
    project_id: &str,
    service_name: &str,
) -> Result<(ChangeEventEntityRef, i64), Response> {
    let Some(otlp) = state.otlp_service.as_deref() else {
        tracing::error!("change events name a service, but this ingest has no service resolver");
        return Err(unexplained_refusal_response(None));
    };
    let resolution = otlp
        .service_resolver
        .resolve_service(project_id, service_name)
        .await
        .map_err(|error| {
            tracing::error!(%error, "could not file a change event under its service");
            unexplained_refusal_response(None)
        })?;
    let config = otlp
        .pipeline_config
        .get_project_config(project_id, BudgetSignal::Metrics)
        .await;
    let retention_days = resolve_telemetry_retention_days(
        TelemetryPillar::Metrics,
        None,
        resolution.telemetry_retention_config.as_ref(),
        resolution.retain_telemetry_data_for_days,
        config.project_retention_config.as_ref(),
        (config.retention_days > 0).then_some(config.retention_days),
        config.max_retention_days,
    );
    Ok((
        ChangeEventEntityRef {
            primary_entity_id: resolution.service_id,
            primary_entity_type: "Service".to_string(),
        },
        retention_days,
    ))
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct SecurityEventQuery {
    pub(super) format: Option<String>,
    /// The connection the alerts belong to (`PUSHED_CONNECTION_QUERY_PARAM`).
    pub(super) connection: Option<String>,
}

pub(super) async fn security_events_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    Query(query): Query<SecurityEventQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = compatible_key(&headers, &[KeyScheme::Basic]);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::SecurityEvents,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::SecurityEvents)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let counted = count_batch(
        budget_gate(&state),
        &policy.project_id,
        &policy.id,
        BudgetSignal::SecurityEvents,
        decoded.len() as u64,
        OverBudget::Refused(TelemetryIngestSurface::SecurityEvents),
    )
    .await?;
    let explicit_format_raw = query
        .format
        .as_deref()
        .or_else(|| header_str(&headers, "x-oneuptime-security-event-format"));
    let explicit_format = explicit_format_raw.and_then(SecurityEventFormat::parse);

    let val: Value = match serde_json::from_slice(&decoded) {
        Ok(v) => v,
        Err(_) => {
            let text = String::from_utf8_lossy(&decoded);
            let trimmed = text.trim();
            let is_line_dialect = matches!(
                explicit_format,
                Some(SecurityEventFormat::Cef | SecurityEventFormat::Leef)
            ) || trimmed.starts_with("CEF:")
                || trimmed.starts_with("LEEF:");
            if is_line_dialect && !trimmed.is_empty() {
                Value::String(trimmed.to_string())
            } else {
                return Err(json_refusal(
                    StatusCode::BAD_REQUEST,
                    "Security events body must be valid JSON.",
                ));
            }
        }
    };

    let items = extract_security_events_from_body(&val)
        .map_err(|msg| json_refusal(StatusCode::BAD_REQUEST, msg))?;

    // Alerts a product sends through its connection are kept as its poll would keep them, and
    // open its cases (`PushedConnectionAlerts`): a connection that is none of the project's that
    // receives alerts is refused, with what to do.
    let connection_id = requested_connection_id(query.connection.as_deref(), &headers);
    if !connection_id.is_empty() {
        if let (Some(pushed), Ok(project)) = (
            state.pushed_alerts.clone(),
            Uuid::parse_str(&policy.project_id),
        ) {
            let charge = counted.and_then(|counted| counted.charge);
            return receive_pushed_alerts(
                &state,
                pushed.as_ref(),
                (project, connection_id),
                &items,
                explicit_format,
                charge,
            )
            .await;
        }
    }

    let now_ms = Utc::now().timestamp_millis();
    let rows: Vec<Value> = items
        .into_iter()
        .map(|ev| {
            normalize_security_event(
                &policy.project_id,
                &policy.project_id,
                &ev,
                explicit_format,
                DEFAULT_SECURITY_EVENT_RETENTION_DAYS,
                Some(now_ms),
            )
            .to_clickhouse_json()
        })
        .collect();

    let written = write_rows_http(state.ingest_buffer.as_ref(), "SecurityEventItemV1", &rows).await;
    // Counted at the rows it stored, as Security Events usage is; a batch that
    // could not be stored, and is sent again, counts nothing.
    if let (Some(gate), Some(charge)) = (
        budget_gate(&state),
        counted.and_then(|counted| counted.charge),
    ) {
        let stored_bytes = if written.is_ok() {
            rows.iter().map(estimate_row_bytes).sum::<u64>()
        } else {
            0
        };
        gate.settle_charge(&charge, stored_bytes).await;
    }
    written?;

    // The rules that run in real time judge them once they can be read.
    if let (Some(pool), Ok(project)) = (&state.pg_pool, Uuid::parse_str(&policy.project_id)) {
        ou_security_rules::real_time::screen(pool, project, &rows).await;
    }

    Ok((StatusCode::OK, Json(json!({ "ingested": rows.len() }))).into_response())
}

/// Hands a request's alerts to the project's connection `connection_id` names, and counts what it
/// stored toward the project's budget: nothing when the connection is refused or the alerts could
/// not be stored, which the sender sends again.
pub(super) async fn receive_pushed_alerts(
    state: &TelemetryState,
    pushed: &dyn PushedConnectionAlerts,
    (project, connection_id): (Uuid, &str),
    items: &[Value],
    explicit_format: Option<SecurityEventFormat>,
    charge: Option<BudgetCharge>,
) -> Result<Response, Response> {
    let connection = match pushed.find_connection(project, connection_id).await {
        Ok(connection) => connection,
        Err(refusal) => {
            settle_pushed(state, charge.as_ref(), 0).await;
            return Err(match refusal {
                PushedConnectionRefusal::Refused(message) => {
                    json_refusal(StatusCode::BAD_REQUEST, message)
                }
                PushedConnectionRefusal::Unavailable(message) => {
                    json_refusal_with_retry_after(StatusCode::SERVICE_UNAVAILABLE, message, 5)
                }
            });
        }
    };
    let format = explicit_format.or(connection.format);
    match pushed.receive(project, &connection, items, format).await {
        Ok(stored) => {
            let stored_bytes = stored.rows.iter().map(estimate_row_bytes).sum::<u64>();
            settle_pushed(state, charge.as_ref(), stored_bytes).await;
            Ok((
                StatusCode::OK,
                Json(json!({ "ingested": stored.rows.len() })),
            )
                .into_response())
        }
        Err(message) => {
            settle_pushed(state, charge.as_ref(), 0).await;
            Err(json_refusal_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                message,
                5,
            ))
        }
    }
}

/// Settles a pushed batch's budget charge at the bytes it stored.
pub(super) async fn settle_pushed(
    state: &TelemetryState,
    charge: Option<&BudgetCharge>,
    stored_bytes: u64,
) {
    if let (Some(gate), Some(charge)) = (budget_gate(state), charge) {
        gate.settle_charge(charge, stored_bytes).await;
    }
}

pub(super) async fn openlineage_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = read_token_or(&headers, extract_bearer_token(&headers));
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::OpenLineage,
    )
    .await?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let val: Value = serde_json::from_slice(&decoded)
        .map_err(|_| json_refusal(StatusCode::BAD_REQUEST, "Invalid OpenLineage JSON."))?;

    let list: Vec<Value> = match val {
        Value::Array(a) => a,
        Value::Object(_) => vec![val],
        _ => Vec::new(),
    };
    let valid_events: Vec<Value> = list
        .into_iter()
        .filter(|ev| {
            ev.get("job").and_then(Value::as_object).is_some_and(|job| {
                job.get("namespace")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
                    && job
                        .get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
            })
        })
        .collect();

    if valid_events.is_empty() {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "The request holds no OpenLineage event with a job namespace and name.",
        ));
    }

    let accepted = if let Some(ref feed_store) = state.feed_store {
        let outcome = feed_store
            .record_openlineage(&policy.project_id, &valid_events)
            .await
            .map_err(|err| {
                tracing::warn!(
                    project_id = %policy.project_id,
                    error = %err,
                    "openlineage feed persistence failed"
                );
                json_refusal(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    UNEXPLAINED_SERVER_ERROR_MESSAGE,
                )
            })?;
        write_data_pipeline_metric_rows(&state, &policy.project_id, &outcome.metric_rows).await?;
        outcome.accepted
    } else {
        let count = valid_events.len();
        for ev in valid_events {
            state.record_side_effect("openlineage", &policy.project_id, ev);
        }
        count
    };

    Ok((StatusCode::OK, Json(json!({ "accepted": accepted }))).into_response())
}

pub(super) async fn dbt_artifacts_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = read_token_or(&headers, extract_bearer_token(&headers));
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::DbtArtifacts,
    )
    .await?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let val: Value = serde_json::from_slice(&decoded)
        .map_err(|_| json_refusal(StatusCode::BAD_REQUEST, "Invalid dbt artifacts JSON."))?;
    let Some(obj) = val.as_object() else {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "dbt body must be a JSON object.",
        ));
    };

    let manifest = obj.get("manifest").and_then(Value::as_object);
    // `body["run_results"] ?? body["runResults"]`, read only when it holds results.
    let run_results = match obj.get("run_results") {
        None | Some(Value::Null) => obj.get("runResults"),
        given => given,
    }
    .and_then(Value::as_object)
    .filter(|results| results.get("results").is_some_and(Value::is_array));

    if manifest.is_none() && run_results.is_none() {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "Send dbt's manifest.json as manifest, its run_results.json as run_results, or both.",
        ));
    }

    let project_name = obj
        .get("project")
        .and_then(Value::as_str)
        .map(|s| s.trim().chars().take(200).collect::<String>());
    // The order dbt wrote the manifest's nodes in, which the parsed body does not keep.
    let node_order = if manifest.is_some() {
        read_dbt_node_order(&decoded)
    } else {
        DbtNodeOrder::default()
    };

    let summary = if let Some(ref feed_store) = state.feed_store {
        let outcome = feed_store
            .record_dbt_artifacts(
                &policy.project_id,
                project_name.as_deref(),
                manifest,
                &node_order,
                run_results,
            )
            .await
            .map_err(|err| match err {
                // `BadDataException`: the caller's mistake, said as it is.
                crate::secondary_stores::FeedStoreError::BadData(message) => {
                    json_refusal(StatusCode::BAD_REQUEST, message)
                }
                err => {
                    tracing::warn!(
                        project_id = %policy.project_id,
                        error = %err,
                        "dbt artifacts persistence failed"
                    );
                    json_refusal(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        UNEXPLAINED_SERVER_ERROR_MESSAGE,
                    )
                }
            })?;
        write_dbt_test_metric_rows(&state, &policy.project_id, &outcome.metric_rows).await?;
        write_data_pipeline_metric_rows(&state, &policy.project_id, &outcome.pipeline_metric_rows)
            .await?;
        outcome.summary
    } else {
        // No catalog to match against: what the manifest holds, none of it on a watched table.
        let project = manifest
            .and_then(|m| m.get("metadata"))
            .and_then(|md| md.get("project_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| project_name.clone().filter(|s| !s.is_empty()));
        let Some(project) = project else {
            return Err(json_refusal(
                StatusCode::BAD_REQUEST,
                "Name the dbt project: send its manifest, or the project's name.",
            ));
        };
        let read = manifest
            .map(|manifest| read_dbt_manifest(manifest, &node_order))
            .unwrap_or_default();
        let summary = json!({
            "projectName": project,
            "tables": read.tables.len(),
            "matchedTables": 0,
            "tests": read.tests.len(),
            "matchedTests": 0,
            "testResults": 0,
            "run": Value::Null,
        });
        state.record_side_effect("dbt", &policy.project_id, summary.clone());
        summary
    };

    Ok((StatusCode::OK, Json(summary)).into_response())
}

/// `DataCheckIngest.writeCheckMetricRows`: the values an upload's dbt tests
/// found, written to the `Metric` table 5,000 rows to an insert, then the
/// check metric listed in the project's metric catalog (logged, never failed).
pub(super) async fn write_dbt_test_metric_rows(
    state: &TelemetryState,
    project_id: &str,
    rows: &[Value],
) -> Result<(), Response> {
    if rows.is_empty() {
        return Ok(());
    }
    for chunk in rows.chunks(5_000) {
        write_rows_http(state.ingest_buffer.as_ref(), "MetricItemV3", chunk).await?;
    }
    if let Some(service) = state.otlp_service.as_ref() {
        service
            .service_resolver
            .index_metrics(
                project_id,
                &[MetricTypeEntry {
                    name: DATA_CHECK_METRIC_NAME.to_string(),
                    description: Some(DATA_CHECK_METRIC_DESCRIPTION.to_string()),
                    unit: Some(String::new()),
                    ..Default::default()
                }],
            )
            .await;
    }
    Ok(())
}

/// `OpenLineageIngest.writeMetricRows`: the `oneuptime.data.pipeline.*` rows
/// emitted as pipeline runs end, written to `MetricItemV3` 5,000 rows to an
/// insert and indexed in the project's metric catalog.
pub(super) async fn write_data_pipeline_metric_rows(
    state: &TelemetryState,
    project_id: &str,
    rows: &[Value],
) -> Result<(), Response> {
    if rows.is_empty() {
        return Ok(());
    }
    for chunk in rows.chunks(5_000) {
        write_rows_http(state.ingest_buffer.as_ref(), "MetricItemV3", chunk).await?;
    }
    if let Some(service) = state.otlp_service.as_ref() {
        let entries: Vec<MetricTypeEntry> = DATA_PIPELINE_METRICS
            .iter()
            .map(|def| MetricTypeEntry {
                name: def.name.to_string(),
                description: Some(def.description.to_string()),
                unit: Some(def.unit.to_string()),
                ..Default::default()
            })
            .collect();
        service
            .service_resolver
            .index_metrics(project_id, &entries)
            .await;
    }
    Ok(())
}

pub(super) async fn kubernetes_cost_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok((StatusCode::OK, Json(json!({}))).into_response());
    }
    let token = read_oneuptime_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::KubernetesCost,
    )
    .await?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let val: Value = serde_json::from_slice(&decoded).map_err(|_| {
        json_refusal(
            StatusCode::BAD_REQUEST,
            "Request body must be a JSON object.",
        )
    })?;
    let Some(obj) = val.as_object() else {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "Request body must be a JSON object.",
        ));
    };
    let cluster_name = obj
        .get("clusterName")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if cluster_name.is_empty() {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "clusterName is required and must be a non-empty string.",
        ));
    }
    let Some(allocations) = obj.get("allocations").and_then(Value::as_array) else {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "allocations must be an array.",
        ));
    };
    if allocations.len() > MAX_K8S_COST_ALLOCATIONS {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            format!(
                "allocations must contain at most {MAX_K8S_COST_ALLOCATIONS} rows per request. Chunk the payload."
            ),
        ));
    }
    if allocations.is_empty() {
        return Ok((StatusCode::OK, Json(json!({}))).into_response());
    }

    let now = Utc::now();
    let cluster_id =
        resolve_kubernetes_cluster_id(state.pg_pool.as_ref(), &policy.project_id, cluster_name)
            .await;
    // Kept as long as the cluster keeps telemetry, else its project, from the start of each
    // window (`KubernetesCostIngestService`).
    let project = match state.otlp_service.as_deref() {
        Some(otlp) => {
            otlp.pipeline_config
                .get_project_config(&policy.project_id, BudgetSignal::Metrics)
                .await
        }
        None => ProjectPipelineConfig::default(),
    };
    let retention = kubernetes_cost_retention(
        state.pg_pool.as_ref(),
        &policy.project_id,
        &cluster_id,
        &project,
    )
    .await;
    let (cost_rows, metrics_req) = build_kubernetes_cost_rows_and_metrics(
        &policy.project_id,
        &cluster_id,
        cluster_name,
        obj,
        allocations,
        now,
        retention.allocation_days,
    );

    write_rows_http(
        state.ingest_buffer.as_ref(),
        "KubernetesCostAllocationV1",
        &cost_rows,
    )
    .await?;
    if !metrics_req.resource_metrics.is_empty() {
        // Reserved `oneuptime.kubernetes.cost.*` series, generated here: kept as long as the
        // cluster's other metrics.
        ingest_reserved_metrics_kept_from_their_time(
            state.ingest_buffer.as_ref(),
            &policy.project_id,
            &metrics_req,
            retention.metrics_days,
        )
        .await
        .map_err(map_wire_codec_error)?;
    }

    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

/// A Fivetran delivery (`verifyFivetranDelivery`): its body is read only to check the signature
/// over it, of a delivery whose URL names a key that is there and that carries a signature - one
/// that names no key, or carries none, is refused with its body unread.
pub(super) async fn fivetran_webhook_ingest(
    State(state): State<TelemetryState>,
    Path(ingestion_key_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    // An unknown key and a wrong signature are refused alike, so the URL
    // tells nothing of which keys exist.
    let refuse = || {
        json_error(
            StatusCode::FORBIDDEN,
            "This delivery is not signed with the ingestion key the URL names. Set the Fivetran webhook's secret to the ingestion key whose ID is in the URL.",
        )
    };

    if !is_uuid(&ingestion_key_id) {
        return Err(refuse());
    }
    let found = state
        .key_store
        .find_key_by_id(&ingestion_key_id)
        .await
        .map_err(|err| thrown_refusal(&err))?;
    let Some(key) = found else {
        return Err(refuse());
    };
    let Some(sig) = header_str(&headers, "x-fivetran-signature-256") else {
        return Err(refuse());
    };
    if key.secret_key.is_empty() {
        return Err(refuse());
    }
    // Read as a large route's body is (`LARGE_REQUEST_BODY_LIMIT`), now that it names a key.
    let body = match read_body_within(&headers, body, LARGE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(BodyReadRefusal::TooLarge) => {
            return Err(request_body_too_large_response(LARGE_BODY_LIMIT));
        }
        Err(BodyReadRefusal::Broken) => return Err(StatusCode::BAD_REQUEST.into_response()),
    };
    if !verify_hmac_sha256_hex(key.secret_key.as_bytes(), &body, sig) {
        return Err(refuse());
    }
    // Signed with the key: it is then checked as every ingest route's is.
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        Some(key.secret_key.as_str()),
        TelemetryIngestSurface::SyncWebhooks,
    )
    .await?;

    let payload: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    if let Some(ref feed_store) = state.feed_store {
        let outcome = feed_store
            .record_fivetran_webhook(&policy.project_id, &payload)
            .await
            .map_err(|err| {
                tracing::warn!(
                    project_id = %policy.project_id,
                    error = %err,
                    "fivetran webhook persistence failed"
                );
                json_refusal(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    UNEXPLAINED_SERVER_ERROR_MESSAGE,
                )
            })?;
        write_data_pipeline_metric_rows(&state, &policy.project_id, &outcome.metric_rows).await?;
    } else {
        state.record_side_effect("fivetran", &policy.project_id, payload);
    }
    Ok((StatusCode::OK, Json(json!({ "accepted": 1 }))).into_response())
}

pub(super) async fn airbyte_webhook_ingest(
    State(state): State<TelemetryState>,
    Path(ingestion_key): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    // The URL carries the key, unless the request names one itself.
    let token = read_token_or(&headers, Some(ingestion_key.trim().to_string()));
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::SyncWebhooks,
    )
    .await?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let payload: Value = serde_json::from_slice(&decoded).unwrap_or_else(|_| json!({}));
    if let Some(ref feed_store) = state.feed_store {
        let outcome = feed_store
            .record_airbyte_webhook(&policy.project_id, &payload)
            .await
            .map_err(|err| {
                tracing::warn!(
                    project_id = %policy.project_id,
                    error = %err,
                    "airbyte webhook persistence failed"
                );
                json_refusal(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    UNEXPLAINED_SERVER_ERROR_MESSAGE,
                )
            })?;
        write_data_pipeline_metric_rows(&state, &policy.project_id, &outcome.metric_rows).await?;
    } else {
        state.record_side_effect("airbyte", &policy.project_id, payload);
    }
    Ok((StatusCode::OK, Json(json!({ "accepted": 1 }))).into_response())
}

pub(super) async fn opamp_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let token = read_oneuptime_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::HostCollectorManagement,
    )
    .await?;

    // A host's collector sends the host's telemetry, not one service's.
    if policy.pinned_service_name.is_some() {
        return Err(json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This telemetry ingestion key is pinned to a single service, so it cannot manage a host's collector: a host sends the host's telemetry, not one service's. Use an unpinned server ingestion key.",
        ));
    }

    let ct = header_str(&headers, "content-type")
        .unwrap_or("")
        .to_ascii_lowercase();
    if !ct.starts_with("application/x-protobuf") {
        return Err(json_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Send an OpAMP AgentToServer message as application/x-protobuf.",
        ));
    }

    let decoded = decode_body_http(&headers, &body, OPAMP_MAX_BYTES, OPAMP_MAX_BYTES, false)?;

    // HostCollectorAgent.handleMessage: bytes that are not an AgentToServer are answered 400,
    // with an OpAMP error the supervisor can read.
    let message = match host_collector::opamp::decode_agent_to_server(&decoded) {
        Ok(message) => message,
        Err(_) => {
            let refusal = host_collector::opamp::opamp_error_response(
                &[],
                host_collector::opamp::NOT_AN_AGENT_TO_SERVER_MESSAGE,
            );
            return Ok(opamp_response(StatusCode::BAD_REQUEST, &refusal));
        }
    };

    let response = if let Some(ref feed_store) = state.feed_store {
        feed_store
            .exchange_opamp(&policy.project_id, &message)
            .await
            .map_err(|err| {
                tracing::warn!(
                    project_id = %policy.project_id,
                    error = %err,
                    "opamp exchange failed"
                );
                json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    UNEXPLAINED_SERVER_ERROR_MESSAGE,
                )
            })?
    } else {
        state.record_side_effect(
            "opamp",
            &policy.project_id,
            json!({
                "instanceUid": hex::encode(&message.instance_uid),
                "sequenceNum": message.sequence_num,
            }),
        );
        stateless_opamp_response(&message)
    };
    Ok(opamp_response(StatusCode::OK, &response))
}

/// A `ServerToAgent`, as protobuf.
pub(super) fn opamp_response(
    status: StatusCode,
    message: &host_collector::opamp::ServerToAgent,
) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/x-protobuf")],
        Bytes::from(host_collector::opamp::encode_server_to_agent(message)),
    )
        .into_response()
}

/// The answer without a database to keep hosts in (the ingest run on its own, in tests and
/// local rigs): the exchange of a host OneUptime knows nothing about, with OneUptime's default
/// for the system the supervisor reports.
pub(super) fn stateless_opamp_response(
    message: &host_collector::opamp::AgentToServer,
) -> host_collector::opamp::ServerToAgent {
    if opamp_instance_uid_text(&message.instance_uid).is_none() {
        return opamp_error_response(&message.instance_uid, INSTANCE_UID_MESSAGE);
    }
    // Without hosts kept, a message that does not say which host it is on cannot be placed.
    let Some(description) = describe_agent(message) else {
        return report_full_state_response(&message.instance_uid);
    };
    if description.host_name.is_none() {
        return opamp_error_response(&message.instance_uid, NO_HOST_NAME_MESSAGE);
    }
    let yaml = host_collector::defaults::default_host_collector_config(
        Some(
            description
                .os_type
                .unwrap_or(host_collector::HostCollectorOsType::Any),
        ),
        description
            .host_features
            .unwrap_or(host_collector::defaults::UNKNOWN_HOST_FEATURES),
    );
    exchange_with_host_collector(
        &HostCollectorAgentState::default(),
        message,
        &DesiredConfig::of_yaml(yaml),
    )
    .response
}

pub(super) async fn dsyms_upload(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok((StatusCode::OK, Json(json!({}))).into_response());
    }
    let token = read_token_or(&headers, bearer_as_sent(&headers));
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Dsym,
    )
    .await?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let ct = header_str(&headers, "content-type").unwrap_or("");
    let upload = if ct.to_ascii_lowercase().contains("multipart/form-data") {
        let mp = parse_multipart_form(ct, &decoded, state.upload_max_files_per_request)
            .map_err(map_wire_codec_error)?;
        // Text fields alone hold no symbol files: Node reads them as a body without any.
        if mp.files.is_empty() {
            DsymUpload::Json(Value::Null)
        } else {
            let app_name = mp.field("appName").unwrap_or("").to_string();
            let parts = mp
                .files
                .into_iter()
                .map(|file| UploadedDsymPart {
                    field_name: file.field_name,
                    file_name: file.file_name,
                    bytes: file.bytes,
                })
                .collect();
            DsymUpload::Parts { app_name, parts }
        }
    } else {
        dsym::read_json_upload(ct, &decoded).map_err(IntoResponse::into_response)?
    };
    let store_ref: &dyn DsymStoreBackend = match state.dsym_store.as_deref() {
        Some(backend) => backend,
        None => state.dsyms.as_ref(),
    };
    dsym::upload_dsyms_with_worker(store_ref, &state.dsym_worker, &policy, upload)
        .await
        .map(|answer| Json(answer).into_response())
        .map_err(IntoResponse::into_response)
}

pub(super) async fn android_agent_log_sessions(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let token = read_oneuptime_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::AndroidAgentLogSessions,
    )
    .await?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let val: Value = serde_json::from_slice(&decoded).map_err(|_| {
        json_error(
            StatusCode::BAD_REQUEST,
            "Send the device's host name (hostName) and the sessions it has, as JSON.",
        )
    })?;
    let host_name = val
        .get("hostName")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if host_name.is_empty() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Send the device's host name (hostName) and the sessions it has, as JSON.",
        ));
    }

    if let Some(ref feed_store) = state.feed_store {
        let answer = feed_store
            .exchange_android_log_sessions(&policy.project_id, &host_name, &val)
            .await
            .map_err(|err| {
                tracing::warn!(
                    project_id = %policy.project_id,
                    host_name = %host_name,
                    error = %err,
                    "android log sessions exchange failed"
                );
                json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    UNEXPLAINED_SERVER_ERROR_MESSAGE,
                )
            })?;
        return Ok((StatusCode::OK, Json(answer)).into_response());
    }

    state.record_side_effect("android-log-sessions", &policy.project_id, val);
    Ok((
        StatusCode::OK,
        Json(json!({ "hostName": host_name, "sessions": [] })),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{KeyType, TelemetryKeyPolicy};
    use crate::secondary_stores::{
        DbtIngestOutcome, FeedStoreError, PipelineIngestOutcome, SecondaryFeedStore,
    };
    use async_trait::async_trait;
    use axum::http::HeaderValue;
    use ou_cache::LocalCacheBackend;
    use ou_db_ch::WalConfig;
    use ou_telemetry::auth::{
        InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
        TelemetryIngestionSwitch,
    };
    use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
    use ou_telemetry::pipelines::InMemoryScrubRuleStore;
    use ou_telemetry::service_resolution::{
        ServiceResolution, ServiceResolutionError, TelemetryServiceResolver, TelemetryServiceStore,
    };
    use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
    use std::sync::Arc;

    #[derive(Debug)]
    struct FailingFeedStore {
        bad_data_dbt: bool,
    }

    #[async_trait]
    impl SecondaryFeedStore for FailingFeedStore {
        async fn record_openlineage(
            &self,
            _project_id: &str,
            _events: &[Value],
        ) -> Result<PipelineIngestOutcome, FeedStoreError> {
            Err(FeedStoreError::Database("ol down".to_string()))
        }
        async fn record_dbt_artifacts(
            &self,
            _project_id: &str,
            _project_name: Option<&str>,
            _manifest: Option<&Map<String, Value>>,
            _node_order: &DbtNodeOrder,
            _run_results: Option<&Map<String, Value>>,
        ) -> Result<DbtIngestOutcome, FeedStoreError> {
            if self.bad_data_dbt {
                Err(FeedStoreError::BadData("bad dbt payload".to_string()))
            } else {
                Err(FeedStoreError::Database("dbt down".to_string()))
            }
        }
        async fn record_fivetran_webhook(
            &self,
            _project_id: &str,
            _payload: &Value,
        ) -> Result<PipelineIngestOutcome, FeedStoreError> {
            Err(FeedStoreError::Database("fivetran down".to_string()))
        }
        async fn record_airbyte_webhook(
            &self,
            _project_id: &str,
            _payload: &Value,
        ) -> Result<PipelineIngestOutcome, FeedStoreError> {
            Err(FeedStoreError::Database("airbyte down".to_string()))
        }
        async fn exchange_opamp(
            &self,
            _project_id: &str,
            _message: &host_collector::opamp::AgentToServer,
        ) -> Result<host_collector::opamp::ServerToAgent, FeedStoreError> {
            Err(FeedStoreError::Database("opamp down".to_string()))
        }
        async fn exchange_android_log_sessions(
            &self,
            _project_id: &str,
            _host_name: &str,
            _body: &Value,
        ) -> Result<Value, FeedStoreError> {
            Err(FeedStoreError::Database("android down".to_string()))
        }
    }

    struct StubSvcStore;

    #[async_trait]
    impl TelemetryServiceStore for StubSvcStore {
        async fn find_service(
            &self,
            _project_id: &str,
            _service_name: &str,
        ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
            Ok(Some(ServiceResolution {
                service_id: "00000000-0000-0000-0000-0000000000bb".to_string(),
                retain_telemetry_data_for_days: Some(21),
                telemetry_retention_config: None,
            }))
        }
        async fn create_service(
            &self,
            project_id: &str,
            service_name: &str,
        ) -> Result<ServiceResolution, ServiceResolutionError> {
            Ok(self
                .find_service(project_id, service_name)
                .await?
                .unwrap_or(ServiceResolution {
                    service_id: "00000000-0000-0000-0000-0000000000bb".to_string(),
                    retain_telemetry_data_for_days: Some(21),
                    telemetry_retention_config: None,
                }))
        }
    }

    #[tokio::test]
    async fn pyroscope_feeds_error_and_otlp_catalog_paths() -> Result<(), Box<dyn std::error::Error>>
    {
        let (mut state, keys, _, _, _) = TelemetryState::in_memory();
        let policy = TelemetryKeyPolicy {
            id: "k-feed".to_string(),
            project_id: "00000000-0000-0000-0000-000000000001".to_string(),
            secret_key: "feed-secret".to_string(),
            key_type: KeyType::Server,
            enabled: true,
            expired: false,
            pinned_service_name: None,
            allowed_origins: vec![],
            requests_per_minute_limit: None,
            vercel_webhook_secret: None,
        };
        keys.upsert_key(policy.clone());

        // change_event_service without otlp_service -> 500
        assert_eq!(
            change_event_service(&state, &policy.project_id, "api")
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );

        // Attach OtlpIngestService & test change_event_service + metric catalog indexing
        let dir = tempfile::tempdir()?;
        let wal = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
            WalConfig::new(dir.path().to_path_buf()),
        ))?);
        let otlp = Arc::new(OtlpIngestService {
            switch: Arc::new(TelemetryIngestionSwitch::new(false)),
            key_lookup: Arc::new(InMemoryKeyStore::default()),
            rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
            shedder: Arc::new(InMemoryQueueShedder::new()),
            budget_gate: Arc::new(InMemoryBudgetGate::new()),
            scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
            pipeline_config: Arc::new(InMemoryPipelineConfigProvider::new()),
            wal_writer: wal,
            encryption_secret: "feed-sec".to_string(),
            max_wire_bytes: 16 * 1024 * 1024,
            max_decompressed_bytes: 64 * 1024 * 1024,
            service_resolver: Arc::new(TelemetryServiceResolver::new(
                Arc::new(StubSvcStore),
                Arc::new(LocalCacheBackend::new(100)),
            )),
        });
        state = state.with_otlp_service(otlp);

        let (entity, days) = change_event_service(&state, &policy.project_id, "api")
            .await
            .map_err(|_| "change_event_service failed")?;
        assert_eq!(entity.primary_entity_type, "Service");
        assert!(days > 0);

        let metric_row =
            json!({"_id": "m1", "projectId": policy.project_id, "name": "oneuptime.data.check"});
        assert!(write_dbt_test_metric_rows(
            &state,
            &policy.project_id,
            std::slice::from_ref(&metric_row)
        )
        .await
        .is_ok());
        assert!(
            write_data_pipeline_metric_rows(&state, &policy.project_id, &[metric_row])
                .await
                .is_ok()
        );

        // dbt without feed_store and missing project name -> 400
        let mut headers = HeaderMap::new();
        headers.insert("x-oneuptime-token", HeaderValue::from_static("feed-secret"));
        let res_no_proj = dbt_artifacts_ingest(
            State(state.clone()),
            headers.clone(),
            Bytes::from_static(br#"{"run_results":{"results":[]}}"#),
        )
        .await;
        assert_eq!(
            res_no_proj.err().map(|r| r.status()),
            Some(StatusCode::BAD_REQUEST)
        );

        // Failing feed store covers 500 & 400 BadData error branches on all 6 endpoints
        let mut bad_dbt_state = state.clone();
        bad_dbt_state.feed_store = Some(Arc::new(FailingFeedStore { bad_data_dbt: true }));
        let res_bad = dbt_artifacts_ingest(
            State(bad_dbt_state),
            headers.clone(),
            Bytes::from_static(br#"{"project":"p","run_results":{"results":[]}}"#),
        )
        .await;
        assert_eq!(
            res_bad.err().map(|r| r.status()),
            Some(StatusCode::BAD_REQUEST)
        );

        let mut err_state = state;
        err_state.feed_store = Some(Arc::new(FailingFeedStore {
            bad_data_dbt: false,
        }));
        assert_eq!(
            openlineage_ingest(
                State(err_state.clone()),
                headers.clone(),
                Bytes::from_static(br#"{"job":{"namespace":"ns","name":"j"}}"#),
            )
            .await
            .err()
            .map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );
        assert_eq!(
            dbt_artifacts_ingest(
                State(err_state.clone()),
                headers.clone(),
                Bytes::from_static(br#"{"project":"p","run_results":{"results":[]}}"#),
            )
            .await
            .err()
            .map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );
        assert_eq!(
            airbyte_webhook_ingest(
                State(err_state.clone()),
                Path("feed-secret".to_string()),
                HeaderMap::new(),
                Bytes::from_static(br#"{"data":{}}"#),
            )
            .await
            .err()
            .map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );
        assert_eq!(
            android_agent_log_sessions(
                State(err_state.clone()),
                headers.clone(),
                Bytes::from_static(br#"{"hostName":"dev-1"}"#),
            )
            .await
            .err()
            .map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );
        let mut opamp_hdrs = headers;
        opamp_hdrs.insert(
            "content-type",
            HeaderValue::from_static("application/x-protobuf"),
        );
        let valid_opamp = Bytes::from_static(&[0x0a, 0x04, 1, 2, 3, 4]);
        assert_eq!(
            opamp_ingest(State(err_state), opamp_hdrs, valid_opamp)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );
        Ok(())
    }
}
