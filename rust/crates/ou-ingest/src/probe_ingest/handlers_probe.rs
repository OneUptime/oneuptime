use super::*;
use ou_domain_core::probe_valkey::count_claimed_device_polls;

// ============================================================================
// 4. Route Handlers
// ============================================================================

pub(super) async fn probe_register(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let expected_reg = state.register_probe_key.read().clone();
    let Some(expected_reg_key) = expected_reg.filter(|k| !is_shipped_secret_value(Some(k))) else {
        return json_error(StatusCode::BAD_REQUEST, REGISTRATION_DISABLED_MESSAGE);
    };

    let data: Value = match js_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "Registration body must be JSON."),
    };
    let presented_reg = data
        .get("registerProbeKey")
        .and_then(Value::as_str)
        .unwrap_or("");
    if presented_reg.is_empty() || is_shipped_secret_value(Some(presented_reg)) {
        return json_error(StatusCode::BAD_REQUEST, INVALID_REGISTER_PROBE_KEY_MESSAGE);
    }

    // Nor one guess after another: a client may present only so many different wrong
    // registration keys, and once it has, every registration it sends is refused until its
    // window ends, the right key too (`WrongComponentKeyLimit.checkRegistrationKey`).
    let is_right = ct_eq_bytes(presented_reg.as_bytes(), expected_reg_key.as_bytes());
    let client = client_address(&headers, peer, &state.client_ip);
    if let Some(refusal) = state
        .wrong_keys
        .check_registration_key(&client, Some(presented_reg), is_right)
        .await
    {
        return json_error_with_retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            WRONG_PROBE_REGISTRATION_KEYS_MESSAGE,
            refusal.retry_after_seconds,
        );
    }
    if !is_right {
        return json_error(StatusCode::BAD_REQUEST, INVALID_REGISTER_PROBE_KEY_MESSAGE);
    }

    // `!data["probeKey"]` is missing; a value that is no text is no key the
    // repository could not have shipped (`isShippedSecretValue`).
    let probe_key = match data.get("probeKey") {
        None | Some(Value::Null | Value::Bool(false)) => None,
        Some(Value::String(key)) if key.is_empty() => None,
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => None,
        Some(Value::String(key)) => Some(key.clone()),
        Some(_) => Some(String::new()),
    };
    let Some(probe_key) = probe_key else {
        return json_error(
            StatusCode::BAD_REQUEST,
            MISSING_REGISTRATION_PROBE_KEY_MESSAGE,
        );
    };
    if is_shipped_secret_value(Some(&probe_key)) {
        return json_error(StatusCode::BAD_REQUEST, SHIPPED_PROBE_KEY_MESSAGE);
    }

    let name = data
        .get("probeName")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let description = data
        .get("probeDescription")
        .and_then(Value::as_str)
        .map(ToString::to_string);

    if let Some(store) = &state.probe_store {
        let registration = GlobalProbeRegistration {
            probe_key,
            name,
            description,
        };
        return match store.register_global_probe(&registration).await {
            Ok(registered) => (StatusCode::OK, Json(registered.answer())).into_response(),
            Err(err) => store_failure(&err),
        };
    }

    let name = name.as_deref().unwrap_or("Global Probe").to_string();
    let mut probes = state.probes.write();
    if let Some(existing) = probes
        .values_mut()
        .find(|p| p.is_global_probe && ct_eq_bytes(p.key.as_bytes(), probe_key.as_bytes()))
    {
        existing.name = name;
        existing.description = description;
        existing.last_alive = Some(Utc::now());
        return (
            StatusCode::OK,
            Json(json!({ "_id": existing.id, "message": "Probe already registered" })),
        )
            .into_response();
    }

    let new_id = Uuid::new_v4().to_string();
    probes.insert(
        new_id.clone(),
        ProbeRecord {
            id: new_id.clone(),
            key: probe_key,
            project_id: None,
            name,
            description,
            is_global_probe: true,
            last_alive: Some(Utc::now()),
        },
    );

    (
        StatusCode::OK,
        Json(json!({ "_id": new_id, "message": "Probe registered successfully" })),
    )
        .into_response()
}

