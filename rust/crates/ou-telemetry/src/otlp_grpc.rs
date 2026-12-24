//! Native HTTP/2 OTLP/gRPC Server (`otlp_grpc.rs`).
//!
//! Zero external `protoc`, zero `unsafe` — built directly on `hyper` HTTP/2 +
//! `http-body-util` + `tokio::net::TcpListener`.
//!
//! Serves all 4 OpenTelemetry collector gRPC services on a configurable port
//! (default `4317`):
//! - `/opentelemetry.proto.collector.trace.v1.TraceService/Export`
//! - `/opentelemetry.proto.collector.logs.v1.LogsService/Export`
//! - `/opentelemetry.proto.collector.metrics.v1.MetricsService/Export`
//! - `/opentelemetry.proto.collector.profiles.v1development.ProfilesService/Export`
//!
//! Handles 5-byte length-prefixed gRPC message framing (`[compressed: u8][len: u32 BE]`),
//! `50 MiB` max message size, `grpc-encoding` (`identity`/`gzip`/`deflate`/`zstd`),
//! metadata token auth, Browser/Mobile key rejection (`PERMISSION_DENIED (7)`),
//! exact gRPC status codes (`0`, `7`, `8`, `14`, `16`), and base64-encoded
//! `grpc-status-details-bin` carrying `google.rpc.Status` + `google.rpc.RetryInfo`
//! on retryable errors!

use crate::auth::{
    authorize_before_body, authorize_budget_after_body, encode_google_rpc_status, AuthRefusal,
    BudgetRefusalKind, BudgetScope, BudgetSignal, TelemetryIngestSurface,
};
use crate::decode_budget::{
    self, estimate_actual_decode_bytes, estimate_initial_decode_bytes,
    DEFAULT_DECODE_BUDGET_TIMEOUT,
};
use crate::decompress::{
    decompress_payload_with_limit, parse_single_encoding, MAX_ZSTD_WINDOW_BYTES,
};
use crate::ingest_refusals::count_budget_refusal;
use crate::key_refusals::RefusedKey;
use crate::otlp_http::{
    stamp_key_used, IngestProcessError, OtlpIngestService, SERVICE_UNAVAILABLE_RETRY_AFTER_SECS,
    SERVICE_UNRESOLVED_MESSAGE,
};
use crate::service_resolution::service_name_header;
use base64::engine::general_purpose::STANDARD_NO_PAD as BASE64_GRPC_BIN;
use base64::Engine as _;
use bytes::Bytes;
use chrono::Utc;
use http::{header, HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt as _, Full};
use hyper::body::Incoming;
use hyper::server::conn::http2;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use ou_runtime::app_metrics::telemetry_ingest::{self, IngestRoute};
use ou_runtime::faults::essential;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

/// Default OTLP/gRPC listening port.
pub const DEFAULT_OTLP_GRPC_PORT: u16 = 4317;
/// Maximum gRPC message size (50 MiB, matching `grpc.max_receive_message_length`).
pub const MAX_GRPC_MESSAGE_BYTES: usize = 50 * 1024 * 1024;

/// gRPC `OK` status code (`0`).
pub const GRPC_STATUS_OK: u32 = 0;
/// gRPC `INVALID_ARGUMENT` status code (`3`).
pub const GRPC_STATUS_INVALID_ARGUMENT: u32 = 3;
/// gRPC `PERMISSION_DENIED` status code (`7`).
pub const GRPC_STATUS_PERMISSION_DENIED: u32 = 7;
/// gRPC `RESOURCE_EXHAUSTED` status code (`8`).
pub const GRPC_STATUS_RESOURCE_EXHAUSTED: u32 = 8;
/// gRPC `UNIMPLEMENTED` status code (`12`).
pub const GRPC_STATUS_UNIMPLEMENTED: u32 = 12;
/// gRPC `INTERNAL` status code (`13`).
const GRPC_STATUS_INTERNAL: u32 = 13;
/// gRPC `UNAVAILABLE` status code (`14`).
pub const GRPC_STATUS_UNAVAILABLE: u32 = 14;
/// gRPC `UNAUTHENTICATED` status code (`16`).
pub const GRPC_STATUS_UNAUTHENTICATED: u32 = 16;

