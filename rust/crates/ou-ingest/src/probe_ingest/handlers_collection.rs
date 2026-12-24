use super::*;
use crate::probe_work::{replica_id, TrapReceiverReport, INVALID_TRAP_RECEIVER_REPORT_MESSAGE};

pub(super) async fn packet_capture_capability(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let Some(sanitized) = packet_capture::sanitize_capability(data.get("packetCaptureCapability"))
    else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            packet_capture::unreadable_probe_report(
                "what it can capture",
                "packetCaptureCapability is not an object with isEnabled true or false",
            ),
        ));
    };

    if let Some(work) = &state.work_store {
        let kept = work
            .record_packet_capture_capability(&probe.id, probe.is_global_probe, &sanitized)
            .await
            .map_err(|err| work_store_failure(&err))?;
        if !kept {
            return Ok((
                StatusCode::OK,
                Json(json!({
                    "isPacketCaptureAvailable": false,
                    "message": GLOBAL_PROBE_PACKET_CAPTURE_MESSAGE,
                })),
            )
                .into_response());
        }
        return Ok((
            StatusCode::OK,
            Json(json!({ "isPacketCaptureAvailable": sanitized.can_capture() })),
        )
            .into_response());
    }

    Ok(enqueue_or_503(
        &state,
        "probe-packet-capture-capability",
        json!({
            "probeId": probe.id,
            "payload": {
                "packetCaptureCapability": sanitized.to_json_value(),
            },
        }),
    )
    .await)
}

/// The running captures a probe named (`readRunningIds`): text that is not blank, at most
/// [`MAX_RUNNING_PACKET_CAPTURE_IDS`] of them.
pub(super) fn read_running_packet_capture_ids(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .take(MAX_RUNNING_PACKET_CAPTURE_IDS)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// How many captures one list request may hand out (`resolveClaimLimit`): the slots the probe
/// says it has free, never more than a probe runs at once. A missing or nonsensical value
/// means none - a probe that cannot say it has room is not handed work.
pub(super) fn resolve_packet_capture_claim_limit(requested: Option<&Value>) -> i64 {
    match requested.and_then(Value::as_f64) {
        Some(limit) if limit.is_finite() => {
            (limit.floor() as i64).clamp(0, PACKET_CAPTURE_PROBE_CONCURRENCY)
        }
        _ => 0,
    }
}

/// `POST /probe/packet-capture/list` (Node's `ProbeIngest/PacketCapture.ts`): hears from the
/// captures the probe is running and says which to stop, then hands out new ones.
///
/// The running captures are heard from before the probe scheduling limit, never held to it
/// (issue #8051): it is a report of work in hand, at most two captures a probe, and a busy
/// answer must neither lose it nor keep a Stop from the probe. A probe with no capture slot
/// free asks for nothing more, and is answered without waiting for a scheduling slot. The claim
/// runs under the limit, and every probe is answered busy with the stops alone, never a 429,
/// which would lose them.
pub(super) async fn packet_capture_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let Some(work) = &state.work_store else {
        return Ok((
            StatusCode::OK,
            Json(json!({ "packetCaptures": [], "stopPacketCaptureIds": [] })),
        )
            .into_response());
    };

    // Stops first, then claims: a slot freed by a stop is the probe's to report on its next
    // request, not this one.
    let running_ids = read_running_packet_capture_ids(data.get("runningPacketCaptureIds"));
    let stop_ids = if running_ids.is_empty() {
        Vec::new()
    } else {
        work.find_packet_captures_to_stop(&probe.id, &running_ids)
            .await
            .map_err(|err| work_store_failure(&err))?
    };
    let stops_only = json!({
        "packetCaptures": [],
        "stopPacketCaptureIds": stop_ids,
    });

    let limit = resolve_packet_capture_claim_limit(data.get("limit"));
    if limit == 0 {
        return Ok((StatusCode::OK, Json(stops_only)).into_response());
    }

    // `Value::Null` declares no capability, so a busy answer is the stops alone for every
    // probe (`retriesWhenBusy: null`).
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &Value::Null,
        "RetryAllWorkWhenBusy",
        stops_only,
    )
    .await?;

    let poll_started_at = Utc::now();
    let claimed = work
        .claim_packet_captures(&probe.id, probe.is_global_probe, limit)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::PACKET_CAPTURES,
        !claimed.is_empty() || !stop_ids.is_empty(),
        poll_started_at,
        None,
    )
    .await;

    let mut jobs: Vec<Value> = Vec::with_capacity(claimed.len());
    for job in claimed {
        let interface_name = job
            .get("interfaceName")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let bpf_filter = job
            .get("bpfFilter")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if let Some(reason) = packet_capture::find_unrunnable_reason(interface_name, bpf_filter) {
            let job_id = job
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            tracing::warn!(
                capture_id = %job_id,
                probe_id = %probe.id,
                reason = %reason,
                "Packet capture claimed by probe was not handed out"
            );
            if let Ok(capture_uuid) = Uuid::parse_str(&job_id) {
                if let Err(err) = work
                    .record_packet_capture_failure(&probe.id, capture_uuid, &reason)
                    .await
                {
                    tracing::error!(
                        capture_id = %job_id,
                        error = %err,
                        "Could not fail packet capture; the stale-capture sweep will."
                    );
                }
            }
            continue;
        }
        jobs.push(job);
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "packetCaptures": jobs,
            "stopPacketCaptureIds": stop_ids,
        })),
    )
        .into_response())
}

