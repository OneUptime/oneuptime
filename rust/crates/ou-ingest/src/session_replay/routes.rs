//! Session replay chunk, config, validate, and recorder asset HTTP handlers.

use super::*;
use ou_telemetry::decode_share::unpack_in_share;

// ============================================================================
// 4. The Chunk Route
// ============================================================================

/// What the chunk gate decided (`SessionReplayGateOutcome`).
#[derive(Clone, Copy)]
pub(super) enum GateOutcome {
    Accepted,
    Stop,
    Refused,
    OriginRefused,
    RateLimited,
    StorageUnavailable,
}

/// The chunk gate's decision (`SessionReplayGateDecision`).
#[derive(Clone)]
pub(super) struct GateDecision {
    pub(super) outcome: GateOutcome,
    pub(super) directive: &'static str,
    pub(super) config_epoch: i64,
    pub(super) retry_after_seconds: Option<u64>,
    /// What the refusal is counted as.
    pub(super) reason: &'static str,
    pub(super) policy: Option<Arc<SessionReplayGatePolicy>>,
    /// Which switch, or plan, refused replay when it is not enabled (`policyRefusal`): the
    /// recorder prints this for the person who looks for it.
    pub(super) policy_refusal: Option<&'static str>,
}

impl GateDecision {
    pub(super) fn stop(reason: &'static str, policy: Option<Arc<SessionReplayGatePolicy>>) -> Self {
        Self {
            outcome: GateOutcome::Stop,
            directive: "stop",
            config_epoch: policy.as_ref().map_or(0, |p| p.config_epoch),
            retry_after_seconds: None,
            reason,
            policy,
            policy_refusal: None,
        }
    }
}

/// The frames a chunk request is judged by (`SessionReplayGateInput`).
pub(super) struct GateInput<'a> {
    pub(super) project_id: &'a str,
    pub(super) app_identifier: &'a str,
    pub(super) origin: Option<String>,
    pub(super) session_ids: Vec<&'a str>,
    pub(super) trigger_reasons: Vec<&'a str>,
    pub(super) consent_states: Vec<&'a str>,
    pub(super) max_chunk_index: u32,
    pub(super) over_cap_chunk_count: usize,
}

/// Node's `decideChunkRequest`, before its rate and budget limits: whether
/// this instance and the application take the chunks, from where, and of
/// which sessions.
pub(super) async fn decide_chunk_request(
    state: &SessionReplayState,
    input: &GateInput<'_>,
) -> GateDecision {
    let settings = &state.settings;
    if !settings.ingest_enabled {
        return GateDecision::stop("ingest-disabled", None);
    }
    if !settings.enabled_by_default {
        return GateDecision::stop("instance-not-offering-replay", None);
    }
    let resolution = match state
        .gate
        .resolve_running_policy(input.project_id, input.app_identifier)
        .await
    {
        Ok(resolution) => resolution,
        Err(err) => {
            tracing::error!("SessionReplayIngestService: policy lookup failed: {err}");
            return GateDecision {
                outcome: GateOutcome::StorageUnavailable,
                directive: "throttle",
                config_epoch: 0,
                retry_after_seconds: Some(30),
                reason: "policy-unavailable",
                policy: None,
                policy_refusal: None,
            };
        }
    };
    let Some(policy) = resolution.policy else {
        let refusal = resolution
            .refusal
            .unwrap_or(SessionReplayPolicyRefusal::ApplicationUnknown);
        return GateDecision {
            policy_refusal: Some(refusal.as_str()),
            ..GateDecision::stop("not-enabled", None)
        };
    };
    if !is_origin_allowed(&policy, input.origin.as_deref()) {
        return GateDecision {
            outcome: GateOutcome::OriginRefused,
            ..GateDecision::stop("origin-not-allowed", Some(policy))
        };
    }
    if input.max_chunk_index >= MAX_SESSION_REPLAY_CHUNKS_PER_SESSION {
        return GateDecision::stop("session-chunk-cap", Some(policy));
    }
    if policy.consent_mode == "RequireExplicit" && !input.consent_states.contains(&"Granted") {
        return GateDecision {
            outcome: GateOutcome::Refused,
            directive: "continue",
            ..GateDecision::stop("consent-required", Some(policy))
        };
    }
    let sample_triggered = input
        .trigger_reasons
        .iter()
        .all(|reason| *reason == "sampled");
    if !input.session_ids.is_empty()
        && sample_triggered
        && policy.sample_percentage < 100.0
        && !input
            .session_ids
            .iter()
            .any(|session_id| is_sampled(session_id, policy.sample_percentage))
    {
        return GateDecision::stop("not-sampled", Some(policy));
    }
    if input.over_cap_chunk_count > 0 {
        return GateDecision {
            outcome: GateOutcome::Accepted,
            ..GateDecision::stop("session-chunk-cap", Some(policy))
        };
    }
    GateDecision {
        outcome: GateOutcome::Accepted,
        directive: "continue",
        ..GateDecision::stop("accepted", Some(policy))
    }
}

/// What the recorder of a page is told that the application's own list of origins leaves out:
/// the ingestion key has a list of its own, and refuses in other words.
pub(crate) const APPLICATION_ORIGIN_REFUSED_MESSAGE: &str = "The origin of this request is not in the allowed origins of the application's replay policy. Add it there, or empty that list to allow every origin the ingestion key allows.";

/// A chunk request's answer (`sendChunkDirective`): a 204's in headers,
/// any other's in a body.
pub(super) fn send_chunk_directive(status: StatusCode, decision: &GateDecision) -> Response {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ChunkResponse<'a> {
        directive: &'a str,
        config_epoch: i64,
        reason: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        retry_after_seconds: Option<u64>,
    }
    let reason = decision.policy_refusal.unwrap_or(decision.reason);
    let mut response = if status == StatusCode::NO_CONTENT {
        let mut response = StatusCode::NO_CONTENT.into_response();
        let headers = response.headers_mut();
        headers.insert(
            "x-oneuptime-replay-directive",
            HeaderValue::from_static(decision.directive),
        );
        headers.insert(
            "x-oneuptime-replay-config-epoch",
            HeaderValue::from(decision.config_epoch),
        );
        headers.insert(
            "x-oneuptime-replay-reason",
            HeaderValue::from_static(reason),
        );
        response
    } else {
        (
            status,
            Json(ChunkResponse {
                directive: decision.directive,
                config_epoch: decision.config_epoch,
                reason,
                message: matches!(decision.outcome, GateOutcome::OriginRefused)
                    .then_some(APPLICATION_ORIGIN_REFUSED_MESSAGE),
                retry_after_seconds: decision.retry_after_seconds,
            }),
        )
            .into_response()
    };
    if let Some(retry_after) = decision.retry_after_seconds {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(retry_after));
    }
    with_gate_reason(response, decision.reason, decision.policy_refusal)
}