/// gRPC full method path for OTLP TraceService/Export.
pub const GRPC_PATH_TRACES: &str = "/opentelemetry.proto.collector.trace.v1.TraceService/Export";
/// gRPC full method path for OTLP LogsService/Export.
pub const GRPC_PATH_LOGS: &str = "/opentelemetry.proto.collector.logs.v1.LogsService/Export";
/// gRPC full method path for OTLP MetricsService/Export.
pub const GRPC_PATH_METRICS: &str =
    "/opentelemetry.proto.collector.metrics.v1.MetricsService/Export";
/// gRPC full method path for OTLP ProfilesService/Export.
pub const GRPC_PATH_PROFILES: &str =
    "/opentelemetry.proto.collector.profiles.v1development.ProfilesService/Export";

/// Maps an OTLP gRPC request path to its `BudgetSignal`, or `None` if unknown.
pub fn signal_for_grpc_path(path: &str) -> Option<BudgetSignal> {
    match path {
        GRPC_PATH_TRACES => Some(BudgetSignal::Traces),
        GRPC_PATH_LOGS => Some(BudgetSignal::Logs),
        GRPC_PATH_METRICS => Some(BudgetSignal::Metrics),
        GRPC_PATH_PROFILES => Some(BudgetSignal::Profiles),
        _ => None,
    }
}

/// Encodes a protobuf payload into a 5-byte length-prefixed gRPC frame
/// (`[compressed: 0/1][length: u32 BE][payload]`).
pub fn encode_grpc_frame(payload: &[u8], compressed: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(u8::from(compressed));
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Decodes a single 5-byte length-prefixed gRPC frame, enforcing `max_message_bytes`.
pub fn decode_grpc_frame(
    raw: &[u8],
    max_message_bytes: usize,
) -> Result<(bool, &[u8]), (u32, String)> {
    if raw.len() < 5 {
        return Err((
            GRPC_STATUS_INVALID_ARGUMENT,
            "Truncated gRPC length-prefixed frame header.".to_string(),
        ));
    }
    let compressed_flag = raw[0];
    if compressed_flag > 1 {
        return Err((
            GRPC_STATUS_INVALID_ARGUMENT,
            format!("Invalid gRPC compression flag {compressed_flag}."),
        ));
    }
    let msg_len = u32::from_be_bytes([raw[1], raw[2], raw[3], raw[4]]) as usize;
    if msg_len > max_message_bytes {
        return Err((
            GRPC_STATUS_RESOURCE_EXHAUSTED,
            format!(
                "gRPC message length {msg_len} exceeds maximum allowed size {max_message_bytes}."
            ),
        ));
    }
    let end = 5usize.saturating_add(msg_len);
    if raw.len() < end {
        return Err((
            GRPC_STATUS_INVALID_ARGUMENT,
            "Truncated gRPC message payload.".to_string(),
        ));
    }
    Ok((compressed_flag == 1, &raw[5..end]))
}

/// What Node's gRPC server counted a refusal of the shared gate as, in
/// `telemetry.ingest.rejected.count` under the export's signal (`handleExport`): the queue's
/// (`queue_shed`), a budget's (`budget_exceeded`), the project's billing (`payment_required`,
/// `project_blocked`), the key's rate (`rate_limited`), or its key (`invalid_key`). A key that
/// could not be read refuses nobody: `None`.
pub fn grpc_rejected_reason(refusal: &AuthRefusal) -> Option<&'static str> {
    if let Some(budget) = &refusal.budget_refusal {
        return Some(match budget.scope {
            BudgetScope::QueueFull | BudgetScope::QueueBacklogged => "queue_shed",
            BudgetScope::ProjectTotal | BudgetScope::ProjectSignal | BudgetScope::IngestionKey => {
                "budget_exceeded"
            }
        });
    }
    match refusal.status {
        StatusCode::PAYMENT_REQUIRED => Some("payment_required"),
        StatusCode::FORBIDDEN => Some("project_blocked"),
        StatusCode::TOO_MANY_REQUESTS => Some("rate_limited"),
        StatusCode::UNAUTHORIZED | StatusCode::UNPROCESSABLE_ENTITY => Some("invalid_key"),
        _ => None,
    }
}

