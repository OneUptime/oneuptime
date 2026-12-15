//! Network device polling, batched result ingestion, and on-demand diagnostics
//! (`Ping`, `Traceroute`, `SNMP Walk`), matching:
//! - `packages/Probe/Jobs/NetworkDevice/FetchList.ts`
//! - `packages/Probe/Jobs/NetworkDevice/FetchDiagnostics.ts`
//! - `packages/Probe/Utils/NetworkDevice/NetworkDeviceResponseBatcher.ts`

use crate::batcher::is_retryable_client_error;
use crate::client::{ProbeApiClient, ProbeClientError};
use crate::config::ProbeConfig;
use crate::monitors::snmp::{poll_snmp_monitor, walk_oid_tree, SnmpPollConfig, SnmpWalkRequest};
use crate::monitors::MonitorExecutor;
use crate::wire::SnmpMonitorResponse;
use chrono::{SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use http::StatusCode;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, Notify, Semaphore};

/// Maximum serialized JSON bytes per network-device ingest batch (`4 MiB`).
pub const DEFAULT_MAX_NETWORK_DEVICE_BATCH_BYTES: usize = 4 * 1024 * 1024;
/// Default ping timeout borrowed when a device carries no SNMP timeout (`5s`).
pub const DEFAULT_DEVICE_PING_TIMEOUT_MS: u64 = 5_000;
/// Maximum diagnostics claimed per tick (`NETWORK_DEVICE_DIAGNOSTIC_CLAIM_LIMIT`).
pub const NETWORK_DEVICE_DIAGNOSTIC_CLAIM_LIMIT: usize = 10;
/// Concurrent diagnostics executed at once (`DIAGNOSTIC_CONCURRENCY`).
pub const DIAGNOSTIC_CONCURRENCY: usize = 5;

/// Reachability check verdict reported inside `NetworkDevicePollReport.pingResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceReachabilityCheck {
    /// Whether the device replied to ping/reachability check.
    pub is_online: bool,
    /// Average round-trip time in ms, or `null`.
    pub avg_rtt_ms: Option<f64>,
    /// Packet loss percentage (`0..=100`), or `null`.
    pub packet_loss_percent: Option<f64>,
    /// Failure summary when offline.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_cause: Option<String>,
}

/// Wire poll report posted to `/probe/network-device/response/ingest[-batch]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkDevicePollReport {
    /// Target `NetworkDevice` ID.
    pub network_device_id: String,
    /// True if reachable by ping OR SNMP walk.
    pub is_online: bool,
    /// Mode actually executed (`"ping"` or `"snmp"`).
    pub poll_mode: String,
    /// ICMP/reachability check outcome.
    pub ping_response: DeviceReachabilityCheck,
    /// SNMP poll outcome when `poll_mode == "snmp"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snmp_response: Option<SnmpMonitorResponse>,
    /// ISO-8601 UTC timestamp when polled.
    pub monitored_at: String,
}

/// Device poll job returned in `POST /probe/network-device/list`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePollConfig {
    /// `NetworkDevice` ID.
    pub network_device_id: String,
    /// Optional project ID.
    #[serde(default)]
    pub project_id: Option<String>,
    /// Hostname or IP to ping (falls back to `snmpMonitor.hostname`).
    #[serde(default)]
    pub hostname: Option<String>,
    /// Requested mode (`"ping"` or `"snmp"`).
    #[serde(default)]
    pub poll_mode: Option<String>,
    /// Opt-in ARP/FDB endpoint collection flag.
    #[serde(default)]
    pub collect_endpoints: bool,
    /// Opt-in optical transceiver collection flag.
    #[serde(default)]
    pub collect_transceivers: bool,
    /// Hydrated SNMP configuration for `"snmp"` mode.
    #[serde(default)]
    pub snmp_monitor: Option<Value>,
}

/// Parsed response of `POST /probe/network-device/list`.
#[derive(Debug, Clone)]
pub struct DevicePollBatch {
    /// Claimed devices due for polling.
    pub devices: Vec<DevicePollConfig>,
    /// Whether the server filled the batch (more devices may still be due).
    pub is_full_batch: bool,
}