pub(super) async fn enqueue_authenticated_probe(
    state: &ProbeIngestState,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    body: &Bytes,
    job_type: &str,
    payload_field: &str,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(headers, peer, body).await?;
    Ok(enqueue_or_503(
        state,
        job_type,
        json!({ "probeId": probe.id, payload_field: data }),
    )
    .await)
}

pub(super) async fn record_pending_work_hint(
    state: &ProbeIngestState,
    probe_id: &str,
    feature: &str,
    has_work: bool,
    poll_started_at: DateTime<Utc>,
    next_due_at: Option<DateTime<Utc>>,
) {
    if let Some(hints) = &state.heartbeat_stores.pending_work_hints {
        hints
            .record_poll_outcome(
                probe_id,
                feature,
                has_work,
                Some(poll_started_at),
                next_due_at,
            )
            .await;
    }
}

pub(super) fn work_store_failure(err: &sqlx::Error) -> Response {
    tracing::error!(error = %err, "A probe work claim failed on the database.");
    unexplained_failure()
}

pub(super) fn read_named_probe_id(val: Option<&Value>) -> Option<String> {
    match val {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_ascii_lowercase())
        }
        Some(Value::Object(obj))
            if obj.get("_type").and_then(Value::as_str) == Some("ObjectID") =>
        {
            obj.get("value")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase)
        }
        _ => None,
    }
}

pub(super) async fn probe_alive(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let now = Utc::now();
    no_browser::follow_up_check_in(&state, &probe, &data, now);
    // Fire-and-forget: never block /alive on Postgres or Valkey persistence (#14027).
    state
        .heartbeat_stores
        .spawn_record_alive(probe.id.clone(), probe.is_global_probe, data, now);
    let answer = state
        .heartbeat_stores
        .build_alive_answer(&probe.id, probe.is_global_probe, now)
        .await;
    Ok((StatusCode::OK, Json(answer)).into_response())
}

pub(super) async fn probe_pending_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, _) = state.authorize_json_request(&headers, peer, &body).await?;
    let answer = state
        .heartbeat_stores
        .build_pending_work_answer(&probe.id, Utc::now())
        .await;
    Ok((StatusCode::OK, Json(answer)).into_response())
}

pub(super) async fn probe_status_report_offline(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let Some(report) = data.get("statusReport") else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "This probe's offline report had nothing in it.",
        ));
    };
    let is_ping_offline = report
        .get("isPingCheckOffline")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let other_offline = report
        .get("isWebsiteCheckOffline")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || report
            .get("isApiCheckOffline")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        || report
            .get("isPortCheckOffline")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let needs_email = other_offline || !is_ping_offline;
    Ok(enqueue_or_503(
        &state,
        "probe-offline-report",
        json!({
            "probeId": probe.id,
            "projectId": probe.project_id,
            "isGlobalProbe": probe.is_global_probe,
            "needsEmail": needs_email,
            "statusReport": report,
        }),
    )
    .await)
}

pub(super) async fn probe_response_ingest(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    if data.get("probeMonitorResponse").is_none() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "This probe sent a monitor result with nothing in it.",
        ));
    }
    // A probe's check goes to the worker's MonitorIngest queue, as the job
    // ou-monitor's handler runs.
    let ingestion_timestamp = Utc::now().to_rfc3339();
    Ok(enqueue_job_or_503(
        &state,
        ingest_job(
            ingest_jobs::PROBE_INGEST,
            json!({
                "probeId": probe.id,
                "probeMonitorResponse": data["probeMonitorResponse"],
                "ingestionTimestamp": ingestion_timestamp,
            }),
        ),
    )
    .await)
}

pub(super) async fn probe_response_ingest_batch(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let Some(items) = data.get("probeMonitorResponses").and_then(Value::as_array) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "probeMonitorResponses must be an array.",
        ));
    };
    if items.len() > MAX_PROBE_BATCH_ITEMS {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            format!("Batch may contain at most {MAX_PROBE_BATCH_ITEMS} responses."),
        ));
    }
    let ingestion_timestamp = Utc::now().to_rfc3339();
    let jobs: Vec<EnqueueJob> = items
        .iter()
        .map(|item| {
            ingest_job(
                ingest_jobs::PROBE_INGEST,
                json!({
                    "probeId": probe.id,
                    "probeMonitorResponse": item,
                    "ingestionTimestamp": ingestion_timestamp,
                }),
            )
        })
        .collect();
    Ok(enqueue_batch_or_503(&state, &jobs).await)
}