/// A chunk request too big to take (`rejectTooLarge`).
pub(super) fn payload_too_large(bytes: u64) -> Response {
    (
        StatusCode::PAYLOAD_TOO_LARGE,
        Json(json!({
            "error": "payload-too-large",
            "message": format!(
                "A session replay chunk request may not exceed {MAX_SESSION_REPLAY_CHUNK_BYTES} bytes. Received at least {bytes}."
            ),
        })),
    )
        .into_response()
}

/// The chunk request's body, read only once its key was taken
/// (`SessionReplayRequestMiddleware.parseBody`): refused by its declared
/// length, or as soon as more arrives than a request may carry.
pub(super) async fn read_replay_body(
    headers: &HeaderMap,
    mut body: Body,
) -> Result<Vec<u8>, Response> {
    let cap = MAX_SESSION_REPLAY_CHUNK_BYTES as u64;
    if let Some(declared) = header_str(headers, "content-length").and_then(parse_int_prefix) {
        if declared > cap {
            drain_in_background(body);
            return Err(payload_too_large(declared));
        }
    }
    let mut received: Vec<u8> = Vec::new();
    while let Some(frame) = body.frame().await {
        let Ok(frame) = frame else {
            // A request that broke off goes to Node's error handler; its
            // client is not there to read the answer.
            return Err(StatusCode::BAD_REQUEST.into_response());
        };
        if let Ok(data) = frame.into_data() {
            received.extend_from_slice(&data);
            if received.len() as u64 > cap {
                drain_in_background(body);
                return Err(payload_too_large(received.len() as u64));
            }
        }
    }
    Ok(received)
}

/// How long the rest of a refused body is read for: as long as Node's
/// server waits for a request (`requestTimeout`).
pub(super) const REFUSED_BODY_DRAIN_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(300);

/// Cap for draining an unauthenticated refused body in O(1) memory: slightly
/// above Nginx's 4 MiB `client_max_body_size` so upstream keep-alive writes
/// finish cleanly and the proxy forwards the `401` rather than turning a TCP
/// reset into `502 Bad Gateway`, while still bounding unauthenticated I/O.
pub(super) const UNAUTH_REFUSED_BODY_DRAIN_LIMIT: usize = 5 * 1024 * 1024;

/// Maximum time spent draining an unauthenticated refused body.
pub(super) const UNAUTH_REFUSED_BODY_DRAIN_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(10);

/// Reads what is left of a refused body and drops it, as Node's
/// `req.resume()` does once its 413 is sent: the connection stays usable,
/// and the recorder reads the 413 rather than a reset it would retry.
pub(super) fn drain_in_background(mut body: Body) {
    tokio::spawn(async move {
        let drain = async { while let Some(Ok(_)) = body.frame().await {} };
        let _ = tokio::time::timeout(REFUSED_BODY_DRAIN_TIMEOUT, drain).await;
    });
}

/// Drops up to `max_bytes` of an early-refused body in O(1) memory without
/// buffering so reverse proxies (Nginx) finishing a large `writev()` read the
/// HTTP `401`/`200` status instead of hitting TCP RST (`502 Bad Gateway`).
pub(super) fn drain_in_background_bounded(mut body: Body, max_bytes: usize) {
    tokio::spawn(async move {
        let drain = async {
            let mut drained: usize = 0;
            while let Some(Ok(frame)) = body.frame().await {
                if let Some(data) = frame.data_ref() {
                    drained = drained.saturating_add(data.len());
                    if drained >= max_bytes {
                        break;
                    }
                }
            }
        };
        let _ = tokio::time::timeout(UNAUTH_REFUSED_BODY_DRAIN_TIMEOUT, drain).await;
    });
}

/// `parseInt(value, 10)` of a length: its leading digits, when it has any.
pub(super) fn parse_int_prefix(value: &str) -> Option<u64> {
    let trimmed = ou_config::js::trim(value);
    let digits: String = trimmed
        .strip_prefix('+')
        .unwrap_or(trimmed)
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    (!digits.is_empty()).then(|| digits.parse::<u64>().unwrap_or(u64::MAX))
}

/// A recorder's request past what every one is held to: its key, checked
/// before its body is read. Without one, the answer it gets.
pub(crate) async fn admit_recorder(
    state: &SessionReplayState,
    headers: &HeaderMap,
    body: Body,
) -> Result<(TelemetryKeyPolicy, Vec<u8>), Box<Response>> {
    if state.settings.telemetry_ingestion_disabled {
        drain_in_background_bounded(body, UNAUTH_REFUSED_BODY_DRAIN_LIMIT);
        return Err(Box::new(ingestion_disabled_ok_response()));
    }
    let token = read_oneuptime_token(headers);
    let key = match authenticate_telemetry_token(
        state.key_store.as_ref(),
        headers,
        token.as_deref(),
        TelemetryIngestSurface::SessionReplay,
    )
    .await
    {
        Ok(key) => key,
        Err(refusal) => {
            drain_in_background_bounded(body, UNAUTH_REFUSED_BODY_DRAIN_LIMIT);
            return Err(Box::new(refuse_recorder(refusal)));
        }
    };
    let body = read_replay_body(headers, body).await.map_err(Box::new)?;
    Ok((key, body))
}

/// The answer to a recorder that the key check refused, in the check's own words. What the key
/// may not do is refused to every request of the page or app, so its recorder is told to stop,
/// and by a 403: every recorder ends on one, those of older releases too, while a 422 says to
/// them that one chunk was too large, and they record on.
fn refuse_recorder(refusal: AuthRefusal) -> Response {
    match refusal.reason {
        Some(reason) if refusal.status == StatusCode::UNPROCESSABLE_ENTITY => {
            stop_recorder(StatusCode::FORBIDDEN, reason.as_str(), &refusal.message)
        }
        _ => refusal.into_response(),
    }
}