pub(super) async fn packet_capture_ingest(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;

    let Some(capture_id_str) = data
        .get("packetCaptureId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| is_canonical_uuid(id))
    else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            packet_capture::unreadable_probe_report(
                "a packet capture's result",
                "packetCaptureId is not an ID",
            ),
        ));
    };
    let Ok(capture_uuid) = Uuid::parse_str(capture_id_str) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            packet_capture::unreadable_probe_report(
                "a packet capture's result",
                "packetCaptureId is not an ID",
            ),
        ));
    };

    let status_message = match data.get("statusMessage") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.as_str()),
        Some(_) => {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                packet_capture::unreadable_probe_report(
                    "a packet capture's result",
                    "statusMessage is not text",
                ),
            ));
        }
    };

    match data.get("status").and_then(Value::as_str) {
        Some("Failed") => {
            if let Some(work) = &state.work_store {
                let recorded = work
                    .record_packet_capture_failure(
                        &probe.id,
                        capture_uuid,
                        status_message.unwrap_or(""),
                    )
                    .await
                    .map_err(|err| work_store_failure(&err))?;
                if !recorded {
                    return Err(json_error(
                        StatusCode::BAD_REQUEST,
                        NOT_RUNNING_CAPTURE_MESSAGE,
                    ));
                }
                return Ok((StatusCode::OK, Json(json!({ "result": "ok" }))).into_response());
            }
            Ok(enqueue_or_503(
                &state,
                "probe-packet-capture",
                json!({ "probeId": probe.id, "payload": data }),
            )
            .await)
        }
        Some("Completed") => {
            let pcap: Option<Vec<u8>> = match data.get("pcapBase64") {
                None | Some(Value::Null) => None,
                Some(Value::String(text))
                    if text.len() <= PACKET_CAPTURE_MAX_UPLOAD_BASE64_LENGTH =>
                {
                    if text.is_empty() {
                        None
                    } else {
                        let Some(decoded) = packet_capture::decode_pcap_base64(text) else {
                            return Err(json_error(
                                StatusCode::BAD_REQUEST,
                                packet_capture::unreadable_probe_report(
                                    "a packet capture's result",
                                    "pcapBase64 is not base64",
                                ),
                            ));
                        };
                        Some(decoded)
                    }
                }
                Some(_) => {
                    return Err(json_error(
                        StatusCode::BAD_REQUEST,
                        packet_capture::unreadable_probe_report(
                            "a packet capture's result",
                            "pcapBase64 is not the capture file as base64 within the capture's size limit",
                        ),
                    ));
                }
            };

            let end_reason = packet_capture::parse_end_reason(data.get("endReason"));

            if let Some(work) = &state.work_store {
                match work
                    .record_packet_capture_completion(
                        &probe.id,
                        capture_uuid,
                        pcap.as_deref(),
                        end_reason,
                        status_message,
                    )
                    .await
                {
                    Ok(CompletionRecordResult::Recorded) => {
                        return Ok(
                            (StatusCode::OK, Json(json!({ "result": "ok" }))).into_response()
                        );
                    }
                    Ok(CompletionRecordResult::NotRunning) => {
                        return Err(json_error(
                            StatusCode::BAD_REQUEST,
                            NOT_RUNNING_CAPTURE_MESSAGE,
                        ));
                    }
                    Err(PacketCaptureDbError::BadData(message)) => {
                        return Err(json_error(StatusCode::BAD_REQUEST, message));
                    }
                    Err(PacketCaptureDbError::Database(err)) => {
                        return Err(work_store_failure(&err));
                    }
                }
            }

            Ok(enqueue_or_503(
                &state,
                "probe-packet-capture",
                json!({ "probeId": probe.id, "payload": data }),
            )
            .await)
        }
        _ => Err(json_error(
            StatusCode::BAD_REQUEST,
            packet_capture::unreadable_probe_report(
                "a packet capture's result",
                "status is neither \"Completed\" nor \"Failed\"",
            ),
        )),
    }
}

