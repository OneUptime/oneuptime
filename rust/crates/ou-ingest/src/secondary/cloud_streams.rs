//! Cloud log streams (AWS Firehose, GCP Pub/Sub, Azure Event Hubs, Vercel).

use super::*;
use crate::auth::CloudStreamConnection;
use ou_telemetry::aws_stream_stack::AwsStreamStack;

// ============================================================================
// 4. Cloud Streams (AWS Firehose, GCP Pub/Sub, Azure Event Hubs, Vercel)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FirehoseEnvelope {
    #[serde(default)]
    pub(super) request_id: String,
    pub(super) timestamp: Option<i64>,
    pub(super) records: Vec<FirehoseRecord>,
}

#[derive(Debug, Deserialize)]
pub(super) struct FirehoseRecord {
    pub(super) data: String,
}

/// Node's per-connection Firehose RPM ceiling (`CLOUD_STREAM_REQUESTS_PER_MINUTE`).
pub const CLOUD_STREAM_REQUESTS_PER_MINUTE: u64 = 600;
/// Node's per-connection GCP Pub/Sub RPM ceiling (`CLOUD_STREAM_PUBSUB_REQUESTS_PER_MINUTE`).
pub const CLOUD_STREAM_PUBSUB_REQUESTS_PER_MINUTE: u64 = 12_000;

/// Node's refusal of a delivery whose key is no live key of an AWS
/// connection (`WRONG_STREAM_KEY_MESSAGE`).
pub const WRONG_STREAM_KEY_MESSAGE: &str = "This is not the connection's stream key. In OneUptime, open Cloud > Connect, choose Stream metrics and logs on the connection, make a new key and run the command again.";
/// Node's refusal of a stream whose connection is switched off
/// (`STREAM_CONNECTION_OFF_MESSAGE`).
pub const STREAM_CONNECTION_OFF_MESSAGE: &str = "The OneUptime cloud connection this stream belongs to is turned off. Turn it on under Cloud > Connect.";
/// Node's refusal when the project's plan does not include telemetry (`STREAM_NOT_ALLOWED_MESSAGE`).
pub const STREAM_NOT_ALLOWED_MESSAGE: &str =
    "This OneUptime project's plan does not include telemetry.";
/// Node's refusal when the project is blocked (`STREAM_PROJECT_BLOCKED_MESSAGE`).
pub const STREAM_PROJECT_BLOCKED_MESSAGE: &str =
    "This OneUptime project is blocked, and takes no telemetry until it is unblocked.";
/// Node's refusal when a Firehose connection exceeds its RPM limit (`STREAM_THROTTLED_MESSAGE`).
pub const STREAM_THROTTLED_MESSAGE: &str =
    "This connection's streams sent more deliveries this minute than OneUptime takes. Firehose sends this batch again shortly.";
/// Node's answer to a delivery that failed: Firehose sends it again.
pub const FIREHOSE_NOT_TAKEN_MESSAGE: &str =
    "OneUptime could not take this delivery. Firehose sends it again.";
/// Node's refusal of a push whose token holds no live key of a GCP
/// connection (`PUBSUB_WRONG_KEY_MESSAGE`).
pub const PUBSUB_WRONG_KEY_MESSAGE: &str = "This push's token does not hold a stream key of this OneUptime. Make a new key under Cloud > Connect and run the command again.";
/// Node's refusal when a GCP Pub/Sub OIDC token fails Google verification or email mismatch
/// (`WRONG_STREAM_TOKEN_MESSAGE`).
pub const WRONG_STREAM_TOKEN_MESSAGE: &str = "This push's token is not one Google signed for the connection's push service account. In OneUptime, open Cloud > Connect, choose Stream logs on the connection, make a new key and run the command again.";
/// Node's retryable refusal when Google's OIDC signing keys cannot be fetched.
pub const PUBSUB_OIDC_UNAVAILABLE_MESSAGE: &str =
    "OneUptime could not read Google's signing keys right now. Pub/Sub pushes this again.";
/// Node's refusal when a Pub/Sub connection exceeds its RPM limit (`PUBSUB_THROTTLED_MESSAGE`).
pub const PUBSUB_THROTTLED_MESSAGE: &str =
    "This connection's log sinks sent more pushes this minute than OneUptime takes. Pub/Sub pushes this again shortly.";
/// Node's refusal for compressed Pub/Sub pushes (`PUBSUB_UNSUPPORTED_ENCODING_MESSAGE`).
pub const PUBSUB_UNSUPPORTED_ENCODING_MESSAGE: &str =
    "Pub/Sub pushes are not compressed: send this endpoint Pub/Sub's pushes only.";
/// Node's answer to a push that failed: Pub/Sub pushes it again.
pub const PUBSUB_NOT_TAKEN_MESSAGE: &str =
    "OneUptime could not take this push. Pub/Sub pushes it again.";
/// Node's refusal of a delivery larger than Firehose may send (`STREAM_TOO_LARGE_MESSAGE`).
pub const FIREHOSE_TOO_LARGE_MESSAGE: &str = "This delivery is larger than OneUptime takes: 4 MiB as sent and 32 MiB decompressed. Set the Firehose stream's buffer size to 1 MiB and its content encoding to GZIP, as the OneUptime template does.";
/// Node's refusal of a push larger than Pub/Sub may send (`PUBSUB_TOO_LARGE_MESSAGE`).
pub const PUBSUB_TOO_LARGE_MESSAGE: &str =
    "A push is at most 1 MiB: a Cloud Logging entry is far smaller.";

/// A Pub/Sub push answer, in Node's exact envelope (`sendPubSubResponse`):
/// `Cache-Control: no-store, no-transform` and `{ "error": ... }`.
pub(super) fn pubsub_answer(status: StatusCode, error: &str) -> Response {
    let mut resp = (status, Json(json!({ "error": error }))).into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-transform"),
    );
    resp
}

pub(super) fn pubsub_answer_with_retry_after(
    status: StatusCode,
    error: &str,
    retry_after_seconds: u64,
) -> Response {
    let mut resp = pubsub_answer(status, error);
    resp.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from(retry_after_seconds.max(1)),
    );
    resp
}

pub(super) fn pubsub_no_content() -> Response {
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-transform"),
    );
    resp
}

pub(super) fn firehose_response(
    status: StatusCode,
    request_id: &str,
    error_message: Option<&str>,
) -> Response {
    let ts = Utc::now().timestamp_millis();
    let body = match error_message {
        Some(msg) => json!({
            "requestId": request_id,
            "timestamp": ts,
            "errorMessage": msg,
        }),
        None => json!({
            "requestId": request_id,
            "timestamp": ts,
        }),
    };
    (status, Json(body)).into_response()
}

pub(super) fn firehose_response_with_retry_after(
    status: StatusCode,
    request_id: &str,
    error_message: &str,
    retry_after_seconds: u64,
) -> Response {
    let mut resp = firehose_response(status, request_id, Some(error_message));
    resp.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from(retry_after_seconds.max(1)),
    );
    resp
}

pub(super) fn parse_aws_source_arn(arn: &str) -> (String, String) {
    // arn:aws:firehose:<region>:<account-id>:deliverystream/<name>
    let parts: Vec<&str> = arn.trim().split(':').collect();
    if parts.len() >= 5 && parts[0] == "arn" {
        (parts[4].to_string(), parts[3].to_string())
    } else {
        (String::new(), String::new())
    }
}

pub(super) fn read_gcp_subscription_project(subscription: Option<&str>) -> String {
    let Some(sub) = subscription else {
        return String::new();
    };
    let mut parts = sub.split('/');
    if parts.next() == Some("projects") {
        parts.next().unwrap_or("").trim().to_string()
    } else {
        String::new()
    }
}

pub(super) async fn firehose_metrics_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    handle_firehose(state, headers, body, true).await
}

pub(super) async fn firehose_logs_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    handle_firehose(state, headers, body, false).await
}

struct FirehoseMetricSightingAccum {
    account_id: String,
    region: String,
    namespaces: Vec<String>,
    newest_ms: Option<i64>,
}

struct FirehoseLogSightingAccum {
    account_id: String,
    region: String,
    log_groups: Vec<String>,
}

struct DecodedFirehoseBatch {
    total_decoded: usize,
    raw_metric_resources: Vec<ResourceMetrics>,
    log_records: Vec<OtlpLogRecord>,
    log_sightings: HashMap<String, FirehoseLogSightingAccum>,
    log_sighting_order: Vec<String>,
}