pub(super) async fn session_replay_chunk(
    State(state): State<SessionReplayState>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let (key_policy, body) = match admit_recorder(&state, &headers, body).await {
        Ok(admitted) => admitted,
        Err(response) => return *response,
    };
    // Counted from here, as Node mounted the replay's metrics after the key check and the body
    // read: the payload as it came, and the answer by the replay's own outcomes.
    let started = Instant::now();
    telemetry_ingest::record_payload(replay_chunk_route(), body.len() as u64);
    let response = answer_chunk(&state, &headers, key_policy, body).await;
    record_replay_answer(&response, started);
    response
}

/// The frames of a recorder's request, read once there is room for them.
async fn read_frames(body: &[u8], app_id: &str) -> Result<SessionReplayParseOk, Response> {
    let parsing = async {
        SessionReplayEnvelopeParser::parse(body, app_id).map(|parsed| {
            let bytes = parsed.events_bytes;
            (parsed, bytes)
        })
    };
    let parsed = unpack_in_share(parsing).await.map_err(|no_room| {
        let status = StatusCode::SERVICE_UNAVAILABLE;
        let no_room = no_room.to_string();
        let response = json_refusal_with_retry_after(status, no_room, NO_ROOM_RETRY_AFTER_SECONDS);
        with_gate_reason(response, "server-busy", None)
    })?;
    parsed.map_err(|err| match err.error.status_code() {
        // The payloads take more than 32 MiB together (413), or one chunk is too big, or placed
        // past any session (422): the next request is fine.
        status @ (StatusCode::PAYLOAD_TOO_LARGE | StatusCode::UNPROCESSABLE_ENTITY) => {
            let said = Json(json!({ "error": err.error.as_code(), "message": err.message }));
            with_gate_reason((status, said).into_response(), err.error.as_code(), None)
        }
        _ => deterministic_rejection(err.error.as_code(), &err.message),
    })
}