pub(super) async fn snmp_trap_receiver(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let Some(work) = &state.work_store else {
        return Ok((
            StatusCode::OK,
            Json(json!({
                "probeId": probe.id,
                "users": [],
                "isReportKept": false,
            })),
        )
            .into_response());
    };
    let Some(report) = data
        .get("snmpTrapReceiver")
        .and_then(TrapReceiverReport::read)
    else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            INVALID_TRAP_RECEIVER_REPORT_MESSAGE,
        ));
    };
    // The users are for the replica that asks, whose own receiver may be off.
    let takes_users = report.is_enabled;
    let replica = data.get("probeInstanceId").and_then(replica_id);
    let valkey = state.heartbeat_stores.valkey.as_ref();
    let report = report
        .with_other_replicas(valkey, &probe.id, replica, Utc::now())
        .await;
    let (users, is_report_kept) = work
        .sync_snmp_trap_receiver(&probe.id, &report)
        .await
        .map_err(|err| work_store_failure(&err))?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "probeId": probe.id,
            "users": if takes_users { users } else { Vec::new() },
            "isReportKept": is_report_kept,
        })),
    )
        .into_response())
}

/// Node refuses a flow batch without records in these words
/// (getUnreadableProbeReport for "network flow records").
pub const UNREADABLE_NETWORK_FLOW_BATCH_MESSAGE: &str = "This probe sent network flow records this OneUptime server cannot read (flowRecords is missing or empty). Update the probe to the release this OneUptime server runs, then restart it.";

/// Node's refusal of a flow batch of more than [`MAX_NETWORK_FLOW_RECORDS`] records
/// (getUnreadableProbeReport for "network flow records").
pub fn too_many_network_flow_records_message() -> String {
    format!(
        "This probe sent network flow records this OneUptime server cannot read (more than {MAX_NETWORK_FLOW_RECORDS} flow records in one request). Update the probe to the release this OneUptime server runs, then restart it."
    )
}

/// Node's answer when a batch of flow records could not be stored, 503 with `Retry-After`
/// (PROBE_NETWORK_FLOW_STORAGE_UNAVAILABLE_MESSAGE).
pub const PROBE_NETWORK_FLOW_STORAGE_UNAVAILABLE_MESSAGE: &str =
    "OneUptime could not store this batch of flow records right now. Send it again shortly.";