pub(super) async fn probe_snmp_trap(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    if data.get("snmpTrap").is_none() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "This probe sent an SNMP trap with nothing in it.",
        ));
    }
    queue_snmp_traps(&state, &probe.id, [&data["snmpTrap"]]).await?;
    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

pub(super) async fn probe_snmp_trap_batch(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let Some(items) = data.get("snmpTraps").and_then(Value::as_array) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "snmpTraps must be an array.",
        ));
    };
    if items.len() > MAX_PROBE_BATCH_ITEMS {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            format!("Batch may contain at most {MAX_PROBE_BATCH_ITEMS} SNMP traps."),
        ));
    }
    queue_snmp_traps(&state, &probe.id, items).await?;
    let answer = json!({ "result": "processing", "accepted": items.len() });
    Ok((StatusCode::OK, Json(answer)).into_response())
}

/// Puts a probe's SNMP traps at the end of their senders' lists, where they wait to be judged one
/// after the other, all of them or none.
async fn queue_snmp_traps(
    state: &ProbeIngestState,
    probe_id: &str,
    traps: impl IntoIterator<Item = &Value>,
) -> Result<(), Response> {
    let lists = snmp_trap_queue::traps_by_sender(probe_id, traps);
    let dropped = state
        .job_enqueuer
        .push_to_lists(
            snmp_trap_queue::SNMP_TRAP_LISTS_QUEUE,
            &lists,
            snmp_trap_queue::MAX_WAITING_TRAPS_PER_SENDER,
        )
        .await
        .map_err(|_| queue_unavailable_503())?;
    snmp_trap_queue::say_dropped_traps(&dropped);
    Ok(())
}

pub(super) async fn probe_monitor_test_ingest(
    State(state): State<ProbeIngestState>,
    Path(test_id): Path<String>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, mut data) = state.authorize_json_request(&headers, peer, &body).await?;
    if test_id.trim().is_empty() {
        return Err(json_error(StatusCode::BAD_REQUEST, "testId is required."));
    }
    // Bind probeMonitorResponse to the authenticated sender when present,
    // refusing results that name another probe (matching Node's ProbeReportIdentity).
    let bound_response = if let Some(resp) = data.get_mut("probeMonitorResponse") {
        if let Some(obj) = resp.as_object_mut() {
            if let Some(named) = read_named_probe_id(obj.get("probeId")) {
                if named != probe.id {
                    return Err(json_error(
                        StatusCode::BAD_REQUEST,
                        PROBE_REPORTS_ONLY_ITS_OWN_RESULTS_MESSAGE,
                    ));
                }
            }
            obj.insert("probeId".to_string(), Value::String(probe.id.clone()));
            Some(Value::Object(obj.clone()))
        } else {
            None
        }
    } else {
        None
    };

    let mut payload = json!({
        "probeId": probe.id,
        "testId": test_id,
        "payload": data,
    });
    if let (Some(resp), Some(obj)) = (bound_response, payload.as_object_mut()) {
        obj.insert("probeMonitorResponse".to_string(), resp);
    }

    Ok(enqueue_or_503(&state, "probe-monitor-test", payload).await)
}

/// Returns the number of monitors and network-device polls overdue by two minutes
/// for this probe (Node's `ProbePendingWorkCount` for KEDA autoscaling) when backed
/// by PostgreSQL, or the job queue backlog when running without `probe_store`.
pub(super) async fn probe_metrics_queue_size(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, _) = state.authorize_json_request(&headers, peer, &body).await?;
    if let Some(store) = &state.probe_store {
        let overdue_before = Utc::now() - chrono::Duration::minutes(2);
        let count = store
            .count_pending_work(&probe.id, overdue_before)
            .await
            .map_err(|err| store_failure(&err))?;
        return Ok((StatusCode::OK, Json(json!({ "queueSize": count }))).into_response());
    }
    match state.job_enqueuer.backlog_size().await {
        Ok(size) => Ok((StatusCode::OK, Json(json!({ "queueSize": size }))).into_response()),
        Err(_) => Err(queue_unavailable_503()),
    }
}