/// The answer to a chunk request a recorder was admitted with (`body`, as read).
pub(super) async fn answer_chunk(
    state: &SessionReplayState,
    headers: &HeaderMap,
    key_policy: TelemetryKeyPolicy,
    body: Vec<u8>,
) -> Response {
    let received_at = Utc::now();

    let (app_id, recorder_kind) = match read_replay_headers(headers) {
        Ok(read) => read,
        Err((error, message)) => return deterministic_rejection(error, &message),
    };

    let parsed = match read_frames(&body, app_id).await {
        Ok(parsed) => parsed,
        Err(refusal) => return refusal,
    };

    // Every frame is the recorder the key check admitted: a request let in
    // as one trust boundary is never stored as the other.
    if parsed
        .frames
        .iter()
        .any(|frame| frame.envelope.recorder_kind != recorder_kind)
    {
        return deterministic_rejection(
            "recorder-kind-mismatch",
            &format!(
                "Every replay frame recorderKind must match the {HEADER_SESSION_REPLAY_RECORDER_KIND} request header ({recorder_kind})."
            ),
        );
    }

    // Frames past a session's last chunk are not kept; a request of only
    // those is judged by them.
    let (staged, over_cap): (Vec<_>, Vec<_>) = parsed
        .frames
        .iter()
        .partition(|frame| frame.envelope.chunk_index < MAX_SESSION_REPLAY_CHUNKS_PER_SESSION);
    let gated = if staged.is_empty() {
        &over_cap
    } else {
        &staged
    };
    let mut session_ids: Vec<&str> = Vec::new();
    for frame in gated {
        if !session_ids.contains(&frame.envelope.session_id.as_str()) {
            session_ids.push(&frame.envelope.session_id);
        }
    }
    // Node falls back to the Origin header when no origin was resolved;
    // one is resolved whenever there is an Origin header.
    let origin = resolve_telemetry_client_origin(
        headers,
        TelemetryIngestSurface::SessionReplay,
        key_policy.key_type != KeyType::Server,
    );
    let decision = decide_chunk_request(
        state,
        &GateInput {
            project_id: &key_policy.project_id,
            app_identifier: app_id,
            origin,
            session_ids,
            trigger_reasons: gated
                .iter()
                .map(|f| f.envelope.trigger_reason.as_str())
                .collect(),
            consent_states: gated
                .iter()
                .map(|f| f.envelope.consent_state.as_str())
                .collect(),
            max_chunk_index: gated
                .iter()
                .map(|f| f.envelope.chunk_index)
                .max()
                .unwrap_or(0),
            over_cap_chunk_count: over_cap.len(),
        },
    )
    .await;

    // Record every non-accepted gate decision (including partial-accept `session-chunk-cap`)
    // under the proven application scope (`SessionReplayIngestService.resolveRefusalCounterScope`).
    if decision.reason != "accepted" {
        if let Some(valkey) = state.valkey.as_deref() {
            let scope = if decision.policy.is_some()
                || decision.policy_refusal == Some("application-not-enabled")
            {
                app_id
            } else {
                UNRESOLVED_APPLICATION_COUNTER_SCOPE
            };
            record_health_refusal(
                valkey,
                &key_policy.project_id,
                scope,
                decision.reason,
                received_at,
            )
            .await;
        }
    }

    // An accepted decision always holds its application's policy.
    let accepted = match (decision.outcome, &decision.policy) {
        (GateOutcome::Accepted, Some(policy)) => policy.clone(),
        (GateOutcome::OriginRefused, _) => {
            return send_chunk_directive(StatusCode::FORBIDDEN, &decision)
        }
        (GateOutcome::RateLimited, _) => {
            return send_chunk_directive(StatusCode::TOO_MANY_REQUESTS, &decision)
        }
        (GateOutcome::StorageUnavailable, _) => {
            return send_chunk_directive(StatusCode::SERVICE_UNAVAILABLE, &decision)
        }
        _ => return send_chunk_directive(StatusCode::NO_CONTENT, &decision),
    };

    // Enforce 20k chunks/min rate limit (429) and project daily / app monthly byte budgets (204 stop).
    // Charge full staged wire bytes (envelope line + newline + payload), matching Node's `stagedBody.length`.
    let staged_chunk_count = i64::try_from(staged.len()).unwrap_or(0);
    let staged_wire_bytes: i64 = staged
        .iter()
        .map(|f| i64::try_from(f.wire_bytes).unwrap_or(0))
        .fold(0i64, i64::saturating_add);
    if staged_chunk_count > 0 {
        if let Err(limit_decision) = state
            .chunk_storage
            .consume_chunk_limits(
                state.valkey.as_deref(),
                &ChunkLimitCharge {
                    project_id: &key_policy.project_id,
                    policy: &accepted,
                    chunk_count: staged_chunk_count,
                    bytes: staged_wire_bytes,
                    max_daily_bytes: state.settings.max_bytes_per_project_per_day,
                    now: Utc::now(),
                },
            )
            .await
        {
            if let Some(valkey) = state.valkey.as_deref() {
                record_health_refusal(
                    valkey,
                    &key_policy.project_id,
                    app_id,
                    limit_decision.reason,
                    received_at,
                )
                .await;
            }
            // A session cut off by a byte budget is sealed "budget" by the
            // finalizer, which cannot see budgets: leave it a hint. Best effort.
            if matches!(
                limit_decision.reason,
                BUDGET_EXHAUSTED_DISABLED_REASON | "app-monthly-budget-exhausted"
            ) {
                state.mark_budget_used_up(&accepted.rum_application_id);
                if let Some(valkey) = state.valkey.as_deref() {
                    record_budget_seal_hints(valkey, &key_policy.project_id, &staged).await;
                }
            }
            return match limit_decision.outcome {
                GateOutcome::RateLimited => {
                    send_chunk_directive(StatusCode::TOO_MANY_REQUESTS, &limit_decision)
                }
                GateOutcome::StorageUnavailable => {
                    send_chunk_directive(StatusCode::SERVICE_UNAVAILABLE, &limit_decision)
                }
                _ => send_chunk_directive(StatusCode::NO_CONTENT, &limit_decision),
            };
        }
    }

    let country_code = trusted_country_code(headers, state.settings.trusted_geo_header.as_deref());
    // The project's scrub rules for the application, read once for the request: rules that
    // cannot be read keep every chunk unwritten, and the recorder sends them again.
    let Ok(scrub_rules) = state
        .replay_scrub_rules(&key_policy.project_id, &accepted.rum_application_id)
        .await
    else {
        return send_chunk_directive(
            StatusCode::SERVICE_UNAVAILABLE,
            &GateDecision {
                outcome: GateOutcome::StorageUnavailable,
                directive: "throttle",
                retry_after_seconds: Some(30),
                reason: "staging-failed",
                ..decision.clone()
            },
        );
    };
    let mut mark = None;
    for frame in &staged {
        // A chunk of a session erasure took is dropped, never written: it
        // would bring part of an erased recording back (`isSessionErased`).
        if let Some(valkey) = state.valkey.as_deref() {
            match is_session_erased(valkey, &key_policy.project_id, &frame.envelope.session_id)
                .await
            {
                Ok(false) => {}
                Ok(true) => {
                    let project_id = &key_policy.project_id;
                    count_drop(state, project_id, app_id, "session-erased", received_at).await;
                    continue;
                }
                Err(_) => {
                    return send_chunk_directive(
                        StatusCode::SERVICE_UNAVAILABLE,
                        &GateDecision {
                            outcome: GateOutcome::StorageUnavailable,
                            directive: "throttle",
                            retry_after_seconds: Some(30),
                            reason: "staging-failed",
                            ..decision.clone()
                        },
                    );
                }
            }
        }
        let stored = state
            .chunk_storage
            .store_frame_scrubbed(
                &key_policy.project_id,
                &accepted,
                &state.settings.encryption_secret,
                &country_code,
                &scrub_rules,
                frame,
            )
            .await;
        // Nothing of it is kept, so its signals count nothing.
        if let Ok(FrameOutcome::Dropped(reason)) = stored {
            count_drop(state, &key_policy.project_id, app_id, reason, received_at).await;
            continue;
        }
        if stored.is_err() {
            return send_chunk_directive(
                StatusCode::SERVICE_UNAVAILABLE,
                &GateDecision {
                    outcome: GateOutcome::StorageUnavailable,
                    directive: "throttle",
                    retry_after_seconds: Some(30),
                    reason: "staging-failed",
                    ..decision.clone()
                },
            );
        }
        mark = Some(ReplayMark::ChunkStored);
        // Only now that it is stored: a chunk sent again counts nothing twice.
        count_signals(state, &accepted, &frame.envelope, received_at).await;
    }
    // The recorder is told that all went well, and never hears of the chunks its request was
    // read without: they are counted here, where the application took the request and it is not
    // sent again (`recordRefusedFrames`).
    for refused in &parsed.refused_frames {
        let reason = refused.reason.as_code();
        count_drop(state, &key_policy.project_id, app_id, reason, received_at).await;
    }

    state.mark_application_alive(&accepted.rum_application_id, mark);
    send_chunk_directive(StatusCode::ACCEPTED, &decision)
}

/// Counts a chunk that was accepted and of which nothing is kept.
async fn count_drop(
    state: &SessionReplayState,
    project_id: &str,
    app_id: &str,
    reason: &'static str,
    received_at: DateTime<Utc>,
) {
    record_replay_drop(reason);
    if let Some(valkey) = state.valkey.as_deref() {
        record_health_drop(valkey, project_id, app_id, reason, received_at).await;
    }
}

async fn record_budget_seal_hints(
    valkey: &dyn crate::replay_valkey::ReplayValkey,
    project_id: &str,
    staged: &[&ParsedSessionReplayFrame],
) {
    let mut hinted: Vec<&str> = Vec::new();
    for frame in staged {
        let session_id = frame.envelope.session_id.as_str();
        if session_id.is_empty() || hinted.contains(&session_id) {
            continue;
        }
        hinted.push(session_id);
        let key = format!("{SEAL_HINT_KEY_PREFIX}{project_id}:{session_id}");
        if let Err(err) = valkey
            .set_if_absent(&key, "budget", SESSION_SIDECAR_TTL_SECONDS)
            .await
        {
            tracing::warn!(
                "SessionReplayIngestService: could not record the budget seal hint for project {project_id}: {err}"
            );
        }
    }
}

