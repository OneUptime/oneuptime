//! Cloud log streams (AWS Firehose, GCP Pub/Sub, Azure Event Hubs, Vercel).

use super::*;
use crate::auth::CloudStreamConnection;
use crate::cloud_logging::{read_message, PushedMessage};
use crate::cloudwatch_logs::{log_of_line, read_document, to_otlp, GroupedLogs};
use crate::wire::{note_project, text_of_bytes};
use ou_security::log_parsers::cloud_audit_resources::is_aws_region;
use ou_telemetry::aws_stream_stack::AwsStreamStack;
use ou_telemetry::unpacked::{Unpacked, UnpackedTooLarge};
use serde::de::IgnoredAny;

// ============================================================================
// 4. Cloud Streams (AWS Firehose, GCP Pub/Sub, Azure Event Hubs, Vercel)
// ============================================================================

/// What a delivery's body holds. Its time is not read: the records have their own.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FirehoseEnvelope {
    #[serde(default)]
    pub(super) request_id: Value,
    pub(super) records: Vec<FirehoseRecord>,
}

#[derive(Debug, Deserialize)]
pub(super) struct FirehoseRecord {
    #[serde(default)]
    pub(super) data: Option<String>,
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
/// The refusal of a delivery that another request is storing: once that one is done, the
/// delivery is answered as taken, or stored.
const FIREHOSE_BEING_STORED_MESSAGE: &str =
    "OneUptime is storing this delivery just now. Firehose sends it again.";
/// The same of a push.
const PUBSUB_BEING_STORED_MESSAGE: &str =
    "OneUptime is storing this push just now. Pub/Sub pushes it again.";
/// When one of these two is worth sending again.
const BEING_STORED_RETRY_AFTER_SECONDS: u64 = 5;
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
/// Node's refusal of a delivery packed in a way Firehose does not
/// (`STREAM_UNSUPPORTED_ENCODING_MESSAGE`).
const FIREHOSE_ENCODING_MESSAGE: &str =
    "Firehose compresses with GZIP or not at all: set the stream's content encoding to GZIP.";
/// The refusal of a delivery that does not unpack.
const FIREHOSE_NOT_UNPACKED_MESSAGE: &str = "The delivery says it is compressed, but it cannot be unpacked. Set the stream's content encoding to GZIP.";
/// Node's refusal of a body that Firehose did not write (`readFirehoseEnvelope`).
const FIREHOSE_NOT_JSON_MESSAGE: &str = "The request body is not JSON. Send this endpoint deliveries of an Amazon Data Firehose HTTP endpoint destination only.";
/// Node's refusal of JSON that is no delivery.
const FIREHOSE_NO_RECORDS_MESSAGE: &str =
    "The request body is not a Firehose delivery: it has no records.";
/// Node's refusal of a delivery with something else among its records.
const FIREHOSE_NOT_A_RECORD_MESSAGE: &str =
    "Each record must be an object with its data as base64 text.";
/// Node's refusal of a push larger than Pub/Sub may send (`PUBSUB_TOO_LARGE_MESSAGE`).
pub const PUBSUB_TOO_LARGE_MESSAGE: &str =
    "A push is at most 1 MiB: a Cloud Logging entry is far smaller.";

/// Has caches and proxies leave an answer as it is: one that Firehose or Pub/Sub cannot read is a
/// failed delivery to them, which they send again.
fn as_it_is(mut answer: Response) -> Response {
    answer.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-transform"),
    );
    answer
}

/// A Pub/Sub push answer, in Node's exact envelope (`sendPubSubResponse`):
/// `Cache-Control: no-store, no-transform` and `{ "error": ... }`.
pub(super) fn pubsub_answer(status: StatusCode, error: &str) -> Response {
    as_it_is((status, Json(json!({ "error": error }))).into_response())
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
    as_it_is(StatusCode::NO_CONTENT.into_response())
}

/// An answer to Firehose, in its own shape (`sendFirehoseResponse`). A refusal's words are what
/// somebody reads in the stream's error log and beside the batch in its backup bucket.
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
    as_it_is((status, Json(body)).into_response())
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