/// Why a pending count was not made.
pub(super) enum PendingCountFailure {
    Busy,
    Store(ProbeStoreError),
}

/// `POST /monitor/pending-count`: how much of the probe's work is due, which its KEDA
/// autoscaler scales by (`ProbePendingCount.get`). The count runs in the work lane, as the
/// probe's other requests do, and is kept for next time. With a last count kept, a count that
/// is refused a slot, fails or takes longer than [`PENDING_COUNT_ANSWER_WITHIN`] answers it
/// instead, and a slow one is still kept once it is made. With none, a busy lane is 429 with
/// Retry-After, as Node answered it.
pub(super) async fn monitor_pending_count(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, _) = state.authorize_json_request(&headers, peer, &body).await?;
    let answer = |count: i64| (StatusCode::OK, Json(json!({ "count": count }))).into_response();
    let Some(store) = state.probe_store.clone() else {
        return Ok(answer(0));
    };
    let probe_id = probe.id.clone();
    let last = state.pending_counts.last(&probe_id).await;
    let counting = ou_runtime::requests::spawn({
        let state = state.clone();
        let probe_id = probe_id.clone();
        async move {
            let lane = ProbeSchedulingLane::Work;
            let Ok(slot) = state
                .scheduling_limiter
                .acquire(lane, &format!("{probe_id}:pending-count"))
                .await
            else {
                state.scheduling_limiter.note_busy(lane);
                return Err(PendingCountFailure::Busy);
            };
            let count = store
                .count_pending_work(&probe_id, Utc::now())
                .await
                .map_err(PendingCountFailure::Store)?;
            drop(slot);
            state.pending_counts.keep(&probe_id, count).await;
            Ok(count)
        }
    });
    let Some(last) = last else {
        return match counting.await {
            Ok(Ok(count)) => Ok(answer(count)),
            Ok(Err(PendingCountFailure::Busy)) => Err(json_error_with_retry_after(
                StatusCode::TOO_MANY_REQUESTS,
                PROBE_SCHEDULING_BUSY_MESSAGE,
                PROBE_SCHEDULING_BUSY_RETRY_AFTER_SECS,
            )),
            Ok(Err(PendingCountFailure::Store(err))) => Err(store_failure(&err)),
            Err(err) => Err(json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("The pending count stopped: {err}"),
            )),
        };
    };
    match tokio::time::timeout(PENDING_COUNT_ANSWER_WITHIN, counting).await {
        Ok(Ok(Ok(count))) => Ok(answer(count)),
        _ => {
            tracing::debug!(
                "Probe {probe_id}'s pending count could not be made now; answered with its last count, {last}."
            );
            Ok(answer(last))
        }
    }
}