/// Counts the session in each of the application's own signals the chunk
/// names that it had not counted yet (`SessionReplaySignalMetrics.countChunk`):
/// once a signal, whatever its chunks and tabs, in the minute the chunk
/// arrived. The session's counted signals are a set in Valkey; when that
/// cannot be read nothing is counted, since a gap in the series only resolves
/// its alerts, and a session counted for every chunk would open them.
pub(super) async fn count_signals(
    state: &SessionReplayState,
    policy: &SessionReplayGatePolicy,
    envelope: &SessionReplayChunkEnvelope,
    received_at: DateTime<Utc>,
) {
    let mut names: Vec<&str> = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    for name in &envelope.signals.custom_signal_names {
        let key = name.to_lowercase();
        if !keys.contains(&key) {
            names.push(name);
            keys.push(key);
        }
    }
    let Some(valkey) = state.valkey.as_deref().filter(|_| !keys.is_empty()) else {
        return;
    };
    let set = format!(
        "{COUNTED_SIGNALS_KEY_PREFIX}{}:{}",
        policy.project_id, envelope.session_id
    );
    let is_new = match valkey
        .add_members(&set, &keys, COUNTED_SIGNALS_TTL_SECONDS)
        .await
    {
        Ok(is_new) => is_new,
        Err(error) => {
            tracing::warn!(%error, "could not read which signals session {} has counted", envelope.session_id);
            return;
        }
    };
    let application = Application {
        project_id: policy.project_id.clone(),
        id: policy.rum_application_id.clone(),
    };
    let counted: Vec<Counted> = names
        .into_iter()
        .zip(&keys)
        .zip(is_new)
        .filter(|(_, is_new)| *is_new)
        .map(|((name, key), _)| {
            let id = policy.custom_signal_ids.get(key).cloned();
            let attributes = [
                (SIGNAL_NAME_ATTRIBUTE, Some(name.to_string())),
                (SIGNAL_ID_ATTRIBUTE, id),
            ];
            Counted::new(
                &application,
                SIGNAL_SESSIONS,
                attributes
                    .into_iter()
                    .filter_map(|(attribute, value)| Some((attribute, value?))),
                received_at,
            )
        })
        .collect();
    state.rum_metrics.count(counted).await;
}

// ============================================================================
// 5. The Config and Validate Routes
// ============================================================================

/// A number as JavaScript writes it in JSON: a whole one without a point.
pub(super) fn js_json_number<S: serde::Serializer>(
    value: &f64,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

/// What product analytics a recorder runs.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProductAnalyticsConfig<'a> {
    pub(super) enabled: bool,
    pub(super) user_property_keys: &'a [String],
}

/// The config of a recorder told to record (`SessionReplayConfigResponse`),
/// its keys in Node's order: its ETag is a digest of these bytes.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct EnabledConfig<'a> {
    pub(super) enabled: bool,
    pub(super) recorder_version: &'a str,
    pub(super) masking_mode: &'a str,
    pub(super) capture_trigger: &'a str,
    pub(super) consent_mode: &'a str,
    #[serde(serialize_with = "js_json_number")]
    pub(super) sample_percentage: f64,
    pub(super) mask_selectors: &'a [String],
    pub(super) block_selectors: &'a [String],
    pub(super) url_allowlist: [&'a str; 0],
    pub(super) ignore_error_patterns: &'a [String],
    pub(super) trace_propagation_origins: &'a [String],
    pub(super) same_origin_trace_propagation: bool,
    #[serde(serialize_with = "js_json_number")]
    pub(super) lcp_budget_ms: f64,
    #[serde(serialize_with = "js_json_number")]
    pub(super) long_task_budget_ms: f64,
    #[serde(serialize_with = "js_json_number")]
    pub(super) slow_request_budget_ms: f64,
    pub(super) is_targeted: bool,
    pub(super) frustration_signals: &'a FrustrationSignalsConfig,
    pub(super) product_analytics: ProductAnalyticsConfig<'a>,
    pub(super) page_rules: &'a SessionReplayPageRules,
    pub(super) readable_event_property_keys: &'a [String],
    pub(super) record_canvas: bool,
    pub(super) capture_user_identity: bool,
    pub(super) respect_do_not_track: bool,
    pub(super) config_epoch: i64,
    pub(super) directive: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) debug: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) recorder_integrity: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) recorder_artifact_hash: Option<&'a str>,
    /// Why nothing is recorded, when the recorder runs for the product analytics events alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) session_replay_disabled_detail: Option<&'a str>,
    /// When the budget that it names clears.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) budget_resets_at: Option<&'a str>,
}

