//! Network device polling, batched result ingestion, and on-demand diagnostics
//! (`Ping`, `Traceroute`, `SNMP Walk`), matching:
//! - `packages/Probe/Jobs/NetworkDevice/FetchList.ts`
//! - `packages/Probe/Jobs/NetworkDevice/FetchDiagnostics.ts`
//! - `packages/Probe/Utils/NetworkDevice/NetworkDeviceResponseBatcher.ts`

use crate::batcher::{is_retryable_client_error, MAX_QUEUED_BYTES, NETWORK_DEVICE_BATCHES};
use crate::client::{ProbeApiClient, ProbeClientError};
use crate::config::ProbeConfig;
use crate::monitors::network_path::DEFAULT_MAX_HOPS;
use crate::monitors::ping::{Echoes, DEVICE_RETRIES};
use crate::monitors::snmp::{
    poll_snmp_monitor, walk_oid_tree, SnmpPollConfig, SnmpWalkRequest, GLOBAL_SNMP_INVENTORY_CACHE,
};
use crate::monitors::MonitorExecutor;
use crate::unreadable;
use crate::wire::{PingFallback, SnmpMonitorResponse};
use chrono::{SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use http::StatusCode;
use ou_runtime::faults::essential;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, Notify, Semaphore};

#[cfg(test)]
#[path = "network_device_contract_tests.rs"]
mod contract_tests;
#[cfg(test)]
#[path = "network_device_coverage_tests.rs"]
mod coverage_tests;