/// The Region of the Firehose stream with this ARN, "" when it names none:
/// `arn:aws:firehose:<region>:<account>:deliverystream/<name>`.
fn region_of_source_arn(arn: &str) -> String {
    let parts: Vec<&str> = arn.trim().split(':').collect();
    match parts.as_slice() {
        ["arn", _, "firehose", region, _, _, ..] if is_aws_region(region) => region.to_lowercase(),
        _ => String::new(),
    }
}

fn read_gcp_subscription_project(subscription: &str) -> String {
    let mut parts = subscription.split('/');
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
    /// Those of each resource, met again or not.
    namespaces: Vec<String>,
    newest_ms: Option<i64>,
}

struct DecodedFirehoseBatch {
    total_decoded: usize,
    /// How many of the records hold nothing that is read, and are left out.
    unreadable: usize,
    raw_metric_resources: Vec<ResourceMetrics>,
    logs: GroupedLogs,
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
    note_project(&conn.project_id);

    let delivery = read_firehose_delivery(&state, &conn, &headers, body, &hdr_request_id).await;
    let UnpackedDelivery {
        request_id,
        records,
        unreadable,
    } = match delivery {
        Ok(delivery) => delivery,
        Err(resp) => return resp,
    };

    // The body only says it once more.
    let request_id = if hdr_request_id.is_empty() {
        request_id
    } else {
        hdr_request_id
    };

    let mut held = None;
    if !request_id.is_empty() {
        let key = format!("{}:{request_id}", conn.connection_id);
        match state.deliveries.claim(DedupNamespace::Firehose, &key).await {
            DeliveryClaim::New(delivery) => held = Some(delivery),
            DeliveryClaim::Stored => {
                return firehose_response(StatusCode::OK, &request_id, None);
            }
            DeliveryClaim::BeingStored => {
                return firehose_response_with_retry_after(
                    StatusCode::SERVICE_UNAVAILABLE,
                    &request_id,
                    FIREHOSE_BEING_STORED_MESSAGE,
                    BEING_STORED_RETRY_AFTER_SECONDS,
                );
            }
        }
    }

    let stack = read_aws_stream_stack(header_str(&headers, "x-amz-firehose-common-attributes"));
    let region = header_str(&headers, "x-amz-firehose-source-arn")
        .map(region_of_source_arn)
        .unwrap_or_default();

    let delivery = FirehoseDeliveryContext {
        state: &state,
        conn: &conn,
        service_name: &service_name,
        request_id: &request_id,
        region: &region,
    };
    let answer = store_firehose_records(&delivery, records, unreadable, is_metrics, stack).await;
    if let Some(held) = held {
        held.end(answer.status().is_success()).await;
    }
    answer
}