/// One Firehose delivery (`AwsFirehoseIngestService.ingest`): its sender, its rate and its
/// project's backlog are decided from its headers before a byte of its body is read, and the body
/// is then read no further than a delivery may be.
pub(super) async fn handle_firehose(
    state: TelemetryState,
    headers: HeaderMap,
    body: Body,
    is_metrics: bool,
) -> Response {
    let hdr_request_id = header_str(&headers, "x-amz-firehose-request-id")
        .unwrap_or("")
        .trim()
        .to_string();

    if state.shedding.is_ingestion_disabled() {
        return firehose_response(StatusCode::OK, &hdr_request_id, None);
    }

    let (conn, service_name) =
        match authorize_firehose_delivery(&state, &headers, &hdr_request_id, is_metrics).await {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };

    let envelope =
        match decode_firehose_envelope(&state, &conn, &headers, body, &hdr_request_id).await {
            Ok(env) => env,
            Err(resp) => return resp,
        };

    let request_id = if !envelope.request_id.trim().is_empty() {
        envelope.request_id.clone()
    } else {
        hdr_request_id
    };

    let dedup_key = format!("{}:{request_id}", conn.connection_id);
    if !request_id.is_empty()
        && state
            .claim_dedup(DedupNamespace::Firehose, &dedup_key)
            .await
            == DedupClaimOutcome::Duplicate
    {
        return firehose_response(StatusCode::OK, &request_id, None);
    }

    let stack = read_aws_stream_stack(header_str(&headers, "x-amz-firehose-common-attributes"));
    let (arn_account_id, arn_region) = header_str(&headers, "x-amz-firehose-source-arn")
        .map(parse_aws_source_arn)
        .unwrap_or_default();

    let now = Utc::now();
    let now_ns = datetime_to_unix_nano(now);
    let delivery = FirehoseDeliveryContext {
        state: &state,
        conn: &conn,
        service_name: &service_name,
        request_id: &request_id,
        dedup_key: &dedup_key,
    };

    let batch = match decode_firehose_records(
        &delivery,
        &envelope,
        is_metrics,
        &arn_account_id,
        &arn_region,
        now_ns,
    )
    .await
    {
        Ok(batch) => batch,
        Err(resp) => return resp,
    };

    let _ = envelope.timestamp;
    ingest_and_note_firehose_batch(&delivery, stack, now, batch).await
}

async fn authorize_firehose_delivery(
    state: &TelemetryState,
    headers: &HeaderMap,
    hdr_request_id: &str,
    is_metrics: bool,
) -> Result<(CloudStreamConnection, String), Response> {
    // 1. Authenticate stream key (`CloudStreamAuthenticator`).
    let access_key = header_str(headers, "x-amz-firehose-access-key")
        .unwrap_or("")
        .trim();
    let conn = match state.key_store.lookup_cloud_stream("aws", access_key).await {
        Ok(CloudStreamLookup::Found(conn)) => conn,
        Ok(CloudStreamLookup::WrongKeyForConnection(conn_id)) => {
            state
                .key_store
                .note_cloud_stream_refusal(&conn_id, CloudStreamRefusalReason::WrongKey);
            return Err(firehose_response(
                StatusCode::UNAUTHORIZED,
                hdr_request_id,
                Some(WRONG_STREAM_KEY_MESSAGE),
            ));
        }
        Ok(CloudStreamLookup::NotFound) => {
            return Err(firehose_response(
                StatusCode::UNAUTHORIZED,
                hdr_request_id,
                Some(WRONG_STREAM_KEY_MESSAGE),
            ));
        }
        Err(_) => {
            return Err(firehose_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                hdr_request_id,
                Some(FIREHOSE_NOT_TAKEN_MESSAGE),
            ));
        }
    };
    if !conn.enabled {
        state
            .key_store
            .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::TurnedOff);
        return Err(firehose_response(
            StatusCode::FORBIDDEN,
            hdr_request_id,
            Some(STREAM_CONNECTION_OFF_MESSAGE),
        ));
    }

    // 2. Project plan check (`isTelemetryAllowed`).
    match state
        .key_store
        .is_project_telemetry_allowed(&conn.project_id)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::NotAllowed,
            );
            return Err(firehose_response(
                StatusCode::FORBIDDEN,
                hdr_request_id,
                Some(STREAM_NOT_ALLOWED_MESSAGE),
            ));
        }
        Err(_) => {
            return Err(firehose_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                hdr_request_id,
                Some(FIREHOSE_NOT_TAKEN_MESSAGE),
            ));
        }
    }

    // 3. Project admission: blocked (403) and pay-as-you-go billing (402).
    if let Err(err) = state.key_store.admit_project(&conn.project_id).await {
        match err {
            IngestionKeyError::ProjectBlocked(_) => {
                state.key_store.note_cloud_stream_refusal(
                    &conn.connection_id,
                    CloudStreamRefusalReason::NotAllowed,
                );
                return Err(firehose_response(
                    StatusCode::FORBIDDEN,
                    hdr_request_id,
                    Some(STREAM_PROJECT_BLOCKED_MESSAGE),
                ));
            }
            IngestionKeyError::PaymentRequired(msg) => {
                state.key_store.note_cloud_stream_refusal(
                    &conn.connection_id,
                    CloudStreamRefusalReason::NotAllowed,
                );
                return Err(firehose_response(
                    StatusCode::PAYMENT_REQUIRED,
                    hdr_request_id,
                    Some(&msg),
                ));
            }
            IngestionKeyError::Unavailable(_) => {
                return Err(firehose_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    hdr_request_id,
                    Some(FIREHOSE_NOT_TAKEN_MESSAGE),
                ));
            }
        }
    }

    // 4. Ensure the connection's owning telemetry service exists (`ensureService`).
    let service_name = match state
        .key_store
        .ensure_cloud_stream_service(&conn.connection_id)
        .await
    {
        Ok(Some(name)) => name,
        Ok(None) | Err(_) => {
            return Err(firehose_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                hdr_request_id,
                Some(FIREHOSE_NOT_TAKEN_MESSAGE),
            ));
        }
    };

    // 5. Per-connection rate limit (`CLOUD_STREAM_REQUESTS_PER_MINUTE`).
    let limiter = state.key_store.rate_limiter();
    if let RpmDecision::RateLimited {
        retry_after_seconds,
        first_in_window,
    } = limiter
        .consume(&conn.connection_id, CLOUD_STREAM_REQUESTS_PER_MINUTE)
        .await
    {
        if first_in_window {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::Throttled,
            );
        }
        return Err(firehose_response_with_retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            hdr_request_id,
            STREAM_THROTTLED_MESSAGE,
            retry_after_seconds,
        ));
    }

    // 6. Project / global queue shedding (`TelemetryIngestShedding`) before reading body.
    let signal = if is_metrics {
        IngestSignal::Metrics
    } else {
        IngestSignal::Logs
    };
    if let Some((retry_after, message)) = state.shedding.check_shed_for(&conn.project_id, signal) {
        return Err(firehose_response_with_retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            hdr_request_id,
            &message,
            retry_after,
        ));
    }

    Ok((conn, service_name))
}

async fn decode_firehose_envelope(
    state: &TelemetryState,
    conn: &CloudStreamConnection,
    headers: &HeaderMap,
    body: Body,
    hdr_request_id: &str,
) -> Result<FirehoseEnvelope, Response> {
    // 7. Its body, as sent (`readCloudStreamBody`): at most 4 MiB, a declared length past it
    // refused before a byte is read, and a body that grows past it at the chunk that does.
    let body = match read_body_within(headers, body, FIREHOSE_MAX_WIRE_BYTES).await {
        Ok(body) => body,
        Err(BodyReadRefusal::TooLarge) => {
            state
                .key_store
                .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::TooLarge);
            return Err(firehose_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                hdr_request_id,
                Some(FIREHOSE_TOO_LARGE_MESSAGE),
            ));
        }
        // Node's answer to a delivery that failed: Firehose sends it again.
        Err(BodyReadRefusal::Broken) => {
            return Err(firehose_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                hdr_request_id,
                Some(FIREHOSE_NOT_TAKEN_MESSAGE),
            ));
        }
    };
    let decoded_wire = match decode_http_body(
        headers,
        &body,
        FIREHOSE_MAX_WIRE_BYTES,
        FIREHOSE_MAX_DECODED_BYTES,
        false,
    ) {
        Ok(b) => b,
        Err(WireCodecError::TooLarge { .. }) => {
            state
                .key_store
                .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::TooLarge);
            return Err(firehose_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                hdr_request_id,
                Some(FIREHOSE_TOO_LARGE_MESSAGE),
            ));
        }
        Err(err) => {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::Malformed,
            );
            return Err(firehose_response(
                StatusCode::BAD_REQUEST,
                hdr_request_id,
                Some(&err.to_string()),
            ));
        }
    };

    serde_json::from_slice(&decoded_wire).map_err(|_| {
        state
            .key_store
            .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::Malformed);
        firehose_response(
            StatusCode::BAD_REQUEST,
            hdr_request_id,
            Some("Invalid Firehose JSON envelope."),
        )
    })
}

