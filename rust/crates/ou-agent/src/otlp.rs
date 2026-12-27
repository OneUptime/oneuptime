//! Shared gzipped OTLP-HTTP exporter with bounded in-memory queue, optional
//! disk-backed retry WAL (`ou-db-ch::LocalDiskWal`, replayed once a batch gets through
//! again), `Retry-After` `[1s, 300s]` honoring, and permanent-4xx drop semantics.

use crate::framework::{
    build_http_client, parse_retry_after, AgentError, AgentResult, MAX_RETRY_AFTER_SECS,
    MIN_RETRY_AFTER_SECS,
};
use crate::trust::told_of_oneuptime;
use chrono::{DateTime, Utc};
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_db_ch::{ClickHouseError, IngestBuffer, LocalDiskWal, WalConfig, WalRecord};
use parking_lot::Mutex;
use rand::Rng;
use reqwest::{Client, StatusCode};
use serde_json::Value;
use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tracing::{debug, error, warn};

/// Default maximum queued batches held in memory before dropping oldest.
pub const DEFAULT_MAX_QUEUED_BATCHES: usize = 128;

/// Default maximum queued bytes held in memory (16 MiB).
pub const DEFAULT_MAX_QUEUED_BYTES: usize = 16 * 1024 * 1024;

/// Default maximum retry attempts per batch.
pub const DEFAULT_EXPORT_MAX_RETRIES: u32 = 5;

/// Maximum bytes read from an HTTP error response body when capturing a 200-char log snippet.
const MAX_ERROR_BODY_BYTES: usize = 4 * 1024;

/// Outcome of a single OTLP HTTP export call without WAL side effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SendOutcome {
    /// Accepted by ingest (`2xx`).
    Delivered,
    /// Rejected because the payload itself is invalid or too large (`400`, `413`, `414`, `415`, `422`).
    DroppedPayload,
    /// Rejected due to authentication, authorization, or route/endpoint refusal (`401`, `403`, `404`, etc.).
    RejectedAccess,
}

fn is_payload_client_error(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::BAD_REQUEST
            | StatusCode::PAYLOAD_TOO_LARGE
            | StatusCode::URI_TOO_LONG
            | StatusCode::UNSUPPORTED_MEDIA_TYPE
            | StatusCode::UNPROCESSABLE_ENTITY
    )
}

async fn read_error_snippet(mut resp: reqwest::Response) -> String {
    let mut buf = Vec::new();
    while buf.len() < MAX_ERROR_BODY_BYTES {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                let remaining = MAX_ERROR_BODY_BYTES.saturating_sub(buf.len());
                buf.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
            }
            Ok(None) | Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).chars().take(200).collect()
}

/// OTLP signal destination path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtlpSignal {
    /// `/otlp/v1/logs`
    Logs,
    /// `/otlp/v1/metrics`
    Metrics,
}

impl OtlpSignal {
    /// Returns the URL suffix for this OTLP signal.
    pub const fn path(self) -> &'static str {
        match self {
            Self::Logs => "/otlp/v1/logs",
            Self::Metrics => "/otlp/v1/metrics",
        }
    }

    /// Returns the WAL table label used for disk-backed retry persistence.
    pub const fn wal_key(self) -> &'static str {
        match self {
            Self::Logs => "otlp_logs",
            Self::Metrics => "otlp_metrics",
        }
    }

    /// Parses a WAL table label back into an `OtlpSignal`.
    pub fn from_wal_key(key: &str) -> Option<Self> {
        match key {
            "otlp_logs" => Some(Self::Logs),
            "otlp_metrics" => Some(Self::Metrics),
            _ => None,
        }
    }
}

/// Configuration for [`OtlpExporter`].
#[derive(Clone)]
pub struct OtlpExporterConfig {
    /// Root OneUptime URL (without trailing slash).
    pub base_url: String,
    /// Telemetry ingestion token sent in `x-oneuptime-token`.
    pub token: String,
    /// Optional service token sent in `x-oneuptime-service-token`.
    pub service_token: Option<String>,
    /// Optional HTTP proxy URL.
    pub proxy_url: Option<String>,
    /// Per-attempt HTTP request timeout.
    pub timeout: Duration,
    /// Maximum retries for transient failures (408, 429, 5xx, network).
    pub max_retries: u32,
    /// Base backoff delay for attempt 0 (default 500 ms).
    pub base_retry_delay: Duration,
    /// Maximum backoff delay without `Retry-After` (default 30 s).
    pub max_retry_delay: Duration,
    /// Maximum queued batches in memory.
    pub max_queued_batches: usize,
    /// Maximum queued bytes in memory.
    pub max_queued_bytes: usize,
    /// Optional directory for disk-backed retry WAL (`ou-db-ch::LocalDiskWal`).
    pub wal_dir: Option<PathBuf>,
    /// Maximum total bytes stored in the disk WAL.
    pub wal_max_bytes: u64,
}

impl std::fmt::Debug for OtlpExporterConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OtlpExporterConfig")
            .field("base_url", &self.base_url)
            .field("token", &"[REDACTED]")
            .field(
                "service_token",
                &self.service_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("proxy_url", &self.proxy_url)
            .field("timeout", &self.timeout)
            .field("max_retries", &self.max_retries)
            .field("base_retry_delay", &self.base_retry_delay)
            .field("max_retry_delay", &self.max_retry_delay)
            .field("max_queued_batches", &self.max_queued_batches)
            .field("max_queued_bytes", &self.max_queued_bytes)
            .field("wal_dir", &self.wal_dir)
            .field("wal_max_bytes", &self.wal_max_bytes)
            .finish()
    }
}