/// The config of a recorder told to stop, and why (`sendDisabledConfig`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DisabledConfig<'a> {
    pub(super) enabled: bool,
    pub(super) recorder_version: &'a str,
    pub(super) masking_mode: &'a str,
    pub(super) capture_trigger: &'a str,
    pub(super) consent_mode: &'a str,
    pub(super) sample_percentage: i64,
    pub(super) mask_selectors: [&'a str; 0],
    pub(super) block_selectors: [&'a str; 0],
    pub(super) url_allowlist: [&'a str; 0],
    pub(super) ignore_error_patterns: [&'a str; 0],
    pub(super) trace_propagation_origins: [&'a str; 0],
    pub(super) same_origin_trace_propagation: bool,
    pub(super) lcp_budget_ms: i64,
    pub(super) long_task_budget_ms: i64,
    pub(super) slow_request_budget_ms: i64,
    pub(super) is_targeted: bool,
    pub(super) frustration_signals: FrustrationSignalsConfig,
    pub(super) record_canvas: bool,
    pub(super) capture_user_identity: bool,
    pub(super) respect_do_not_track: bool,
    pub(super) config_epoch: i64,
    pub(super) directive: &'a str,
    pub(super) disabled_reason: &'a str,
    pub(super) debug: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) disabled_detail: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) budget_resets_at: Option<String>,
}

impl<'a> DisabledConfig<'a> {
    pub(super) fn new(recorder_version: &'a str, reason: &'a str, debug: bool) -> Self {
        Self {
            enabled: false,
            recorder_version,
            masking_mode: "MaskAllText",
            capture_trigger: "OnErrorOrFrustration",
            consent_mode: "RequireExplicit",
            sample_percentage: 0,
            mask_selectors: [],
            block_selectors: [],
            url_allowlist: [],
            ignore_error_patterns: [],
            trace_propagation_origins: [],
            same_origin_trace_propagation: false,
            lcp_budget_ms: 0,
            long_task_budget_ms: 0,
            slow_request_budget_ms: 0,
            is_targeted: false,
            frustration_signals: frustration_signals_config(&normalize_frustration_settings(None)),
            record_canvas: false,
            capture_user_identity: false,
            respect_do_not_track: true,
            config_epoch: 0,
            directive: "stop",
            disabled_reason: reason,
            debug,
            disabled_detail: None,
            budget_resets_at: None,
        }
    }
}

/// Why none of an application's sessions is recorded now, as its recorder says it.
struct Unrecorded {
    reason: &'static str,
    /// Which switch, plan or budget it is.
    detail: &'static str,
    /// When a spent budget clears.
    budget_resets_at: Option<String>,
}

impl Unrecorded {
    fn budget_is_spent(detail: &'static str, resets_at: DateTime<Utc>) -> Self {
        Self {
            reason: BUDGET_EXHAUSTED_DISABLED_REASON,
            detail,
            budget_resets_at: Some(resets_at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()),
        }
    }
}

/// Whether the project's day or the application's month has used its
/// bytes (`resolveBudgetPause`): counters that cannot be read pause nothing.
async fn resolve_budget_pause(
    state: &SessionReplayState,
    project_id: &str,
    policy: &SessionReplayGatePolicy,
) -> Option<Unrecorded> {
    let now = Utc::now();
    let valkey = state.valkey.as_deref();
    let daily_limit = state.settings.max_bytes_per_project_per_day;
    let used_today = read_byte_counter(valkey, &daily_project_byte_key(project_id, now)).await;
    if used_today.is_some_and(|used| used >= daily_limit) {
        let tomorrow = now.date_naive() + chrono::Days::new(1);
        return Some(Unrecorded::budget_is_spent(
            "project-daily-budget-exhausted",
            tomorrow.and_time(NaiveTime::MIN).and_utc(),
        ));
    }
    let monthly_budget = policy.monthly_budget_in_gb.filter(|gb| *gb > 0.0)?;
    let key = monthly_application_byte_key(project_id, &policy.rum_application_id, now);
    let used_this_month = read_byte_counter(valkey, &key).await?;
    let monthly_limit = (monthly_budget * 1024.0 * 1024.0 * 1024.0).floor();
    if (used_this_month as f64) < monthly_limit {
        return None;
    }
    let next_month = now.year() * 12 + now.month0() as i32 + 1;
    let resets_at = NaiveDate::from_ymd_opt(
        next_month.div_euclid(12),
        next_month.rem_euclid(12) as u32 + 1,
        1,
    )
    .map_or(now, |first| first.and_time(NaiveTime::MIN).and_utc());
    let detail = "app-monthly-budget-exhausted";
    Some(Unrecorded::budget_is_spent(detail, resets_at))
}

/// A header's value as Node reads it: its bytes, each a character.
pub(super) fn latin1_header(headers: &HeaderMap, name: &str) -> String {
    headers
        .get(name)
        .map(|value| value.as_bytes().iter().map(|&b| char::from(b)).collect())
        .unwrap_or_default()
}

/// Whether a target waited for the user the request names
/// (`resolveIsTargeted`), consuming it.
pub(super) async fn resolve_is_targeted(
    state: &SessionReplayState,
    headers: &HeaderMap,
    project_id: &str,
    app_identifier: &str,
) -> bool {
    let raw = latin1_header(headers, SESSION_REPLAY_USER_REF_HEADER);
    if raw.is_empty() {
        return false;
    }
    let user_ref = decode_uri_component(&raw).unwrap_or(raw);
    consume_target(
        state.valkey.as_deref(),
        &state.settings.encryption_secret,
        project_id,
        app_identifier,
        &user_ref,
    )
    .await
}

/// Whether the request's copy of a config is current (`isETagMatched`).
pub(super) fn is_etag_matched(headers: &HeaderMap, etag: &str) -> bool {
    let value = latin1_header(headers, "if-none-match");
    let value = ou_config::js::trim(&value);
    if value.is_empty() {
        return false;
    }
    if value == "*" {
        return true;
    }
    let opaque = |tag: &str| -> String {
        let trimmed = ou_config::js::trim(tag);
        match trimmed.strip_prefix("W/") {
            Some(rest) => ou_config::js::trim(rest).to_string(),
            None => trimmed.to_string(),
        }
    };
    let wanted = opaque(etag);
    value.split(',').any(|tag| opaque(tag) == wanted)
}

/// A JSON answer of the config route: never kept, varied by who asks.
pub(super) fn config_response(status: StatusCode, body: impl Serialize) -> Response {
    let mut response = (status, Json(body)).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::VARY,
        HeaderValue::from_static(SESSION_REPLAY_CONFIG_VARY),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(SESSION_REPLAY_CONFIG_NO_STORE),
    );
    response
}

pub(super) async fn session_replay_config(
    State(state): State<SessionReplayState>,
    headers: HeaderMap,
) -> Response {
    let token = read_oneuptime_token(&headers);
    let key_policy = match authenticate_telemetry_token(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::SessionReplay,
    )
    .await
    {
        Ok(p) => p,
        Err(refusal) => return refuse_recorder(refusal),
    };
    let project_id = key_policy.project_id.as_str();

    let (app_id, recorder_kind) = match read_replay_headers(&headers) {
        Ok(read) => read,
        Err((error, message)) => {
            return config_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": error, "message": message }),
            )
        }
    };

    let settings = &state.settings;
    let published = if recorder_kind == "dom" {
        state.artifacts.recorder_version()
    } else {
        None
    };
    let recorder_version = published.unwrap_or("");
    let disabled =
        |reason: &'static str| DisabledConfig::new(recorder_version, reason, settings.debug);
    if !settings.ingest_enabled {
        return config_response(StatusCode::OK, disabled("ingest-disabled"));
    }
    if !settings.enabled_by_default {
        return config_response(StatusCode::OK, disabled("disabled-by-default"));
    }
    if recorder_kind == "dom" && published.is_none() {
        return config_response(StatusCode::OK, disabled("recorder-not-built"));
    }

    let resolution = match state.gate.resolve_policy(project_id, app_id).await {
        Ok(resolution) => resolution,
        Err(err) => {
            tracing::error!("Error resolving the session replay config policy: {err}");
            return config_response(StatusCode::OK, disabled("policy-unavailable"));
        }
    };
    let off = |why: Unrecorded| {
        let config = DisabledConfig {
            disabled_detail: Some(why.detail),
            budget_resets_at: why.budget_resets_at,
            ..disabled(why.reason)
        };
        config_response(StatusCode::OK, config)
    };
    let is_refused = resolution.policy.is_none();
    let refused = Unrecorded {
        reason: "not-enabled-for-application",
        detail: resolution
            .refusal
            .unwrap_or(SessionReplayPolicyRefusal::ApplicationUnknown)
            .as_str(),
        budget_resets_at: None,
    };
    let Some(policy) = resolution.policy.or(resolution.unrecorded) else {
        return off(refused);
    };
    state.mark_application_alive(&policy.rum_application_id, None);
    let unrecorded = if is_refused {
        Some(refused)
    } else {
        resolve_budget_pause(&state, project_id, &policy).await
    };
    let unrecorded = match unrecorded {
        Some(why) if !policy.is_product_analytics_enabled => return off(why),
        // A recorder that may record nothing still sends the application's product analytics events.
        unrecorded => unrecorded,
    };
    let is_recorded = unrecorded.is_none();
    let is_targeted =
        is_recorded && resolve_is_targeted(&state, &headers, project_id, app_id).await;
    let is_dom = recorder_kind == "dom";
    let artifact_hash = if is_dom {
        state.artifacts.recorder_content_hash()
    } else {
        None
    };
    let empty: [String; 0] = [];
    let config = EnabledConfig {
        enabled: true,
        recorder_version,
        masking_mode: policy.masking_mode,
        // None of the sessions, whatever happens in them: every recorder records nothing by it.
        capture_trigger: if is_recorded {
            policy.capture_trigger
        } else {
            "Always"
        },
        consent_mode: policy.consent_mode,
        sample_percentage: if is_recorded {
            policy.sample_percentage
        } else {
            0.0
        },
        mask_selectors: &policy.mask_selectors,
        block_selectors: &policy.block_selectors,
        url_allowlist: [],
        ignore_error_patterns: &policy.ignore_error_patterns,
        trace_propagation_origins: &policy.trace_propagation_origins,
        same_origin_trace_propagation: policy.same_origin_trace_propagation,
        lcp_budget_ms: policy.lcp_budget_ms,
        long_task_budget_ms: policy.long_task_budget_ms,
        slow_request_budget_ms: policy.slow_request_budget_ms,
        is_targeted,
        frustration_signals: &policy.frustration_signals,
        product_analytics: ProductAnalyticsConfig {
            enabled: policy.is_product_analytics_enabled,
            user_property_keys: if policy.capture_user_identity {
                &policy.product_analytics_user_property_keys
            } else {
                &empty
            },
        },
        page_rules: &policy.page_rules,
        readable_event_property_keys: &policy.readable_event_property_keys,
        record_canvas: policy.record_canvas,
        capture_user_identity: policy.capture_user_identity,
        respect_do_not_track: true,
        config_epoch: policy.config_epoch,
        directive: "continue",
        debug: settings.debug.then_some(true),
        recorder_integrity: if is_dom {
            state.artifacts.recorder_integrity()
        } else {
            None
        },
        recorder_artifact_hash: artifact_hash.as_deref(),
        session_replay_disabled_detail: unrecorded.as_ref().map(|why| why.detail),
        budget_resets_at: unrecorded
            .as_ref()
            .and_then(|why| why.budget_resets_at.as_deref()),
    };

    // `getSessionReplayConfigCacheControl`: only a DOM recorder's config,
    // the same for every visitor of the application, may be kept a minute.
    let kept = is_dom
        && latin1_header(&headers, SESSION_REPLAY_USER_REF_HEADER).is_empty()
        && !is_targeted
        && artifact_hash.is_some();
    let mut response = config_response(StatusCode::OK, &config);
    if kept {
        let digest = Sha256::digest(
            serde_json::to_string(&config)
                .unwrap_or_default()
                .as_bytes(),
        );
        let etag = format!("W/\"{}\"", URL_SAFE_NO_PAD.encode(digest));
        let matched = is_etag_matched(&headers, &etag);
        if matched {
            response = StatusCode::NOT_MODIFIED.into_response();
            response.headers_mut().insert(
                header::VARY,
                HeaderValue::from_static(SESSION_REPLAY_CONFIG_VARY),
            );
        }
        let headers = response.headers_mut();
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(SESSION_REPLAY_CONFIG_CACHE_CONTROL),
        );
        // Base64url text in quotes: always a valid header value.
        headers.extend(HeaderValue::from_str(&etag).ok().map(|v| (header::ETAG, v)));
    }
    response
}