struct FirehoseDeliveryContext<'a> {
    state: &'a TelemetryState,
    conn: &'a CloudStreamConnection,
    service_name: &'a str,
    request_id: &'a str,
    dedup_key: &'a str,
}

async fn decode_firehose_records(
    ctx: &FirehoseDeliveryContext<'_>,
    envelope: &FirehoseEnvelope,
    is_metrics: bool,
    arn_account_id: &str,
    arn_region: &str,
    now_ns: u64,
) -> Result<DecodedFirehoseBatch, Response> {
    let FirehoseDeliveryContext {
        state,
        conn,
        service_name,
        request_id,
        dedup_key,
    } = *ctx;
    let mut total_decoded: usize = 0;
    let mut raw_metric_resources: Vec<ResourceMetrics> = Vec::new();
    let mut log_records: Vec<OtlpLogRecord> = Vec::new();
    let mut log_sightings: HashMap<String, FirehoseLogSightingAccum> = HashMap::new();
    let mut log_sighting_order: Vec<String> = Vec::new();

    for rec in &envelope.records {
        let Ok(raw_rec) = BASE64_STD.decode(rec.data.trim()) else {
            state
                .release_dedup(DedupNamespace::Firehose, dedup_key)
                .await;
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::Malformed,
            );
            return Err(firehose_response(
                StatusCode::BAD_REQUEST,
                request_id,
                Some("Invalid base64 record payload."),
            ));
        };
        let rec_bytes = if is_gzip_magic(&raw_rec) {
            match gunzip_bounded(&raw_rec, FIREHOSE_MAX_RECORD_BYTES) {
                Ok(b) => b,
                Err(WireCodecError::TooLarge { .. }) => {
                    state
                        .release_dedup(DedupNamespace::Firehose, dedup_key)
                        .await;
                    state.key_store.note_cloud_stream_refusal(
                        &conn.connection_id,
                        CloudStreamRefusalReason::TooLarge,
                    );
                    return Err(firehose_response(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        request_id,
                        Some("Firehose record exceeds 8 MiB decoded limit."),
                    ));
                }
                Err(_) => {
                    state
                        .release_dedup(DedupNamespace::Firehose, dedup_key)
                        .await;
                    state.key_store.note_cloud_stream_refusal(
                        &conn.connection_id,
                        CloudStreamRefusalReason::Malformed,
                    );
                    return Err(firehose_response(
                        StatusCode::BAD_REQUEST,
                        request_id,
                        Some("Corrupt gzip record payload."),
                    ));
                }
            }
        } else {
            if raw_rec.len() > FIREHOSE_MAX_RECORD_BYTES {
                state
                    .release_dedup(DedupNamespace::Firehose, dedup_key)
                    .await;
                state.key_store.note_cloud_stream_refusal(
                    &conn.connection_id,
                    CloudStreamRefusalReason::TooLarge,
                );
                return Err(firehose_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    request_id,
                    Some("Firehose record exceeds 8 MiB decoded limit."),
                ));
            }
            raw_rec
        };

        total_decoded = total_decoded.saturating_add(rec_bytes.len());
        if total_decoded > FIREHOSE_MAX_DECODED_BYTES {
            state
                .release_dedup(DedupNamespace::Firehose, dedup_key)
                .await;
            state
                .key_store
                .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::TooLarge);
            return Err(firehose_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                request_id,
                Some("Firehose batch exceeds 32 MiB total decoded limit."),
            ));
        }

        if rec_bytes.is_empty() {
            continue;
        }

        // 1. Try CloudWatch Logs documents (`DATA_MESSAGE` / `CONTROL_MESSAGE`, concatenated or
        //    newline-delimited JSON), then JSON-format CloudWatch Metric Streams updates.
        let mut recognized = false;
        if let Ok(text) = std::str::from_utf8(&rec_bytes) {
            let trimmed_start = text.trim_start();
            if trimmed_start.starts_with('{') {
                let docs = read_concatenated_json(text);
                let mut saw_cw_log = false;
                for doc in &docs {
                    let msg_type = doc.get("messageType").and_then(Value::as_str).unwrap_or("");
                    if msg_type == "CONTROL_MESSAGE" {
                        saw_cw_log = true;
                        continue;
                    }
                    if let Some(events) = doc.get("logEvents").and_then(Value::as_array) {
                        saw_cw_log = true;
                        let acct = doc
                            .get("owner")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(arn_account_id);
                        let log_group = doc.get("logGroup").and_then(Value::as_str).unwrap_or("");
                        let log_stream = doc.get("logStream").and_then(Value::as_str).unwrap_or("");
                        if !acct.is_empty() && !log_group.is_empty() {
                            let key = format!("{acct}|{arn_region}");
                            let entry = log_sightings.entry(key.clone()).or_insert_with(|| {
                                log_sighting_order.push(key);
                                FirehoseLogSightingAccum {
                                    account_id: acct.to_string(),
                                    region: arn_region.to_string(),
                                    log_groups: Vec::new(),
                                }
                            });
                            if !entry.log_groups.iter().any(|g| g == log_group) {
                                entry.log_groups.push(log_group.to_string());
                            }
                        }
                        for ev in events {
                            log_records.push(cloudwatch_log_event_to_otlp(
                                ev, log_group, log_stream, acct, arn_region, now_ns,
                            ));
                        }
                    }
                }
                if saw_cw_log {
                    recognized = true;
                }
            }
            if !recognized {
                let json_resources = decode_json_metric_record(text);
                if !json_resources.is_empty() {
                    for rm in json_resources {
                        raw_metric_resources.push(stamp_connection(
                            rm,
                            service_name,
                            &conn.connection_id,
                        ));
                    }
                    recognized = true;
                }
            }
        }

        // 2. CloudWatch Metric Streams `opentelemetry1.0` varint-length-delimited protobuf
        //    (tried even when the first byte is '{', since 0x7b is varint length 123).
        if !recognized {
            if let Some(otlp_resources) = decode_delimited_otlp_metrics(&rec_bytes) {
                for rm in otlp_resources {
                    raw_metric_resources.push(stamp_connection(
                        rm,
                        service_name,
                        &conn.connection_id,
                    ));
                }
                recognized = true;
            }
        }

        // 3. Fallback for generic JSON / plain-text log lines sent directly to /aws-firehose/v1/logs.
        if !recognized && !is_metrics {
            let text = String::from_utf8_lossy(&rec_bytes);
            for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                if let Ok(val) = serde_json::from_str::<Value>(line) {
                    let (_, _, rec) = fluent_record_to_otlp_log(val, now_ns);
                    log_records.push(rec);
                } else {
                    log_records.push(OtlpLogRecord {
                        time_unix_nano: now_ns,
                        observed_time_unix_nano: now_ns,
                        severity_number: 9,
                        severity_text: "Information".to_string(),
                        body: Some(AnyValue::String(line.to_string())),
                        attributes: vec![kv_str("cloud.provider", "aws")],
                        dropped_attributes_count: 0,
                        flags: 0,
                        trace_id: String::new(),
                        span_id: String::new(),
                        event_name: String::new(),
                    });
                }
            }
        }
    }

    Ok(DecodedFirehoseBatch {
        total_decoded,
        raw_metric_resources,
        log_records,
        log_sightings,
        log_sighting_order,
    })
}