/// Counts an export of `signal` refused (`telemetry.ingest.rejected.count`, surface `grpc`).
fn count_grpc_rejected(signal: BudgetSignal, reason: &str) {
    telemetry_ingest::count_rejected(
        signal.slug(),
        TelemetryIngestSurface::Grpc.as_slug(),
        reason,
    );
}

/// The answer to a refusal of the shared gate, counted as Node's gRPC server counted it.
fn refused_export(
    signal: BudgetSignal,
    refusal: &AuthRefusal,
) -> Response<BoxBody<Bytes, Infallible>> {
    if let Some(reason) = grpc_rejected_reason(refusal) {
        count_grpc_rejected(signal, reason);
    }
    let (code, msg, retry) = map_auth_refusal_to_grpc(refusal);
    grpc_error_response(code, &msg, retry)
}

/// Maps an `AuthRefusal` from the shared auth/policy/RPM/budget gate into
/// `(grpc_status_code, message, optional_retry_delay_seconds)`.
pub fn map_auth_refusal_to_grpc(refusal: &AuthRefusal) -> (u32, String, Option<u64>) {
    if let Some(budget) = &refusal.budget_refusal {
        let retry = match budget.kind {
            BudgetRefusalKind::RateLimited => budget.retry_after_seconds,
            BudgetRefusalKind::DailyBudgetExhausted => None,
        };
        return (
            GRPC_STATUS_RESOURCE_EXHAUSTED,
            budget.message.clone(),
            retry,
        );
    }

    // A lookup that failed: Node's sanitized, retryable answer to anything
    // unexpected while the key resolved.
    if refusal.status == StatusCode::INTERNAL_SERVER_ERROR {
        return (
            GRPC_STATUS_UNAVAILABLE,
            SERVICE_UNRESOLVED_MESSAGE.to_string(),
            None,
        );
    }

    let code = match refusal.status {
        StatusCode::UNAUTHORIZED => GRPC_STATUS_UNAUTHENTICATED,
        StatusCode::PAYMENT_REQUIRED | StatusCode::FORBIDDEN | StatusCode::UNPROCESSABLE_ENTITY => {
            GRPC_STATUS_PERMISSION_DENIED
        }
        StatusCode::TOO_MANY_REQUESTS => GRPC_STATUS_RESOURCE_EXHAUSTED,
        _ => GRPC_STATUS_UNAVAILABLE,
    };
    (code, refusal.message.clone(), refusal.retry_after_seconds)
}