pub(super) async fn probe_network_flow(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let records = data.get("flowRecords").and_then(Value::as_array);
    let Some(records) = records.filter(|records| !records.is_empty()) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            UNREADABLE_NETWORK_FLOW_BATCH_MESSAGE,
        ));
    };
    if records.len() > MAX_NETWORK_FLOW_RECORDS {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            too_many_network_flow_records_message(),
        ));
    }
    if let Err(error) = store_network_flows(&state, &probe, &data, records).await {
        tracing::error!(
            %error,
            "A probe's flow records could not be stored; it is told to send them again."
        );
        return Err(json_error_with_retry_after(
            StatusCode::SERVICE_UNAVAILABLE,
            PROBE_NETWORK_FLOW_STORAGE_UNAVAILABLE_MESSAGE,
            PROBE_QUEUE_RETRY_AFTER_SECS,
        ));
    }
    Ok((StatusCode::OK, Json(json!({ "result": "processing" }))).into_response())
}

/// Stores the flow `records` of a probe's report `data` under the devices that exported them.
async fn store_network_flows(
    state: &ProbeIngestState,
    probe: &ProbeRecord,
    data: &Value,
    records: &[Value],
) -> Result<(), String> {
    let now = Utc::now();
    let probe_project_uuid = probe
        .project_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let rows = if let (Some(work), Ok(probe_uuid)) =
        (&state.work_store, Uuid::parse_str(probe.id.trim()))
    {
        build_network_flow_v1_rows(
            work.pool(),
            probe_uuid,
            probe_project_uuid,
            records,
            data.get("addressNames"),
            now,
            state.is_billing_enabled,
        )
        .await
        .map_err(|error| error.to_string())?
    } else {
        let project_id = probe.project_id.clone().unwrap_or_default();
        let address_names = data.get("addressNames").and_then(Value::as_object);
        build_network_flow_rows(&project_id, &probe.id, records, address_names, now)
    };

    if let Some(ch) = &state.clickhouse {
        insert_network_flows_clickhouse(ch, &rows).await.map(|_| ())
    } else {
        write_ch_rows(state.ingest_buffer.as_ref(), "NetworkFlowV1", &rows)
            .await
            .map_err(|error| error.to_string())
    }
}

/// Node's answer when a syslog batch could not be stored, 503 with
/// Retry-After: 5 (PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE).
pub const PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE: &str =
    "OneUptime could not store this batch of syslog messages right now. Send it again shortly.";

/// Node refuses a batch without messages in these words
/// (getUnreadableProbeReport for "syslog messages").
pub const UNREADABLE_SYSLOG_BATCH_MESSAGE: &str = "This probe sent syslog messages this OneUptime server cannot read (syslogMessages is missing or empty). Update the probe to the release this OneUptime server runs, then restart it.";