async fn ingest_and_note_firehose_batch(
    ctx: &FirehoseDeliveryContext<'_>,
    stack: AwsStreamStack,
    now: DateTime<Utc>,
    batch: DecodedFirehoseBatch,
) -> Response {
    let FirehoseDeliveryContext {
        state,
        conn,
        service_name,
        request_id,
        dedup_key,
    } = *ctx;
    let DecodedFirehoseBatch {
        total_decoded,
        raw_metric_resources,
        log_records,
        mut log_sightings,
        log_sighting_order,
    } = batch;

    // Shape the whole delivery's metrics at once: keep each resource's own aggregate without
    // splits, turn carried key metrics into the read's gauges, drop metrics left to the read,
    // and collect per-minute summaries for `CloudStreamReadings`.
    let shaped = {
        let mut memory = state.aws_stream_series_memory.lock();
        shape_streamed_metrics(
            raw_metric_resources,
            &conn.connection_id,
            now,
            &mut memory,
            stack,
        )
    };

    let mut deliverable_metrics: Vec<ResourceMetrics> = Vec::new();
    let mut metric_sightings: HashMap<String, FirehoseMetricSightingAccum> = HashMap::new();
    let mut metric_sighting_order: Vec<String> = Vec::new();

    for rm in shaped.resources {
        let facts = read_metric_resource_facts(&rm);
        if facts.datapoints == 0 {
            continue;
        }
        deliverable_metrics.push(rm);
        if !facts.account_id.is_empty() {
            let key = format!("{}|{}", facts.account_id, facts.region);
            let entry = metric_sightings.entry(key.clone()).or_insert_with(|| {
                metric_sighting_order.push(key);
                FirehoseMetricSightingAccum {
                    account_id: facts.account_id.clone(),
                    region: facts.region.clone(),
                    namespaces: Vec::new(),
                    newest_ms: None,
                }
            });
            for ns in facts.namespaces {
                if !entry.namespaces.iter().any(|existing| existing == &ns) {
                    entry.namespaces.push(ns);
                }
            }
            if let Some(ms) = facts.newest_ms {
                if entry.newest_ms.is_none_or(|prev| ms > prev) {
                    entry.newest_ms = Some(ms);
                }
            }
        }
    }

    if !deliverable_metrics.is_empty() {
        let req = OtlpMetricsRequest {
            resource_metrics: deliverable_metrics,
        };
        if let Err(err) = ingest_otlp_metrics_raw(
            state.ingest_buffer.as_ref(),
            state.otlp_service.as_deref(),
            &conn.project_id,
            &conn.connection_id,
            (!service_name.is_empty()).then_some(service_name),
            &req,
            false,
            total_decoded as u64,
        )
        .await
        {
            state
                .release_dedup(DedupNamespace::Firehose, dedup_key)
                .await;
            return firehose_response(
                StatusCode::SERVICE_UNAVAILABLE,
                request_id,
                Some(&err.to_string()),
            );
        }
    }
    if !log_records.is_empty() {
        let req = wrap_scope_logs(
            "oneuptime-aws-firehose",
            (!service_name.is_empty()).then_some(service_name),
            log_records,
        );
        if let Err(err) = ingest_otlp_logs_raw(
            state,
            &conn.project_id,
            &conn.connection_id,
            (!service_name.is_empty()).then_some(service_name),
            &req,
            total_decoded as u64,
        )
        .await
        {
            state
                .release_dedup(DedupNamespace::Firehose, dedup_key)
                .await;
            return firehose_response(
                StatusCode::SERVICE_UNAVAILABLE,
                request_id,
                Some(&err.to_string()),
            );
        }
    }

    // Record per-minute health/headline readings and source freshness in Valkey (non-fatal).
    if let Some(store) = state.stream_readings.as_ref() {
        let sources: Vec<StreamedReadingSource> = metric_sighting_order
            .iter()
            .filter_map(|key| metric_sightings.get(key))
            .map(|accum| StreamedReadingSource {
                account_id: accum.account_id.clone(),
                region: accum.region.clone(),
                newest_ms: accum.newest_ms,
            })
            .collect();
        note_stream_readings_delivery(
            store.as_ref(),
            &conn.connection_id,
            &shaped.reading_minutes,
            &sources,
        )
        .await;
    }

    let mut sightings: Vec<CloudStreamSighting> = Vec::new();
    for key in metric_sighting_order {
        if let Some(accum) = metric_sightings.remove(&key) {
            sightings.push(CloudStreamSighting {
                account_id: accum.account_id,
                region: accum.region,
                namespaces: accum.namespaces,
                log_groups: Vec::new(),
                template_version: u32::try_from(stack.template_version).ok(),
                every_metric: Some(stack.every_metric),
            });
        }
    }
    for key in log_sighting_order {
        if let Some(accum) = log_sightings.remove(&key) {
            sightings.push(CloudStreamSighting {
                account_id: accum.account_id,
                region: accum.region,
                namespaces: Vec::new(),
                log_groups: accum.log_groups,
                template_version: None,
                every_metric: None,
            });
        }
    }
    state
        .key_store
        .note_cloud_stream_delivery(&conn.connection_id, sightings);

    firehose_response(StatusCode::OK, request_id, None)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PubSubEnvelope {
    pub(super) message: PubSubMessage,
    #[serde(default)]
    pub(super) subscription: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PubSubMessage {
    #[serde(default)]
    pub(super) data: String,
    #[serde(default, alias = "message_id")]
    pub(super) message_id: String,
    #[serde(default)]
    pub(super) attributes: HashMap<String, String>,
}

/// One Pub/Sub push (`GcpPubSubIngestService.ingest`): its sender, its rate and its project's
/// backlog are decided from its headers before a byte of its body is read, and the body is then
/// read no further than a push may be.
pub(super) async fn gcp_pubsub_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if state.shedding.is_ingestion_disabled() {
        return pubsub_no_content();
    }

    let (conn, service_name) = match authenticate_and_admit_pubsub_stream(&state, &headers).await {
        Ok(ok) => ok,
        Err(resp) => return resp,
    };

    // 9. Content-Encoding check (Pub/Sub pushes are never compressed).
    let encoding = header_str(&headers, "content-encoding")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !encoding.is_empty() && encoding != "identity" {
        return pubsub_answer(StatusCode::BAD_REQUEST, PUBSUB_UNSUPPORTED_ENCODING_MESSAGE);
    }

    // 10. Its body, as sent (`readCloudStreamBody`): at most 1 MiB, a declared length past it
    // refused before a byte is read, and a body that grows past it at the chunk that does.
    let body = match read_body_within(&headers, body, PUBSUB_MAX_WIRE_BYTES).await {
        Ok(body) => body,
        Err(BodyReadRefusal::TooLarge) => {
            state
                .key_store
                .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::TooLarge);
            return pubsub_answer(StatusCode::PAYLOAD_TOO_LARGE, PUBSUB_TOO_LARGE_MESSAGE);
        }
        // Node's answer to a push that failed: Pub/Sub pushes it again.
        Err(BodyReadRefusal::Broken) => {
            return pubsub_answer(StatusCode::INTERNAL_SERVER_ERROR, PUBSUB_NOT_TAKEN_MESSAGE);
        }
    };

    let envelope: PubSubEnvelope = match serde_json::from_slice(&body) {
        Ok(e) => e,
        Err(_) => {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::Malformed,
            );
            return pubsub_answer(StatusCode::BAD_REQUEST, "Malformed Pub/Sub push JSON.");
        }
    };
    if envelope.message.message_id.trim().is_empty() {
        state
            .key_store
            .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::Malformed);
        return pubsub_answer(StatusCode::BAD_REQUEST, "Pub/Sub messageId is required.");
    }

    let decoded_data = match BASE64_STD.decode(envelope.message.data.trim()) {
        Ok(d) => d,
        Err(_) => {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::Malformed,
            );
            return pubsub_answer(
                StatusCode::BAD_REQUEST,
                "Pub/Sub message.data is not valid base64.",
            );
        }
    };
    if decoded_data.len() > PUBSUB_MAX_DATA_BYTES {
        state
            .key_store
            .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::TooLarge);
        return pubsub_answer(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Pub/Sub message.data exceeds 512 KiB limit.",
        );
    }

    let dedup_key = format!("{}:{}", conn.connection_id, envelope.message.message_id);
    if state.claim_dedup(DedupNamespace::PubSub, &dedup_key).await == DedupClaimOutcome::Duplicate {
        return pubsub_no_content();
    }

    let now_ns = datetime_to_unix_nano(Utc::now());
    let (otlp_rec, gcp_project, gcp_region, gcp_log_id) = build_gcp_pubsub_log_record(
        &decoded_data,
        envelope.message.attributes,
        envelope.subscription,
        now_ns,
    );

    let req = wrap_scope_logs(
        "oneuptime-gcp-pubsub",
        (!service_name.is_empty()).then_some(service_name.as_str()),
        vec![otlp_rec],
    );
    if ingest_otlp_logs_raw(
        &state,
        &conn.project_id,
        &conn.connection_id,
        (!service_name.is_empty()).then_some(service_name.as_str()),
        &req,
        decoded_data.len() as u64,
    )
    .await
    .is_err()
    {
        state
            .release_dedup(DedupNamespace::PubSub, &dedup_key)
            .await;
        return pubsub_answer_with_retry_after(
            StatusCode::SERVICE_UNAVAILABLE,
            "Ingest buffer busy.",
            5,
        );
    }

    let sightings = if !gcp_project.is_empty() {
        vec![CloudStreamSighting {
            account_id: gcp_project,
            region: gcp_region,
            namespaces: Vec::new(),
            log_groups: if gcp_log_id.is_empty() {
                Vec::new()
            } else {
                vec![gcp_log_id]
            },
            template_version: None,
            every_metric: None,
        }]
    } else {
        Vec::new()
    };
    state
        .key_store
        .note_cloud_stream_delivery(&conn.connection_id, sightings);

    pubsub_no_content()
}