/// Percent-encodes a gRPC status message per the gRPC over HTTP/2 spec.
fn percent_encode_grpc_message(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    for b in msg.bytes() {
        if (0x20..=0x7e).contains(&b) && b != b'%' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A header value from text known to be visible ASCII (percent-encoded or
/// base64), which is always valid; the empty fallback is never taken.
fn ascii_header_value(text: &str) -> HeaderValue {
    HeaderValue::from_str(text).unwrap_or(HeaderValue::from_static(""))
}

fn grpc_error_response(
    code: u32,
    message: &str,
    retry_delay_seconds: Option<u64>,
) -> Response<BoxBody<Bytes, Infallible>> {
    let mut response = Response::new(Full::new(Bytes::new()).boxed());
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/grpc"),
    );
    headers.insert("grpc-status", HeaderValue::from(code));
    headers.insert(
        "grpc-message",
        ascii_header_value(&percent_encode_grpc_message(message)),
    );

    // As Node's GrpcServer, a zero delay carries no RetryInfo.
    if let Some(secs) = retry_delay_seconds.filter(|secs| *secs > 0) {
        let status_pb = encode_google_rpc_status(code, message, Some(secs));
        headers.insert(
            "grpc-status-details-bin",
            ascii_header_value(&BASE64_GRPC_BIN.encode(status_pb)),
        );
    }
    response
}

fn grpc_ok_response() -> Response<BoxBody<Bytes, Infallible>> {
    let frame = Bytes::from(encode_grpc_frame(&[], false));
    let mut trailers = HeaderMap::new();
    trailers.insert(
        HeaderName::from_static("grpc-status"),
        HeaderValue::from_static("0"),
    );
    let body = Full::new(frame)
        .with_trailers(async move { Some(Ok(trailers)) })
        .boxed();

    let mut response = Response::new(body);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/grpc"),
    );
    response
}

/// Handles a single OTLP/gRPC HTTP/2 request against `OtlpIngestService`, counted in the
/// telemetry ingestion metrics as Node counted each export (`handleExport`): by its signal and
/// outcome, with its message's size once it is read.
pub async fn handle_grpc_request(
    svc: Arc<OtlpIngestService>,
    req: Request<Incoming>,
) -> Response<BoxBody<Bytes, Infallible>> {
    let path = req.uri().path().to_string();
    let Some(signal) = signal_for_grpc_path(&path) else {
        return grpc_error_response(
            GRPC_STATUS_UNIMPLEMENTED,
            &format!("Unknown OTLP gRPC method: {path}"),
            None,
        );
    };
    let started = Instant::now();
    let mut message_bytes = 0u64;
    let response = answer_grpc_export(svc, signal, req, &mut message_bytes).await;
    telemetry_ingest::record_request(
        IngestRoute::new(signal.slug(), TelemetryIngestSurface::Grpc.as_slug()),
        grpc_outcome(&response),
        started.elapsed().as_secs_f64() * 1000.0,
        message_bytes,
    );
    response
}

/// What a gRPC answer says of the export (`outcome`): OK is `accepted` (also while ingestion is
/// switched off, as Node answered it), a status the exporter retries (`UNAVAILABLE`, `INTERNAL`,
/// `UNKNOWN`, `DEADLINE_EXCEEDED`) an `error`, and any other refusal `rejected`.
fn grpc_outcome(response: &Response<BoxBody<Bytes, Infallible>>) -> &'static str {
    let status = response
        .headers()
        .get("grpc-status")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(GRPC_STATUS_OK);
    match status {
        GRPC_STATUS_OK => "accepted",
        2 | 4 | 13 | GRPC_STATUS_UNAVAILABLE => "error",
        _ => "rejected",
    }
}