pub(super) async fn monitor_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::MonitorList,
        &probe.id,
        &data,
        "RetryWhenBusy",
        entity_list(Vec::new()),
    )
    .await?;
    let Some(store) = &state.probe_store else {
        return Ok((StatusCode::OK, Json(entity_list(Vec::new()))).into_response());
    };

    let limit = claim_limit(data.get("limit"));
    let synthetic_limit = read_synthetic_limit(data.get("syntheticLimit"));
    let poll_started_at = Utc::now();
    // Wave 3 handoff (#14055): resolves `{{monitorSecrets.*}}`, hydrates Network Device
    // SNMP credentials, and gates steps via `ProbeStepGate` for older probes.
    let claim = store
        .claim_monitors_for_request(&probe.id, limit, synthetic_limit, &data)
        .await
        .map_err(|err| store_failure(&err))?;
    let next_due = store
        .monitors_due_after_claim(&probe.id, poll_started_at, &claim, limit, synthetic_limit)
        .await;

    // Enqueue synthetic step-not-run reports for any steps withheld by `ProbeStepGate`.
    for report in &claim.withheld_reports {
        let job = ingest_job(
            ingest_jobs::PROBE_INGEST,
            json!({
                "probeId": probe.id,
                "probeMonitorResponse": report.response,
            }),
        );
        if let Err(err) = state.job_enqueuer.enqueue(&job).await {
            tracing::warn!(
                probe_id = %probe.id,
                monitor_id = %report.monitor_id,
                capability = report.capability,
                error = %err,
                "Failed to enqueue synthetic ProbeStepGate failure report"
            );
        }
    }

    no_browser::follow_up_claim(&state, &claim.checked_again).await;

    if !claim.monitors.is_empty() {
        // How late each monitor was handed out, past the time its interval made it due.
        state
            .scheduling_metrics
            .record_monitors_handed_out(poll_started_at, &claim.handed_out);
    } else if let Some(next_at) = next_due {
        record_pending_work_hint(
            &state,
            &probe.id,
            pending_work_feature::MONITORS,
            false,
            poll_started_at,
            next_at,
        )
        .await;
    }

    let mut response = (StatusCode::OK, Json(entity_list(claim.monitors))).into_response();
    let answer_headers = response.headers_mut();
    if let Some(applied) = synthetic_limit {
        answer_headers.insert(SYNTHETIC_LIMIT_APPLIED_HEADER, HeaderValue::from(applied));
    }
    let due =
        monitors_due_header(next_due, Utc::now()).and_then(|due| HeaderValue::from_str(&due).ok());
    if let Some(due) = due {
        answer_headers.insert(MONITORS_DUE_IN_HEADER, due);
    }
    Ok(response)
}

/// How many monitor tests a probe asking for `limit` is handed (`data.limit || 100`).
pub(super) fn monitor_test_limit(limit: Option<&Value>) -> i64 {
    let asked = match limit {
        Some(Value::Number(number)) => number.as_i64(),
        Some(Value::String(text)) => text.trim().parse::<i64>().ok(),
        _ => None,
    };
    asked.filter(|asked| *asked != 0).unwrap_or(100)
}

pub(super) async fn monitor_test_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::MonitorTest,
        &probe.id,
        &data,
        "RetryWhenBusy",
        entity_list(Vec::new()),
    )
    .await?;
    let now = Utc::now();
    let (tests, withheld, asked_at) = match &state.probe_store {
        Some(store) => store
            .claim_monitor_tests_for_request(
                &probe.id,
                monitor_test_limit(data.get("limit")),
                &data,
            )
            .await
            .map_err(|err| store_failure(&err))?,
        None => (Vec::new(), Vec::new(), Vec::new()),
    };

    for report in &withheld {
        let job = EnqueueJob::new(
            "probe-monitor-test",
            json!({
                "probeId": probe.id,
                "testId": report.monitor_id,
                "probeMonitorResponse": report.response,
            }),
        );
        if let Err(err) = state.job_enqueuer.enqueue(&job).await {
            tracing::warn!(
                probe_id = %probe.id,
                test_id = %report.monitor_id,
                capability = report.capability,
                error = %err,
                "Failed to enqueue synthetic ProbeStepGate monitor test failure"
            );
        }
    }

    if !asked_at.is_empty() {
        // How long each test waited for a probe, from when someone asked for it.
        state
            .scheduling_metrics
            .record_monitor_tests_handed_out(now, &asked_at);
    }

    Ok((StatusCode::OK, Json(entity_list(tests))).into_response())
}