async fn authenticate_and_admit_pubsub_stream(
    state: &TelemetryState,
    headers: &HeaderMap,
) -> Result<(CloudStreamConnection, String), Response> {
    // 1. Key BEFORE token verification (matches Node's GcpPubSubIngestService):
    // read unverified `aud` from the Bearer JWT and check the stream key first,
    // so unknown/wrong keys never trigger RSA signature or JWKS fetches.
    let Some(token) = extract_bearer_token(headers) else {
        return Err(pubsub_answer(
            StatusCode::UNAUTHORIZED,
            PUBSUB_WRONG_KEY_MESSAGE,
        ));
    };
    let Some(audience) = state.gcp_oidc.peek_audience(&token) else {
        return Err(pubsub_answer(
            StatusCode::UNAUTHORIZED,
            PUBSUB_WRONG_KEY_MESSAGE,
        ));
    };
    let audience = audience.trim().to_string();
    if audience.is_empty() {
        return Err(pubsub_answer(
            StatusCode::UNAUTHORIZED,
            PUBSUB_WRONG_KEY_MESSAGE,
        ));
    }

    let conn = match state.key_store.lookup_cloud_stream("gcp", &audience).await {
        Ok(CloudStreamLookup::Found(conn)) => conn,
        Ok(CloudStreamLookup::WrongKeyForConnection(conn_id)) => {
            state
                .key_store
                .note_cloud_stream_refusal(&conn_id, CloudStreamRefusalReason::WrongKey);
            return Err(pubsub_answer(
                StatusCode::UNAUTHORIZED,
                PUBSUB_WRONG_KEY_MESSAGE,
            ));
        }
        Ok(CloudStreamLookup::NotFound) => {
            return Err(pubsub_answer(
                StatusCode::UNAUTHORIZED,
                PUBSUB_WRONG_KEY_MESSAGE,
            ));
        }
        Err(_) => {
            return Err(pubsub_answer(
                StatusCode::INTERNAL_SERVER_ERROR,
                PUBSUB_NOT_TAKEN_MESSAGE,
            ));
        }
    };

    // 2. Cryptographically verify the OIDC token against Google's signing keys.
    let claims = match state.gcp_oidc.verify_for_stream(&token).await {
        Ok(c) => c,
        Err(OidcVerifyError::Unavailable(_)) => {
            return Err(pubsub_answer_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                PUBSUB_OIDC_UNAVAILABLE_MESSAGE,
                10,
            ));
        }
        Err(OidcVerifyError::Invalid(_)) => {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::WrongToken,
            );
            return Err(pubsub_answer(
                StatusCode::UNAUTHORIZED,
                WRONG_STREAM_TOKEN_MESSAGE,
            ));
        }
    };
    if claims.audience.trim() != audience {
        state
            .key_store
            .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::WrongToken);
        return Err(pubsub_answer(
            StatusCode::UNAUTHORIZED,
            WRONG_STREAM_TOKEN_MESSAGE,
        ));
    }
    if let Some(ref expected_sa) = conn.expected_service_account {
        if !expected_sa.eq_ignore_ascii_case(claims.email.trim()) {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::WrongToken,
            );
            return Err(pubsub_answer(
                StatusCode::UNAUTHORIZED,
                WRONG_STREAM_TOKEN_MESSAGE,
            ));
        }
    }

    // 3. Connection enabled check.
    if !conn.enabled {
        state
            .key_store
            .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::TurnedOff);
        return Err(pubsub_answer(
            StatusCode::FORBIDDEN,
            STREAM_CONNECTION_OFF_MESSAGE,
        ));
    }

    // 4. Project plan check (`isTelemetryAllowed`).
    match state
        .key_store
        .is_project_telemetry_allowed(&conn.project_id)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::NotAllowed,
            );
            return Err(pubsub_answer(
                StatusCode::FORBIDDEN,
                STREAM_NOT_ALLOWED_MESSAGE,
            ));
        }
        Err(_) => {
            return Err(pubsub_answer(
                StatusCode::INTERNAL_SERVER_ERROR,
                PUBSUB_NOT_TAKEN_MESSAGE,
            ));
        }
    }

    // 5. Project admission: blocked (403) and pay-as-you-go billing (402).
    if let Err(err) = state.key_store.admit_project(&conn.project_id).await {
        match err {
            IngestionKeyError::ProjectBlocked(_) => {
                state.key_store.note_cloud_stream_refusal(
                    &conn.connection_id,
                    CloudStreamRefusalReason::NotAllowed,
                );
                return Err(pubsub_answer(
                    StatusCode::FORBIDDEN,
                    STREAM_PROJECT_BLOCKED_MESSAGE,
                ));
            }
            IngestionKeyError::PaymentRequired(msg) => {
                state.key_store.note_cloud_stream_refusal(
                    &conn.connection_id,
                    CloudStreamRefusalReason::NotAllowed,
                );
                return Err(pubsub_answer(StatusCode::PAYMENT_REQUIRED, &msg));
            }
            IngestionKeyError::Unavailable(_) => {
                return Err(pubsub_answer(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    PUBSUB_NOT_TAKEN_MESSAGE,
                ));
            }
        }
    }

    // 6. Ensure owning telemetry service exists (`ensureService`).
    let service_name = match state
        .key_store
        .ensure_cloud_stream_service(&conn.connection_id)
        .await
    {
        Ok(Some(name)) => name,
        Ok(None) | Err(_) => {
            return Err(pubsub_answer(
                StatusCode::INTERNAL_SERVER_ERROR,
                PUBSUB_NOT_TAKEN_MESSAGE,
            ));
        }
    };

    // 7. Per-connection rate limit (`CLOUD_STREAM_PUBSUB_REQUESTS_PER_MINUTE`).
    let limiter = state.key_store.rate_limiter();
    if let RpmDecision::RateLimited {
        retry_after_seconds,
        first_in_window,
    } = limiter
        .consume(&conn.connection_id, CLOUD_STREAM_PUBSUB_REQUESTS_PER_MINUTE)
        .await
    {
        if first_in_window {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::Throttled,
            );
        }
        return Err(pubsub_answer_with_retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            PUBSUB_THROTTLED_MESSAGE,
            retry_after_seconds,
        ));
    }

    // 8. Project / global queue shedding (`TelemetryIngestShedding`).
    if let Some((retry_after, message)) = state
        .shedding
        .check_shed_for(&conn.project_id, IngestSignal::Logs)
    {
        return Err(pubsub_answer_with_retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            &message,
            retry_after,
        ));
    }

    Ok((conn, service_name))
}

fn build_gcp_pubsub_log_record(
    decoded_data: &[u8],
    message_attributes: HashMap<String, String>,
    subscription: Option<String>,
    now_ns: u64,
) -> (OtlpLogRecord, String, String, String) {
    let mut attrs: Vec<KeyValue> = message_attributes
        .into_iter()
        .map(|(k, v)| kv_str(k, v))
        .collect();
    attrs.push(kv_str("cloud.provider", "gcp"));
    let sub_project = read_gcp_subscription_project(subscription.as_deref());
    if let Some(sub) = subscription {
        attrs.push(kv_str("gcp.pubsub.subscription", sub));
    }

    let mut gcp_project = sub_project;
    let mut gcp_region = String::new();
    let mut gcp_log_id = String::new();

    let otlp_rec = match serde_json::from_slice::<Value>(decoded_data) {
        Ok(Value::Object(obj)) => {
            let raw_sev = obj
                .get("severity")
                .and_then(Value::as_str)
                .unwrap_or("INFO");
            let sev_num = {
                let n = log_severity_number_from_text(raw_sev);
                if n > 0 {
                    n
                } else {
                    9
                }
            };
            if let Some(log_name) = obj.get("logName").and_then(Value::as_str) {
                attrs.push(kv_str("gcp.log_name", log_name));
                if let Some((_, id)) = log_name.rsplit_once("/logs/") {
                    gcp_log_id = id.to_string();
                }
            }
            if let Some(insert_id) = obj.get("insertId").and_then(Value::as_str) {
                attrs.push(kv_str("gcp.insert_id", insert_id));
            }
            if let Some(labels) = obj.get("labels").and_then(Value::as_object) {
                for (k, v) in labels {
                    attrs.push(kv_str(format!("gcp.label.{k}"), json_value_to_string(v)));
                }
            }
            if let Some(http_req) = obj.get("httpRequest").and_then(Value::as_object) {
                for (k, v) in http_req {
                    attrs.push(kv_str(format!("http.{k}"), json_value_to_string(v)));
                }
            }
            if let Some(resource) = obj.get("resource").and_then(Value::as_object) {
                if let Some(rtype) = resource.get("type").and_then(Value::as_str) {
                    attrs.push(kv_str("gcp.resource.type", rtype));
                }
                if let Some(labels) = resource.get("labels").and_then(Value::as_object) {
                    for (k, v) in labels {
                        attrs.push(kv_str(format!("gcp.resource.{k}"), json_value_to_string(v)));
                    }
                    if let Some(pid) = labels.get("project_id").and_then(Value::as_str) {
                        if !pid.trim().is_empty() {
                            gcp_project = pid.trim().to_string();
                        }
                    }
                    if let Some(loc) = labels
                        .get("location")
                        .or_else(|| labels.get("region"))
                        .or_else(|| labels.get("zone"))
                        .and_then(Value::as_str)
                    {
                        gcp_region = loc.trim().to_string();
                    }
                }
            }
            let trace_id = obj
                .get("trace")
                .and_then(Value::as_str)
                .and_then(|t| t.rsplit_once("/traces/").map(|(_, id)| id).or(Some(t)))
                .and_then(|s| crate::compatible_decoders::normalize_hex_id(s, 32))
                .unwrap_or_default();
            let span_id = obj
                .get("spanId")
                .and_then(Value::as_str)
                .and_then(|s| crate::compatible_decoders::normalize_hex_id(s, 16))
                .unwrap_or_default();
            let text_payload = obj
                .get("textPayload")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .or_else(|| obj.get("jsonPayload").map(ToString::to_string))
                .or_else(|| obj.get("protoPayload").map(ToString::to_string))
                .unwrap_or_else(|| Value::Object(obj.clone()).to_string());
            let time_ns = parse_flexible_timestamp_ns(
                obj.get("timestamp").or_else(|| obj.get("receiveTimestamp")),
                now_ns,
            );
            OtlpLogRecord {
                time_unix_nano: time_ns,
                observed_time_unix_nano: now_ns,
                severity_number: sev_num,
                severity_text: canonical_severity_text_for_number(sev_num).to_string(),
                body: Some(AnyValue::String(text_payload)),
                attributes: attrs,
                dropped_attributes_count: 0,
                flags: 0,
                trace_id,
                span_id,
                event_name: String::new(),
            }
        }
        _ => OtlpLogRecord {
            time_unix_nano: now_ns,
            observed_time_unix_nano: now_ns,
            severity_number: 9,
            severity_text: "Information".to_string(),
            body: Some(AnyValue::String(
                String::from_utf8_lossy(decoded_data).into_owned(),
            )),
            attributes: attrs,
            dropped_attributes_count: 0,
            flags: 0,
            trace_id: String::new(),
            span_id: String::new(),
            event_name: String::new(),
        },
    };
    (otlp_rec, gcp_project, gcp_region, gcp_log_id)
}