/// The answer to an export of `signal`; `message_bytes` is set to the size of its protobuf
/// message once it is read and its coding undone (what Node's raw deserializer was handed).
async fn answer_grpc_export(
    svc: Arc<OtlpIngestService>,
    signal: BudgetSignal,
    req: Request<Incoming>,
    message_bytes: &mut u64,
) -> Response<BoxBody<Bytes, Infallible>> {
    // Global kill switch -> gRPC OK with empty ExportResponse, counted as refused.
    if svc.switch.is_disabled() {
        count_grpc_rejected(signal, "disabled");
        return grpc_ok_response();
    }

    let headers = req.headers().clone();

    // Auth, key policy (rejects Browser & Mobile keys on Grpc surface with PERMISSION_DENIED!),
    // RPM limit, and queue shedding BEFORE reading message payload.
    let authorized = match authorize_before_body(
        &headers,
        TelemetryIngestSurface::Grpc,
        svc.key_lookup.as_ref(),
        svc.rpm_limiter.as_ref(),
        svc.shedder.as_ref(),
        Utc::now(),
    )
    .await
    {
        Ok(ok) => ok,
        Err(refusal) => return refused_export(signal, &refusal),
    };

    // Check queue shedding for the specific gRPC signal (since Grpc surface is multi-signal),
    // counted under the signal's own surface.
    if let Some(shed_refusal) = svc
        .shedder
        .check_shed(&authorized.policy.project_id, signal)
    {
        count_grpc_rejected(signal, "queue_shed");
        count_budget_refusal(
            Some(RefusedKey {
                project_id: &authorized.policy.project_id,
                ingestion_key_id: &authorized.policy.ingestion_key_id,
            }),
            TelemetryIngestSurface::Grpc,
            signal,
            &shed_refusal,
        );
        return grpc_error_response(
            GRPC_STATUS_RESOURCE_EXHAUSTED,
            &shed_refusal.message,
            shed_refusal.retry_after_seconds,
        );
    }

    // Read HTTP/2 body bounded to 5-byte header + MAX_GRPC_MESSAGE_BYTES
    let max_wire = svc.max_wire_bytes.min(MAX_GRPC_MESSAGE_BYTES);
    let raw_bytes = match read_incoming_bounded(req.into_body(), max_wire.saturating_add(5)).await {
        Ok(b) => b,
        Err((code, msg)) => return grpc_error_response(code, &msg, None),
    };

    let (compressed, msg_slice) = match decode_grpc_frame(&raw_bytes, max_wire) {
        Ok(v) => v,
        Err((code, msg)) => return grpc_error_response(code, &msg, None),
    };

    // Reserve per-pod decode byte budget before decompression and adjust once
    // the decompressed protobuf byte count is known (#14693).
    let initial_estimate = estimate_initial_decode_bytes(
        msg_slice.len(),
        compressed,
        true,
        svc.max_decompressed_bytes,
    );
    let mut decode_lease = match decode_budget::global()
        .acquire(initial_estimate, Some(DEFAULT_DECODE_BUDGET_TIMEOUT))
        .await
    {
        Ok(lease) => lease,
        Err(err) => {
            return grpc_error_response(
                GRPC_STATUS_RESOURCE_EXHAUSTED,
                &err.to_string(),
                Some(SERVICE_UNAVAILABLE_RETRY_AFTER_SECS),
            );
        }
    };

    let payload = if compressed {
        let enc_hdr = headers
            .get("grpc-encoding")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("gzip");
        let encoding = match parse_single_encoding(enc_hdr) {
            Ok(enc) => enc,
            Err(err) => {
                return grpc_error_response(GRPC_STATUS_INVALID_ARGUMENT, &err.to_string(), None);
            }
        };
        match decompress_payload_with_limit(
            msg_slice,
            encoding,
            svc.max_decompressed_bytes,
            MAX_ZSTD_WINDOW_BYTES,
        ) {
            Ok(b) => b,
            Err(err) => {
                let code = match err {
                    crate::decompress::DecompressError::WirePayloadTooLarge { .. }
                    | crate::decompress::DecompressError::DecompressedTooLarge { .. } => {
                        GRPC_STATUS_RESOURCE_EXHAUSTED
                    }
                    _ => GRPC_STATUS_INVALID_ARGUMENT,
                };
                return grpc_error_response(code, &err.to_string(), None);
            }
        }
    } else {
        msg_slice.to_vec()
    };
    decode_lease.adjust(estimate_actual_decode_bytes(
        payload.len(),
        true,
        svc.max_decompressed_bytes,
    ));
    *message_bytes = payload.len() as u64;

    // Step 12: Ingestion budget gate (counted at uncompressed protobuf size,
    // and settled to what is stored once the batch is)
    let authorized = match authorize_budget_after_body(
        &authorized,
        TelemetryIngestSurface::Grpc,
        signal,
        payload.len() as u64,
        svc.budget_gate.as_ref(),
    )
    .await
    {
        Ok(counted) => authorized.counted(counted),
        Err(refusal) => return refused_export(signal, &refusal),
    };

    // Decode protobuf -> drop -> fail-closed scrub -> pipelines -> correlation -> WAL
    let service_name_header = service_name_header(&headers);
    let outcome = svc
        .ingest_decoded_signal(
            &authorized,
            signal,
            true,
            &payload,
            service_name_header.as_deref(),
        )
        .await;
    drop(decode_lease);
    match outcome {
        Ok(_) => {
            stamp_key_used(&svc, &authorized.policy.ingestion_key_id);
            grpc_ok_response()
        }
        Err(IngestProcessError::Decode(err)) => {
            grpc_error_response(GRPC_STATUS_INVALID_ARGUMENT, &err.to_string(), None)
        }
        Err(IngestProcessError::TooLarge(err)) => {
            crate::unpacked::note_request_refused(&authorized.policy.project_id, &err);
            // A client error (not RESOURCE_EXHAUSTED): sent again it would be refused again, so a
            // collector does not repeat it.
            grpc_error_response(GRPC_STATUS_INVALID_ARGUMENT, &err.to_string(), None)
        }
        Err(IngestProcessError::ScrubUnavailable(_)) => grpc_error_response(
            GRPC_STATUS_UNAVAILABLE,
            "Telemetry scrub rules temporarily unavailable. Please retry.",
            Some(SERVICE_UNAVAILABLE_RETRY_AFTER_SECS),
        ),
        Err(IngestProcessError::Wal(_) | IngestProcessError::ServiceUnresolved(_)) => {
            grpc_error_response(
                GRPC_STATUS_UNAVAILABLE,
                SERVICE_UNRESOLVED_MESSAGE,
                Some(SERVICE_UNAVAILABLE_RETRY_AFTER_SECS),
            )
        }
    }
}