impl OtlpExporterConfig {
    /// Creates a config with sensible production defaults.
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            token: token.into(),
            service_token: None,
            proxy_url: None,
            timeout: Duration::from_secs(30),
            max_retries: DEFAULT_EXPORT_MAX_RETRIES,
            base_retry_delay: Duration::from_millis(500),
            max_retry_delay: Duration::from_secs(30),
            max_queued_batches: DEFAULT_MAX_QUEUED_BATCHES,
            max_queued_bytes: DEFAULT_MAX_QUEUED_BYTES,
            wal_dir: None,
            wal_max_bytes: 64 * 1024 * 1024,
        }
    }
}

/// A batch the exporter could not deliver.
#[derive(Debug)]
pub struct ExportFailure {
    /// Why the last attempt failed.
    pub error: AgentError,
    /// Whether the batch was kept in the disk WAL, to be sent once a batch gets through.
    pub spilled: bool,
}

impl From<ExportFailure> for AgentError {
    fn from(failure: ExportFailure) -> Self {
        failure.error
    }
}

/// Counts of batches/records dropped due to bounded queue saturation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DroppedCounts {
    /// Dropped batches.
    pub batches: u64,
    /// Dropped individual records.
    pub records: u64,
}

#[derive(Debug, Clone)]
struct QueuedBatch {
    signal: OtlpSignal,
    raw_json: Vec<u8>,
    record_count: u64,
}

#[derive(Debug, Default)]
struct QueueState {
    queue: VecDeque<QueuedBatch>,
    queued_bytes: usize,
    dropped_batches: u64,
    dropped_records: u64,
    last_export_ok: Option<DateTime<Utc>>,
    last_export_err: Option<String>,
}

/// Gzip-compresses a byte slice.
pub fn gzip_bytes(input: &[u8]) -> AgentResult<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(input)?;
    Ok(encoder.finish()?)
}

/// Returns `true` when an HTTP status code is transient and merits retry
/// (`408 Request Timeout`, `429 Too Many Requests`, or `5xx`).
pub fn is_retryable_status(status: StatusCode) -> bool {
    status == StatusCode::REQUEST_TIMEOUT
        || status == StatusCode::TOO_MANY_REQUESTS
        || status.is_server_error()
}

/// Returns `true` when an HTTP status code is a permanent client error (4xx
/// other than 408 and 429) whose batch must be dropped immediately.
pub fn is_permanent_client_error(status: StatusCode) -> bool {
    status.is_client_error() && !is_retryable_status(status)
}

/// Computes the retry delay for `attempt`, honoring a clamped `Retry-After`
/// duration `[1s, 300s]` with jitter when supplied.
pub fn compute_retry_delay(
    attempt: u32,
    retry_after: Option<Duration>,
    base_delay: Duration,
    max_delay: Duration,
) -> Duration {
    let mut rng = rand::thread_rng();
    if let Some(ra) = retry_after {
        let clamped = ra.clamp(
            Duration::from_secs(MIN_RETRY_AFTER_SECS),
            Duration::from_secs(MAX_RETRY_AFTER_SECS),
        );
        // `clamped >= 1s`, so the cap is at least 250 ms.
        let jitter_cap_ms = (clamped.as_millis() / 4).min(10_000) as u64;
        let jitter_ms = rng.gen_range(0..=jitter_cap_ms);
        return (clamped + Duration::from_millis(jitter_ms))
            .min(Duration::from_secs(MAX_RETRY_AFTER_SECS));
    }
    let shift = attempt.min(16);
    let exp = base_delay
        .saturating_mul(1u32.checked_shl(shift).unwrap_or(u32::MAX))
        .min(max_delay);
    let spread_ms = (exp.as_millis() / 4).max(1) as u64;
    let delta = rng.gen_range(0..=(spread_ms * 2));
    let base_ms = exp.as_millis() as u64;
    let computed_ms = base_ms.saturating_sub(spread_ms).saturating_add(delta);
    Duration::from_millis(computed_ms.max(1)).min(max_delay)
}

/// Shared gzipped OTLP-HTTP exporter with bounded in-memory + disk-backed WAL buffering.
pub struct OtlpExporter {
    config: OtlpExporterConfig,
    client: Client,
    state: Mutex<QueueState>,
    wal: Option<Arc<LocalDiskWal>>,
    /// Held while the WAL is appended to or replayed, so that a replay never compacts away
    /// a batch spilled while it ran.
    wal_lock: tokio::sync::Mutex<()>,
}

const WAL_REPLAY_FAILED: &str = "OTLP retry WAL replay failed";

/// Turns a WAL error into an [`AgentError`] saying what was being done.
fn wal_failure(doing: &'static str) -> impl FnOnce(ClickHouseError) -> AgentError {
    move |e| AgentError::Other(format!("failed to {doing} OTLP WAL: {e}"))
}

impl std::fmt::Debug for OtlpExporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OtlpExporter")
            .field("base_url", &self.config.base_url)
            .field("has_wal", &self.wal.is_some())
            .field("queue_depth", &self.queue_depth())
            .finish()
    }
}

impl OtlpExporter {
    /// Creates a new `OtlpExporter`, initializing the optional disk WAL if configured.
    pub fn new(config: OtlpExporterConfig) -> AgentResult<Self> {
        let client = build_http_client(config.proxy_url.as_deref(), config.timeout, true)?;
        let wal = if let Some(dir) = &config.wal_dir {
            let mut wal_cfg = WalConfig::new(dir);
            wal_cfg.max_total_bytes = config.wal_max_bytes;
            let opened = LocalDiskWal::open(wal_cfg)
                .map_err(|e| AgentError::Other(format!("failed to open OTLP retry WAL: {e}")))?;
            Some(Arc::new(opened))
        } else {
            None
        };
        Ok(Self {
            config,
            client,
            state: Mutex::new(QueueState::default()),
            wal,
            wal_lock: tokio::sync::Mutex::new(()),
        })
    }