/// Writes a probe's syslog batch as logs (`ProbeSyslogIngestService.processSyslogMessages`).
///
/// Each message the probe posted is read and attributed to the devices it is from
/// ([`build_probe_syslog_logs`]); what is not a message a probe posts is skipped. Then, as Node
/// stored them:
///
/// 1. Each project's drop filters, scrub rules and pipelines are read before anything of the
///    batch is counted: a project whose scrub rules cannot be read (#12550) fails the whole
///    batch, answered 503 for the probe to send it again.
/// 2. Each project's share is held to its logs budgets ([`HeldBatch`]), and each log to the
///    budgets of its service's team and labels.
/// 3. Each log is filed under the telemetry service of its device's name, `network-devices`
///    for none, kept for the service's and the project's retention for its severity, and read
///    by its project's drop filters, scrub rules - the syslog raw copies put together again -
///    and pipelines, in that order. An event a pipeline names is marked as a network event.
///
/// A device or a service that cannot be looked up fails the whole batch too, as does a store
/// that does not take it.
///
/// Without the database or the telemetry ingest this server cannot file a probe's syslog, and
/// refuses the batch as not stored.
pub(super) async fn probe_syslog(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let messages = data.get("syslogMessages").and_then(Value::as_array);
    let Some(messages) = messages.filter(|m| !m.is_empty()) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            UNREADABLE_SYSLOG_BATCH_MESSAGE,
        ));
    };
    let (Some(work), Some(otlp), Ok(probe_uuid)) = (
        state.work_store.as_deref(),
        state.otlp_service.as_deref(),
        Uuid::parse_str(probe.id.trim()),
    ) else {
        tracing::error!(
            "A probe's syslog cannot be filed: this server has no database or telemetry ingest."
        );
        return Err(syslog_storage_unavailable());
    };
    let probe_project_uuid = probe
        .project_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let now = Utc::now();
    let logs = build_probe_syslog_logs(work.pool(), probe_uuid, probe_project_uuid, messages, now)
        .await
        .map_err(|error| syslog_not_stored(&error))?;

    // 1. Each project's processing, read before its share is counted.
    let mut processing: HashMap<Uuid, NamedLogProcessing> = HashMap::new();
    for log in &logs {
        if processing.contains_key(&log.project_id) {
            continue;
        }
        match otlp.named_log_processing(&log.project_id.to_string()).await {
            Ok(read) => {
                processing.insert(log.project_id, read);
            }
            Err(unreadable) => {
                tracing::warn!(
                    project_id = %log.project_id,
                    "A probe's syslog batch was refused: {unreadable}"
                );
                telemetry_ingest::count_rejected("logs", "probe-syslog", "scrub_rules_unreadable");
                return Err(syslog_storage_unavailable());
            }
        }
    }

    // 2. Each project's share, held to its budgets.
    let mut held = match state.budget_gate.as_deref() {
        Some(gate) => Some(
            HeldBatch::of(
                gate,
                logs.iter()
                    .map(|log| (log.project_id.to_string(), log.counted_bytes)),
            )
            .await,
        ),
        None => None,
    };

    // 3. Each log the budgets have room for, filed and read.
    let mut services: HashMap<(Uuid, String), Option<NamedService>> = HashMap::new();
    let mut sidecars = ScrubSidecars::default();
    let mut rows = Vec::with_capacity(logs.len());
    for log in logs {
        let project_id = log.project_id.to_string();
        if held
            .as_ref()
            .is_some_and(|held| !held.is_admitted(&project_id))
        {
            continue;
        }
        let key = (log.project_id, log.service_name.clone());
        if !services.contains_key(&key) {
            let found = otlp
                .service_resolver
                .telemetry_service_from_name(&project_id, &log.service_name, now)
                .await;
            let service = match found {
                Ok(service) => Some(service),
                Err(error @ ServiceResolutionError::Store(_)) => {
                    if let Some(held) = held {
                        held.settle(false).await;
                    }
                    return Err(syslog_not_stored(&error));
                }
                // Refused for good: the batch would never get in.
                Err(error) => {
                    tracing::warn!(%project_id, "A probe's syslog was not filed under its service: {error}");
                    None
                }
            };
            services.insert(key.clone(), service);
        }
        let (Some(Some(service)), Some(processing)) =
            (services.get(&key), processing.get(&log.project_id))
        else {
            continue;
        };
        let metered = match held.as_mut() {
            Some(held) => {
                let admitted = held.admit(
                    &project_id,
                    &service.service_id,
                    SERVICE_ENTITY_TYPE,
                    &service.service_name,
                );
                match admitted {
                    Some(metered) => Some(metered),
                    None => continue,
                }
            }
            None => None,
        };
        let Some(row) = filed_syslog_row(otlp, processing, service, &log, now, &mut sidecars)
        else {
            continue;
        };
        if let (Some(held), Some(metered)) = (held.as_mut(), metered) {
            held.record_row(&project_id, metered, &row);
        }
        rows.push(row);
    }

    let insert_result = if let Some(ch) = &state.clickhouse {
        insert_syslog_rows_clickhouse(ch, &rows).await.map(|_| ())
    } else {
        write_ch_rows(state.ingest_buffer.as_ref(), "LogItemV3", &rows)
            .await
            .map_err(|error| error.to_string())
    };
    if insert_result.is_ok() && !sidecars.value_counts.is_empty() {
        write_scrub_value_counts(&state, &sidecars).await;
    }
    if let Some(held) = held {
        held.settle(insert_result.is_ok()).await;
    }
    insert_result.map_err(|error| syslog_not_stored(&error))?;
    Ok((StatusCode::OK, Json(json!({ "result": "processing" }))).into_response())
}