async fn read_incoming_bounded(
    mut body: Incoming,
    max_bytes: usize,
) -> Result<Vec<u8>, (u32, String)> {
    let mut out = Vec::new();
    while let Some(frame_res) = body.frame().await {
        let frame = frame_res.map_err(|e| (GRPC_STATUS_INVALID_ARGUMENT, e.to_string()))?;
        if let Some(chunk) = frame.data_ref() {
            let next = out.len().saturating_add(chunk.len());
            if next > max_bytes {
                return Err((
                    GRPC_STATUS_RESOURCE_EXHAUSTED,
                    format!("gRPC frame exceeds maximum allowed size {max_bytes} bytes."),
                ));
            }
            out.extend_from_slice(chunk);
        }
    }
    Ok(out)
}

/// How long the accept loop pauses after a failed accept before trying again;
/// a shutdown asked for meanwhile waits out the pause.
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(100);

/// Handle to a running native HTTP/2 OTLP/gRPC server. Dropping it without
/// calling [`OtlpGrpcServerHandle::shutdown`] leaves the server running.
pub struct OtlpGrpcServerHandle {
    /// Bound local socket address (e.g. `127.0.0.1:4317` or ephemeral port in tests).
    pub local_addr: SocketAddr,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for OtlpGrpcServerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OtlpGrpcServerHandle")
            .field("local_addr", &self.local_addr)
            .finish()
    }
}

impl OtlpGrpcServerHandle {
    /// Gracefully stops the accept loop and waits for shutdown.
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.task.await;
    }
}

/// The most HTTP/2 streams one OTLP/gRPC connection may have open at once
/// when `GRPC_MAX_CONCURRENT_STREAMS` does not say: Node's 256.
pub const DEFAULT_GRPC_MAX_CONCURRENT_STREAMS: u32 = 256;

