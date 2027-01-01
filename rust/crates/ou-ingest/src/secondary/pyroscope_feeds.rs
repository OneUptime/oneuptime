//! Pyroscope profile ingestion and specialized telemetry feeds.

use super::*;
use crate::android_log_sessions::{no_sessions, DeviceLogSessions};
use crate::kubernetes_cost::CostIngestError;
use crate::wire::{
    open_past_days_http, read_json, read_json_http, too_large_http, too_many_past_days,
};
use host_collector::opamp::{
    describe_agent, exchange_with_host_collector, opamp_error_response, opamp_instance_uid_text,
    report_full_state_response, DesiredConfig, HostCollectorAgentState, INSTANCE_UID_MESSAGE,
    NO_HOST_NAME_MESSAGE,
};
use ou_config::limits::MAX_FORM_FILES;
use ou_telemetry::decode_share::in_this_share;
use ou_telemetry::otlp_http::SERVICE_UNRESOLVED_MESSAGE;
use ou_telemetry::unpacked::{texts_bytes, Unpacked, UnpackedTooLarge};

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
        PyroscopeDecodeError::Unpacked(err) => too_large_http(err),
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

/// `work`, done on a thread for work that blocks, as Node's worker pool did (#12286).
async fn on_a_blocking_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Response> + Send + 'static,
) -> Result<T, Response> {
    let done = tokio::task::spawn_blocking(work).await;
    done.unwrap_or_else(|_| {
        Err(json_refusal(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Pyroscope profile decode task failed.",
        ))
    })
}