/// Stores what the records of a delivery hold: the answer says whether they are stored.
async fn store_firehose_records(
    delivery: &FirehoseDeliveryContext<'_>,
    records: Vec<Vec<u8>>,
    unreadable: usize,
    is_metrics: bool,
    stack: AwsStreamStack,
) -> Response {
    let now = Utc::now();
    let now_ns = datetime_to_unix_nano(now);
    let sent = records.len() + unreadable;
    let batch = match decode_firehose_records(delivery, records, is_metrics, now_ns) {
        Ok(batch) => batch,
        Err(resp) => return resp,
    };
    let unreadable = unreadable + batch.unreadable;
    if unreadable > 0 {
        tracing::warn!(
            connection = delivery.conn.connection_id,
            request = delivery.request_id,
            unreadable,
            records = sent,
            "a delivery of an AWS stream held records that cannot be read: they were left out"
        );
    }
    ingest_and_note_firehose_batch(delivery, stack, now, batch).await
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

/// A delivery as it is read.
struct UnpackedDelivery {
    /// Its id as its body says it, "" when that says none.
    request_id: String,
    /// The bytes of its records.
    records: Vec<Vec<u8>>,
    /// How many more it has, which cannot be unpacked.
    unreadable: usize,
}

/// Why a delivery is not read: the status it is answered with, what its connection is noted to
/// have done, and the words for both.
struct UnreadableDelivery(StatusCode, CloudStreamRefusalReason, String);

impl UnreadableDelivery {
    fn too_large(message: &str) -> Self {
        let reason = CloudStreamRefusalReason::TooLarge;
        Self(StatusCode::PAYLOAD_TOO_LARGE, reason, message.to_string())
    }

    fn malformed(message: impl Into<String>) -> Self {
        let reason = CloudStreamRefusalReason::Malformed;
        Self(StatusCode::BAD_REQUEST, reason, message.into())
    }
}

/// The bytes of a record, unpacked; `None` for one that cannot be. Fails for one that unpacks to
/// more than a record may.
fn bytes_of_record(data: &str) -> Result<Option<Vec<u8>>, WireCodecError> {
    let Ok(sent) = BASE64_STD.decode(data.trim()) else {
        return Ok(None);
    };
    if is_gzip_magic(&sent) {
        return match gunzip_bounded(&sent, FIREHOSE_MAX_RECORD_BYTES) {
            Err(error @ WireCodecError::TooLarge { .. }) => Err(error),
            read => Ok(read.ok()),
        };
    }
    if sent.len() > FIREHOSE_MAX_RECORD_BYTES {
        let max_bytes = FIREHOSE_MAX_RECORD_BYTES;
        return Err(WireCodecError::TooLarge { max_bytes });
    }
    Ok(Some(sent))
}

/// What a delivery's body holds, or what is wrong with it (`readFirehoseEnvelope`): whoever reads
/// Firehose's error log is told when the endpoint is not the one for what they send.
fn read_envelope(json: &[u8]) -> Result<FirehoseEnvelope, UnreadableDelivery> {
    #[derive(Deserialize)]
    struct Records {
        #[serde(rename = "records")]
        _records: Vec<IgnoredAny>,
    }
    js_json::from_slice(json).map_err(|_| {
        let message = if js_json::from_slice::<IgnoredAny>(json).is_err() {
            FIREHOSE_NOT_JSON_MESSAGE
        } else if js_json::from_slice::<Records>(json).is_err() {
            FIREHOSE_NO_RECORDS_MESSAGE
        } else {
            FIREHOSE_NOT_A_RECORD_MESSAGE
        };
        UnreadableDelivery::malformed(message)
    })
}

/// Unpacks a delivery and its records, and says to how many bytes. A broken record is counted and
/// left out: refused, Firehose would send the same one again, and the good ones with it, until it
/// gives up on all of them. A delivery that is too large is refused whole.
fn unpack_firehose_delivery(
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(UnpackedDelivery, usize), UnreadableDelivery> {
    let (max_wire, max_decoded) = (FIREHOSE_MAX_WIRE_BYTES, FIREHOSE_MAX_DECODED_BYTES);
    let json =
        decode_http_body(headers, body, max_wire, max_decoded, false).map_err(|err| match err {
            WireCodecError::TooLarge { .. } => {
                UnreadableDelivery::too_large(FIREHOSE_TOO_LARGE_MESSAGE)
            }
            WireCodecError::UnsupportedEncoding(_) => {
                UnreadableDelivery::malformed(FIREHOSE_ENCODING_MESSAGE)
            }
            _ => UnreadableDelivery::malformed(FIREHOSE_NOT_UNPACKED_MESSAGE),
        })?;
    let envelope = read_envelope(&json)?;
    let mut records = Vec::with_capacity(envelope.records.len());
    let (mut unpacked_bytes, mut unreadable) = (0, 0);
    for record in envelope.records {
        let bytes = bytes_of_record(record.data.as_deref().unwrap_or("")).map_err(|_| {
            UnreadableDelivery::too_large("Firehose record exceeds 8 MiB decoded limit.")
        })?;
        let Some(bytes) = bytes else {
            unreadable += 1;
            continue;
        };
        unpacked_bytes += bytes.len();
        if unpacked_bytes > max_decoded {
            let message = "Firehose batch exceeds 32 MiB total decoded limit.";
            return Err(UnreadableDelivery::too_large(message));
        }
        records.push(bytes);
    }
    let request_id = envelope.request_id.as_str().unwrap_or_default();
    let delivery = UnpackedDelivery {
        request_id: request_id.trim().to_string(),
        records,
        unreadable,
    };
    Ok((delivery, unpacked_bytes))
}

async fn read_firehose_delivery(
    state: &TelemetryState,
    conn: &CloudStreamConnection,
    headers: &HeaderMap,
    body: Body,
    hdr_request_id: &str,
) -> Result<UnpackedDelivery, Response> {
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
    let unpacking = async { unpack_firehose_delivery(headers, &body) };
    match unpack_in_room(unpacking).await {
        Ok(Ok(delivery)) => Ok(delivery),
        Ok(Err(UnreadableDelivery(status, reason, message))) => {
            state
                .key_store
                .note_cloud_stream_refusal(&conn.connection_id, reason);
            Err(firehose_response(status, hdr_request_id, Some(&message)))
        }
        Err(no_room) => Err(firehose_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            hdr_request_id,
            Some(&no_room.to_string()),
        )),
    }
}

/// Notes that a stream sent more at once than is accepted. One that there was only no room for
/// just now did nothing wrong.
fn note_too_large(state: &TelemetryState, conn: &CloudStreamConnection, refusal: UnpackedTooLarge) {
    if matches!(refusal, UnpackedTooLarge::Always { .. }) {
        state
            .key_store
            .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::TooLarge);
    }
}