/// Maximum serialized JSON bytes per network-device ingest batch (`4 MiB`).
pub const DEFAULT_MAX_NETWORK_DEVICE_BATCH_BYTES: usize = 4 * 1024 * 1024;
/// Default ping timeout borrowed when a device carries no SNMP timeout (`5s`).
pub const DEFAULT_DEVICE_PING_TIMEOUT_MS: u64 = 5_000;
/// How long one poll reads a device over SNMP at most.
const LONGEST_SNMP_READING: Duration = Duration::from_secs(60 * 60);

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
    /// Original DNS hostname when the device was polled by DNS name and resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_host: Option<String>,
    /// Resolved IP literal for `resolved_host` (absent when polled directly by IP literal).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_address: Option<String>,
    /// Number of echo packets sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packets_sent: Option<u32>,
    /// Number of echo replies received.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packets_received: Option<u32>,
    /// Set when the probe, which cannot ping, connected to a port of the device instead. What
    /// nothing answered then says nothing of the device (#17751).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ping_fallback: Option<PingFallback>,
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
        cfg.collect_transceivers = device.collect_transceivers || cfg.collect_transceivers;
        cfg.collect_endpoints = device.collect_endpoints || cfg.collect_endpoints;
        cfg.inventory_cache_key = Some(inventory_cache_key(device, &cfg));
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
    let ping_port = if executor.is_icmp_fallback_active() {
        executor.icmp_fallback_port()
    } else {
        80
    };

    // One lookup that fails does not make a device Down, however its SNMP is set.
    let snmp_retries = snmp_cfg.as_ref().map_or(0, |cfg| cfg.retries);
    let retries = snmp_retries.max(DEVICE_RETRIES);
    let host_check = executor
        .resolve_monitor_target_host(&host, ping_port, ping_timeout, retries)
        .await;

    let ping_fut = async {
        match &host_check {
            Ok(approved_ips) => {
                executor
                    .check_polled_device(&host, approved_ips, ping_timeout)
                    .await
            }
            Err(refusal) => DeviceReachabilityCheck {
                is_online: false,
                avg_rtt_ms: None,
                packet_loss_percent: Some(100.0),
                failure_cause: Some(refusal.failure_cause.clone()),
                resolved_host: None,
                resolved_address: None,
                packets_sent: Some(0),
                packets_received: Some(0),
                ping_fallback: None,
            },
        }
    };
    let snmp_fut = async {
        if poll_mode != "snmp" {
            return None;
        }
        let mut cfg = snmp_cfg?;
        if cfg.hostname.trim().is_empty() {
            cfg.hostname = host.clone();
        }
        let snmp_host_matches_device = cfg.hostname.trim().eq_ignore_ascii_case(&host);
        let snmp_check = if snmp_host_matches_device {
            host_check.clone()
        } else {
            executor
                .resolve_monitor_target_host(&cfg.hostname, cfg.port, cfg.timeout, cfg.retries)
                .await
        };
        let approved_ips = match snmp_check {
            Ok(ips) => ips,
            Err(refusal) => {
                return Some(SnmpMonitorResponse {
                    is_online: false,
                    failure_cause: refusal.failure_cause,
                    is_timeout: Some(refusal.is_timeout),
                    ..SnmpMonitorResponse::default()
                });
            }
        };
        if let Some(ip) = executor.filter_approved_ips(&approved_ips).first() {
            cfg.hostname = ip.to_string();
        }
        Some(read_within(LONGEST_SNMP_READING, poll_snmp_monitor(&cfg)).await)
    };

    let (ping_response, snmp_response) = tokio::join!(ping_fut, snmp_fut);

    let is_online = ping_response.is_online || snmp_response.as_ref().is_some_and(|s| s.is_online);
    Some(NetworkDevicePollReport {
        network_device_id: device.network_device_id.clone(),
        is_online,
        poll_mode: poll_mode.to_string(),
        ping_response,
        snmp_response,
        monitored_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

/// What `reading` a device over SNMP comes to. One that takes longer than `longest` is broken off:
/// the device is reported with what its ping said, and with the reason why there is no more.
async fn read_within(
    longest: Duration,
    reading: impl Future<Output = SnmpMonitorResponse>,
) -> SnmpMonitorResponse {
    let read = tokio::time::timeout(longest, reading).await;
    read.unwrap_or_else(|_| SnmpMonitorResponse {
        is_online: false,
        failure_cause: format!(
            "Reading this device over SNMP took longer than {} minutes, so the probe stopped.",
            longest.as_secs() / 60
        ),
        is_timeout: Some(true),
        ..SnmpMonitorResponse::default()
    })
}

/// What is kept of `device` between its polls is kept under this name.
fn inventory_cache_key(device: &DevicePollConfig, config: &SnmpPollConfig) -> String {
    let context = config.v3_auth.as_ref();
    let context = context.map_or("", |auth| auth.context_name.as_str());
    let host = match config.hostname.trim() {
        "" => device.hostname.as_deref().unwrap_or("").trim(),
        host => host,
    };
    format!(
        "{}:{host}:{}:{context}",
        device.network_device_id, config.port
    )
}

/// Has the next poll of `device` read again what it is and what it is cabled to. What its last
/// one read did not reach OneUptime, which would wait an hour for it.
pub(crate) fn read_inventory_again(device: &DevicePollConfig) {
    if let Some(config) = &device.snmp_monitor {
        let config = SnmpPollConfig::from_json(config);
        GLOBAL_SNMP_INVENTORY_CACHE.forget(&inventory_cache_key(device, &config));
    }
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

/// Whose diagnostic `job` is. One without an id cannot be reported.
fn diagnostic_id(job: &Value) -> Option<&str> {
    job.get("id")
        .or_else(|| job.get("_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

/// The report of a diagnostic that the probe's own code failed in. One that was claimed is always
/// answered: whoever asked for it would wait for nothing.
pub(crate) fn unread_diagnostic(job: &Value) -> Option<Value> {
    Some(json!({
        "networkDeviceDiagnosticId": diagnostic_id(job)?,
        "status": "Failed",
        "statusMessage": unreadable::not_read("this device"),
    }))
}

/// What a person who asked for a ping is told by a probe that cannot send one.
fn without_ping(port: u16, has_answered: bool) -> String {
    let answer = if has_answered {
        "and the device answered."
    } else {
        "and nothing came back. That does not say whether the device is up."
    };
    format!("This probe cannot send pings: its page says why. It connected to TCP port {port} of the device instead, {answer}")
}

/// Runs one on-demand network device diagnostic (`Ping`, `Traceroute`, `SNMP Walk`)
/// and returns its JSON report ready for `POST /probe/network-device-diagnostic/response/ingest`.
pub async fn run_network_device_diagnostic(
    executor: &MonitorExecutor,
    job: &Value,
) -> Option<Value> {
    let id = diagnostic_id(job)?.to_string();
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
            let ping_port = if executor.is_icmp_fallback_active() {
                executor.icmp_fallback_port()
            } else {
                80
            };
            let approved_ips = match executor
                .resolve_monitor_target_host(hostname, ping_port, timeout, 0)
                .await
            {
                Ok(ips) => ips,
                Err(refusal) => {
                    return Some(json!({
                        "networkDeviceDiagnosticId": id,
                        "status": "Failed",
                        "statusMessage": refusal.failure_cause,
                    }));
                }
            };
            // Once: somebody waits for the answer.
            let echoes = Echoes::OF_A_CHECK;
            let (reach, ping_response) = executor
                .check_device_reachability_pinned(hostname, &approved_ips, timeout, echoes, 0)
                .await;
            // `NetworkDeviceDiagnosticPingResult`: without packets when ping could not run.
            let cause = match &reach.ping_fallback {
                Some(instead) => without_ping(instead.port, reach.is_online),
                None => reach.failure_cause.unwrap_or_default(),
            };
            let mut result = json!({ "isOnline": reach.is_online, "failureCause": cause });
            if let Some(packets) = ping_response {
                result["pingResponse"] = json!(packets);
            }
            Some(json!({
                "networkDeviceDiagnosticId": id,
                "status": "Completed",
                "pingResult": result,
            }))
        }
        "Traceroute" => {
            let timeout = Duration::from_millis(
                job.get("timeoutInMs")
                    .and_then(Value::as_u64)
                    .filter(|&ms| ms >= 500)
                    .unwrap_or(30_000),
            );
            let approved_ips = match executor
                .validate_monitor_target_host(hostname, 80, timeout, 0)
                .await
            {
                Ok(ips) => ips,
                Err(refusal) => {
                    return Some(json!({
                        "networkDeviceDiagnosticId": id,
                        "status": "Failed",
                        "statusMessage": refusal.failure_cause,
                    }));
                }
            };
            let max_hops = job
                .get("maxHops")
                .and_then(Value::as_u64)
                .and_then(|hops| u32::try_from(hops).ok())
                .filter(|&hops| hops > 0)
                .unwrap_or(DEFAULT_MAX_HOPS);
            let trace = executor
                .trace_network_path_pinned(hostname, approved_ips.as_deref(), max_hops, timeout)
                .await;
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
            let approved_ips = match executor
                .resolve_monitor_target_host(
                    &snmp_cfg.hostname,
                    snmp_cfg.port,
                    snmp_cfg.timeout,
                    snmp_cfg.retries,
                )
                .await
            {
                Ok(ips) => ips,
                Err(refusal) => {
                    return Some(json!({
                        "networkDeviceDiagnosticId": id,
                        "status": "Failed",
                        "statusMessage": refusal.failure_cause,
                    }));
                }
            };
            if let Some(ip) = executor.filter_approved_ips(&approved_ips).first() {
                snmp_cfg.hostname = ip.to_string();
            }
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
    /// Maximum queued reports (`1..=20_000`, default `1000`).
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
        let state = Arc::new(Mutex::new(DeviceBatcherState::default()));
        let queue = Arc::downgrade(&state);
        NETWORK_DEVICE_BATCHES.observe_queue(move || {
            queue.upgrade().map(|state| {
                let state = state.lock();
                (state.items.len(), state.queued_bytes)
            })
        });
        Self {
            client,
            config,
            state,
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
        let estimated_bytes = serde_json::to_vec(&payload).map(|v| v.len()).unwrap_or(512);

        let (tx, rx) = oneshot::channel();
        let trigger_now;
        let spawn_timer;
        {
            let mut guard = self.state.lock();
            let pending = guard.items.len();
            let bytes = guard.queued_bytes.saturating_add(estimated_bytes);
            if pending >= self.config.max_queue_size || pending > 0 && bytes > MAX_QUEUED_BYTES {
                self.dropped_count.fetch_add(1, Ordering::Relaxed);
                NETWORK_DEVICE_BATCHES.dropped(1, "queue_full");
                return Err(format!(
                    "Reporting the poll of network device {device_id} to OneUptime failed: Network device poll ingest buffer is full ({pending} pending reports)"
                ));
            }
            let was_empty = guard.items.is_empty();
            guard.items.push_back(QueuedDeviceReport {
                device_id,
                payload,
                estimated_bytes,
                tx,
            });
            guard.queued_bytes = bytes;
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
            tokio::spawn(essential("The report of the device polls", async move {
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
            }));
        }
    }

    async fn deliver_batch(&self, batch: Vec<QueuedDeviceReport>) {
        let started = Instant::now();
        let results = batch.len();
        let bytes: usize = batch.iter().map(|item| item.estimated_bytes).sum();
        let delivered = |outcome: &str| {
            NETWORK_DEVICE_BATCHES.delivered(outcome, results, bytes, started.elapsed());
        };
        if self.is_batch_fallback_active() {
            self.deliver_individually(batch).await;
            delivered("fallback");
            return;
        }
        let payloads: Vec<Value> = batch.iter().map(|i| i.payload.clone()).collect();
        for attempt in 0..=self.config.max_retries {
            match self.client.ingest_network_device_batch(&payloads).await {
                Ok(()) => {
                    delivered("success");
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
                    delivered("fallback");
                    return;
                }
                Err(ProbeClientError::HttpStatus { status, .. })
                    if (status == StatusCode::BAD_REQUEST
                        || status == StatusCode::PAYLOAD_TOO_LARGE)
                        && batch.len() > 1 =>
                {
                    self.deliver_individually(batch).await;
                    delivered("fallback");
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
                    NETWORK_DEVICE_BATCHES.dropped(batch.len(), "delivery_failed");
                    delivered("error");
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
                    NETWORK_DEVICE_BATCHES.dropped(1, "delivery_failed");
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
    use crate::monitors::network::HostResolver;
    use crate::monitors::ping::PingProgram;
    use crate::monitors::snmp::{
        decode_snmp_message, encode_snmp_v1_v2c_message, SnmpValue, SnmpVarbind, PDU_GET_RESPONSE,
    };
    use crate::test_support::{loopback_ssrf_policy, probe_client, serve, write_script};
    use async_trait::async_trait;
    use axum::{extract::State, routing::post, Json, Router};
    use ou_config::EnvSource;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::atomic::{AtomicU32, AtomicUsize};
    use tokio::net::UdpSocket;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test(start_paused = true)]
    async fn a_device_that_is_still_read_after_an_hour_is_reported_with_the_reason() {
        let read = read_within(LONGEST_SNMP_READING, std::future::pending()).await;
        assert!(!read.is_online);
        assert_eq!(read.is_timeout, Some(true));
        assert_eq!(
            read.failure_cause,
            "Reading this device over SNMP took longer than 60 minutes, so the probe stopped."
        );
    }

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
        let exec = MonitorExecutor::from_config(&cfg).with_ssrf_policy(loopback_ssrf_policy());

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
                    resolved_host: None,
                    resolved_address: None,
                    packets_sent: Some(5),
                    packets_received: Some(5),
                    ping_fallback: None,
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

    #[tokio::test]
    async fn polls_transceivers_fibre_channel_and_reuses_inventory_cache() -> TestResult {
        let mib: Vec<(&'static str, SnmpValue)> = vec![
            (
                "1.3.6.1.2.1.1.1.0",
                SnmpValue::OctetString(b"Cisco NX-OS 9.3".to_vec()),
            ),
            (
                "1.3.6.1.2.1.1.2.0",
                SnmpValue::ObjectIdentifier("1.3.6.1.4.1.9.12.3.1.3.1812".to_string()),
            ),
            (
                "1.3.6.1.2.1.1.5.0",
                SnmpValue::OctetString(b"san-core-01".to_vec()),
            ),
            // ifTable: 101 = Ethernet1/1, 201 = FC port 3/15 (ifType 56 = Fibre Channel)
            ("1.3.6.1.2.1.2.2.1.1.101", SnmpValue::Integer(101)),
            ("1.3.6.1.2.1.2.2.1.1.201", SnmpValue::Integer(201)),
            (
                "1.3.6.1.2.1.2.2.1.2.101",
                SnmpValue::OctetString(b"Ethernet1/1".to_vec()),
            ),
            (
                "1.3.6.1.2.1.2.2.1.2.201",
                SnmpValue::OctetString(b"FC port 3/15".to_vec()),
            ),
            ("1.3.6.1.2.1.2.2.1.3.101", SnmpValue::Integer(6)),
            ("1.3.6.1.2.1.2.2.1.3.201", SnmpValue::Integer(56)),
            ("1.3.6.1.2.1.2.2.1.7.101", SnmpValue::Integer(1)),
            ("1.3.6.1.2.1.2.2.1.7.201", SnmpValue::Integer(1)),
            ("1.3.6.1.2.1.2.2.1.8.101", SnmpValue::Integer(1)),
            ("1.3.6.1.2.1.2.2.1.8.201", SnmpValue::Integer(2)),
            // ENTITY-MIB entPhysicalTable (chassis + transceiver module + sensor)
            (
                "1.3.6.1.2.1.47.1.1.1.1.2.1",
                SnmpValue::OctetString(b"Chassis".to_vec()),
            ),
            (
                "1.3.6.1.2.1.47.1.1.1.1.2.1001",
                SnmpValue::OctetString(b"Ethernet1/1 Receive Power Sensor".to_vec()),
            ),
            ("1.3.6.1.2.1.47.1.1.1.1.4.1001", SnmpValue::Integer(1000)),
            ("1.3.6.1.2.1.47.1.1.1.1.5.1", SnmpValue::Integer(3)),
            ("1.3.6.1.2.1.47.1.1.1.1.5.1000", SnmpValue::Integer(9)),
            ("1.3.6.1.2.1.47.1.1.1.1.5.1001", SnmpValue::Integer(8)),
            (
                "1.3.6.1.2.1.47.1.1.1.1.7.1000",
                SnmpValue::OctetString(b"Ethernet1/1".to_vec()),
            ),
            (
                "1.3.6.1.2.1.47.1.1.1.1.11.1",
                SnmpValue::OctetString(b"CHASSIS-SN-1".to_vec()),
            ),
            (
                "1.3.6.1.2.1.47.1.1.1.1.11.1000",
                SnmpValue::OctetString(b"OPTIC-SN-1".to_vec()),
            ),
            (
                "1.3.6.1.2.1.47.1.1.1.1.12.1",
                SnmpValue::OctetString(b"Cisco".to_vec()),
            ),
            (
                "1.3.6.1.2.1.47.1.1.1.1.12.1000",
                SnmpValue::OctetString(b"Finisar".to_vec()),
            ),
            (
                "1.3.6.1.2.1.47.1.1.1.1.13.1",
                SnmpValue::OctetString(b"N9K-C93180YC".to_vec()),
            ),
            (
                "1.3.6.1.2.1.47.1.1.1.1.13.1000",
                SnmpValue::OctetString(b"FTLX1475D3BCL".to_vec()),
            ),
            // entAliasMappingIdentifier
            (
                "1.3.6.1.2.1.47.1.3.2.1.2.1000.0",
                SnmpValue::ObjectIdentifier("1.3.6.1.2.1.2.2.1.1.101".to_string()),
            ),
            // CISCO-ENTITY-SENSOR-MIB
            ("1.3.6.1.4.1.9.9.91.1.1.1.1.1.1001", SnmpValue::Integer(14)),
            ("1.3.6.1.4.1.9.9.91.1.1.1.1.2.1001", SnmpValue::Integer(9)),
            ("1.3.6.1.4.1.9.9.91.1.1.1.1.3.1001", SnmpValue::Integer(1)),
            ("1.3.6.1.4.1.9.9.91.1.1.1.1.4.1001", SnmpValue::Integer(-52)),
            ("1.3.6.1.4.1.9.9.91.1.1.1.1.5.1001", SnmpValue::Integer(1)),
            // CISCO-FC-FE-MIB
            ("1.3.6.1.4.1.9.9.289.1.1.2.1.3.201", SnmpValue::Integer(4)),
            ("1.3.6.1.4.1.9.9.289.1.1.2.1.7.201", SnmpValue::Integer(3)),
            (
                "1.3.6.1.4.1.9.9.289.1.2.1.1.6.201",
                SnmpValue::Counter32(42),
            ),
        ];

        fn cmp_oid(a: &str, b: &str) -> std::cmp::Ordering {
            let pa: Vec<u64> = a.split('.').filter_map(|s| s.parse().ok()).collect();
            let pb: Vec<u64> = b.split('.').filter_map(|s| s.parse().ok()).collect();
            pa.cmp(&pb)
        }

        let mut sorted_mib = mib;
        sorted_mib.sort_by(|a, b| cmp_oid(a.0, b.0));

        let entity_walks = Arc::new(AtomicUsize::new(0));
        let entity_walks_c = Arc::clone(&entity_walks);
        let uptime_ticks = Arc::new(AtomicU32::new(100_000));
        let uptime_ticks_c = Arc::clone(&uptime_ticks);

        let sock = UdpSocket::bind("127.0.0.1:0").await?;
        let snmp_addr = sock.local_addr()?;
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
        let agent = tokio::spawn(async move {
            let mut buf = [0u8; 8192];
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    recv = sock.recv_from(&mut buf) => {
                        let Ok((len, peer)) = recv else { break };
                        let Ok(req) = decode_snmp_message(&buf[..len]) else { continue };
                        let mut vbs = Vec::new();
                        if req.pdu_tag == crate::monitors::snmp::PDU_GET_REQUEST {
                            for vb in &req.varbinds {
                                if vb.oid == "1.3.6.1.2.1.1.3.0" {
                                    vbs.push(SnmpVarbind {
                                        oid: vb.oid.clone(),
                                        value: SnmpValue::TimeTicks(
                                            uptime_ticks_c.load(Ordering::SeqCst),
                                        ),
                                    });
                                } else if let Some((_, val)) =
                                    sorted_mib.iter().find(|(oid, _)| *oid == vb.oid)
                                {
                                    vbs.push(SnmpVarbind {
                                        oid: vb.oid.clone(),
                                        value: val.clone(),
                                    });
                                } else {
                                    vbs.push(SnmpVarbind {
                                        oid: vb.oid.clone(),
                                        value: SnmpValue::NoSuchObject,
                                    });
                                }
                            }
                        } else {
                            let asked = req.varbinds.first().map(|v| v.oid.as_str()).unwrap_or("");
                            // The revisions of the parts, which the read of the chassis and the
                            // first read of its optics ask for.
                            if asked.starts_with("1.3.6.1.2.1.47.1.1.1.1.8") {
                                entity_walks_c.fetch_add(1, Ordering::SeqCst);
                            }
                            if let Some((next_oid, val)) = sorted_mib
                                .iter()
                                .find(|(oid, _)| cmp_oid(oid, asked) == std::cmp::Ordering::Greater)
                            {
                                vbs.push(SnmpVarbind {
                                    oid: (*next_oid).to_string(),
                                    value: val.clone(),
                                });
                            } else {
                                vbs.push(SnmpVarbind {
                                    oid: asked.to_string(),
                                    value: SnmpValue::EndOfMibView,
                                });
                            }
                        }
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
            ("PROBE_ID", "probe-nd-xcvr"),
            ("PROBE_KEY", "a-strong-random-key-for-xcvr"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let exec = MonitorExecutor::from_config(&cfg).with_ssrf_policy(loopback_ssrf_policy());

        let device: DevicePollConfig = serde_json::from_value(json!({
            "networkDeviceId": "dev-xcvr-cache-test",
            "hostname": "127.0.0.1",
            "pollMode": "snmp",
            "collectTransceivers": true,
            "snmpMonitor": {
                "snmpVersion": "2c",
                "hostname": "127.0.0.1",
                "port": snmp_addr.port(),
                "communityString": "public",
                "timeout": 2000,
                "monitorInterfaces": true
            }
        }))?;

        // Poll 1: walks entPhysicalTable, populates entity_info, transceivers, and FC port.
        let r1 = poll_network_device(&exec, &device)
            .await
            .ok_or("expected first poll report")?;
        let snmp1 = r1.snmp_response.as_ref().ok_or("expected snmp_response")?;
        assert!(snmp1.is_online);
        assert_eq!(
            snmp1
                .entity_info
                .as_ref()
                .and_then(|v| v.get("manufacturer"))
                .and_then(Value::as_str),
            Some("Cisco")
        );
        let xcvrs1 = snmp1.transceivers.as_ref().ok_or("expected transceivers")?;
        assert_eq!(xcvrs1.len(), 1);
        assert_eq!(xcvrs1[0].interface_index, 101);
        assert_eq!(xcvrs1[0].measurements["rxPower"].readings[0].value, -5.2);
        let fc_iface1 = snmp1
            .interfaces
            .as_ref()
            .and_then(|list| list.iter().find(|i| i.interface_index == 201))
            .ok_or("expected FC interface 201")?;
        let fc1 = fc_iface1
            .fibre_channel
            .as_ref()
            .ok_or("expected fibre_channel metadata on interface 201")?;
        assert_eq!(fc1.port_type.as_deref(), Some("E"));
        assert_eq!(fc1.down_reason.as_deref(), Some("Hardware failure"));
        assert_eq!(
            fc1.counters.as_ref().and_then(|c| c.get("crcErrors")),
            Some(&42)
        );
        let walks_after_poll1 = entity_walks.load(Ordering::SeqCst);
        assert!(
            walks_after_poll1 > 0,
            "first poll must walk entPhysicalTable"
        );

        // Poll 2: higher sysUpTime -> hits inventory cache, skips entPhysicalTable walk!
        uptime_ticks.store(106_000, Ordering::SeqCst);
        let r2 = poll_network_device(&exec, &device)
            .await
            .ok_or("expected second poll report")?;
        let snmp2 = r2.snmp_response.as_ref().ok_or("expected snmp_response")?;
        assert!(snmp2.is_online);
        assert_eq!(
            snmp2
                .entity_info
                .as_ref()
                .and_then(|v| v.get("serialNumber"))
                .and_then(Value::as_str),
            Some("CHASSIS-SN-1")
        );
        assert_eq!(
            snmp2.transceivers.as_ref().map(Vec::len),
            Some(1),
            "the optics are read again"
        );
        assert_eq!(
            entity_walks.load(Ordering::SeqCst),
            walks_after_poll1,
            "second poll must reuse cached entPhysicalTable without re-walking"
        );

        let _ = stop_tx.send(());
        let _ = agent.await;
        Ok(())
    }

    #[test]
    fn device_reachability_check_serializes_resolved_host_address_and_packet_counts() -> TestResult
    {
        let dns_check = DeviceReachabilityCheck {
            is_online: true,
            avg_rtt_ms: Some(2.4),
            packet_loss_percent: Some(0.0),
            failure_cause: None,
            resolved_host: Some("core-sw-01.corp.example".to_string()),
            resolved_address: Some("10.20.0.1".to_string()),
            packets_sent: Some(5),
            packets_received: Some(5),
            ping_fallback: None,
        };
        let v = serde_json::to_value(&dns_check)?;
        assert_eq!(v["resolvedHost"], json!("core-sw-01.corp.example"));
        assert_eq!(v["resolvedAddress"], json!("10.20.0.1"));
        assert_eq!(v["packetsSent"], json!(5));
        assert_eq!(v["packetsReceived"], json!(5));

        let ip_check = DeviceReachabilityCheck {
            is_online: false,
            avg_rtt_ms: None,
            packet_loss_percent: Some(100.0),
            failure_cause: Some("no reply".to_string()),
            resolved_host: None,
            resolved_address: None,
            packets_sent: Some(5),
            packets_received: Some(0),
            ping_fallback: None,
        };
        let v_ip = serde_json::to_value(&ip_check)?;
        assert!(v_ip.get("resolvedHost").is_none());
        assert!(v_ip.get("resolvedAddress").is_none());
        assert_eq!(v_ip["packetsSent"], json!(5));
        assert_eq!(v_ip["packetsReceived"], json!(0));
        Ok(())
    }

    #[tokio::test]
    async fn the_route_to_a_device_is_traced_for_as_many_hops_as_the_server_says() -> TestResult {
        let dir = tempfile::tempdir()?;
        let script = "printf '%s\\n' \"$*\" >> \"$0.args\"\necho ' 1  10.0.0.9  0.5 ms'";
        let traceroute = write_script(dir.path(), "traceroute", script)?;
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("PROBE_ID", "probe-nd"),
            ("PROBE_KEY", "a-strong-random-key-for-nd"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let exec = MonitorExecutor::from_config(&cfg).with_traceroute_program(traceroute);
        for max_hops in [json!(12), Value::Null] {
            let job = json!({
                "id": "diagnostic-1",
                "diagnosticType": "Traceroute",
                "hostname": "10.0.0.9",
                "timeoutInMs": 30_000,
                "maxHops": max_hops
            });
            let report = run_network_device_diagnostic(&exec, &job).await;
            let report = report.ok_or("no report")?;
            let route = &report["traceRouteResult"]["traceRoute"];
            assert_eq!(route["isComplete"], json!(true), "{report}");
        }
        assert_eq!(
            std::fs::read_to_string(dir.path().join("traceroute.args"))?,
            "-n -m 12 -w 3 10.0.0.9\n-n -m 30 -w 3 10.0.0.9\n"
        );
        Ok(())
    }

    #[tokio::test]
    async fn global_probe_enforces_ssrf_and_pinning_for_device_poll_and_all_diagnostics(
    ) -> TestResult {
        #[derive(Debug)]
        struct FixedResolver(IpAddr);
        #[async_trait]
        impl HostResolver for FixedResolver {
            async fn lookup(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
                Ok(vec![SocketAddr::new(self.0, port)])
            }
        }

        // Live UDP SNMP sentinel + fake ping/traceroute scripts touching marker files to prove
        // refused targets never reach the network or spawn subprocesses.
        let udp_hits = Arc::new(AtomicUsize::new(0));
        let udp_sock = UdpSocket::bind("127.0.0.1:0").await?;
        let udp_port = udp_sock.local_addr()?.port();
        let udp_hits_bg = Arc::clone(&udp_hits);
        let udp_task = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            while udp_sock.recv_from(&mut buf).await.is_ok() {
                udp_hits_bg.fetch_add(1, Ordering::SeqCst);
            }
        });

        let dir = tempfile::tempdir()?;
        let ping_marker = dir.path().join("ping-invoked");
        let trace_marker = dir.path().join("trace-invoked");
        let ping_script = dir.path().join("ping");
        std::fs::write(
            &ping_script,
            format!("#!/bin/sh\ntouch '{}'\nexit 1\n", ping_marker.display()),
        )?;
        std::fs::set_permissions(&ping_script, std::fs::Permissions::from_mode(0o755))?;
        let trace_script = dir.path().join("traceroute");
        std::fs::write(
            &trace_script,
            format!(
                "#!/bin/sh\ntouch '{}'\necho 'traceroute to 93.184.216.34 (93.184.216.34), 15 hops max'\necho ' 1  10.96.0.1  0.4 ms'\necho ' 2  93.184.216.34  12.1 ms'\n",
                trace_marker.display()
            ),
        )?;
        std::fs::set_permissions(&trace_script, std::fs::Permissions::from_mode(0o755))?;

        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("PROBE_ID", "probe-nd-global"),
            ("PROBE_KEY", "a-strong-random-key-for-nd-global"),
            ("REGISTER_PROBE_KEY", "a-strong-register-key-nd-global"),
            ("BILLING_ENABLED", "true"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        assert!(!cfg.allow_private_network_monitors);
        let exec = MonitorExecutor::from_config(&cfg)
            .with_host_resolver(FixedResolver(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))))
            .with_ping_program(PingProgram::in_dir(dir.path(), Duration::from_secs(1)))
            .with_traceroute_program(trace_script.clone());

        for blocked in [
            "127.0.0.1",
            "169.254.169.254",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "kubernetes.default.svc.cluster.local",
            "rebinds-private.example",
        ] {
            // 1. poll_network_device (both ping and snmp modes) must refuse without contacting target.
            let dev: DevicePollConfig = serde_json::from_value(json!({
                "networkDeviceId": "dev-blocked",
                "hostname": blocked,
                "pollMode": "snmp",
                "snmpMonitor": {
                    "snmpVersion": "2c",
                    "hostname": blocked,
                    "port": udp_port,
                    "communityString": "public",
                    "timeout": 200
                }
            }))?;
            let rep = poll_network_device(&exec, &dev)
                .await
                .ok_or("expected poll report")?;
            assert!(
                !rep.is_online,
                "global probe must refuse poll_network_device for {blocked}"
            );
            assert!(rep.ping_response.resolved_address.is_none());
            assert!(rep.ping_response.failure_cause.is_some());
            assert!(rep.snmp_response.as_ref().is_some_and(|s| !s.is_online));

            // 2. All three diagnostic types must fail cleanly without touching the network.
            let ping_diag = run_network_device_diagnostic(
                &exec,
                &json!({ "id": "d-p", "diagnosticType": "Ping", "hostname": blocked }),
            )
            .await
            .ok_or("expected ping diag")?;
            assert_eq!(
                ping_diag["status"], "Failed",
                "Ping diagnostic must refuse {blocked}: {ping_diag}"
            );
            if blocked == "rebinds-private.example" {
                assert!(
                    !ping_diag["statusMessage"]
                        .as_str()
                        .unwrap_or_default()
                        .contains("10.0.0.5"),
                    "opaque error must not leak resolved internal IP: {ping_diag}"
                );
            }

            let trace_diag = run_network_device_diagnostic(
                &exec,
                &json!({ "id": "d-t", "diagnosticType": "Traceroute", "hostname": blocked }),
            )
            .await
            .ok_or("expected trace diag")?;
            assert_eq!(
                trace_diag["status"], "Failed",
                "Traceroute diagnostic must refuse {blocked}: {trace_diag}"
            );

            let walk_diag = run_network_device_diagnostic(
                &exec,
                &json!({
                    "id": "d-w",
                    "diagnosticType": "SNMP Walk",
                    "hostname": blocked,
                    "snmpMonitor": { "snmpVersion": "2c", "port": udp_port, "communityString": "public" },
                    "snmpWalk": { "rootOid": "1.3.6.1.2.1.1", "maxOids": 5, "timeBudgetInMs": 500, "requestTimeoutInMs": 200 }
                }),
            )
            .await
            .ok_or("expected walk diag")?;
            assert_eq!(
                walk_diag["status"], "Failed",
                "SNMP Walk diagnostic must refuse {blocked}: {walk_diag}"
            );
        }

        assert!(
            !ping_marker.exists(),
            "ping binary must never be spawned for SSRF-refused targets"
        );
        assert!(
            !trace_marker.exists(),
            "traceroute binary must never be spawned for SSRF-refused targets"
        );
        assert_eq!(
            udp_hits.load(Ordering::SeqCst),
            0,
            "SNMP packets must never be sent for SSRF-refused targets"
        );

        // 3. Traceroute diagnostic for an approved public target must pin the validated IP
        //    and redact private intermediate hops (`10.96.0.1`) on global probes.
        let public_exec = MonitorExecutor::from_config(&cfg)
            .with_host_resolver(FixedResolver(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))))
            .with_traceroute_program(trace_script);
        let pub_trace = run_network_device_diagnostic(
            &public_exec,
            &json!({
                "id": "d-pub-trace",
                "diagnosticType": "Traceroute",
                "hostname": "public-edge.example"
            }),
        )
        .await
        .ok_or("expected public trace")?;
        assert_eq!(pub_trace["status"], "Completed");
        let hops = pub_trace["traceRouteResult"]["traceRoute"]["hops"]
            .as_array()
            .ok_or("expected hops")?;
        assert_eq!(hops.len(), 2);
        assert!(
            hops[0]["address"].is_null(),
            "private intermediate hop 10.96.0.1 must be redacted on global probes: {hops:?}"
        );
        assert_eq!(hops[1]["address"], json!("93.184.216.34"));

        udp_task.abort();
        Ok(())
    }
}