/// Says in the log why a probe's syslog batch was not stored, and answers the probe.
fn syslog_not_stored(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(
        %error,
        "A probe's syslog messages could not be stored; it is told to send them again."
    );
    syslog_storage_unavailable()
}

/// Node's answer when a syslog batch was not stored: 503 with `Retry-After: 5`, which the
/// probe's syslog receiver sends again.
pub(super) fn syslog_storage_unavailable() -> Response {
    json_error_with_retry_after(
        StatusCode::SERVICE_UNAVAILABLE,
        PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE,
        PROBE_QUEUE_RETRY_AFTER_SECS,
    )
}

/// The row of `log`, filed under `service` and read by its project's `processing`
/// (`buildLogRow`): `None` when a drop filter discards it.
pub(super) fn filed_syslog_row(
    otlp: &OtlpIngestService,
    processing: &NamedLogProcessing,
    service: &NamedService,
    log: &ProbeSyslogLog,
    now: DateTime<Utc>,
    sidecars: &mut ScrubSidecars,
) -> Option<Value> {
    let mut item = log_item_of(&log.row)?;
    service.file(&mut item);
    let days = processing.retention_days(service, &item.severity_text, item.severity_number);
    item.retention_date = named_log_retention_date(now, days);
    let mut item = otlp.process_named_log(processing, item, now, sidecars)?;
    // An event a pipeline named is a network event like a built-in one.
    let mut attributes: Map<String, Value> = item
        .attributes
        .iter()
        .map(|(key, value)| (key.clone(), Value::String(value.clone())))
        .collect();
    if mark_network_event(&mut attributes, Some(&log.event_device)) {
        item.attributes = attributes
            .into_iter()
            .map(|(key, value)| (key, attribute_text(value)))
            .collect();
        item.attribute_keys = item.attributes.keys().cloned().collect();
    }
    serde_json::to_value(&item).ok()
}

/// A built row as the log the processing reads, its attributes as the text ClickHouse keeps.
pub(super) fn log_item_of(row: &Value) -> Option<LogItemV3> {
    let mut row = row.clone();
    if let Some(attributes) = row.get_mut("attributes").and_then(Value::as_object_mut) {
        for value in attributes.values_mut() {
            if !value.is_string() {
                *value = Value::String(attribute_text(value.take()));
            }
        }
    }
    serde_json::from_value(row).ok()
}

pub(super) fn attribute_text(value: Value) -> String {
    match value {
        Value::String(text) => text,
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// How many values each scrub rule changed in the batch's logs (`ScrubRuleValueCountV1`), once
/// they are stored. Best effort: the logs are stored either way.
pub(super) async fn write_scrub_value_counts(state: &ProbeIngestState, sidecars: &ScrubSidecars) {
    let counts: Vec<Value> = sidecars
        .value_counts
        .iter()
        .filter_map(|count| serde_json::to_value(count).ok())
        .collect();
    let written = if let Some(ch) = &state.clickhouse {
        let ndjson = counts
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        ch.insert_json_each_row_bytes("ScrubRuleValueCountV1", ndjson.as_bytes())
            .await
            .map_err(|error| error.to_string())
    } else {
        write_ch_rows(
            state.ingest_buffer.as_ref(),
            "ScrubRuleValueCountV1",
            &counts,
        )
        .await
        .map(|_| ())
        .map_err(|_| "the buffer refused them".to_string())
    };
    if let Err(error) = written {
        tracing::warn!("The scrub rules' counts of a probe's syslog were not kept: {error}");
    }
}

pub(super) async fn host_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "collections": [], "tests": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let running = parse_uuid_list(data.get("runningHostIds"), 200);
    let poll_started_at = Utc::now();
    let (collections, tests) = work
        .claim_host_work(&probe.id, &running, poll_started_at)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::HOST_COLLECTION,
        !collections.is_empty() || !tests.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((
        StatusCode::OK,
        Json(json!({ "collections": collections, "tests": tests })),
    )
        .into_response())
}

pub(super) async fn vmware_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "collections": [], "tests": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let running = parse_uuid_list(data.get("runningVMwareVCenterIds"), 100);
    let poll_started_at = Utc::now();
    let (collections, tests) = work
        .claim_vmware_work(&probe.id, &running, poll_started_at)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::VMWARE,
        !collections.is_empty() || !tests.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((
        StatusCode::OK,
        Json(json!({ "collections": collections, "tests": tests })),
    )
        .into_response())
}