/// `GRPC_MAX_CONCURRENT_STREAMS`: the most HTTP/2 streams one OTLP/gRPC
/// connection may have open at once, a whole number of 1 or more, else
/// [`DEFAULT_GRPC_MAX_CONCURRENT_STREAMS`]; a value that is no such number is
/// a warning.
pub fn grpc_max_concurrent_streams(
    env: &ou_config::EnvSource,
    warnings: &mut Vec<ou_config::ConfigWarning>,
) -> u32 {
    let streams = env.parse_int(
        "GRPC_MAX_CONCURRENT_STREAMS",
        i64::from(DEFAULT_GRPC_MAX_CONCURRENT_STREAMS),
        Some(1),
        Some(i64::from(u32::MAX)),
        warnings,
    );
    u32::try_from(streams).unwrap_or(DEFAULT_GRPC_MAX_CONCURRENT_STREAMS)
}

/// Starts the native HTTP/2 OTLP/gRPC server bound to `addr` (e.g. `0.0.0.0:4317` or `127.0.0.1:0`).
pub async fn spawn_otlp_grpc_server(
    addr: SocketAddr,
    service: Arc<OtlpIngestService>,
) -> std::io::Result<OtlpGrpcServerHandle> {
    spawn_otlp_grpc_server_with_streams(addr, service, DEFAULT_GRPC_MAX_CONCURRENT_STREAMS).await
}

/// Starts the native HTTP/2 OTLP/gRPC server bound to `addr`, each
/// connection taking at most `max_concurrent_streams` streams at once
/// (`GRPC_MAX_CONCURRENT_STREAMS`).
pub async fn spawn_otlp_grpc_server_with_streams(
    addr: SocketAddr,
    service: Arc<OtlpIngestService>,
    max_concurrent_streams: u32,
) -> std::io::Result<OtlpGrpcServerHandle> {
    let max_concurrent_streams = max_concurrent_streams.max(1);
    let listener = TcpListener::bind(addr).await?;
    let local_addr = listener.local_addr()?;
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);

    // Only `shutdown()` stops the server. A handle dropped without it closes
    // the channel, which `wait_for` reports at once and on every later call;
    // the server then serves on, waiting on accepts alone.
    let stop = async move {
        if shutdown_rx.wait_for(|stop| *stop).await.is_err() {
            std::future::pending::<()>().await;
        }
    };

    let task = tokio::spawn(essential("The OTLP gRPC server", async move {
        tokio::pin!(stop);
        loop {
            let accepted = tokio::select! {
                accepted = listener.accept() => accepted,
                () = &mut stop => break,
            };
            match accepted {
                Ok((stream, _peer)) => {
                    let svc = Arc::clone(&service);
                    tokio::spawn(async move {
                        let io = TokioIo::new(stream);
                        let h2_service = service_fn(move |req: Request<Incoming>| {
                            // In a task of its own, which goes on when the sender hangs up: cut
                            // off, it would leave a part of the rows stored.
                            let work = tokio::spawn(handle_grpc_request(Arc::clone(&svc), req));
                            async move {
                                Ok::<_, Infallible>(work.await.unwrap_or_else(|_| {
                                    grpc_error_response(
                                        GRPC_STATUS_INTERNAL,
                                        "The request could not be processed.",
                                        None,
                                    )
                                }))
                            }
                        });
                        let _ = http2::Builder::new(TokioExecutor::new())
                            .max_concurrent_streams(max_concurrent_streams)
                            .serve_connection(io, h2_service)
                            .await;
                    });
                }
                // A failed accept (EMFILE while the process is out of
                // descriptors, say) is waited out, as axum::serve does for
                // the HTTP listener, not the end of the server.
                Err(_) => tokio::time::sleep(ACCEPT_RETRY_DELAY).await,
            }
        }
    }));

    Ok(OtlpGrpcServerHandle {
        local_addr,
        shutdown_tx,
        task,
    })
}