impl DevicePollBatch {
    /// Parses the JSON response of `/probe/network-device/list`.
    pub fn from_json(body: &Value, requested_limit: usize) -> Self {
        let devices: Vec<DevicePollConfig> = body
            .get("devices")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        serde_json::from_value::<DevicePollConfig>(item.clone()).ok()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let is_full_batch = body
            .get("isFullBatch")
            .and_then(Value::as_bool)
            .unwrap_or(devices.len() >= requested_limit && requested_limit > 0);
        Self {
            devices,
            is_full_batch,
        }
    }
}

/// Polls a single network device (ping and optional SNMP walk in parallel) and returns
/// its [`NetworkDevicePollReport`], or `None` if both `networkDeviceId` and host are missing.
pub async fn poll_network_device(
    executor: &MonitorExecutor,
    device: &DevicePollConfig,
) -> Option<NetworkDevicePollReport> {
    if device.network_device_id.trim().is_empty() {
        return None;
    }
    let snmp_cfg = device.snmp_monitor.as_ref().map(|v| {
        let mut cfg = SnmpPollConfig::from_json(v);
        cfg.get_chunk_size = executor.snmp_get_chunk_size();
        cfg
    });
    let host = device
        .hostname
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            snmp_cfg
                .as_ref()
                .map(|c| c.hostname.trim())
                .filter(|s| !s.is_empty())
        })?
        .to_string();

    let poll_mode = resolve_poll_mode(device, snmp_cfg.as_ref());
    let ping_timeout = snmp_cfg
        .as_ref()
        .map(|c| c.timeout)
        .unwrap_or_else(|| Duration::from_millis(DEFAULT_DEVICE_PING_TIMEOUT_MS));

    let ping_fut = executor.check_device_reachability(&host, ping_timeout);
    let snmp_fut = async {
        if poll_mode == "snmp" {
            if let Some(mut cfg) = snmp_cfg {
                if cfg.hostname.trim().is_empty() {
                    cfg.hostname = host.clone();
                }
                return Some(poll_snmp_monitor(&cfg).await);
            }
        }
        None
    };

    let ((ping_online, avg_rtt_ms, packet_loss_percent, failure_cause, _), snmp_response) =
        tokio::join!(ping_fut, snmp_fut);

    let is_online = ping_online || snmp_response.as_ref().is_some_and(|s| s.is_online);
    Some(NetworkDevicePollReport {
        network_device_id: device.network_device_id.clone(),
        is_online,
        poll_mode: poll_mode.to_string(),
        ping_response: DeviceReachabilityCheck {
            is_online: ping_online,
            avg_rtt_ms,
            packet_loss_percent,
            failure_cause,
        },
        snmp_response,
        monitored_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

fn resolve_poll_mode(device: &DevicePollConfig, snmp_cfg: Option<&SnmpPollConfig>) -> &'static str {
    match device.poll_mode.as_deref() {
        Some("snmp") if snmp_cfg.is_some() => "snmp",
        Some("snmp") => {
            tracing::warn!(
                device_id = %device.network_device_id,
                "Device handed out for SNMP poll without an SNMP config; pinging only"
            );
            "ping"
        }
        Some("ping") => "ping",
        _ => {
            if snmp_cfg.is_some_and(|c| !c.hostname.trim().is_empty()) {
                "snmp"
            } else {
                "ping"
            }
        }
    }
}

/// Runs one on-demand network device diagnostic (`Ping`, `Traceroute`, `SNMP Walk`)
/// and returns its JSON report ready for `POST /probe/network-device-diagnostic/response/ingest`.
pub async fn run_network_device_diagnostic(
    executor: &MonitorExecutor,
    job: &Value,
) -> Option<Value> {
    let id = job
        .get("id")
        .or_else(|| job.get("_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let diagnostic_type = job
        .get("diagnosticType")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let hostname = job
        .get("hostname")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();

    if hostname.is_empty() {
        return Some(json!({
            "networkDeviceDiagnosticId": id,
            "status": "Failed",
            "statusMessage": "This device has no hostname or IP address to reach."
        }));
    }

    match diagnostic_type {
        "Ping" => {
            if is_forbidden_ping_target(hostname) {
                return Some(json!({
                    "networkDeviceDiagnosticId": id,
                    "status": "Failed",
                    "statusMessage": format!("\"{hostname}\" is not a valid hostname or IP address.")
                }));
            }
            let timeout = Duration::from_millis(
                job.get("timeoutInMs")
                    .and_then(Value::as_u64)
                    .filter(|&ms| ms >= 100)
                    .unwrap_or(DEFAULT_DEVICE_PING_TIMEOUT_MS),
            );
            let (is_online, avg_rtt_ms, packet_loss_percent, failure_cause, ping_resp) =
                executor.check_device_reachability(hostname, timeout).await;
            let packets_sent = ping_resp.as_ref().map(|p| p.packets_sent).unwrap_or(5);
            let packets_received = ping_resp
                .as_ref()
                .map(|p| p.packets_received)
                .unwrap_or(if is_online { packets_sent } else { 0 });
            Some(json!({
                "networkDeviceDiagnosticId": id,
                "status": "Completed",
                "pingResult": {
                    "isOnline": is_online,
                    "packetsSent": packets_sent,
                    "packetsReceived": packets_received,
                    "packetLossPercent": packet_loss_percent,
                    "minRttMs": ping_resp.as_ref().and_then(|p| p.min_round_trip_time_in_ms),
                    "avgRttMs": avg_rtt_ms,
                    "maxRttMs": ping_resp.as_ref().and_then(|p| p.max_round_trip_time_in_ms),
                    "stdDevRttMs": ping_resp.as_ref().and_then(|p| p.jitter_in_ms),
                    "failureCause": failure_cause,
                }
            }))
        }
        "Traceroute" => {
            let timeout = Duration::from_millis(
                job.get("timeoutInMs")
                    .and_then(Value::as_u64)
                    .filter(|&ms| ms >= 500)
                    .unwrap_or(30_000),
            );
            let trace = executor.trace_network_path(hostname, timeout).await;
            Some(json!({
                "networkDeviceDiagnosticId": id,
                "status": "Completed",
                "traceRouteResult": trace,
            }))
        }
        "SNMP Walk" => {
            let (Some(snmp_val), Some(walk_val)) = (job.get("snmpMonitor"), job.get("snmpWalk"))
            else {
                return Some(json!({
                    "networkDeviceDiagnosticId": id,
                    "status": "Failed",
                    "statusMessage": "The server sent this SNMP walk without the device's SNMP credentials, so there is nothing to walk it with."
                }));
            };
            let mut snmp_cfg = SnmpPollConfig::from_json(snmp_val);
            snmp_cfg.hostname = hostname.to_string();
            let walk_req: SnmpWalkRequest = match serde_json::from_value(walk_val.clone()) {
                Ok(req) => req,
                Err(err) => {
                    return Some(json!({
                        "networkDeviceDiagnosticId": id,
                        "status": "Failed",
                        "statusMessage": format!("Invalid SNMP walk request: {err}")
                    }));
                }
            };
            let walk_res = walk_oid_tree(&snmp_cfg, &walk_req).await;
            Some(json!({
                "networkDeviceDiagnosticId": id,
                "status": "Completed",
                "snmpWalkResult": walk_res,
            }))
        }
        other => Some(json!({
            "networkDeviceDiagnosticId": id,
            "status": "Failed",
            "statusMessage": format!("Unsupported diagnostic type \"{other}\". This probe supports Ping, Traceroute and SNMP Walk.")
        })),
    }
}

fn is_forbidden_ping_target(host: &str) -> bool {
    if host.parse::<std::net::IpAddr>().is_ok() {
        return false;
    }
    host.starts_with('-')
        || host
            .chars()
            .any(|c| matches!(c, '@' | ':' | '[' | ']' | '/') || c.is_whitespace())
}

// ---------------------------------------------------------------------------
// NetworkDeviceResponseBatcher (#11922)
// ---------------------------------------------------------------------------

/// Configuration for [`NetworkDeviceResponseBatcher`].
#[derive(Debug, Clone)]
pub struct NetworkDeviceBatcherConfig {
    /// Maximum reports per batch (`1..=100`, default `25`).
    pub batch_size: usize,
    /// Periodic flush delay (`0` flushes immediately, default `500ms`).
    pub flush_interval: Duration,
    /// Maximum queued reports (`1..=50_000`, default `1000`).
    pub max_queue_size: usize,
    /// Maximum serialized JSON bytes per batch (default `4 MiB`).
    pub max_batch_bytes: usize,
    /// Retry attempts on transient failures.
    pub max_retries: u32,
    /// Base exponential backoff delay.
    pub base_retry_delay: Duration,
    /// Maximum retry delay.
    pub max_retry_delay: Duration,
    /// Duration to bypass `/ingest-batch` after receiving 404/405.
    pub batch_fallback_ttl: Duration,
    /// Parallelism for single-item `/ingest` fallback.
    pub fallback_concurrency: usize,
    /// Maximum simultaneous in-flight batch uploads.
    pub max_concurrent_flushes: usize,
}

impl NetworkDeviceBatcherConfig {
    /// Constructs configuration from [`ProbeConfig`].
    pub fn from_probe_config(cfg: &ProbeConfig) -> Self {
        Self {
            batch_size: cfg.network_device_ingest_batch_size.clamp(1, 100),
            flush_interval: Duration::from_millis(cfg.network_device_ingest_flush_interval_ms),
            max_queue_size: cfg.network_device_ingest_max_queue_size.max(1),
            max_batch_bytes: DEFAULT_MAX_NETWORK_DEVICE_BATCH_BYTES,
            max_retries: 3,
            base_retry_delay: Duration::from_millis(250),
            max_retry_delay: Duration::from_secs(10),
            batch_fallback_ttl: Duration::from_secs(5 * 60),
            fallback_concurrency: 10,
            max_concurrent_flushes: 4,
        }
    }
}

struct QueuedDeviceReport {
    device_id: String,
    payload: Value,
    estimated_bytes: usize,
    tx: oneshot::Sender<Result<(), String>>,
}

#[derive(Default)]
struct DeviceBatcherState {
    items: VecDeque<QueuedDeviceReport>,
    queued_bytes: usize,
    batch_unsupported_until: Option<Instant>,
    in_flight: usize,
}

/// Bounded response batcher for `POST /probe/network-device/response/ingest-batch`.
#[derive(Clone)]
pub struct NetworkDeviceResponseBatcher {
    client: ProbeApiClient,
    config: NetworkDeviceBatcherConfig,
    state: Arc<Mutex<DeviceBatcherState>>,
    flush_sem: Arc<Semaphore>,
    drain_done: Arc<Notify>,
    dropped_count: Arc<AtomicU64>,
}

impl std::fmt::Debug for NetworkDeviceResponseBatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkDeviceResponseBatcher")
            .field("config", &self.config)
            .field("pending", &self.pending_count())
            .field("dropped_count", &self.dropped_count())
            .finish()
    }
}

impl NetworkDeviceResponseBatcher {
    /// Creates a new network-device response batcher.
    pub fn new(client: ProbeApiClient, config: NetworkDeviceBatcherConfig) -> Self {
        let max_flushes = config.max_concurrent_flushes.max(1);
        Self {
            client,
            config,
            state: Arc::new(Mutex::new(DeviceBatcherState::default())),
            flush_sem: Arc::new(Semaphore::new(max_flushes)),
            drain_done: Arc::new(Notify::new()),
            dropped_count: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Pending reports waiting in queue.
    pub fn pending_count(&self) -> usize {
        self.state.lock().items.len()
    }

    /// Total dropped reports (queue full or exhausted retries).
    pub fn dropped_count(&self) -> u64 {
        self.dropped_count.load(Ordering::Relaxed)
    }

    /// Whether `/ingest-batch` is bypassed due to 404/405 rolling-upgrade fallback.
    pub fn is_batch_fallback_active(&self) -> bool {
        self.state
            .lock()
            .batch_unsupported_until
            .is_some_and(|until| Instant::now() < until)
    }

    /// Enqueues a [`NetworkDevicePollReport`] and awaits its delivery.
    pub async fn enqueue(&self, report: NetworkDevicePollReport) -> Result<(), String> {
        let device_id = report.network_device_id.clone();
        let payload = serde_json::to_value(&report)
            .map_err(|e| format!("failed to serialize device poll report: {e}"))?;
        let estimated_bytes = serde_json::to_vec(&payload)
            .map(|v| v.len())
            .unwrap_or(512)
            .min(self.config.max_batch_bytes);

        let (tx, rx) = oneshot::channel();
        let trigger_now;
        let spawn_timer;
        {
            let mut guard = self.state.lock();
            if guard.items.len() >= self.config.max_queue_size {
                self.dropped_count.fetch_add(1, Ordering::Relaxed);
                return Err(format!(
                    "Reporting the poll of network device {device_id} to OneUptime failed: Network device poll ingest buffer is full ({} pending reports)",
                    self.config.max_queue_size
                ));
            }
            let was_empty = guard.items.is_empty();
            guard.items.push_back(QueuedDeviceReport {
                device_id,
                payload,
                estimated_bytes,
                tx,
            });
            guard.queued_bytes = guard.queued_bytes.saturating_add(estimated_bytes);
            trigger_now = self.config.flush_interval.is_zero()
                || guard.items.len() >= self.config.batch_size
                || guard.queued_bytes >= self.config.max_batch_bytes;
            spawn_timer = !trigger_now && was_empty;
        }

        if trigger_now {
            self.spawn_drain();
        } else if spawn_timer {
            let this = self.clone();
            let delay = self.config.flush_interval;
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                this.spawn_drain();
            });
        }

        rx.await
            .unwrap_or_else(|_| Err("network device batcher channel closed".to_string()))
    }

    /// Flushes all pending reports and waits for every in-flight batch to finish.
    pub async fn flush(&self) {
        loop {
            let notified = self.drain_done.notified();
            let has_items = {
                let guard = self.state.lock();
                if guard.items.is_empty() && guard.in_flight == 0 {
                    return;
                }
                !guard.items.is_empty()
            };
            if has_items {
                self.spawn_drain();
            }
            notified.await;
        }
    }

    fn slice_next_batch(&self) -> Vec<QueuedDeviceReport> {
        let mut guard = self.state.lock();
        let max_items = self.config.batch_size.max(1);
        let mut batch = Vec::new();
        let mut batch_bytes = 0usize;
        while batch.len() < max_items {
            let fits = |front: &mut QueuedDeviceReport| {
                batch.is_empty()
                    || batch_bytes.saturating_add(front.estimated_bytes)
                        <= self.config.max_batch_bytes
            };
            let Some(item) = guard.items.pop_front_if(fits) else {
                break;
            };
            batch_bytes = batch_bytes.saturating_add(item.estimated_bytes);
            guard.queued_bytes = guard.queued_bytes.saturating_sub(item.estimated_bytes);
            batch.push(item);
        }
        if !batch.is_empty() {
            guard.in_flight = guard.in_flight.saturating_add(1);
        }
        batch
    }

    fn spawn_drain(&self) {
        while let Ok(permit) = self.flush_sem.clone().try_acquire_owned() {
            let batch = self.slice_next_batch();
            if batch.is_empty() {
                drop(permit);
                break;
            }
            let this = self.clone();
            tokio::spawn(async move {
                this.deliver_batch(batch).await;
                drop(permit);
                let should_continue = {
                    let mut guard = this.state.lock();
                    guard.in_flight = guard.in_flight.saturating_sub(1);
                    let remaining = !guard.items.is_empty();
                    if !remaining && guard.in_flight == 0 {
                        this.drain_done.notify_waiters();
                    }
                    remaining
                };
                if should_continue {
                    this.spawn_drain();
                } else {
                    this.drain_done.notify_waiters();
                }
            });
        }
    }

    async fn deliver_batch(&self, batch: Vec<QueuedDeviceReport>) {
        if self.is_batch_fallback_active() {
            self.deliver_individually(batch).await;
            return;
        }
        let payloads: Vec<Value> = batch.iter().map(|i| i.payload.clone()).collect();
        for attempt in 0..=self.config.max_retries {
            match self.client.ingest_network_device_batch(&payloads).await {
                Ok(()) => {
                    for item in batch {
                        let _ = item.tx.send(Ok(()));
                    }
                    return;
                }
                Err(ProbeClientError::HttpStatus { status, .. })
                    if status == StatusCode::NOT_FOUND
                        || status == StatusCode::METHOD_NOT_ALLOWED =>
                {
                    self.state.lock().batch_unsupported_until =
                        Some(Instant::now() + self.config.batch_fallback_ttl);
                    self.deliver_individually(batch).await;
                    return;
                }
                Err(ProbeClientError::HttpStatus { status, .. })
                    if (status == StatusCode::BAD_REQUEST
                        || status == StatusCode::PAYLOAD_TOO_LARGE)
                        && batch.len() > 1 =>
                {
                    self.deliver_individually(batch).await;
                    return;
                }
                Err(err)
                    if is_retryable_client_error(&err) && attempt < self.config.max_retries =>
                {
                    let delay = self.retry_delay(attempt, &err);
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                }
                Err(err) => {
                    self.dropped_count
                        .fetch_add(batch.len() as u64, Ordering::Relaxed);
                    let reason = err.to_string();
                    for item in batch {
                        let _ = item.tx.send(Err(format!(
                            "Reporting the poll of network device {} to OneUptime failed: {reason}",
                            item.device_id
                        )));
                    }
                    return;
                }
            }
        }
    }

    async fn deliver_individually(&self, batch: Vec<QueuedDeviceReport>) {
        let conc = self.config.fallback_concurrency.max(1);
        stream::iter(batch)
            .for_each_concurrent(conc, |item| async move {
                self.deliver_single(item).await;
            })
            .await;
    }

    async fn deliver_single(&self, item: QueuedDeviceReport) {
        for attempt in 0..=self.config.max_retries {
            match self
                .client
                .ingest_network_device_single(&item.payload)
                .await
            {
                Ok(()) => {
                    let _ = item.tx.send(Ok(()));
                    return;
                }
                Err(err)
                    if is_retryable_client_error(&err) && attempt < self.config.max_retries =>
                {
                    let delay = self.retry_delay(attempt, &err);
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                }
                Err(err) => {
                    self.dropped_count.fetch_add(1, Ordering::Relaxed);
                    let _ = item.tx.send(Err(format!(
                        "Reporting the poll of network device {} to OneUptime failed: {err}",
                        item.device_id
                    )));
                    return;
                }
            }
        }
    }

    fn retry_delay(&self, attempt: u32, err: &ProbeClientError) -> Duration {
        if let ProbeClientError::HttpStatus {
            retry_after: Some(ra),
            ..
        } = err
        {
            return (*ra).min(self.config.max_retry_delay);
        }
        let factor = 1u32.checked_shl(attempt.min(16)).unwrap_or(u32::MAX);
        self.config
            .base_retry_delay
            .saturating_mul(factor)
            .min(self.config.max_retry_delay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::snmp::{
        decode_snmp_message, encode_snmp_v1_v2c_message, SnmpValue, SnmpVarbind, PDU_GET_RESPONSE,
    };
    use crate::test_support::{probe_client, serve};
    use axum::{extract::State, routing::post, Json, Router};
    use ou_config::EnvSource;
    use std::sync::atomic::AtomicUsize;
    use tokio::net::UdpSocket;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn polls_snmp_device_and_runs_snmp_walk_diagnostic() -> TestResult {
        let sock = UdpSocket::bind("127.0.0.1:0").await?;
        let snmp_addr = sock.local_addr()?;
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
        let agent = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    recv = sock.recv_from(&mut buf) => {
                        let Ok((len, peer)) = recv else { break };
                        let Ok(req) = decode_snmp_message(&buf[..len]) else { continue };
                        let vbs = if req.pdu_tag == crate::monitors::snmp::PDU_GET_REQUEST {
                            vec![SnmpVarbind {
                                oid: "1.3.6.1.2.1.1.1.0".to_string(),
                                value: SnmpValue::OctetString(b"Edge Router".to_vec()),
                            }]
                        } else {
                            let asked = req.varbinds.first().map(|v| v.oid.as_str()).unwrap_or("");
                            if asked == "1.3.6.1.2.1.1" {
                                vec![SnmpVarbind {
                                    oid: "1.3.6.1.2.1.1.1.0".to_string(),
                                    value: SnmpValue::OctetString(b"Edge Router".to_vec()),
                                }]
                            } else {
                                vec![SnmpVarbind {
                                    oid: asked.to_string(),
                                    value: SnmpValue::EndOfMibView,
                                }]
                            }
                        };
                        if let Ok(pkt) = encode_snmp_v1_v2c_message(
                            req.version,
                            req.community.as_deref().unwrap_or("public"),
                            PDU_GET_RESPONSE,
                            req.request_id,
                            0,
                            0,
                            &vbs,
                        ) {
                            let _ = sock.send_to(&pkt, peer).await;
                        }
                    }
                }
            }
        });

        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("PROBE_ID", "probe-nd"),
            ("PROBE_KEY", "a-strong-random-key-for-nd"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let exec = MonitorExecutor::from_config(&cfg);

        // 1. Network device poll (SNMP + ping in parallel).
        let device: DevicePollConfig = serde_json::from_value(json!({
            "networkDeviceId": "dev-1",
            "hostname": "127.0.0.1",
            "pollMode": "snmp",
            "snmpMonitor": {
                "snmpVersion": "2c",
                "hostname": "127.0.0.1",
                "port": snmp_addr.port(),
                "communityString": "public",
                "timeout": 1500
            }
        }))?;
        let report = poll_network_device(&exec, &device)
            .await
            .ok_or("expected device report")?;
        assert!(report.is_online);
        assert_eq!(report.poll_mode, "snmp");
        assert!(report.snmp_response.as_ref().is_some_and(|s| s.is_online));

        // 2. On-demand SNMP Walk diagnostic.
        let diag = run_network_device_diagnostic(
            &exec,
            &json!({
                "id": "diag-1",
                "hostname": "127.0.0.1",
                "diagnosticType": "SNMP Walk",
                "snmpMonitor": {
                    "snmpVersion": "2c",
                    "port": snmp_addr.port(),
                    "communityString": "public"
                },
                "snmpWalk": {
                    "rootOid": "1.3.6.1.2.1.1",
                    "maxOids": 10,
                    "timeBudgetInMs": 5000,
                    "requestTimeoutInMs": 1500,
                    "maxRepetitions": 10,
                    "pauseBetweenRequestsInMs": 0
                }
            }),
        )
        .await
        .ok_or("expected diagnostic report")?;
        assert_eq!(diag["status"], "Completed");
        assert_eq!(diag["snmpWalkResult"]["stopReason"], "complete");
        assert_eq!(diag["snmpWalkResult"]["rows"][0]["value"], "Edge Router");

        // 3. Unsupported diagnostic type reports Failed cleanly.
        let bad = run_network_device_diagnostic(
            &exec,
            &json!({
                "id": "diag-2",
                "hostname": "127.0.0.1",
                "diagnosticType": "Teleport"
            }),
        )
        .await
        .ok_or("expected failed report")?;
        assert_eq!(bad["status"], "Failed");

        let _ = stop_tx.send(());
        let _ = agent.await;
        Ok(())
    }

    #[tokio::test]
    async fn network_device_batcher_falls_back_on_404() -> TestResult {
        #[derive(Clone, Default)]
        struct St {
            single_hits: Arc<AtomicUsize>,
        }
        let st = St::default();
        let app = Router::new()
            .route(
                "/probe-ingest/probe/network-device/response/ingest-batch",
                post(|| async { StatusCode::NOT_FOUND }),
            )
            .route(
                "/probe-ingest/probe/network-device/response/ingest",
                post(|State(s): State<St>| async move {
                    s.single_hits.fetch_add(1, Ordering::SeqCst);
                    Json(json!({ "ok": true }))
                }),
            )
            .with_state(st.clone());
        let client = probe_client(&format!("http://{}", serve(app).await?))?;
        let batcher = NetworkDeviceResponseBatcher::new(
            client,
            NetworkDeviceBatcherConfig {
                batch_size: 2,
                flush_interval: Duration::ZERO,
                max_queue_size: 10,
                max_batch_bytes: DEFAULT_MAX_NETWORK_DEVICE_BATCH_BYTES,
                max_retries: 1,
                base_retry_delay: Duration::from_millis(1),
                max_retry_delay: Duration::from_millis(10),
                batch_fallback_ttl: Duration::from_secs(60),
                fallback_concurrency: 2,
                max_concurrent_flushes: 2,
            },
        );
        batcher
            .enqueue(NetworkDevicePollReport {
                network_device_id: "dev-99".to_string(),
                is_online: true,
                poll_mode: "ping".to_string(),
                ping_response: DeviceReachabilityCheck {
                    is_online: true,
                    avg_rtt_ms: Some(1.5),
                    packet_loss_percent: Some(0.0),
                    failure_cause: None,
                },
                snmp_response: None,
                monitored_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            })
            .await?;
        batcher.flush().await;
        assert!(batcher.is_batch_fallback_active());
        assert_eq!(st.single_hits.load(Ordering::SeqCst), 1);
        Ok(())
    }
}