pub(super) async fn network_device_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    // In a lane of its own, so the other work never starves network device polling (#12027).
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::NetworkDevices,
        &probe.id,
        &data,
        "RetryWhenBusy",
        json!({ "devices": [] }),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((
            StatusCode::OK,
            Json(json!({ "devices": [], "isFullBatch": false })),
        )
            .into_response());
    };
    let requested_limit =
        network_device_poll_request_limit(data.get("limit"), state.network_device_poll_fetch_limit);
    let poll_started_at = Utc::now();
    let claimed = work
        .claim_network_devices(
            &probe.id,
            requested_limit,
            DevicePollCapabilities::from_request(&data),
            poll_started_at,
        )
        .await
        .map_err(|err| work_store_failure(&err))?;
    let is_full_batch = claimed.is_full_batch;
    // A full batch to a probe from before #9499, which asks once a minute:
    // the fetch limit, not the devices' own intervals, decides how often its
    // fleet is polled. A probe that asks again while devices are due is
    // handed full batches as it catches up: nothing to say.
    let asks_again_while_due = data.get("limit").is_some_and(Value::is_number);
    if is_full_batch && !asks_again_while_due {
        tracing::warn!(
            probe_id = %probe.id,
            "Probe {} claimed a full batch of {requested_limit} network device(s) and asks for devices only once a minute: more devices are due than one fetch can hand out, so this fleet is polling slower than its configured intervals. Update the probe: one of this release asks again while devices are due, polling up to its PROBE_NETWORK_DEVICE_POLL_CONCURRENCY at once. Or raise NETWORK_DEVICE_POLL_FETCH_LIMIT, or spread the devices across more probes.",
            probe.id
        );
    }

    if claimed.claimed == 0 {
        let next_due = work
            .next_network_device_due_at(&probe.id, poll_started_at)
            .await
            .ok()
            .flatten();
        record_pending_work_hint(
            &state,
            &probe.id,
            pending_work_feature::NETWORK_DEVICES,
            false,
            poll_started_at,
            next_due,
        )
        .await;
    } else {
        record_pending_work_hint(
            &state,
            &probe.id,
            pending_work_feature::NETWORK_DEVICES,
            true,
            poll_started_at,
            None,
        )
        .await;
        count_claimed_devices(&state, &probe.id, claimed.claimed, poll_started_at);
    }

    Ok((
        StatusCode::OK,
        Json(json!({ "devices": claimed.devices, "isFullBatch": is_full_batch })),
    )
        .into_response())
}

/// Adds the devices that a probe claimed `at` to its count of that minute: the page of a probe
/// that is behind says from it how many more copies the probe needs. The probe does not wait.
fn count_claimed_devices(
    state: &ProbeIngestState,
    probe_id: &str,
    claimed: usize,
    at: DateTime<Utc>,
) {
    let Some(cache) = state.device_poll_counts.clone() else {
        return;
    };
    let probe_id = probe_id.to_string();
    ou_runtime::requests::spawn(async move {
        let at = at.timestamp_millis();
        let counted = count_claimed_device_polls(cache.as_ref(), &probe_id, claimed as u64, at);
        if let Err(error) = counted.await {
            tracing::debug!(%error, "The devices that probe {probe_id} claimed are not counted.");
        }
    });
}

pub(super) fn extract_probe_capabilities_list(val: Option<&Value>) -> Vec<Value> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| Value::String(s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

pub(super) async fn network_device_ingest(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let data_received_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let (probe, mut data) = state.authorize_json_request(&headers, peer, &body).await?;
    let probe_capabilities = extract_probe_capabilities_list(data.get("probeCapabilities"));
    if let Some(obj) = data.as_object_mut() {
        obj.insert(
            "dataReceivedAt".to_string(),
            Value::String(data_received_at.clone()),
        );
        if !probe_capabilities.is_empty() {
            obj.insert(
                "probeCapabilities".to_string(),
                Value::Array(probe_capabilities.clone()),
            );
        }
    }
    let mut job_payload = json!({
        "probeId": probe.id,
        "dataReceivedAt": data_received_at,
        "payload": data,
    });
    if !probe_capabilities.is_empty() {
        if let Some(obj) = job_payload.as_object_mut() {
            obj.insert(
                "probeCapabilities".to_string(),
                Value::Array(probe_capabilities),
            );
        }
    }
    Ok(enqueue_or_503(&state, "probe-network-device-poll", job_payload).await)
}

pub(super) async fn network_device_ingest_batch(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let data_received_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let batch_capabilities = extract_probe_capabilities_list(data.get("probeCapabilities"));
    let mut items = data
        .get("responses")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if items.len() > MAX_PROBE_BATCH_ITEMS {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            format!("Batch exceeds {MAX_PROBE_BATCH_ITEMS} items."),
        ));
    }
    for item in &mut items {
        if let Some(obj) = item.as_object_mut() {
            obj.insert(
                "dataReceivedAt".to_string(),
                Value::String(data_received_at.clone()),
            );
            let item_caps = extract_probe_capabilities_list(obj.get("probeCapabilities"));
            if !item_caps.is_empty() {
                obj.insert("probeCapabilities".to_string(), Value::Array(item_caps));
            } else if !batch_capabilities.is_empty() {
                obj.insert(
                    "probeCapabilities".to_string(),
                    Value::Array(batch_capabilities.clone()),
                );
            }
        }
    }
    let mut job_payload = json!({
        "probeId": probe.id,
        "dataReceivedAt": data_received_at,
        "responses": items,
    });
    if !batch_capabilities.is_empty() {
        if let Some(obj) = job_payload.as_object_mut() {
            obj.insert(
                "probeCapabilities".to_string(),
                Value::Array(batch_capabilities),
            );
        }
    }
    Ok(enqueue_or_503(&state, "probe-network-device-poll-batch", job_payload).await)
}