/// Summary of records processed by `AzureEventHubsProcessor`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AzureEventHubsBatchSummary {
    /// Count of normalized `LogItemV3` rows written.
    pub logs_written: usize,
    /// Count of normalized `MetricItemV3` rows written.
    pub metrics_written: usize,
}

/// Normalizes Azure Diagnostics and Azure Monitor metric/log JSON records from
/// Event Hubs into `LogItemV3` and `MetricItemV3` rows.
#[derive(Clone)]
pub struct AzureEventHubsProcessor {
    pub(super) buffer: Arc<dyn IngestBuffer>,
}

impl std::fmt::Debug for AzureEventHubsProcessor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AzureEventHubsProcessor")
            .field("buffered_bytes", &self.buffer.buffered_bytes())
            .finish()
    }
}

/// Error returned by [`AzureEventHubsProcessor::process_records_admitted`].
#[derive(Debug, thiserror::Error)]
pub enum AzureEventHubsIngestError {
    /// Project plan does not include telemetry.
    #[error("{STREAM_NOT_ALLOWED_MESSAGE}")]
    PlanNotAllowed,
    /// Project blocked, unpaid (PAYG), or admission store unavailable.
    #[error(transparent)]
    Admission(#[from] IngestionKeyError),
    /// Buffer / codec write failure.
    #[error(transparent)]
    Wire(#[from] WireCodecError),
}

impl AzureEventHubsProcessor {
    /// Creates an `AzureEventHubsProcessor` writing to `buffer`.
    pub fn new(buffer: Arc<dyn IngestBuffer>) -> Self {
        Self { buffer }
    }

    /// Checks project plan & admission (blocked/pay-as-you-go) before processing Event Hubs records.
    pub async fn process_records_admitted(
        &self,
        key_store: &dyn TelemetryKeyStore,
        project_id: &str,
        raw_events: &[&[u8]],
    ) -> Result<AzureEventHubsBatchSummary, AzureEventHubsIngestError> {
        if !key_store.is_project_telemetry_allowed(project_id).await? {
            return Err(AzureEventHubsIngestError::PlanNotAllowed);
        }
        key_store.admit_project(project_id).await?;
        Ok(self.process_records(project_id, raw_events).await?)
    }

    /// Processes a batch of raw Event Hubs event payloads for `project_id`, counted as one
    /// request taken in, as Node counted each delivery (`AzureEventHubsIngestService.deliver`).
    pub async fn process_records(
        &self,
        project_id: &str,
        raw_events: &[&[u8]],
    ) -> Result<AzureEventHubsBatchSummary, WireCodecError> {
        let started = Instant::now();
        let processed = self.process_records_uncounted(project_id, raw_events).await;
        telemetry_ingest::record_request(
            IngestRoute::new("logs", "azure-event-hubs"),
            if processed.is_ok() {
                "accepted"
            } else {
                "error"
            },
            started.elapsed().as_secs_f64() * 1000.0,
            raw_events.iter().map(|event| event.len() as u64).sum(),
        );
        processed
    }

    pub(super) async fn process_records_uncounted(
        &self,
        project_id: &str,
        raw_events: &[&[u8]],
    ) -> Result<AzureEventHubsBatchSummary, WireCodecError> {
        let now = Utc::now();
        let now_ns = datetime_to_unix_nano(now);
        let mut log_records = Vec::new();
        let mut metrics = Vec::new();

        for raw in raw_events {
            let Ok(parsed) = serde_json::from_slice::<Value>(raw) else {
                continue;
            };
            let items: Vec<Value> =
                if let Some(arr) = parsed.get("records").and_then(Value::as_array) {
                    arr.clone()
                } else if let Value::Array(arr) = parsed {
                    arr
                } else {
                    vec![parsed]
                };

            for item in items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let time_ns = parse_flexible_timestamp_ns(obj.get("time"), now_ns);
                let resource_id = obj
                    .get("resourceId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();

                if let Some(metric_name) = obj.get("metricName").and_then(Value::as_str) {
                    let val = obj
                        .get("average")
                        .or_else(|| obj.get("total"))
                        .or_else(|| obj.get("maximum"))
                        .or_else(|| obj.get("minimum"))
                        .or_else(|| obj.get("count"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    metrics.push(OtlpMetric {
                        name: metric_name.to_string(),
                        description: String::new(),
                        unit: String::new(),
                        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                            attributes: vec![
                                kv_str("cloud.provider", "azure"),
                                kv_str("cloud.resource_id", resource_id),
                            ],
                            start_time_unix_nano: 0,
                            time_unix_nano: time_ns,
                            value: Some(NumberValue::Double(val)),
                            exemplars: Vec::new(),
                            flags: 0,
                        }]),
                    });
                } else {
                    let raw_sev = obj.get("level").and_then(Value::as_str).unwrap_or("INFO");
                    let sev_num = {
                        let n = log_severity_number_from_text(raw_sev);
                        if n > 0 {
                            n
                        } else {
                            9
                        }
                    };
                    let body = obj
                        .get("resultDescription")
                        .or_else(|| obj.get("operationName"))
                        .or_else(|| obj.get("category"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| item.to_string());
                    let mut attrs = vec![
                        kv_str("cloud.provider", "azure"),
                        kv_str("cloud.resource_id", resource_id),
                    ];
                    if let Some(cat) = obj.get("category").and_then(Value::as_str) {
                        attrs.push(kv_str("azure.category", cat));
                    }
                    if let Some(op) = obj.get("operationName").and_then(Value::as_str) {
                        attrs.push(kv_str("azure.operation_name", op));
                    }
                    log_records.push(OtlpLogRecord {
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
                    });
                }
            }
        }

        let logs_req = wrap_scope_logs("oneuptime-azure-event-hubs", None, log_records);
        let log_rows = materialize_otlp_logs_to_json(project_id, &logs_req, None, None, now);
        let metrics_req = if metrics.is_empty() {
            OtlpMetricsRequest::default()
        } else {
            OtlpMetricsRequest {
                resource_metrics: vec![ResourceMetrics {
                    resource: Some(OtlpResource {
                        attributes: vec![kv_str("cloud.provider", "azure")],
                        dropped_attributes_count: 0,
                    }),
                    scope_metrics: vec![ScopeMetrics {
                        scope: Some(InstrumentationScope {
                            name: "oneuptime-azure-event-hubs".to_string(),
                            ..InstrumentationScope::default()
                        }),
                        metrics,
                        schema_url: String::new(),
                    }],
                    schema_url: String::new(),
                }],
            }
        };
        let metric_rows =
            materialize_otlp_metrics_to_json(project_id, &metrics_req, None, None, now, false);

        write_ch_rows(self.buffer.as_ref(), "LogItemV3", &log_rows).await?;
        write_ch_rows(self.buffer.as_ref(), "MetricItemV3", &metric_rows).await?;
        Ok(AzureEventHubsBatchSummary {
            logs_written: log_rows.len(),
            metrics_written: metric_rows.len(),
        })
    }
}

pub(super) async fn vercel_log_drain_ingest(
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
        TelemetryIngestSurface::VercelLogDrain,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Logs)?;

    if body.len() > LARGE_BODY_LIMIT {
        return Err(map_wire_codec_error(WireCodecError::TooLarge {
            max_bytes: LARGE_BODY_LIMIT,
        }));
    }

    // Collect candidate signing secrets as Node's `VercelLogDrainIngestService.getSecrets`
    // does: `VERCEL_MARKETPLACE_CLIENT_SECRET`, optional per-key `vercel_webhook_secret`,
    // the request's `x-oneuptime-token` / `x-oneuptime-ingestion-key`, and `policy.secret_key`.
    let mut secrets: Vec<&str> = Vec::new();
    for candidate in [
        state.vercel_marketplace_client_secret.as_deref(),
        policy.vercel_webhook_secret.as_deref(),
        header_str(&headers, "x-oneuptime-token"),
        header_str(&headers, "x-oneuptime-ingestion-key"),
        Some(policy.secret_key.as_str()),
    ] {
        if let Some(s) = candidate.map(str::trim).filter(|s| !s.is_empty()) {
            if !secrets.contains(&s) {
                secrets.push(s);
            }
        }
    }

    let sig = header_str(&headers, "x-vercel-signature").unwrap_or("");
    let raw_signed = !sig.is_empty()
        && secrets
            .iter()
            .any(|secret| verify_hmac_sha1_hex(secret.as_bytes(), &body, sig));

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;

    let decoded_signed = raw_signed
        || (!sig.is_empty()
            && secrets
                .iter()
                .any(|secret| verify_hmac_sha1_hex(secret.as_bytes(), &decoded, sig)));

    if !decoded_signed {
        // 403, not 401: Vercel shows the drain as errored, with this
        // message, rather than retrying a delivery never to be taken.
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "The x-vercel-signature header does not match this delivery. For a drain you set up yourself, set its signing secret to the OneUptime ingestion key you send in x-oneuptime-token.",
        ));
    }

    let text = String::from_utf8_lossy(&decoded);
    let trimmed = text.trim();
    let entries: Vec<Value> = if trimmed.starts_with('[') {
        serde_json::from_str::<Vec<Value>>(trimmed).map_err(|_| {
            json_refusal(
                StatusCode::BAD_REQUEST,
                "Malformed Vercel JSON array payload.",
            )
        })?
    } else {
        let mut out = Vec::new();
        for line in trimmed.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let v: Value = serde_json::from_str(line).map_err(|_| {
                json_refusal(
                    StatusCode::BAD_REQUEST,
                    "Malformed Vercel NDJSON log entry.",
                )
            })?;
            out.push(v);
        }
        out
    };

    let now_ns = datetime_to_unix_nano(Utc::now());
    let mut grouped: BTreeMap<String, Vec<OtlpLogRecord>> = BTreeMap::new();
    let total = entries.len();
    for entry in entries {
        let project_name = entry
            .get("projectName")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let (svc_from_rec, _, mut rec) = fluent_record_to_otlp_log(entry, now_ns);
        rec.attributes.push(kv_str("vercel.log_drain", "true"));
        let svc = if !project_name.is_empty() {
            project_name
        } else {
            svc_from_rec
        };
        grouped.entry(svc).or_default().push(rec);
    }

    let resource_logs: Vec<ResourceLogs> = grouped
        .into_iter()
        .map(|(svc, log_records)| ResourceLogs {
            resource: (!svc.is_empty()).then_some(OtlpResource {
                attributes: vec![kv_str("service.name", svc)],
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: Some(InstrumentationScope {
                    name: "oneuptime-vercel-log-drain".to_string(),
                    ..InstrumentationScope::default()
                }),
                log_records,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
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
            OverBudget::Refused(TelemetryIngestSurface::VercelLogDrain),
        )
        .await?;
    }

    Ok((StatusCode::OK, Json(json!({ "ingested": total }))).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{
        CloudStreamConnection, CloudStreamLookup, GcpOidcVerifier, InMemoryTelemetryKeyStore,
        IngestionKeyError, IoTDeviceCredential, OidcClaims, OidcVerifyError, TelemetryKeyPolicy,
        TelemetryKeyStore,
    };
    use async_trait::async_trait;
    use axum::http::header;
    use ou_security::ClusterKeyAuthorization;
    use ou_telemetry::auth::{InMemoryRpmLimiter, RpmRateLimiter};
    use parking_lot::Mutex;

    #[derive(Debug)]
    struct ScriptedOidc {
        peek: Option<String>,
        verify: Result<OidcClaims, OidcVerifyError>,
    }

    #[async_trait]
    impl GcpOidcVerifier for ScriptedOidc {
        async fn verify(&self, _token: &str) -> Result<OidcClaims, String> {
            match &self.verify {
                Ok(c) => Ok(c.clone()),
                Err(OidcVerifyError::Invalid(s)) | Err(OidcVerifyError::Unavailable(s)) => {
                    Err(s.clone())
                }
            }
        }
        fn peek_audience(&self, _token: &str) -> Option<String> {
            self.peek.clone()
        }
        async fn verify_for_stream(&self, _token: &str) -> Result<OidcClaims, OidcVerifyError> {
            match &self.verify {
                Ok(c) => Ok(c.clone()),
                Err(OidcVerifyError::Invalid(s)) => Err(OidcVerifyError::Invalid(s.clone())),
                Err(OidcVerifyError::Unavailable(s)) => {
                    Err(OidcVerifyError::Unavailable(s.clone()))
                }
            }
        }
    }

    #[derive(Debug)]
    struct ScriptedStreamKeyStore {
        inner: InMemoryTelemetryKeyStore,
        lookup: Mutex<Result<CloudStreamLookup, IngestionKeyError>>,
        allowed: Mutex<Result<bool, IngestionKeyError>>,
        admit: Mutex<Result<(), IngestionKeyError>>,
        service: Mutex<Result<Option<String>, IngestionKeyError>>,
        limiter: Arc<InMemoryRpmLimiter>,
    }

    impl ScriptedStreamKeyStore {
        fn new(conn: CloudStreamConnection) -> Self {
            Self {
                inner: InMemoryTelemetryKeyStore::new(),
                lookup: Mutex::new(Ok(CloudStreamLookup::Found(conn))),
                allowed: Mutex::new(Ok(true)),
                admit: Mutex::new(Ok(())),
                service: Mutex::new(Ok(Some("Cloud".to_string()))),
                limiter: Arc::new(InMemoryRpmLimiter::new()),
            }
        }
    }

    fn clone_key_err(err: &IngestionKeyError) -> IngestionKeyError {
        match err {
            IngestionKeyError::ProjectBlocked(s) => IngestionKeyError::ProjectBlocked(s.clone()),
            IngestionKeyError::PaymentRequired(s) => IngestionKeyError::PaymentRequired(s.clone()),
            IngestionKeyError::Unavailable(s) => IngestionKeyError::Unavailable(s.clone()),
        }
    }

    #[async_trait]
    impl TelemetryKeyStore for ScriptedStreamKeyStore {
        async fn find_key_by_secret(
            &self,
            secret: &str,
        ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
            self.inner.find_key_by_secret(secret).await
        }
        async fn find_key_by_id(
            &self,
            id: &str,
        ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
            self.inner.find_key_by_id(id).await
        }
        async fn current_key(
            &self,
            id: &str,
            secret_digest: &str,
        ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
            self.inner.current_key(id, secret_digest).await
        }
        async fn find_iot_device(
            &self,
            credential_id: &str,
        ) -> Result<Option<IoTDeviceCredential>, IngestionKeyError> {
            self.inner.find_iot_device(credential_id).await
        }
        async fn find_cloud_stream(
            &self,
            provider: &str,
            access_key: &str,
        ) -> Result<Option<CloudStreamConnection>, IngestionKeyError> {
            self.inner.find_cloud_stream(provider, access_key).await
        }
        async fn lookup_cloud_stream(
            &self,
            _provider: &str,
            _access_key: &str,
        ) -> Result<CloudStreamLookup, IngestionKeyError> {
            match &*self.lookup.lock() {
                Ok(CloudStreamLookup::Found(c)) => Ok(CloudStreamLookup::Found(c.clone())),
                Ok(CloudStreamLookup::WrongKeyForConnection(id)) => {
                    Ok(CloudStreamLookup::WrongKeyForConnection(id.clone()))
                }
                Ok(CloudStreamLookup::NotFound) => Ok(CloudStreamLookup::NotFound),
                Err(e) => Err(clone_key_err(e)),
            }
        }
        async fn is_project_telemetry_allowed(
            &self,
            _project_id: &str,
        ) -> Result<bool, IngestionKeyError> {
            match &*self.allowed.lock() {
                Ok(v) => Ok(*v),
                Err(e) => Err(clone_key_err(e)),
            }
        }
        async fn ensure_cloud_stream_service(
            &self,
            _connection_id: &str,
        ) -> Result<Option<String>, IngestionKeyError> {
            match &*self.service.lock() {
                Ok(v) => Ok(v.clone()),
                Err(e) => Err(clone_key_err(e)),
            }
        }
        async fn admit_project(&self, _project_id: &str) -> Result<(), IngestionKeyError> {
            match &*self.admit.lock() {
                Ok(()) => Ok(()),
                Err(e) => Err(clone_key_err(e)),
            }
        }
        async fn mark_key_used(&self, key_id: &str) {
            self.inner.mark_key_used(key_id).await;
        }
        async fn mark_device_connected(&self, credential_id: &str) {
            self.inner.mark_device_connected(credential_id).await;
        }
        fn verify_cluster_key(&self, presented: &str) -> bool {
            self.inner.verify_cluster_key(presented)
        }
        fn cluster_key_authorization(&self) -> Arc<ClusterKeyAuthorization> {
            self.inner.cluster_key_authorization()
        }
        fn rate_limiter(&self) -> Arc<dyn RpmRateLimiter> {
            self.limiter.clone()
        }
    }

    fn sample_conn(enabled: bool, expected_sa: Option<&str>) -> CloudStreamConnection {
        CloudStreamConnection {
            connection_id: "conn-1".to_string(),
            project_id: "proj-1".to_string(),
            provider: "gcp".to_string(),
            access_key_sha256: "aud-1".to_string(),
            expected_service_account: expected_sa.map(ToString::to_string),
            enabled,
        }
    }

    fn bearer_headers() -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            header::AUTHORIZATION,
            axum::http::HeaderValue::from_static("Bearer tok"),
        );
        h
    }

    #[tokio::test]
    async fn gcp_pubsub_and_firehose_auth_cover_all_refusal_branches() {
        let (base_state, _, _, _, _) = TelemetryState::in_memory();
        let headers = bearer_headers();

        // Missing bearer token -> 401
        let err = authenticate_and_admit_pubsub_stream(&base_state, &HeaderMap::new()).await;
        assert_eq!(
            err.err().map(|r| r.status()),
            Some(StatusCode::UNAUTHORIZED)
        );

        // Empty audience -> 401
        let mut st = base_state.clone();
        st.gcp_oidc = Arc::new(ScriptedOidc {
            peek: Some("   ".to_string()),
            verify: Err(OidcVerifyError::Invalid("bad".to_string())),
        });
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::UNAUTHORIZED)
        );

        let ks = Arc::new(ScriptedStreamKeyStore::new(sample_conn(
            true,
            Some("sa@proj.iam.gserviceaccount.com"),
        )));
        st.key_store = ks.clone();
        st.gcp_oidc = Arc::new(ScriptedOidc {
            peek: Some("aud-1".to_string()),
            verify: Ok(OidcClaims {
                email: "sa@proj.iam.gserviceaccount.com".to_string(),
                audience: "aud-1".to_string(),
            }),
        });

        // Lookup WrongKeyForConnection / NotFound / Err
        *ks.lookup.lock() = Ok(CloudStreamLookup::WrongKeyForConnection(
            "conn-1".to_string(),
        ));
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::UNAUTHORIZED)
        );
        *ks.lookup.lock() = Ok(CloudStreamLookup::NotFound);
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::UNAUTHORIZED)
        );
        *ks.lookup.lock() = Err(IngestionKeyError::Unavailable("db".to_string()));
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );
        *ks.lookup.lock() = Ok(CloudStreamLookup::Found(sample_conn(
            true,
            Some("sa@proj.iam.gserviceaccount.com"),
        )));

        // OIDC verify Unavailable (503) & Invalid (401)
        st.gcp_oidc = Arc::new(ScriptedOidc {
            peek: Some("aud-1".to_string()),
            verify: Err(OidcVerifyError::Unavailable("jwks".to_string())),
        });
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::SERVICE_UNAVAILABLE)
        );
        st.gcp_oidc = Arc::new(ScriptedOidc {
            peek: Some("aud-1".to_string()),
            verify: Err(OidcVerifyError::Invalid("sig".to_string())),
        });
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::UNAUTHORIZED)
        );

        // Audience mismatch & SA mismatch
        st.gcp_oidc = Arc::new(ScriptedOidc {
            peek: Some("aud-1".to_string()),
            verify: Ok(OidcClaims {
                email: "sa@proj.iam.gserviceaccount.com".to_string(),
                audience: "other-aud".to_string(),
            }),
        });
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::UNAUTHORIZED)
        );
        st.gcp_oidc = Arc::new(ScriptedOidc {
            peek: Some("aud-1".to_string()),
            verify: Ok(OidcClaims {
                email: "wrong@proj.iam.gserviceaccount.com".to_string(),
                audience: "aud-1".to_string(),
            }),
        });
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::UNAUTHORIZED)
        );

        // Restore matching OIDC claims; test disabled connection
        st.gcp_oidc = Arc::new(ScriptedOidc {
            peek: Some("aud-1".to_string()),
            verify: Ok(OidcClaims {
                email: "sa@proj.iam.gserviceaccount.com".to_string(),
                audience: "aud-1".to_string(),
            }),
        });
        *ks.lookup.lock() = Ok(CloudStreamLookup::Found(sample_conn(false, None)));
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::FORBIDDEN)
        );
        *ks.lookup.lock() = Ok(CloudStreamLookup::Found(sample_conn(true, None)));

        // Plan not allowed & error
        *ks.allowed.lock() = Ok(false);
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::FORBIDDEN)
        );
        *ks.allowed.lock() = Err(IngestionKeyError::Unavailable("db".to_string()));
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );
        *ks.allowed.lock() = Ok(true);

        // Project admission: Blocked (403), PaymentRequired (402), Unavailable (500)
        *ks.admit.lock() = Err(IngestionKeyError::ProjectBlocked("blocked".to_string()));
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::FORBIDDEN)
        );
        *ks.admit.lock() = Err(IngestionKeyError::PaymentRequired("pay".to_string()));
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::PAYMENT_REQUIRED)
        );
        *ks.admit.lock() = Err(IngestionKeyError::Unavailable("db".to_string()));
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );
        *ks.admit.lock() = Ok(());

        // ensure_cloud_stream_service returns None -> 500
        *ks.service.lock() = Ok(None);
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );
        *ks.service.lock() = Ok(Some("Cloud".to_string()));

        // Shedding -> 429
        st.shedding.set_shed(IngestSignal::Logs, Some(30));
        assert_eq!(
            authenticate_and_admit_pubsub_stream(&st, &headers)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::TOO_MANY_REQUESTS)
        );
        st.shedding.set_shed(IngestSignal::Logs, None);

        // Success!
        let ok = authenticate_and_admit_pubsub_stream(&st, &headers).await;
        assert!(ok.is_ok());

        // Firehose refusal branches (plan error, unavailable, ensure_service None, malformed gzip)
        let mut fh_headers = HeaderMap::new();
        fh_headers.insert(
            "x-amz-firehose-access-key",
            axum::http::HeaderValue::from_static("aud-1"),
        );
        *ks.allowed.lock() = Err(IngestionKeyError::Unavailable("db".to_string()));
        assert_eq!(
            authorize_firehose_delivery(&st, &fh_headers, "req-1", false)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );
        *ks.allowed.lock() = Ok(true);
        *ks.admit.lock() = Err(IngestionKeyError::Unavailable("db".to_string()));
        assert_eq!(
            authorize_firehose_delivery(&st, &fh_headers, "req-1", true)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );
        *ks.admit.lock() = Ok(());
        *ks.service.lock() = Ok(None);
        assert_eq!(
            authorize_firehose_delivery(&st, &fh_headers, "req-1", false)
                .await
                .err()
                .map(|r| r.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );
        *ks.service.lock() = Ok(Some("Cloud".to_string()));

        // Firehose decode_firehose_envelope malformed encoding & invalid JSON
        let conn = sample_conn(true, None);
        let mut bad_enc = HeaderMap::new();
        bad_enc.insert(
            header::CONTENT_ENCODING,
            axum::http::HeaderValue::from_static("gzip"),
        );
        let bad =
            decode_firehose_envelope(&st, &conn, &bad_enc, Body::from("not-gzip"), "r1").await;
        assert_eq!(bad.err().map(|r| r.status()), Some(StatusCode::BAD_REQUEST));
    }
}