    /// Enqueues a JSON OTLP batch into the bounded in-memory queue (dropping
    /// oldest batches on saturation).
    pub fn enqueue(
        &self,
        signal: OtlpSignal,
        payload: &Value,
        record_count: u64,
    ) -> AgentResult<()> {
        let raw_json = serde_json::to_vec(payload)?;
        let estimated = raw_json.len();
        let mut guard = self.state.lock();
        while guard.queue.len() >= self.config.max_queued_batches
            || guard.queued_bytes.saturating_add(estimated) > self.config.max_queued_bytes
        {
            // A batch larger than the byte budget is still queued once nothing older is left.
            let Some(oldest) = guard.queue.pop_front() else {
                break;
            };
            guard.queued_bytes = guard.queued_bytes.saturating_sub(oldest.raw_json.len());
            guard.dropped_batches += 1;
            guard.dropped_records += oldest.record_count;
        }
        guard.queued_bytes = guard.queued_bytes.saturating_add(estimated);
        guard.queue.push_back(QueuedBatch {
            signal,
            raw_json,
            record_count,
        });
        Ok(())
    }

    /// Exports an OTLP logs payload immediately (`POST <url>/otlp/v1/logs`),
    /// spilling to the optional disk WAL if retries are exhausted. A batch that gets
    /// through replays whatever was spilled before it.
    pub async fn export_logs(&self, payload: &Value, record_count: u64) -> AgentResult<()> {
        Ok(self.export_logs_or_spill(payload, record_count).await?)
    }

    /// Like [`Self::export_logs`], but a batch that does not get through says whether it
    /// was kept in the disk WAL or dropped.
    pub async fn export_logs_or_spill(
        &self,
        payload: &Value,
        record_count: u64,
    ) -> Result<(), ExportFailure> {
        let raw_json = payload.to_string();
        self.send_raw(OtlpSignal::Logs, raw_json.as_bytes(), record_count)
            .await
    }

    /// Exports an OTLP metrics payload immediately (`POST <url>/otlp/v1/metrics`),
    /// spilling to the optional disk WAL if retries are exhausted. A batch that gets
    /// through replays whatever was spilled before it.
    pub async fn export_metrics(&self, payload: &Value, record_count: u64) -> AgentResult<()> {
        let raw_json = payload.to_string();
        Ok(self
            .send_raw(OtlpSignal::Metrics, raw_json.as_bytes(), record_count)
            .await?)
    }

    /// Drains all batches queued in memory (and any pending disk WAL records first).
    pub async fn flush(&self) -> AgentResult<()> {
        self.drain_wal().await?;
        loop {
            let next = {
                let mut guard = self.state.lock();
                let item = guard.queue.pop_front();
                if let Some(ref b) = item {
                    guard.queued_bytes = guard.queued_bytes.saturating_sub(b.raw_json.len());
                }
                item
            };
            let Some(batch) = next else {
                break;
            };
            let _ = self
                .send_raw(batch.signal, &batch.raw_json, batch.record_count)
                .await;
        }
        Ok(())
    }

    /// Replays persisted retry records from the disk WAL if present (see
    /// [`Self::replay_wal`]), waiting for a replay already running to finish.
    pub async fn drain_wal(&self) -> AgentResult<()> {
        let Some(wal) = &self.wal else {
            return Ok(());
        };
        let _replaying = self.wal_lock.lock().await;
        self.replay_wal(wal).await
    }

    /// Replays the WAL after a batch got through, unless it is empty or being replayed.
    async fn replay_spilled(&self) {
        let Some(wal) = self.wal.as_deref().filter(|wal| wal.total_bytes() > 0) else {
            return;
        };
        let Ok(_replaying) = self.wal_lock.try_lock() else {
            return;
        };
        if let Err(error) = self.replay_wal(wal).await {
            warn!(error = %error, "{WAL_REPLAY_FAILED}");
        }
    }

    /// Sends the spilled batches, oldest first, until one fails. Those delivered (or rejected
    /// solely for an invalid payload, or of a signal this build does not know) leave the WAL;
    /// auth/route refusals (`401`/`403`/`404`) and transient errors stop replay and keep the
    /// remaining records in order on disk. The caller holds `wal_lock`.
    async fn replay_wal(&self, wal: &LocalDiskWal) -> AgentResult<()> {
        let pending = wal.read_all_sync().map_err(wal_failure("read"))?;
        let Some(&(last_segment, _)) = pending.last() else {
            return Ok(());
        };
        let total = pending.len();
        let mut unsent = Vec::new();
        for (_, record) in pending {
            if unsent.is_empty() {
                let Some(signal) = OtlpSignal::from_wal_key(&record.table) else {
                    continue;
                };
                if matches!(
                    self.send_raw_no_wal(signal, &record.payload, 1).await,
                    Ok(SendOutcome::Delivered | SendOutcome::DroppedPayload)
                ) {
                    continue;
                }
            }
            unsent.push(record);
        }
        if unsent.len() == total {
            return Ok(());
        }
        wal.compact_through(last_segment)
            .map_err(wal_failure("compact"))?;
        for record in &unsent {
            wal.append_sync(record).map_err(wal_failure("rewrite"))?;
        }
        Ok(())
    }

    /// Number of batches currently buffered in memory.
    pub fn queue_depth(&self) -> usize {
        self.state.lock().queue.len()
    }

    /// Bytes currently buffered in the disk WAL (0 if no WAL is configured).
    pub fn wal_buffered_bytes(&self) -> u64 {
        self.wal.as_ref().map_or(0, |w| w.buffered_bytes())
    }

    /// Counts of batches/records dropped due to queue bounds.
    pub fn dropped_counts(&self) -> DroppedCounts {
        let guard = self.state.lock();
        DroppedCounts {
            batches: guard.dropped_batches,
            records: guard.dropped_records,
        }
    }

    /// Returns `true` if no export has failed yet or the last success was within 5 minutes.
    pub fn healthy(&self) -> bool {
        let guard = self.state.lock();
        match (guard.last_export_ok, &guard.last_export_err) {
            (None, None) => true,
            (Some(ok), _) => Utc::now().signed_duration_since(ok).num_seconds() < 300,
            (None, Some(_)) => false,
        }
    }