/// Reads the profiles of a request: unpacks them with `unpack`, which says how long they are then,
/// and decodes them with `decode` once there is room for them.
async fn read_profiles<P: Send + 'static, T: Send + 'static>(
    unpack: impl FnOnce() -> Result<(P, usize), Response> + Send + 'static,
    decode: impl FnOnce(P) -> Result<T, Response> + Send + 'static,
) -> Result<T, Response> {
    let unpacked = unpack_in_room(on_a_blocking_thread(unpack)).await;
    let profiles = unpacked.map_err(too_large_http)??;
    on_a_blocking_thread(in_this_share(move || decode(profiles))).await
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

    let app_name = service_of_profile(query.name.as_deref().unwrap_or(""));
    let format = query.format.as_deref().unwrap_or("").to_string();
    if format.trim().eq_ignore_ascii_case("jfr") {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            JFR_UNSUPPORTED_MESSAGE,
        ));
    }
    let spy = query.spy_name.as_deref().unwrap_or("pyroscope").to_string();
    let headers_for_decode = headers.clone();
    let now = Utc::now();
    let from_unix_nano = requested_unix_nano(query.from.as_deref(), now);
    let until_unix_nano = requested_unix_nano(query.until.as_deref(), now);

    let unpack = move || {
        let (decoded, http_spent) = decode_pyroscope_http_body(
            &headers_for_decode,
            &body,
            MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
        )?;
        let budget_remaining = MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES.saturating_sub(http_spent);

        let content_type = header_str(&headers_for_decode, "content-type").unwrap_or("");
        let raw_profile = if content_type
            .to_ascii_lowercase()
            .contains("multipart/form-data")
        {
            let mut files = parse_multipart_form(content_type, &decoded, MAX_FORM_FILES)
                .map_err(map_wire_codec_error)?
                .files;
            // An SDK may send other files beside the profile; one that names none sends only it.
            let profile = files.iter().position(|file| file.field_name == "profile");
            let profile = profile.unwrap_or(0);
            (profile < files.len())
                .then(|| files.swap_remove(profile).bytes)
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
        let (profile, _) = unpack_pyroscope_upload(
            &raw_profile,
            MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
            budget_remaining,
        )
        .map_err(map_pyroscope_decode_error)?;
        let bytes = profile.len();
        Ok(((profile, raw_len), bytes))
    };
    let decode = move |(profile, raw_len): (Vec<u8>, u64)| {
        let input = PyroscopeDecodeInput {
            service_name: &app_name,
            spy_name: &spy,
            format_hint: &format,
            extra_labels: &[],
            profile: &profile,
            from_unix_nano,
            until_unix_nano,
            now,
        };
        let (otlp_profiles, sample_count) =
            decode_pyroscope_profile(&input, &mut Unpacked::decoded())
                .map_err(map_pyroscope_decode_error)?;
        Ok((otlp_profiles, sample_count, raw_len))
    };
    let (otlp_profiles, sample_count, raw_profile_len) = read_profiles(unpack, decode).await?;

    ingest_otlp_profiles(
        &state,
        &policy,
        &headers,
        otlp_profiles,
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

    // BOTH the 32 MiB per-profile ceiling AND the 64 MiB aggregate per-request budget are
    // enforced before any sample is ingested (GHSA-cp58-wc9q-qv53).
    let unpack = move || {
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
        let bytes = decoded.len();
        Ok(((decoded, budget_remaining), bytes))
    };
    // What the series take is counted as they are read, once there is room for the push.
    let read_series = move |(push, budget_remaining): (Vec<u8>, usize)| {
        let series = if is_json {
            parse_pyroscope_push_json(&push)
        } else {
            parse_pyroscope_push_proto(&push)
        };
        let series = series.map_err(map_pyroscope_decode_error)?;
        Ok((series, budget_remaining))
    };
    let (series_profiles, mut budget_remaining) = read_profiles(unpack, read_series).await?;

    let unpack_each = move || {
        let mut profiles = Vec::with_capacity(series_profiles.len());
        let mut unpacked_bytes = 0;
        for (svc_name, extra_labels, raw_profile) in series_profiles {
            if raw_profile.is_empty() {
                continue;
            }
            match decompress_pyroscope_if_needed(
                &raw_profile,
                MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
                budget_remaining,
            ) {
                Ok((profile, spent)) => {
                    budget_remaining = budget_remaining.saturating_sub(spent);
                    unpacked_bytes += profile.len();
                    let raw_len = raw_profile.len() as u64;
                    profiles.push(((svc_name, extra_labels, profile), raw_len));
                }
                Err(PyroscopeDecodeError::Invalid(_)) => {}
                Err(err) => return Err(map_pyroscope_decode_error(err)),
            }
        }
        Ok((profiles, unpacked_bytes))
    };
    let decode = move |profiles: Vec<(PyroscopePushItem, u64)>| {
        let mut out = Vec::with_capacity(profiles.len());
        let mut unpacked = Unpacked::decoded();
        for ((svc_name, extra_labels, profile), raw_len) in profiles {
            let input = PyroscopeDecodeInput {
                service_name: &svc_name,
                spy_name: "pyroscope-push",
                format_hint: "",
                extra_labels: &extra_labels,
                profile: &profile,
                from_unix_nano: None,
                // A profile that does not say how long it took ran until it was pushed.
                until_unix_nano: Some(datetime_to_unix_nano(now)),
                now,
            };
            match decode_pyroscope_profile(&input, &mut unpacked) {
                Ok((otlp_req, _)) => out.push((otlp_req, raw_len)),
                Err(PyroscopeDecodeError::Invalid(_)) => {}
                Err(err) => return Err(map_pyroscope_decode_error(err)),
            }
        }
        Ok(out)
    };
    let decoded_profiles = read_profiles(unpack_each, decode).await?;

    for (otlp_req, raw_len) in decoded_profiles {
        ingest_otlp_profiles(
            &state,
            &policy,
            &headers,
            otlp_req,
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

/// Counts the copy of its series' labels that each of `profiles` gets.
fn count_series_labels(
    service: &str,
    labels: &[(String, String)],
    profiles: usize,
    unpacked: &mut Unpacked,
) -> Result<(), UnpackedTooLarge> {
    let texts = labels
        .iter()
        .flat_map(|(name, value)| [name.as_str(), value.as_str()]);
    unpacked.records(profiles, texts_bytes(texts.chain([service])))
}

pub(super) fn parse_pyroscope_push_json(
    bytes: &[u8],
) -> Result<Vec<PyroscopePushItem>, PyroscopeDecodeError> {
    let val = read_json(bytes, &mut Unpacked::default())?
        .ok_or_else(|| PyroscopeDecodeError::Invalid("invalid Connect JSON push".to_string()))?;
    let mut out = Vec::new();
    let mut unpacked = Unpacked::default();
    if let Some(series) = val.get("series").and_then(Value::as_array) {
        for s in series {
            let mut labels = Vec::new();
            if let Some(sent) = s.get("labels").and_then(Value::as_array) {
                for l in sent {
                    let Some(k) = l.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(v) = l.get("value").and_then(Value::as_str) else {
                        continue;
                    };
                    labels.push((k.to_string(), v.to_string()));
                }
            }
            let (svc, labels) = service_of_series(labels);
            if let Some(samples) = s.get("samples").and_then(Value::as_array) {
                count_series_labels(&svc, &labels, samples.len(), &mut unpacked)?;
                for samp in samples {
                    if let Some(b64) = samp.get("rawProfile").and_then(Value::as_str) {
                        if let Ok(raw) = BASE64_STD.decode(b64) {
                            out.push((svc.clone(), labels.clone(), raw));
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
pub(super) fn parse_pyroscope_push_proto(
    bytes: &[u8],
) -> Result<Vec<PyroscopePushItem>, PyroscopeDecodeError> {
    Ok(parse_pyroscope_push_proto_wire(bytes)?)
}

pub(super) fn parse_pyroscope_push_proto_wire(
    bytes: &[u8],
) -> Result<Vec<PyroscopePushItem>, WireCodecError> {
    let mut reader = ProtoReader::new(bytes);
    let mut out = Vec::new();
    let mut unpacked = Unpacked::default();
    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        if field == 1 && wt == 2 {
            let mut series = reader.read_submessage()?;
            let mut labels = Vec::new();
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
                            labels.push((k, v));
                        }
                    }
                    (2, 2) => {
                        let mut sample = series.read_submessage()?;
                        while sample.has_remaining() {
                            let (rf, rwt) = sample.read_tag()?;
                            if rf == 1 && rwt == 2 {
                                unpacked.records(1, 0)?;
                                raws.push(sample.read_bytes()?.to_vec());
                            } else {
                                sample.skip_field(rwt)?;
                            }
                        }
                    }
                    _ => series.skip_field(swt)?,
                }
            }
            let (svc, labels) = service_of_series(labels);
            count_series_labels(&svc, &labels, raws.len(), &mut unpacked)?;
            for raw in raws {
                out.push((svc.clone(), labels.clone(), raw));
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

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;
    let val = read_json_http(&decoded)
        .await?
        .ok_or_else(|| json_refusal(StatusCode::BAD_REQUEST, "Change events body must be JSON."))?;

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

    let header_service = service_name_header(&headers);
    let now = Utc::now();
    let mut rows = Vec::new();
    let mut skipped = 0usize;
    // Each service a batch names is found (or created) once, as Node's
    // `telemetryServiceFromName`: the event is filed under it, kept as long as its metrics.
    let mut services: HashMap<String, (Option<ChangeEventEntityRef>, i64)> = HashMap::new();

    for ev in candidates {
        let Some(parsed) = parse_change_event_entry(ev) else {
            skipped += 1;
            continue;
        };
        let service_name = resolve_change_event_service_name(
            ev,
            header_service.as_deref(),
            policy.pinned_service_name.as_deref(),
        );
        let (entity, retention_days) = if service_name.is_empty() {
            // A serviceless event is a project-wide marker, with the flat default retention.
            (None, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS)
        } else {
            match services.get(&service_name) {
                Some(filed) => filed.clone(),
                None => {
                    let filed =
                        change_event_service(&state, &policy.project_id, &service_name).await?;
                    // A service-pinned key must never fall back to a project-wide serviceless row.
                    if filed.0.is_none()
                        && policy
                            .pinned_service_name
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty())
                    {
                        return Err(json_refusal_with_retry_after(
                            StatusCode::SERVICE_UNAVAILABLE,
                            SERVICE_UNRESOLVED_MESSAGE,
                            5,
                        ));
                    }
                    services.insert(service_name.clone(), filed.clone());
                    filed
                }
            }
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

    open_past_days_http(&policy.project_id, "ChangeEventV1", &rows)?;
    write_rows_http(state.ingest_buffer.as_ref(), "ChangeEventV1", &rows).await?;

    Ok((
        StatusCode::OK,
        Json(json!({ "ingested": rows.len(), "skipped": skipped })),
    )
        .into_response())
}

/// The service `service_name` names in `project_id`, found or created as the OTLP ingest
/// files telemetry, and how many days its change events are kept: its metrics' retention
/// (`resolveTelemetryRetentionInDays` with the `metrics` pillar). For a service that can be
/// neither found nor created, what an event without a service is filed with. An ingest wired
/// without the OTLP service cannot file the event under a service, and refuses it rather than
/// store it on none.
pub(super) async fn change_event_service(
    state: &TelemetryState,
    project_id: &str,
    service_name: &str,
) -> Result<(Option<ChangeEventEntityRef>, i64), Response> {
    let Some(otlp) = state.otlp_service.as_deref() else {
        tracing::error!("change events name a service, but this ingest has no service resolver");
        return Err(unexplained_refusal_response(None));
    };
    let resolved = otlp
        .service_resolver
        .resolve_service(project_id, service_name)
        .await;
    let resolution = match resolved {
        Ok(resolution) => resolution,
        Err(ServiceResolutionError::NotFound(_)) => {
            return Ok((None, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS))
        }
        Err(error) => {
            tracing::error!(%error, "could not file a change event under its service");
            return Err(unexplained_refusal_response(None));
        }
    };
    let config = otlp
        .pipeline_config
        .get_project_config(project_id, BudgetSignal::Metrics)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "change events were refused");
            let status = StatusCode::SERVICE_UNAVAILABLE;
            json_refusal_with_retry_after(status, SERVICE_UNRESOLVED_MESSAGE, 5)
        })?;
    let retention_days = resolve_telemetry_retention_days(
        TelemetryPillar::Metrics,
        None,
        resolution.telemetry_retention_config.as_ref(),
        resolution.retain_telemetry_data_for_days,
        config.project_retention_config.as_ref(),
        (config.retention_days > 0).then_some(config.retention_days),
        config.max_retention_days,
    );
    let service = ChangeEventEntityRef {
        primary_entity_id: resolution.service_id,
        primary_entity_type: SERVICE_ENTITY_TYPE.to_string(),
    };
    Ok((Some(service), retention_days))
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

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;
    let val = read_json_http(&decoded)
        .await?
        .ok_or_else(|| json_refusal(StatusCode::BAD_REQUEST, "Invalid OpenLineage JSON."))?;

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
        let not_recorded = |error: &str| {
            tracing::warn!(
                project_id = %policy.project_id,
                error,
                "openlineage feed persistence failed"
            );
            json_refusal(
                StatusCode::INTERNAL_SERVER_ERROR,
                UNEXPLAINED_SERVER_ERROR_MESSAGE,
            )
        };
        let outcome = feed_store
            .record_openlineage(&policy.project_id, &valid_events)
            .await
            .map_err(|error| not_recorded(&error.to_string()))?;
        // The runs that ended are recorded, so their values are written now or never.
        write_data_pipeline_metric_rows(&state, &policy.project_id, &outcome.metric_rows).await?;
        if let Some(error) = &outcome.interrupted_by {
            return Err(not_recorded(error));
        }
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

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;
    let val = read_json_http(&decoded)
        .await?
        .ok_or_else(|| json_refusal(StatusCode::BAD_REQUEST, "Invalid dbt artifacts JSON."))?;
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
    open_past_days_http(project_id, "MetricItemV3", rows)?;
    for chunk in rows.chunks(5_000) {
        write_own_rows_http(state.ingest_buffer.as_ref(), "MetricItemV3", chunk).await?;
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
        write_own_rows_http(state.ingest_buffer.as_ref(), "MetricItemV3", chunk).await?;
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

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;
    let val = read_json_http(&decoded).await?.ok_or_else(|| {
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

    let (cluster_name, report) = (cluster_name.to_string(), obj.clone());
    // To its end, also when its agent stops waiting: rows stored without their metrics would stay
    // without them.
    let stored = tokio::spawn(async move {
        store_report(&state, &policy.project_id, &cluster_name, &report).await
    });
    match stored.await {
        Ok(Ok(())) => Ok((StatusCode::OK, Json(json!({}))).into_response()),
        Ok(Err(CostIngestError::TooManyPastDays(refusal))) => Err(too_many_past_days(&refusal)),
        Ok(Err(error)) => {
            tracing::warn!(%error, "a cluster's costs were not stored");
            Err(json_refusal_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                "The costs could not be stored now. Send them again.",
                5,
            ))
        }
        Err(error) => {
            tracing::error!(%error, "a report of a cluster's costs was cut short");
            Err(unexplained_refusal_response(None))
        }
    }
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
    // Only now is it known which project it is one of.
    wait_for_room(body.len()).await.map_err(too_large_http)?;

    let payload = read_json_http(&body).await?.unwrap_or_else(|| json!({}));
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

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;
    let payload = read_json_http(&decoded).await?.unwrap_or_else(|| json!({}));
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

    let decoded = read_body_http(&headers, &body, OPAMP_MAX_BYTES, false).await?;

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

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;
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
        let read = || dsym::read_json_upload(ct, &decoded);
        out_of_the_way(decoded.len(), read)
            .await
            .map_err(IntoResponse::into_response)?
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

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;
    let val = read_json_http(&decoded).await?;
    let Some((val, request)) = val.and_then(|val| {
        let request = DeviceLogSessions::parse(&val)?;
        Some((val, request))
    }) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Send the device's host name (hostName) and the sessions it has, as JSON.",
        ));
    };

    if let Some(ref feed_store) = state.feed_store {
        let answer = feed_store
            .exchange_android_log_sessions(&policy.project_id, &request)
            .await
            .map_err(|err| {
                tracing::warn!(
                    project_id = %policy.project_id,
                    host_name = %request.host_name(),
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
    Ok((StatusCode::OK, Json(no_sessions())).into_response())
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
    use chrono::TimeDelta;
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
            _request: &DeviceLogSessions,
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
            service_name: &str,
        ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
            if service_name == "refused" {
                return Err(ServiceResolutionError::NotFound(service_name.to_string()));
            }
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
        let projects = Arc::new(InMemoryPipelineConfigProvider::new());
        let otlp = Arc::new(OtlpIngestService {
            switch: Arc::new(TelemetryIngestionSwitch::new(false)),
            key_lookup: Arc::new(InMemoryKeyStore::default()),
            rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
            shedder: Arc::new(InMemoryQueueShedder::new()),
            budget_gate: Arc::new(InMemoryBudgetGate::new()),
            scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
            pipeline_config: Arc::clone(&projects) as _,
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
        let entity = entity.ok_or("filed under no service")?;
        assert_eq!(entity.primary_entity_type, "OpenTelemetry");
        assert!(days > 0);
        // An event whose service cannot be created is a project-wide marker.
        let (entity, days) = change_event_service(&state, &policy.project_id, "refused")
            .await
            .map_err(|_| "an event of no service")?;
        assert!(entity.is_none());
        assert_eq!(days, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS);
        // For how long its project keeps it cannot be read -> 503
        projects.set_unreadable(&policy.project_id, true);
        let refused = change_event_service(&state, &policy.project_id, "api").await;
        assert_eq!(
            refused.err().map(|refusal| refusal.status()),
            Some(StatusCode::SERVICE_UNAVAILABLE)
        );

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
        // The results of tests that ran on very many days are stored by turns.
        let of_day = |day| json!({ "time": (Utc::now() - TimeDelta::days(day)).to_rfc3339() });
        let history: Vec<Value> = (10..2_010).map(of_day).collect();
        for (rows, expected) in [
            (&history[..], None),
            (&history[..1], Some(StatusCode::TOO_MANY_REQUESTS)),
        ] {
            let written = write_dbt_test_metric_rows(&state, "a history", rows).await;
            assert_eq!(written.err().map(|answer| answer.status()), expected);
        }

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
            opamp_ingest(State(err_state.clone()), opamp_hdrs, valid_opamp)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );

        // Signed Fivetran webhook against FailingFeedStore returns 500 without leaking DB error
        let fivetran_key_id = "00000000-0000-0000-0000-0000000000f1";
        keys.upsert_key(TelemetryKeyPolicy {
            id: fivetran_key_id.to_string(),
            secret_key: "fivetran-secret".to_string(),
            ..policy
        });
        let fivetran_body = br#"{"event":"sync_end"}"#;
        let mut mac = <hmac::Hmac<sha2::Sha256> as hmac::Mac>::new_from_slice(b"fivetran-secret")
            .map_err(|_| "hmac key")?;
        hmac::Mac::update(&mut mac, fivetran_body);
        let sig_hex: String = hmac::Mac::finalize(mac)
            .into_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let mut fivetran_hdrs = HeaderMap::new();
        fivetran_hdrs.insert("x-fivetran-signature-256", HeaderValue::from_str(&sig_hex)?);
        let fivetran_resp = fivetran_webhook_ingest(
            State(err_state),
            Path(fivetran_key_id.to_string()),
            fivetran_hdrs,
            Body::from(&fivetran_body[..]),
        )
        .await;
        assert_eq!(
            fivetran_resp.err().map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );
        Ok(())
    }
}