/// Node's key-validity probe, mirroring `/otlp/v1/validate`: whether the
/// chunk route would take this key, for an install script or a "Test your
/// installation" panel. The key is held to what the ingest guard holds it
/// to (`TelemetryIngestionKeyGuard.getRefusal`), but not to its origins:
/// the probe is run from curl, CI or a settings page, none of which sends
/// the recorder's Origin. A mobile key is held to the app it is pinned to,
/// and so is a browser key that has a pinned name.
pub(super) async fn session_replay_validate(
    State(state): State<SessionReplayState>,
    headers: HeaderMap,
) -> Response {
    let refused = |body: Value| (StatusCode::UNAUTHORIZED, Json(body)).into_response();
    let Some(token) = extract_ingestion_token(&headers) else {
        return refused(json!({
            "tokenProvided": false,
            "valid": false,
            "message": "No ingestion token provided. Send it in the x-oneuptime-token header.",
        }));
    };
    let found = match state.key_store.find_key_by_secret(&token).await {
        Ok(found) => found,
        Err(err) => return thrown_refusal(&err),
    };
    let Some(key) = found else {
        return refused(json!({
            "tokenProvided": true,
            "valid": false,
            "message": "This ingestion token is unknown or has been revoked. Create or copy a live key from Project Settings > Telemetry & APM > Ingestion Keys, then update the recorder snippet.",
        }));
    };
    let refusal = if !key.enabled {
        Some(("disabled", DISABLED_INGESTION_KEY_MESSAGE))
    } else if key.expired {
        Some(("expired", EXPIRED_INGESTION_KEY_MESSAGE))
    } else {
        None
    };
    if let Some((reason, message)) = refusal {
        return refused(json!({
            "tokenProvided": true,
            "valid": false,
            "keyType": key.key_type,
            "reason": reason,
            "message": message,
        }));
    }

    let app_id = header_str(&headers, HEADER_SESSION_REPLAY_APP_ID)
        .unwrap_or("")
        .trim();
    let pinned = key.pinned_service_name.as_deref();
    let other_app = match key.key_type {
        KeyType::Mobile
            if !app_id.is_empty() && !is_mobile_key_pinned_to_app(pinned, Some(app_id)) =>
        {
            Some((
                "surface-not-allowed-for-mobile-key",
                MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE,
            ))
        }
        KeyType::Browser if is_browser_key_pinned_to_another_app(pinned, Some(app_id)) => Some((
            TelemetryIngestRefusalReason::KeyPinnedToAnotherApp.as_str(),
            BROWSER_KEY_OTHER_APP_MESSAGE,
        )),
        KeyType::Mobile | KeyType::Browser | KeyType::Server => None,
    };
    if let Some((reason, message)) = other_app {
        return refused(json!({
            "tokenProvided": true,
            "valid": false,
            "keyType": key.key_type,
            "reason": reason,
            "message": message,
        }));
    }

    let mut is_enabled = false;
    let mut disabled_detail: Option<&'static str> = None;
    if !app_id.is_empty() {
        match state.gate.resolve_policy(&key.project_id, app_id).await {
            Ok(resolution) => {
                is_enabled = resolution.policy.is_some();
                disabled_detail = resolution.refusal.map(SessionReplayPolicyRefusal::as_str);
            }
            Err(err) => {
                let message =
                    format!("Error resolving the session replay policy during validation: {err}");
                tracing::warn!("{message}");
            }
        }
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Valid<'a> {
        token_provided: bool,
        valid: bool,
        project_id: &'a str,
        app_identifier_provided: bool,
        is_session_replay_enabled: bool,
        session_replay_disabled_detail: Option<&'a str>,
        is_ingest_enabled_on_this_instance: bool,
        key_type: KeyType,
        message: &'a str,
    }
    (
        StatusCode::OK,
        Json(Valid {
            token_provided: true,
            valid: true,
            project_id: &key.project_id,
            app_identifier_provided: !app_id.is_empty(),
            is_session_replay_enabled: is_enabled,
            session_replay_disabled_detail: disabled_detail,
            is_ingest_enabled_on_this_instance: state.settings.ingest_enabled,
            key_type: key.key_type,
            message: "Ingestion token is valid.",
        }),
    )
        .into_response()
}