struct FirehoseDeliveryContext<'a> {
    state: &'a TelemetryState,
    conn: &'a CloudStreamConnection,
    service_name: &'a str,
    request_id: &'a str,
    /// The Region of the stream that sent it, "" when it does not say one.
    region: &'a str,
}

impl FirehoseDeliveryContext<'_> {
    /// Refuses the delivery for what its records come to.
    fn too_large(&self, refusal: UnpackedTooLarge) -> Response {
        note_too_large(self.state, self.conn, refusal);
        firehose_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            self.request_id,
            Some(&refusal.to_string()),
        )
    }
}

/// Reads the records of a delivery for what they are. One that is nothing AWS sends is counted and
/// left out.
fn decode_firehose_records(
    ctx: &FirehoseDeliveryContext<'_>,
    records: Vec<Vec<u8>>,
    is_metrics: bool,
    now_ns: u64,
) -> Result<DecodedFirehoseBatch, Response> {
    let FirehoseDeliveryContext {
        conn, service_name, ..
    } = *ctx;
    let total_decoded = records.iter().map(Vec::len).sum();
    let mut unreadable: usize = 0;
    let mut raw_metric_resources: Vec<ResourceMetrics> = Vec::new();
    let mut logs = GroupedLogs::new();
    let mut unpacked = Unpacked::default();
    let mut frames = Unpacked::decoded();

    for rec_bytes in records {
        if rec_bytes.is_empty() {
            continue;
        }

        // 1. Try CloudWatch Logs documents (`DATA_MESSAGE` / `CONTROL_MESSAGE`, concatenated or
        //    newline-delimited JSON), then JSON-format CloudWatch Metric Streams updates.
        let text = text_of_bytes(&rec_bytes);
        let mut recognized = false;
        if let Some(text) = &text {
            let trimmed_start = text.trim_start();
            if trimmed_start.starts_with('{') {
                let documents = match read_concatenated_json(text) {
                    Ok(documents) => documents,
                    Err(err) => return Err(ctx.too_large(err)),
                };
                for document in documents {
                    let read = read_document(&document, now_ns, &mut logs, &mut unpacked);
                    recognized |= match read {
                        Ok(is_cloudwatchs) => is_cloudwatchs,
                        Err(err) => return Err(ctx.too_large(err)),
                    };
                }
            }
            if !recognized {
                let json_resources = match decode_json_metric_record(text, &mut unpacked) {
                    Ok(resources) => resources,
                    Err(err) => return Err(ctx.too_large(err)),
                };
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
            let otlp_resources = match decode_delimited_otlp_metrics(&rec_bytes, &mut frames) {
                Ok(resources) => resources,
                Err(err) => return Err(ctx.too_large(err)),
            };
            if let Some(otlp_resources) = otlp_resources {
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
        if !recognized {
            match &text {
                Some(text) if !is_metrics => {
                    let lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
                    if let Err(err) = unpacked.records(lines.clone().count(), 0) {
                        return Err(ctx.too_large(err));
                    }
                    let of_no_group = logs.entry(Default::default()).or_default();
                    of_no_group.extend(lines.map(|line| log_of_line(line, now_ns)));
                }
                _ => unreadable += 1,
            }
        }
    }

    Ok(DecodedFirehoseBatch {
        total_decoded,
        unreadable,
        raw_metric_resources,
        logs,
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
        region,
    } = *ctx;
    let DecodedFirehoseBatch {
        total_decoded,
        raw_metric_resources,
        logs,
        ..
    } = batch;
    let mut log_groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for ((account, group), events) in &logs {
        if !account.is_empty() && !events.is_empty() {
            let groups = log_groups.entry(account.clone()).or_default();
            groups.push(group.clone());
        }
    }
    let logs = to_otlp(logs, service_name, &conn.connection_id, region);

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
            entry.namespaces.extend(facts.namespaces);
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
            total_decoded as u64,
        )
        .await
        {
            return firehose_response(
                StatusCode::SERVICE_UNAVAILABLE,
                request_id,
                Some(&err.to_string()),
            );
        }
    }
    if !logs.resource_logs.is_empty() {
        if let Err(err) = ingest_otlp_logs_raw(
            state,
            &conn.project_id,
            &conn.connection_id,
            (!service_name.is_empty()).then_some(service_name),
            &logs,
            total_decoded as u64,
        )
        .await
        {
            return firehose_response(
                StatusCode::SERVICE_UNAVAILABLE,
                request_id,
                Some(&err.to_string()),
            );
        }
    }

    // Record per-minute health/headline readings and source freshness (non-fatal).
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
        state.stream_readings.as_ref(),
        &conn.connection_id,
        &shaped.reading_minutes,
        &sources,
    )
    .await;

    let mut sightings: Vec<CloudStreamSighting> = Vec::new();
    for key in metric_sighting_order {
        if let Some(accum) = metric_sightings.remove(&key) {
            sightings.push(CloudStreamSighting {
                account_id: accum.account_id,
                region: accum.region,
                namespaces: ou_config::each_once(accum.namespaces),
                log_groups: Vec::new(),
                template_version: u32::try_from(stack.template_version).ok(),
                every_metric: Some(stack.every_metric),
            });
        }
    }
    sightings.extend(log_groups.into_iter().map(|(account_id, mut log_groups)| {
        log_groups.retain(|group| !group.is_empty());
        CloudStreamSighting {
            account_id,
            region: region.to_string(),
            namespaces: Vec::new(),
            log_groups,
            template_version: None,
            every_metric: None,
        }
    }));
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
    /// Google sends it under both names.
    #[serde(default)]
    pub(super) message_id: Option<String>,
    #[serde(default, rename = "message_id")]
    pub(super) message_id_again: Option<String>,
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
    note_project(&conn.project_id);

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

    if let Err(no_room) = wait_for_room(body.len()).await {
        return pubsub_answer(StatusCode::PAYLOAD_TOO_LARGE, &no_room.to_string());
    }
    let envelope: PubSubEnvelope = match js_json::from_slice(&body) {
        Ok(e) => e,
        Err(_) => {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::Malformed,
            );
            return pubsub_answer(StatusCode::BAD_REQUEST, "Malformed Pub/Sub push JSON.");
        }
    };
    let PubSubEnvelope {
        message,
        subscription,
    } = envelope;
    let message_id = message.message_id.or(message.message_id_again);
    let message_id = message_id.unwrap_or_default();
    if message_id.trim().is_empty() {
        state
            .key_store
            .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::Malformed);
        return pubsub_answer(StatusCode::BAD_REQUEST, "Pub/Sub messageId is required.");
    }

    let decoded_data = match BASE64_STD.decode(message.data.trim()) {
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

    let key = format!("{}:{message_id}", conn.connection_id);
    let held = match state.deliveries.claim(DedupNamespace::PubSub, &key).await {
        DeliveryClaim::New(delivery) => delivery,
        DeliveryClaim::Stored => return pubsub_no_content(),
        DeliveryClaim::BeingStored => {
            return pubsub_answer_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                PUBSUB_BEING_STORED_MESSAGE,
                BEING_STORED_RETRY_AFTER_SECONDS,
            );
        }
    };
    let text = String::from_utf8_lossy(&decoded_data);
    let pushed = PushedMessage {
        text: &text,
        attributes: message.attributes,
        subscription: subscription.as_deref().unwrap_or(""),
    };
    let size = decoded_data.len() as u64;
    let answer = store_push(&state, &conn, &service_name, pushed, size).await;
    held.end(answer.status().is_success()).await;
    answer
}