pub(super) async fn xcp_ng_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "collections": [], "tests": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let running = parse_uuid_list(data.get("runningXcpNgConnectionIds"), 100);
    let poll_started_at = Utc::now();
    let (collections, tests) = if state.ingestion_switch.is_disabled() {
        let tests = work
            .claim_xcp_ng_tests_only(&probe.id, poll_started_at)
            .await
            .map_err(|err| work_store_failure(&err))?;
        (Vec::new(), tests)
    } else {
        work.claim_xcp_ng_work(&probe.id, &running, poll_started_at)
            .await
            .map_err(|err| work_store_failure(&err))?
    };
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::XCP_NG,
        !collections.is_empty() || !tests.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((
        StatusCode::OK,
        Json(json!({ "collections": collections, "tests": tests })),
    )
        .into_response())
}

pub(super) async fn storage_array_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "collections": [], "tests": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let running = parse_uuid_list(data.get("runningStorageArrayConnectionIds"), 100);
    let poll_started_at = Utc::now();
    let (collections, tests) = work
        .claim_storage_array_work(&probe.id, &running, poll_started_at)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::STORAGE_ARRAY,
        !collections.is_empty() || !tests.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((
        StatusCode::OK,
        Json(json!({ "collections": collections, "tests": tests })),
    )
        .into_response())
}

pub(super) async fn openstack_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "collections": [], "tests": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let running = parse_uuid_list(data.get("runningOpenStackCloudIds"), 100);
    let poll_started_at = Utc::now();
    let (collections, tests) = work
        .claim_openstack_work(&probe.id, &running, poll_started_at)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::OPENSTACK_WORK,
        !collections.is_empty() || !tests.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((
        StatusCode::OK,
        Json(json!({ "collections": collections, "tests": tests })),
    )
        .into_response())
}

pub(super) async fn collection_ingest_for(
    state: ProbeIngestState,
    kind: &str,
    headers: HeaderMap,
    peer: Option<IpAddr>,
    body: Body,
) -> Result<Response, Response> {
    let (probe, data) = state
        .authorize_collection_request(&headers, peer, body)
        .await?;
    Ok(enqueue_or_503(
        &state,
        &format!("probe-{kind}-collection"),
        json!({ "probeId": probe.id, "kind": kind, "collection": data }),
    )
    .await)
}

pub(super) async fn collection_test_for(
    state: ProbeIngestState,
    kind: &str,
    headers: HeaderMap,
    peer: Option<IpAddr>,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    Ok(enqueue_or_503(
        &state,
        &format!("probe-{kind}-test"),
        json!({ "probeId": probe.id, "kind": kind, "result": data }),
    )
    .await)
}

