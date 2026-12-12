//! Shared gzipped OTLP-HTTP exporter with bounded in-memory queue, optional
//! disk-backed retry WAL (`ou-db-ch::LocalDiskWal`), `Retry-After` `[1s, 300s]`
//! honoring, and permanent-4xx drop semantics.

use crate::framework::{
    build_http_client, parse_retry_after, AgentError, AgentResult, MAX_RETRY_AFTER_SECS,
    MIN_RETRY_AFTER_SECS,
};
use chrono::{DateTime, Utc};
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_db_ch::{IngestBuffer, LocalDiskWal, WalConfig, WalRecord};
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
#[derive(Debug, Clone)]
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
        let jitter_cap_ms = (clamped.as_millis() / 4).min(10_000) as u64;
        let jitter_ms = if jitter_cap_ms > 0 {
            rng.gen_range(0..=jitter_cap_ms)
        } else {
            0
        };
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
        while !guard.queue.is_empty()
            && (guard.queue.len() >= self.config.max_queued_batches
                || guard.queued_bytes.saturating_add(estimated) > self.config.max_queued_bytes)
        {
            if let Some(oldest) = guard.queue.pop_front() {
                guard.queued_bytes = guard.queued_bytes.saturating_sub(oldest.raw_json.len());
                guard.dropped_batches += 1;
                guard.dropped_records += oldest.record_count;
            }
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
    /// spilling to the optional disk WAL if retries are exhausted.
    pub async fn export_logs(&self, payload: &Value, record_count: u64) -> AgentResult<()> {
        let raw_json = serde_json::to_vec(payload)?;
        self.send_raw(OtlpSignal::Logs, &raw_json, record_count)
            .await
    }

    /// Exports an OTLP metrics payload immediately (`POST <url>/otlp/v1/metrics`),
    /// spilling to the optional disk WAL if retries are exhausted.
    pub async fn export_metrics(&self, payload: &Value, record_count: u64) -> AgentResult<()> {
        let raw_json = serde_json::to_vec(payload)?;
        self.send_raw(OtlpSignal::Metrics, &raw_json, record_count)
            .await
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

    /// Replays persisted retry records from the disk WAL if present.
    pub async fn drain_wal(&self) -> AgentResult<()> {
        let Some(wal) = &self.wal else {
            return Ok(());
        };
        let pending = wal
            .read_all_sync()
            .map_err(|e| AgentError::Other(format!("failed to read OTLP WAL: {e}")))?;
        if pending.is_empty() {
            return Ok(());
        }
        let mut max_seg_id = 0u64;
        let mut all_ok = true;
        for (seg_id, record) in pending {
            max_seg_id = max_seg_id.max(seg_id);
            let Some(signal) = OtlpSignal::from_wal_key(&record.table) else {
                continue;
            };
            if self
                .send_raw_no_wal(signal, &record.payload, 1)
                .await
                .is_err()
            {
                all_ok = false;
                break;
            }
        }
        if all_ok && max_seg_id > 0 {
            let _ = wal.compact_through(max_seg_id);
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
    ) -> AgentResult<()> {
        match self.send_raw_no_wal(signal, raw_json, record_count).await {
            Ok(()) => Ok(()),
            Err(err) => {
                if let Some(wal) = &self.wal {
                    let record = WalRecord {
                        table: signal.wal_key().to_string(),
                        payload: raw_json.to_vec(),
                    };
                    if let Err(wal_err) = wal.append(&record).await {
                        warn!(error = %wal_err, "OTLP retry WAL full or unwritable; dropping batch");
                    }
                }
                Err(err)
            }
        }
    }

    async fn send_raw_no_wal(
        &self,
        signal: OtlpSignal,
        raw_json: &[u8],
        record_count: u64,
    ) -> AgentResult<()> {
        let compressed = gzip_bytes(raw_json)?;
        let url = format!("{}{}", self.config.base_url, signal.path());
        for attempt in 0..=self.config.max_retries {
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
                        let mut guard = self.state.lock();
                        guard.last_export_ok = Some(Utc::now());
                        guard.last_export_err = None;
                        debug!(
                            signal = signal.path(),
                            records = record_count,
                            raw_bytes = raw_json.len(),
                            gzip_bytes = compressed.len(),
                            attempt,
                            "exported OTLP batch"
                        );
                        return Ok(());
                    }
                    let retry_after_hdr = resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .map(ToString::to_string);
                    let body = resp.text().await.unwrap_or_default();
                    let snippet: String = body.chars().take(200).collect();

                    if is_permanent_client_error(status) {
                        let msg = format!(
                            "OTLP export rejected with permanent HTTP {}: {}",
                            status.as_u16(),
                            snippet
                        );
                        error!(
                            signal = signal.path(),
                            status = status.as_u16(),
                            "dropping batch on permanent 4xx"
                        );
                        self.state.lock().last_export_err = Some(msg);
                        return Ok(());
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
                    let msg = format!("OTLP transport error: {err}");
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
        }
        Err(AgentError::Http("OTLP retries exhausted".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;
    use axum::http::HeaderMap;
    use axum::routing::post;
    use axum::Router;
    use flate2::read::GzDecoder;
    use serde_json::json;
    use std::io::Read;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::tempdir;
    use tokio::net::TcpListener;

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
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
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
        let seen_svc = Arc::new(Mutex::new(false));
        let svc_c = Arc::clone(&seen_svc);
        let app = Router::new().route(
            "/otlp/v1/logs",
            post(move |headers: HeaderMap| {
                let s = Arc::clone(&svc_c);
                async move {
                    if headers
                        .get("x-oneuptime-service-token")
                        .and_then(|v| v.to_str().ok())
                        == Some("svc-tok")
                    {
                        *s.lock() = true;
                    }
                    StatusCode::OK
                }
            }),
        );
        let l = TcpListener::bind("127.0.0.1:0").await?;
        let addr = l.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(l, app).await;
        });
        let mut ok_cfg = OtlpExporterConfig::new(format!("http://{addr}"), "tok");
        ok_cfg.service_token = Some("svc-tok".to_string());
        let ok_exp = OtlpExporter::new(ok_cfg)?;
        ok_exp.export_logs(&json!({"resourceLogs": []}), 1).await?;
        assert!(*seen_svc.lock());
        assert!(ok_exp.healthy());
        Ok(())
    }
}