/// Stores the `size` bytes of one push: the answer says whether they are stored.
async fn store_push(
    state: &TelemetryState,
    conn: &CloudStreamConnection,
    service_name: &str,
    pushed: PushedMessage<'_>,
    size: u64,
) -> Response {
    let subscription = pushed.subscription;
    let now_ns = datetime_to_unix_nano(Utc::now());
    let read = read_message(pushed, service_name, &conn.connection_id, now_ns);
    let (logs, mut origin) = match read {
        Ok(read) => read,
        Err(err) => {
            note_too_large(state, conn, err);
            return pubsub_answer(StatusCode::PAYLOAD_TOO_LARGE, &err.to_string());
        }
    };
    if origin.project.is_empty() {
        origin.project = read_gcp_subscription_project(subscription);
    }
    if ingest_otlp_logs_raw(
        state,
        &conn.project_id,
        &conn.connection_id,
        (!service_name.is_empty()).then_some(service_name),
        &logs,
        size,
    )
    .await
    .is_err()
    {
        return pubsub_answer_with_retry_after(
            StatusCode::SERVICE_UNAVAILABLE,
            "Ingest buffer busy.",
            5,
        );
    }

    let sightings = if origin.project.is_empty() {
        Vec::new()
    } else {
        vec![CloudStreamSighting {
            account_id: origin.project,
            region: origin.region,
            namespaces: Vec::new(),
            log_groups: Vec::from_iter(Some(origin.log_id).filter(|id| !id.is_empty())),
            template_version: None,
            every_metric: None,
        }]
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
            let Ok(parsed) = js_json::from_slice::<Value>(raw) else {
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
            materialize_otlp_metrics_to_json(project_id, &metrics_req, None, None, now);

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

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;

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

    let records = vercel_records(&decoded)
        .map_err(|refusal| json_refusal(refusal.status(), refusal.to_string()))?;
    // A delivery may hold nothing: Vercel only wants to hear that it arrived.
    if !records.is_empty() {
        ingest_otlp_logs(
            &state,
            &policy,
            &headers,
            &vercel_logs(&records, Utc::now()),
            decoded.len() as u64,
            OverBudget::Refused(TelemetryIngestSurface::VercelLogDrain),
        )
        .await?;
    }
    Ok(Json(json!({})).into_response())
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

        // A delivery that says it is packed, and is not.
        let conn = sample_conn(true, None);
        let mut bad_enc = HeaderMap::new();
        bad_enc.insert(
            header::CONTENT_ENCODING,
            axum::http::HeaderValue::from_static("gzip"),
        );
        let bad = read_firehose_delivery(&st, &conn, &bad_enc, Body::from("not-gzip"), "r1").await;
        assert_eq!(bad.err().map(|r| r.status()), Some(StatusCode::BAD_REQUEST));
    }

    #[tokio::test]
    async fn a_refused_delivery_says_what_to_set_right() -> Result<(), Box<dyn std::error::Error>> {
        let (state, ..) = TelemetryState::in_memory();
        let conn = CloudStreamConnection::aws("aws-1", "proj-1", "key");
        let answer = |encoding: &'static str, body: &'static str| {
            let mut headers = HeaderMap::new();
            if !encoding.is_empty() {
                let encoding = HeaderValue::from_static(encoding);
                headers.insert(header::CONTENT_ENCODING, encoding);
            }
            let (state, conn) = (&state, &conn);
            async move { read_firehose_delivery(state, conn, &headers, Body::from(body), "r1").await }
        };
        for (encoding, body, message) in [
            ("compress", "{}", FIREHOSE_ENCODING_MESSAGE),
            ("gzip", "not-gzip", FIREHOSE_NOT_UNPACKED_MESSAGE),
            ("", "level=info msg=hello", FIREHOSE_NOT_JSON_MESSAGE),
            ("", r#"{"records":[{"data""#, FIREHOSE_NOT_JSON_MESSAGE),
            ("", "[]", FIREHOSE_NO_RECORDS_MESSAGE),
            ("", r#"{"requestId":"a"}"#, FIREHOSE_NO_RECORDS_MESSAGE),
            ("", r#"{"records":{}}"#, FIREHOSE_NO_RECORDS_MESSAGE),
            ("", r#"{"records":["YQ=="]}"#, FIREHOSE_NOT_A_RECORD_MESSAGE),
            (
                "",
                r#"{"records":[{"data":5}]}"#,
                FIREHOSE_NOT_A_RECORD_MESSAGE,
            ),
        ] {
            let refusal = answer(encoding, body).await.err().ok_or("it was taken")?;
            assert_eq!(refusal.status(), StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(
                refusal.headers().get(header::CACHE_CONTROL),
                Some(&HeaderValue::from_static("no-store, no-transform"))
            );
            let sent = axum::body::to_bytes(refusal.into_body(), 1_000).await?;
            let said: Value = serde_json::from_slice(&sent)?;
            assert_eq!(said["errorMessage"], message, "{body}");
            assert_eq!(said["requestId"], "r1");
        }

        // Nothing is made of a time that is none, nor of an id that is no text.
        let odd = r#"{"requestId":7,"timestamp":"now","records":[{"data":"YQ=="}, {}]}"#;
        let taken = answer("", odd)
            .await
            .map_err(|refusal| refusal.status().to_string())?;
        assert_eq!(taken.request_id, "");
        assert_eq!((taken.records.len(), taken.unreadable), (2, 0));
        Ok(())
    }

    #[tokio::test]
    async fn records_that_cannot_be_read_are_counted() -> Result<(), Box<dyn std::error::Error>> {
        let (state, ..) = TelemetryState::in_memory();
        let conn = CloudStreamConnection::aws("aws-1", "proj-1", "key");
        let ctx = FirehoseDeliveryContext {
            state: &state,
            conn: &conn,
            service_name: "",
            request_id: "1",
            region: "",
        };
        // A gzip that breaks off, bytes that are no text and no metrics, and a line of a log.
        let records = [
            &[0x1f, 0x8b, 0x08, 0x00][..],
            &[0xff, 0x00, 0xfe],
            b"a line",
        ];
        let mut records = Vec::from(records.map(|bytes| BASE64_STD.encode(bytes)));
        records.push("no Base64!".to_string());
        let records: Vec<Value> = records.iter().map(|data| json!({ "data": data })).collect();
        let sent = json!({ "records": records }).to_string();
        for (is_metrics, unreadable, lines) in [(false, 3, 1), (true, 4, 0)] {
            let unpacked = unpack_firehose_delivery(&HeaderMap::new(), sent.as_bytes());
            let (delivery, _) = unpacked.map_err(|refusal| refusal.2)?;
            let batch = decode_firehose_records(&ctx, delivery.records, is_metrics, 1)
                .map_err(|refusal| refusal.status().to_string())?;
            let read = batch.logs.values().map(Vec::len).sum::<usize>();
            let left_out = delivery.unreadable + batch.unreadable;
            assert_eq!((left_out, read), (unreadable, lines));
        }
        Ok(())
    }
}