pub(super) async fn host_collection_ingest(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Body,
) -> Result<Response, Response> {
    collection_ingest_for(s, "host", h, p, b).await
}
pub(super) async fn host_collection_test(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Bytes,
) -> Result<Response, Response> {
    collection_test_for(s, "host", h, p, b).await
}
pub(super) async fn vmware_collection_ingest(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Body,
) -> Result<Response, Response> {
    collection_ingest_for(s, "vmware", h, p, b).await
}
pub(super) async fn vmware_collection_test(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Bytes,
) -> Result<Response, Response> {
    collection_test_for(s, "vmware", h, p, b).await
}
pub(super) async fn xcpng_collection_ingest(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Body,
) -> Result<Response, Response> {
    collection_ingest_for(s, "xcp-ng", h, p, b).await
}
pub(super) async fn xcpng_collection_test(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Bytes,
) -> Result<Response, Response> {
    collection_test_for(s, "xcp-ng", h, p, b).await
}
pub(super) async fn storage_array_collection_ingest(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Body,
) -> Result<Response, Response> {
    collection_ingest_for(s, "storage-array", h, p, b).await
}
pub(super) async fn storage_array_collection_test(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Bytes,
) -> Result<Response, Response> {
    collection_test_for(s, "storage-array", h, p, b).await
}
pub(super) async fn openstack_collection_ingest(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Body,
) -> Result<Response, Response> {
    collection_ingest_for(s, "openstack", h, p, b).await
}
pub(super) async fn openstack_collection_test(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Bytes,
) -> Result<Response, Response> {
    collection_test_for(s, "openstack", h, p, b).await
}

pub(super) async fn openstack_checks_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "apiChecks": [], "lifecycleChecks": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let running_api = parse_uuid_list(data.get("runningApiCheckIds"), 100);
    let running_lc = parse_uuid_list(data.get("runningLifecycleCheckIds"), 100);
    let poll_started_at = Utc::now();
    let (api_checks, lifecycle_checks) = work
        .claim_openstack_checks_work(&probe.id, &running_api, &running_lc, poll_started_at)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::OPENSTACK_CHECKS,
        !api_checks.is_empty() || !lifecycle_checks.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((
        StatusCode::OK,
        Json(json!({
            "apiChecks": api_checks,
            "lifecycleChecks": lifecycle_checks,
        })),
    )
        .into_response())
}

pub(super) async fn openstack_checks_report(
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
        "probe-openstack-checks",
        "report",
    )
    .await
}

pub(super) async fn data_security_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "stores": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let poll_started_at = Utc::now();
    // Matches Node's `DataSecurity.ts`: a probe that does not declare `dataSecurityScan`
    // is handed nothing and claims nothing; search clusters require `dataSecuritySearchScan`.
    if !probe_has_capability(&data, "dataSecurityScan") {
        record_pending_work_hint(
            &state,
            &probe.id,
            pending_work_feature::DATA_SECURITY,
            false,
            poll_started_at,
            None,
        )
        .await;
        return Ok((StatusCode::OK, Json(empty)).into_response());
    }
    let reads_search_clusters = probe_has_capability(&data, "dataSecuritySearchScan");
    let stores = work
        .claim_data_security_work(&probe.id, poll_started_at, reads_search_clusters)
        .await
        .map_err(|err| work_store_failure(&err))?;
    let next_due_at = if stores.is_empty() {
        work.next_data_security_due_at(&probe.id, poll_started_at, reads_search_clusters)
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::DATA_SECURITY,
        !stores.is_empty(),
        poll_started_at,
        next_due_at,
    )
    .await;
    Ok((StatusCode::OK, Json(json!({ "stores": stores }))).into_response())
}

pub(super) async fn data_security_result(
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
        "probe-data-security",
        "result",
    )
    .await
}

pub(super) async fn data_observability_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "stores": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let poll_started_at = Utc::now();
    let stores = work
        .claim_data_observability_work(&probe.id, poll_started_at)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::DATA_OBSERVABILITY,
        !stores.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((StatusCode::OK, Json(json!({ "stores": stores }))).into_response())
}

pub(super) async fn data_observability_result(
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
        "probe-data-observability",
        "result",
    )
    .await
}