/// A request the recorder should give up on (Node's
/// `sendDeterministicRejection`): 400, with a stop and why.
pub(super) fn deterministic_rejection(error: &str, message: &str) -> Response {
    stop_recorder(StatusCode::BAD_REQUEST, error, message)
}

/// `status` with a stop, and why: a code, also in the header the events' recorder reads, and
/// words.
fn stop_recorder(status: StatusCode, error: &str, message: &str) -> Response {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Rejection<'a> {
        error: &'a str,
        message: &'a str,
        directive: &'a str,
        reason: &'a str,
        config_epoch: i64,
    }
    let mut response = (
        status,
        Json(Rejection {
            error,
            message,
            directive: "stop",
            reason: error,
            // No policy was resolved; 0 is "unknown" to the recorder.
            config_epoch: 0,
        }),
    )
        .into_response();
    if let Ok(reason) = HeaderValue::from_str(error) {
        response
            .headers_mut()
            .insert("x-oneuptime-replay-reason", reason);
    }
    with_gate_reason(response, error, None)
}

/// The application and recorder a replay request names, as Node's chunk
/// and config routes read them, or the refusal's code and words.
pub(crate) fn read_replay_headers(
    headers: &HeaderMap,
) -> Result<(&str, &'static str), (&'static str, String)> {
    let app_id = header_str(headers, HEADER_SESSION_REPLAY_APP_ID)
        .unwrap_or("")
        .trim();
    if app_id.is_empty() {
        return Err((
            "missing-app-identifier",
            format!(
                "Send the RUM application identifier in the {HEADER_SESSION_REPLAY_APP_ID} header."
            ),
        ));
    }
    let Some(recorder_kind) = parse_session_replay_recorder_kind(headers) else {
        return Err((
            "unsupported-recorder-kind",
            format!(
                "The {HEADER_SESSION_REPLAY_RECORDER_KIND} header must be omitted, \"dom\", or \"rn-view-tree\"."
            ),
        ));
    };
    if recorder_kind == "rn-view-tree"
        && header_str(headers, HEADER_SESSION_REPLAY_MOBILE_APP_ID)
            .and_then(OriginAllowList::mobile_app_origin)
            .is_none()
    {
        return Err((
            "invalid-mobile-app-identifier",
            format!(
                "Send a valid Android package name or iOS bundle identifier in the {HEADER_SESSION_REPLAY_MOBILE_APP_ID} header."
            ),
        ));
    }
    Ok((app_id, recorder_kind))
}

// ============================================================================
// 6. The Recorder Artifacts
// ============================================================================

pub(super) async fn session_replay_loader_js(
    State(state): State<SessionReplayState>,
    headers: HeaderMap,
) -> Response {
    match state.artifacts.artifact_file_path("loader.js") {
        Some(path) => send_artifact(&headers, &path, LOADER_CACHE_CONTROL).await,
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

pub(super) async fn session_replay_latest_asset(
    State(state): State<SessionReplayState>,
    Path(filename): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (path, cache_control) = if filename == "recorder.js" {
        (
            state.artifacts.artifact_file_path("recorder.js"),
            RECORDER_CACHE_CONTROL,
        )
    } else if let Some(hash) = requested_recorder_hash(&filename) {
        (
            state.artifacts.immutable_recorder_path(hash),
            IMMUTABLE_RECORDER_CACHE_CONTROL,
        )
    } else {
        // No route of Node's is named so.
        return StatusCode::NOT_FOUND.into_response();
    };
    match path {
        Some(path) => send_artifact(&headers, &path, cache_control).await,
        None => not_found_no_store(),
    }
}