pub(super) async fn network_device_diagnostic_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        json!({ "diagnostics": [] }),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(json!({ "diagnostics": [] }))).into_response());
    };
    let limit = data
        .get("limit")
        .and_then(Value::as_i64)
        .filter(|&n| n >= 1)
        .unwrap_or(MAX_NETWORK_DEVICE_DIAGNOSTIC_CLAIM);
    let poll_started_at = Utc::now();
    let claimed = work
        .claim_network_device_diagnostics(
            &probe.id,
            limit,
            DiagnosticCapabilities::from_request(&data),
            poll_started_at,
        )
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::NETWORK_DEVICE_DIAGNOSTICS,
        claimed.claimed > 0,
        poll_started_at,
        None,
    )
    .await;
    Ok((StatusCode::OK, Json(json!({ "diagnostics": claimed.jobs }))).into_response())
}

pub(super) async fn network_device_diagnostic_ingest(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    enqueue_authenticated_probe(
        &state,
        &headers,
        peer,
        &body,
        "probe-network-device-diagnostic",
        "payload",
    )
    .await
}

pub(super) async fn discovery_scan_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let excluded = match data.get("excludeScanIds") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) if arr.len() <= MAX_EXCLUDED_SCAN_IDS => {
            let mut ids = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(id) = item.as_str().and_then(|s| Uuid::parse_str(s.trim()).ok()) else {
                    return Err(json_error(
                        StatusCode::BAD_REQUEST,
                        "excludeScanIds holds something that is not a scan ID.",
                    ));
                };
                ids.push(id);
            }
            ids
        }
        _ => {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                format!(
                    "excludeScanIds is not a list of at most {MAX_EXCLUDED_SCAN_IDS} scan IDs."
                ),
            ));
        }
    };
    let empty_answer = json!({
        "data": [],
        "scans": [],
        "count": 0,
        "skip": 0,
        "limit": DEFAULT_LIST_LIMIT,
    });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty_answer.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty_answer)).into_response());
    };
    let poll_started_at = Utc::now();
    let scans = work
        .claim_discovery_scans(&probe.id, &excluded)
        .await
        .map_err(|err| work_store_failure(&err))?;
    if !scans.is_empty() || excluded.is_empty() {
        record_pending_work_hint(
            &state,
            &probe.id,
            pending_work_feature::DISCOVERY_SCANS,
            !scans.is_empty(),
            poll_started_at,
            None,
        )
        .await;
    }
    let count = scans.len();
    Ok((
        StatusCode::OK,
        Json(json!({
            "data": scans,
            "scans": scans,
            "count": count,
            "skip": 0,
            "limit": DEFAULT_LIST_LIMIT,
        })),
    )
        .into_response())
}

pub(super) async fn discovery_scan_result(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let result = match &state.work_store {
        Some(work) => work
            .record_discovery_scan_report(&probe.id, &data)
            .await
            .map_err(|err| work_store_failure(&err))?,
        None => Some("ok"),
    };
    let Some(result) = result else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "This discovery scan is not one this probe was asked to run. It may have been cancelled or deleted, so its result was not kept.",
        ));
    };
    Ok((StatusCode::OK, Json(json!({ "result": result }))).into_response())
}