    /// Returns the most recent export error message, if any.
    pub fn last_error(&self) -> Option<String> {
        self.state.lock().last_export_err.clone()
    }

    async fn send_raw(
        &self,
        signal: OtlpSignal,
        raw_json: &[u8],
        record_count: u64,
    ) -> Result<(), ExportFailure> {
        match self.send_raw_no_wal(signal, raw_json, record_count).await {
            Ok(SendOutcome::Delivered) => {
                self.replay_spilled().await;
                Ok(())
            }
            Ok(SendOutcome::DroppedPayload | SendOutcome::RejectedAccess) => Ok(()),
            Err(error) => {
                let spilled = match &self.wal {
                    Some(wal) => self.spill(wal, signal, raw_json).await,
                    None => false,
                };
                Err(ExportFailure { error, spilled })
            }
        }
    }

    /// Keeps a batch that did not get through in the WAL; `false` when it does not fit.
    async fn spill(&self, wal: &LocalDiskWal, signal: OtlpSignal, raw_json: &[u8]) -> bool {
        let record = WalRecord {
            table: signal.wal_key().to_string(),
            payload: raw_json.to_vec(),
        };
        let _spilling = self.wal_lock.lock().await;
        let appended = wal.append(&record).await;
        if let Err(wal_err) = &appended {
            warn!(error = %wal_err, "OTLP retry WAL full or unwritable; dropping batch");
        }
        appended.is_ok()
    }

    /// Records a successful export and logs its batch statistics.
    fn note_export_ok(
        &self,
        signal: OtlpSignal,
        records: u64,
        raw_bytes: usize,
        gzip_bytes: usize,
        attempt: u32,
    ) {
        let mut guard = self.state.lock();
        guard.last_export_ok = Some(Utc::now());
        guard.last_export_err = None;
        // Shorthand fields keep the event on one line: llvm-cov maps the `name = value`
        // fields and message of a multi-line tracing macro to tracing's `log` fallback
        // branch, so those lines would read as never executed.
        let (message, signal) = ("exported OTLP batch", signal.path());
        debug!(message, signal, records, raw_bytes, gzip_bytes, attempt);
    }

    async fn send_raw_no_wal(
        &self,
        signal: OtlpSignal,
        raw_json: &[u8],
        record_count: u64,
    ) -> AgentResult<SendOutcome> {
        let compressed = gzip_bytes(raw_json)?;
        let url = format!("{}{}", self.config.base_url, signal.path());
        // Both failure arms return once `attempt` reaches `max_retries`.
        let mut attempt = 0u32;
        loop {
            let mut req = self
                .client
                .post(&url)
                .header("Content-Type", "application/json")
                .header("Content-Encoding", "gzip")
                .header("x-oneuptime-token", &self.config.token)
                .body(compressed.clone());
            if let Some(svc_tok) = &self.config.service_token {
                req = req.header("x-oneuptime-service-token", svc_tok);
            }
            match req.send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        self.note_export_ok(
                            signal,
                            record_count,
                            raw_json.len(),
                            compressed.len(),
                            attempt,
                        );
                        return Ok(SendOutcome::Delivered);
                    }
                    let retry_after_hdr = resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .map(ToString::to_string);
                    let snippet = read_error_snippet(resp).await;

                    if is_permanent_client_error(status) {
                        let is_payload = is_payload_client_error(status);
                        let (signal, status) = (signal.path(), status.as_u16());
                        let msg =
                            format!("OTLP export rejected with permanent HTTP {status}: {snippet}");
                        error!(signal, status, "dropping batch on permanent 4xx");
                        self.state.lock().last_export_err = Some(msg);
                        return Ok(if is_payload {
                            SendOutcome::DroppedPayload
                        } else {
                            SendOutcome::RejectedAccess
                        });
                    }

                    let msg = format!(
                        "OTLP export failed with HTTP {}: {}",
                        status.as_u16(),
                        snippet
                    );
                    self.state.lock().last_export_err = Some(msg.clone());
                    if attempt >= self.config.max_retries {
                        return Err(AgentError::Http(msg));
                    }
                    let ra = parse_retry_after(
                        retry_after_hdr.as_deref(),
                        Utc::now(),
                        MIN_RETRY_AFTER_SECS,
                        MAX_RETRY_AFTER_SECS,
                    );
                    let delay = compute_retry_delay(
                        attempt,
                        ra,
                        self.config.base_retry_delay,
                        self.config.max_retry_delay,
                    );
                    tokio::time::sleep(delay).await;
                }
                Err(err) => {
                    let msg = format!("OTLP transport error: {}", told_of_oneuptime(&err));
                    self.state.lock().last_export_err = Some(msg.clone());
                    if attempt >= self.config.max_retries {
                        return Err(AgentError::Http(msg));
                    }
                    let delay = compute_retry_delay(
                        attempt,
                        None,
                        self.config.base_retry_delay,
                        self.config.max_retry_delay,
                    );
                    tokio::time::sleep(delay).await;
                }
            }
            attempt += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{joined, scripted_otlp, LogCapture};
    use axum::body::Bytes;
    use axum::http::HeaderMap;
    use axum::routing::post;
    use axum::Router;
    use flate2::read::GzDecoder;
    use serde_json::json;
    use std::future::IntoFuture;
    use std::io::Read;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::tempdir;
    use tokio::net::TcpListener;
    use tokio::sync::Notify;

    async fn spawn_mock_otlp(
        mode: Arc<AtomicUsize>,
    ) -> Result<(String, Arc<Mutex<Vec<(String, String, String)>>>), Box<dyn std::error::Error>>
    {
        let received = Arc::new(Mutex::new(Vec::new()));
        let recv_logs = received.clone();
        let recv_metrics = received.clone();
        let mode_logs = mode.clone();
        let mode_metrics = mode.clone();

        let app = Router::new()
            .route(
                "/otlp/v1/logs",
                post(move |headers: HeaderMap, body: Bytes| {
                    let recv = recv_logs.clone();
                    let m = mode_logs.clone();
                    async move {
                        let step = m.fetch_add(1, Ordering::SeqCst);
                        if step == 0 {
                            return (
                                StatusCode::TOO_MANY_REQUESTS,
                                [("retry-after", "1")],
                                "slow down",
                            );
                        }
                        if step == 100 {
                            return (StatusCode::BAD_REQUEST, [("retry-after", "")], "bad schema");
                        }
                        let token = headers
                            .get("x-oneuptime-token")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        let mut dec = GzDecoder::new(&body[..]);
                        let mut text = String::new();
                        let _ = dec.read_to_string(&mut text);
                        recv.lock().push(("logs".to_string(), token, text));
                        (StatusCode::OK, [("retry-after", "")], "ok")
                    }
                }),
            )
            .route(
                "/otlp/v1/metrics",
                post(move |headers: HeaderMap, body: Bytes| {
                    let recv = recv_metrics.clone();
                    let m = mode_metrics.clone();
                    async move {
                        if m.load(Ordering::SeqCst) == 200 {
                            return (StatusCode::SERVICE_UNAVAILABLE, "down");
                        }
                        let token = headers
                            .get("x-oneuptime-token")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        let mut dec = GzDecoder::new(&body[..]);
                        let mut text = String::new();
                        let _ = dec.read_to_string(&mut text);
                        recv.lock().push(("metrics".to_string(), token, text));
                        (StatusCode::OK, "ok")
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok((format!("http://{addr}"), received))
    }

    #[tokio::test]
    async fn otlp_exporter_retries_429_drops_400_and_spills_to_wal(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mode = Arc::new(AtomicUsize::new(0));
        let (base_url, received) = spawn_mock_otlp(mode.clone()).await?;
        let dir = tempdir()?;

        let mut cfg = OtlpExporterConfig::new(&base_url, "ingest-token-1");
        cfg.service_token = Some("svc-tok".to_string());
        cfg.base_retry_delay = Duration::from_millis(10);
        cfg.max_retry_delay = Duration::from_millis(50);
        cfg.max_retries = 2;
        cfg.max_queued_batches = 2;
        cfg.wal_dir = Some(dir.path().to_path_buf());

        let exporter = OtlpExporter::new(cfg)?;
        assert!(exporter.healthy());
        assert!(format!("{exporter:?}").contains("OtlpExporter"));

        // 1. First attempt hits 429 + Retry-After: 1, second succeeds with gzipped payload.
        exporter.export_logs(&json!({"resourceLogs":[]}), 1).await?;
        assert!(exporter.healthy());
        assert_eq!(exporter.last_error(), None);
        assert_eq!(received.lock().len(), 1);
        assert_eq!(received.lock()[0].1, "ingest-token-1");

        // 2. Permanent 400 is dropped immediately without returning Err.
        mode.store(100, Ordering::SeqCst);
        exporter
            .export_logs(&json!({"resourceLogs":[{"bad":true}]}), 1)
            .await?;
        assert!(exporter
            .last_error()
            .as_deref()
            .unwrap_or("")
            .contains("400"));

        // 3. Persistent 503 spills batch to disk WAL; once recovered, drain_wal delivers it.
        mode.store(200, Ordering::SeqCst);
        let err = exporter
            .export_metrics(&json!({"resourceMetrics":[]}), 2)
            .await;
        assert!(err.is_err());
        assert!(exporter.wal_buffered_bytes() > 0);

        mode.store(10, Ordering::SeqCst);
        exporter.drain_wal().await?;
        assert_eq!(exporter.wal_buffered_bytes(), 0);
        assert_eq!(received.lock().len(), 2);
        assert_eq!(received.lock()[1].0, "metrics");

        // 4. Bounded in-memory queue drops oldest on overflow and flushes remainder.
        exporter.enqueue(OtlpSignal::Logs, &json!({"id": 1}), 5)?;
        exporter.enqueue(OtlpSignal::Logs, &json!({"id": 2}), 6)?;
        exporter.enqueue(OtlpSignal::Logs, &json!({"id": 3}), 7)?;
        assert_eq!(exporter.queue_depth(), 2);
        assert_eq!(
            exporter.dropped_counts(),
            DroppedCounts {
                batches: 1,
                records: 5
            }
        );
        exporter.flush().await?;
        assert_eq!(exporter.queue_depth(), 0);
        assert_eq!(received.lock().len(), 4);
        assert_eq!(
            OtlpSignal::from_wal_key("otlp_logs"),
            Some(OtlpSignal::Logs)
        );
        assert_eq!(
            OtlpSignal::from_wal_key("otlp_metrics"),
            Some(OtlpSignal::Metrics)
        );
        assert_eq!(OtlpSignal::from_wal_key("other"), None);
        Ok(())
    }

    #[tokio::test]
    async fn otlp_service_token_health_transport_failure_and_empty_wal_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Exporter without WAL: drain_wal is no-op, initially healthy, then unhealthy on transport err
        let mut cfg = OtlpExporterConfig::new("http://127.0.0.1:1", "tok");
        cfg.service_token = Some("svc-secret".to_string());
        cfg.max_retries = 1;
        cfg.base_retry_delay = Duration::from_millis(1);
        cfg.max_retry_delay = Duration::from_millis(5);
        let exp = OtlpExporter::new(cfg)?;
        assert!(exp.healthy());
        assert!(exp.last_error().is_none());
        assert_eq!(exp.wal_buffered_bytes(), 0);
        exp.drain_wal().await?;
        assert!(format!("{exp:?}").contains("OtlpExporter"));

        // Transport error exhausts retries -> marks unhealthy + records last_error
        let err = exp.export_logs(&json!({"resourceLogs": []}), 1).await;
        assert!(err.is_err());
        assert!(!exp.healthy());
        assert!(exp.last_error().is_some());

        // WAL spill + drain_wal when server is still down keeps WAL intact
        let dir = tempdir()?;
        let mut wal_cfg = OtlpExporterConfig::new("http://127.0.0.1:1", "tok");
        wal_cfg.wal_dir = Some(dir.path().to_path_buf());
        wal_cfg.max_retries = 0;
        let wal_exp = OtlpExporter::new(wal_cfg)?;
        let _ = wal_exp.export_metrics(&json!({"m": 1}), 1).await;
        assert!(wal_exp.wal_buffered_bytes() > 0);
        wal_exp.drain_wal().await?;
        assert!(wal_exp.wal_buffered_bytes() > 0);

        // Verify service_token header is sent on success
        let seen_svc: Arc<Mutex<Option<String>>> = Arc::default();
        let svc_c = Arc::clone(&seen_svc);
        let app = Router::new().route(
            "/otlp/v1/logs",
            post(move |headers: HeaderMap| {
                let s = Arc::clone(&svc_c);
                async move {
                    *s.lock() = headers
                        .get("x-oneuptime-service-token")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    StatusCode::OK
                }
            }),
        );
        let l = TcpListener::bind("127.0.0.1:0").await?;
        let addr = l.local_addr()?;
        tokio::spawn(axum::serve(l, app).into_future());
        let mut ok_cfg = OtlpExporterConfig::new(format!("http://{addr}"), "tok");
        ok_cfg.service_token = Some("svc-tok".to_string());
        let ok_exp = OtlpExporter::new(ok_cfg)?;
        ok_exp.export_logs(&json!({"resourceLogs": []}), 1).await?;
        assert_eq!(seen_svc.lock().as_deref(), Some("svc-tok"));
        assert!(ok_exp.healthy());
        Ok(())
    }

    #[test]
    fn wal_keys_round_trip_for_every_signal() {
        for signal in [OtlpSignal::Logs, OtlpSignal::Metrics] {
            assert_eq!(OtlpSignal::from_wal_key(signal.wal_key()), Some(signal));
        }
        assert_eq!(OtlpSignal::Logs.wal_key(), "otlp_logs");
    }

    #[test]
    fn retry_after_delay_is_clamped_and_jittered_by_at_most_a_quarter() {
        for _ in 0..50 {
            let short = compute_retry_delay(
                0,
                Some(Duration::from_millis(10)),
                Duration::from_millis(500),
                Duration::from_secs(30),
            );
            assert!(short >= Duration::from_secs(1), "{short:?}");
            assert!(short <= Duration::from_millis(1_250), "{short:?}");
        }
        let long = compute_retry_delay(
            0,
            Some(Duration::from_secs(3_600)),
            Duration::from_millis(500),
            Duration::from_secs(30),
        );
        assert_eq!(long, Duration::from_secs(MAX_RETRY_AFTER_SECS));
    }

    #[test]
    fn enqueue_keeps_an_oversized_batch_once_older_batches_are_gone(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut cfg = OtlpExporterConfig::new("http://127.0.0.1:1", "tok");
        cfg.max_queued_bytes = 8;
        let exporter = OtlpExporter::new(cfg)?;

        exporter.enqueue(OtlpSignal::Logs, &json!({"big": "payload"}), 2)?;
        assert_eq!(exporter.queue_depth(), 1);
        assert_eq!(exporter.dropped_counts(), DroppedCounts::default());

        exporter.enqueue(OtlpSignal::Metrics, &json!({"bigger": "payload"}), 3)?;
        assert_eq!(exporter.queue_depth(), 1);
        assert_eq!(
            exporter.dropped_counts(),
            DroppedCounts {
                batches: 1,
                records: 2
            }
        );
        Ok(())
    }

    #[test]
    fn new_fails_when_the_wal_dir_cannot_be_created() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let blocker = dir.path().join("file");
        std::fs::write(&blocker, b"")?;
        let mut cfg = OtlpExporterConfig::new("http://127.0.0.1:1", "tok");
        cfg.wal_dir = Some(blocker.join("wal"));
        let err = OtlpExporter::new(cfg)
            .err()
            .ok_or("a WAL below a regular file cannot open")?;
        assert!(
            err.to_string().contains("failed to open OTLP retry WAL"),
            "{err}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn drain_wal_reports_an_unreadable_wal_dir() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let wal_dir = dir.path().join("wal");
        let mut cfg = OtlpExporterConfig::new("http://127.0.0.1:1", "tok");
        cfg.wal_dir = Some(wal_dir.clone());
        let exporter = OtlpExporter::new(cfg)?;
        std::fs::remove_dir_all(&wal_dir)?;
        let err = exporter
            .drain_wal()
            .await
            .err()
            .ok_or("a missing WAL dir cannot be read")?;
        assert!(err.to_string().contains("failed to read OTLP WAL"), "{err}");
        Ok(())
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// An exporter with a WAL in `dir` that gives a batch up after one attempt.
    fn wal_exporter(base_url: &str, dir: &std::path::Path) -> AgentResult<OtlpExporter> {
        let mut cfg = OtlpExporterConfig::new(base_url, "tok");
        cfg.wal_dir = Some(dir.to_path_buf());
        cfg.max_retries = 0;
        OtlpExporter::new(cfg)
    }

    #[tokio::test]
    async fn a_batch_spilled_while_ingest_was_down_is_sent_once_another_gets_through() -> TestResult
    {
        let (base_url, accepted) = scripted_otlp(&[503]).await?;
        let dir = tempdir()?;
        let exporter = wal_exporter(&base_url, dir.path())?;

        assert!(exporter.export_logs(&json!({"n": 1}), 1).await.is_err());
        assert!(exporter.wal_buffered_bytes() > 0);
        exporter.export_logs(&json!({"n": 2}), 1).await?;
        assert_eq!(*accepted.lock(), [json!({"n": 2}), json!({"n": 1})]);
        assert_eq!(exporter.wal_buffered_bytes(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_replay_cut_short_sends_nothing_twice() -> TestResult {
        let dir = tempdir()?;
        let wal = LocalDiskWal::open(WalConfig::new(dir.path()))?;
        for n in 1..=3 {
            let table = OtlpSignal::Logs.wal_key().to_string();
            let payload = serde_json::to_vec(&json!({"n": n}))?;
            wal.append_sync(&WalRecord { table, payload })?;
        }
        drop(wal);
        // The first batch gets through, the second does not.
        let (base_url, accepted) = scripted_otlp(&[200, 503]).await?;
        let exporter = wal_exporter(&base_url, dir.path())?;

        exporter.drain_wal().await?;
        assert_eq!(*accepted.lock(), [json!({"n": 1})]);
        let left = LocalDiskWal::open(WalConfig::new(dir.path()))?.read_all_sync()?;
        let left: Vec<Vec<u8>> = left.into_iter().map(|(_, record)| record.payload).collect();
        assert_eq!(
            left,
            [
                serde_json::to_vec(&json!({"n": 2}))?,
                serde_json::to_vec(&json!({"n": 3}))?
            ]
        );

        exporter.drain_wal().await?;
        assert_eq!(
            *accepted.lock(),
            [json!({"n": 1}), json!({"n": 2}), json!({"n": 3})]
        );
        assert_eq!(exporter.wal_buffered_bytes(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn an_export_during_a_replay_neither_waits_for_it_nor_replays_again() -> TestResult {
        let dir = tempdir()?;
        let wal = LocalDiskWal::open(WalConfig::new(dir.path()))?;
        let table = OtlpSignal::Logs.wal_key().to_string();
        let payload = serde_json::to_vec(&json!({"n": 1}))?;
        wal.append_sync(&WalRecord { table, payload })?;
        drop(wal);
        // The replayed batch is held until the test lets it through.
        let (held, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let accepted = Arc::new(Mutex::new(Vec::<Value>::new()));
        let (held_tx, release_rx, sink) = (held.clone(), release.clone(), accepted.clone());
        let app = Router::new().route(
            "/otlp/v1/logs",
            post(move |body: Bytes| {
                let (held, release, sink) = (held_tx.clone(), release_rx.clone(), sink.clone());
                async move {
                    let mut text = String::new();
                    let _ = GzDecoder::new(&body[..]).read_to_string(&mut text);
                    let batch: Value = serde_json::from_str(&text).unwrap_or_default();
                    if batch == json!({"n": 1}) {
                        held.notify_one();
                        release.notified().await;
                    }
                    sink.lock().push(batch);
                    StatusCode::OK
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());
        let exporter = Arc::new(wal_exporter(&format!("http://{addr}"), dir.path())?);

        let replay = tokio::spawn({
            let exporter = exporter.clone();
            async move { exporter.drain_wal().await }
        });
        tokio::time::timeout(Duration::from_secs(10), held.notified()).await?;
        let second = json!({"n": 2});
        let export = exporter.export_logs(&second, 1);
        tokio::time::timeout(Duration::from_secs(10), export).await??;
        release.notify_one();
        joined(replay).await??;
        assert_eq!(*accepted.lock(), [json!({"n": 2}), json!({"n": 1})]);
        assert_eq!(exporter.wal_buffered_bytes(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_replay_that_fails_is_logged_and_leaves_the_export_that_got_through_ok() -> TestResult
    {
        let logs = LogCapture::start()?;
        let (base_url, accepted) = scripted_otlp(&[503]).await?;
        let dir = tempdir()?;
        let wal_dir = dir.path().join("wal");
        let exporter = wal_exporter(&base_url, &wal_dir)?;
        assert!(exporter.export_logs(&json!({"n": 1}), 1).await.is_err());
        std::fs::remove_dir_all(&wal_dir)?;

        exporter.export_logs(&json!({"n": 2}), 1).await?;
        assert_eq!(*accepted.lock(), [json!({"n": 2})]);
        let text = logs.text()?;
        assert!(
            text.contains("OTLP retry WAL replay failed")
                && text.contains("failed to read OTLP WAL"),
            "{text}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn drain_wal_discards_records_of_unknown_signals(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        LocalDiskWal::open(WalConfig::new(dir.path()))?.append_sync(&WalRecord {
            table: "otlp_traces".to_string(),
            payload: b"{}".to_vec(),
        })?;
        // Nothing listens on port 1: a record that was sent would fail and stay in the WAL.
        let mut cfg = OtlpExporterConfig::new("http://127.0.0.1:1", "tok");
        cfg.wal_dir = Some(dir.path().to_path_buf());
        cfg.max_retries = 0;
        let exporter = OtlpExporter::new(cfg)?;
        assert!(exporter.wal_buffered_bytes() > 0);

        exporter.drain_wal().await?;
        assert_eq!(exporter.wal_buffered_bytes(), 0);
        assert_eq!(exporter.last_error(), None);
        Ok(())
    }

    #[tokio::test]
    async fn failed_batch_that_does_not_fit_the_wal_is_dropped_with_a_warning(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let logs = LogCapture::start()?;
        let dir = tempdir()?;
        let mut cfg = OtlpExporterConfig::new("http://127.0.0.1:1", "tok");
        cfg.wal_dir = Some(dir.path().to_path_buf());
        cfg.wal_max_bytes = 1;
        cfg.max_retries = 0;
        let exporter = OtlpExporter::new(cfg)?;

        let err = exporter
            .export_logs(&json!({"resourceLogs": []}), 1)
            .await
            .err()
            .ok_or("nothing listens on port 1")?;
        assert!(err.to_string().contains("OTLP transport error"), "{err}");
        assert_eq!(exporter.wal_buffered_bytes(), 0);
        let text = logs.text()?;
        assert!(
            text.contains("OTLP retry WAL full or unwritable; dropping batch"),
            "{text}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn successful_export_logs_batch_statistics() -> Result<(), Box<dyn std::error::Error>> {
        let logs = LogCapture::start()?;
        let (base_url, received) = spawn_mock_otlp(Arc::new(AtomicUsize::new(10))).await?;
        let exporter = OtlpExporter::new(OtlpExporterConfig::new(&base_url, "tok"))?;
        exporter
            .export_metrics(&json!({"resourceMetrics": []}), 3)
            .await?;
        assert_eq!(received.lock().len(), 1);
        let text = logs.text()?;
        assert!(text.contains("exported OTLP batch"), "{text}");
        assert!(text.contains("records=3"), "{text}");
        assert!(text.contains("attempt=0"), "{text}");
        Ok(())
    }

    #[tokio::test]
    async fn permanent_client_error_logs_an_error_and_drops_the_batch(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let logs = LogCapture::start()?;
        let (base_url, received) = spawn_mock_otlp(Arc::new(AtomicUsize::new(100))).await?;
        let exporter = OtlpExporter::new(OtlpExporterConfig::new(&base_url, "tok"))?;
        exporter
            .export_logs(&json!({"resourceLogs": []}), 1)
            .await?;
        assert!(received.lock().is_empty());
        assert_eq!(
            exporter.last_error().as_deref(),
            Some("OTLP export rejected with permanent HTTP 400: bad schema")
        );
        let text = logs.text()?;
        assert!(text.contains("dropping batch on permanent 4xx"), "{text}");
        assert!(text.contains("status=400"), "{text}");
        Ok(())
    }

    #[test]
    fn otlp_exporter_config_redacts_tokens_in_debug() {
        let mut cfg = OtlpExporterConfig::new("https://oneuptime.example.com", "otlp-secret-tok");
        cfg.service_token = Some("otlp-service-secret-tok".to_string());
        let dbg = format!("{cfg:?}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("otlp-secret-tok"));
        assert!(!dbg.contains("otlp-service-secret-tok"));
    }

    #[tokio::test]
    async fn permanent_4xx_does_not_replay_or_wipe_spilled_wal_batches() -> TestResult {
        // 1) 503 spills batch #1 to WAL.
        // 2) 401, 403, 404, 400 on subsequent live exports MUST NOT trigger replay or delete WAL.
        // 3) 200 on live batch #6 replays batch #1 intact.
        let (base_url, accepted) = scripted_otlp(&[503, 401, 403, 404, 400, 200, 200]).await?;
        let dir = tempdir()?;
        let exporter = wal_exporter(&base_url, dir.path())?;

        assert!(exporter
            .export_logs_or_spill(&json!({"n": 1}), 1)
            .await
            .is_err());
        let buffered_after_spill = exporter.wal_buffered_bytes();
        assert!(buffered_after_spill > 0);

        for n in 2..=5 {
            exporter.export_logs_or_spill(&json!({"n": n}), 1).await?;
            assert_eq!(
                exporter.wal_buffered_bytes(),
                buffered_after_spill,
                "4xx refusal on batch {n} must not wipe spilled WAL records"
            );
        }
        assert!(accepted.lock().is_empty());

        exporter.export_logs_or_spill(&json!({"n": 6}), 1).await?;
        assert_eq!(*accepted.lock(), [json!({"n": 6}), json!({"n": 1})]);
        assert_eq!(exporter.wal_buffered_bytes(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn replay_preserves_remaining_wal_on_auth_refusal_and_drops_poison_payload() -> TestResult
    {
        let dir = tempdir()?;
        let wal = LocalDiskWal::open(WalConfig::new(dir.path()))?;
        for n in 1..=4 {
            let table = OtlpSignal::Logs.wal_key().to_string();
            let payload = serde_json::to_vec(&json!({"n": n}))?;
            wal.append_sync(&WalRecord { table, payload })?;
        }
        drop(wal);

        // Batch 1 delivered (200), batch 2 malformed payload (400 -> dropped), batch 3 refused
        // with 401 (stops replay, keeping batches 3 and 4 on disk).
        let (base_url, accepted) = scripted_otlp(&[200, 400, 401, 200, 200]).await?;
        let exporter = wal_exporter(&base_url, dir.path())?;

        exporter.replay_spilled().await;
        assert_eq!(*accepted.lock(), [json!({"n": 1})]);
        let left = LocalDiskWal::open(WalConfig::new(dir.path()))?.read_all_sync()?;
        let left: Vec<Vec<u8>> = left.into_iter().map(|(_, record)| record.payload).collect();
        assert_eq!(
            left,
            [
                serde_json::to_vec(&json!({"n": 3}))?,
                serde_json::to_vec(&json!({"n": 4}))?,
            ]
        );

        // Once auth recovers, batches 3 and 4 replay and drain the WAL.
        exporter.replay_spilled().await;
        assert_eq!(
            *accepted.lock(),
            [json!({"n": 1}), json!({"n": 3}), json!({"n": 4})]
        );
        assert_eq!(exporter.wal_buffered_bytes(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn oversized_error_body_is_truncated_to_bounded_snippet() -> TestResult {
        let huge = "E".repeat(128 * 1024);
        let app = Router::new().route(
            "/otlp/v1/logs",
            post(move || {
                let body = huge.clone();
                async move { (StatusCode::BAD_REQUEST, body) }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());

        let exporter = OtlpExporter::new(OtlpExporterConfig::new(format!("http://{addr}"), "tok"))?;
        exporter
            .export_logs_or_spill(&json!({"resourceLogs": []}), 1)
            .await?;
        let err = exporter.last_error().ok_or("expected last_error")?;
        assert!(err.ends_with(&"E".repeat(200)), "{err}");
        assert!(err.len() < 300, "snippet too long: {}", err.len());
        Ok(())
    }
}
