//! Probe heartbeat persistence and `/alive` control-plane responses (#14027, #14055).
//!
//! Ports Node's `API/ProbeIngest/Probe.ts` check-in bookkeeping and stores:
//! - [`parse_probe_interface_addresses`] & `ProbeInterfaceAddresses` PG/cache persistence
//!   (`"Probe"."interfaceIpAddresses"`, project probes only, `probe-interface-addresses-<id>` cache);
//! - [`ProbeReplicaDiagnosticsStore`] (`probe-replica-diagnostics:<probeId>` Valkey hash,
//!   300s TTL, max 200 replicas, 250ms fail-open timeout, clock-skew stamping);
//! - [`ProbeRecentProblemsStore`] (`probe-recent-problems:<probeId>` Valkey hash,
//!   24h TTL, max 20 replicas, secret redaction + line/disconnection merging);
//! - [`ProbeCheckInLogLines`] (`recentLogLines` on global probes -> `fleet-logs:probe`
//!   Valkey stream + `fleet-logs-replicas` hash);
//! - [`ProbeCheckInProcess`] (global probe `diagnostics` -> `fleet-processes` Valkey hash);
//! - [`ProbeRaisedLogLevel`] (`log-level-probe` from cache, global probes only);
//! - [`ProbeSelfMonitoring`] (`"GlobalConfig"."selfMonitoring"` + decrypted ingestion key,
//!   60s in-process cache, global probes only);
//! - Pending-work hint wire formatting (`pendingWork`, `pendingWorkRefreshInMs`,
//!   `pendingWorkDueInMs`) matching `ProbePendingWorkState.toResponse`.

use chrono::{DateTime, SecondsFormat, Utc};
use fred::prelude::Client as ValkeyClient;
use ou_cache::{
    valkey_hash_delete, valkey_hash_entries, valkey_hash_set_with_expiry,
    valkey_hash_set_with_expiry_and_len, valkey_stream_add_capped_with_expiry, CacheBackend,
};
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::probe_extras::{ProbePendingWork, ProbePendingWorkHints};
use ou_monitor::probe_store::canonical_address;
use ou_runtime::fleet_logs;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

mod problems_and_logs;
use problems_and_logs::parse_active_raised_log_level;
pub use problems_and_logs::*;
#[cfg(test)]
use problems_and_logs::{merge_recent_problems, parse_recent_problems_report};

// ============================================================================
// Constants (matching Node's Common/Types/Probe/* & Common/Server/Utils/*)
// ============================================================================

/// Check-in field carrying the probe's interface IP addresses.
pub const PROBE_INTERFACE_ADDRESSES_FIELD: &str = "probeInterfaceAddresses";
/// Maximum interface addresses kept on a probe row (`MAX_PROBE_INTERFACE_ADDRESSES`).
pub const MAX_PROBE_INTERFACE_ADDRESSES: usize = 64;
/// Maximum raw interface address entries inspected from one check-in (`MAX_PROBE_INTERFACE_ADDRESS_ENTRIES_READ`).
pub const MAX_PROBE_INTERFACE_ADDRESS_ENTRIES_READ: usize = 1024;
/// Separator used when serializing `Probe.interfaceIpAddresses` (`PROBE_INTERFACE_ADDRESS_SEPARATOR`).
pub const PROBE_INTERFACE_ADDRESS_SEPARATOR: &str = ", ";
/// Cache namespace for probe interface addresses (`probe-interface-addresses-<probeId>`).
pub const PROBE_INTERFACE_ADDRESSES_CACHE_NAMESPACE: &str = "probe-interface-addresses";
/// Cache TTL for interface address change suppression (1 hour).
pub const PROBE_INTERFACE_ADDRESSES_CACHE_TTL_SECS: u64 = 60 * 60;

/// Check-in field carrying per-replica self-diagnostics.
pub const PROBE_REPLICA_DIAGNOSTICS_FIELD: &str = "diagnostics";
/// Valkey key prefix for per-probe replica diagnostics hashes.
pub const PROBE_REPLICA_DIAGNOSTICS_KEY_PREFIX: &str = "probe-replica-diagnostics:";
/// TTL for replica diagnostics entries (5 minutes).
pub const PROBE_REPLICA_DIAGNOSTICS_TTL_SECS: i64 = 5 * 60;
/// Maximum replicas kept per probe in diagnostics hash.
pub const PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE: usize = 200;
pub(super) const MAX_REPLICA_DIAGNOSTICS_ID_LENGTH: usize = 128;
pub(super) const MAX_REPLICA_DIAGNOSTICS_HOSTNAME_LENGTH: usize = 255;
const MAX_REPLICA_DIAGNOSTICS_VERSION_LENGTH: usize = 100;
const MAX_REPLICA_DIAGNOSTICS_ERROR_LENGTH: usize = 500;

/// Check-in field carrying recent problems (warnings/errors, disconnections, startup settings).
pub const PROBE_RECENT_PROBLEMS_FIELD: &str = "recentProblems";
/// Valkey key prefix for per-probe recent problems hashes.
pub const PROBE_RECENT_PROBLEMS_KEY_PREFIX: &str = "probe-recent-problems:";
/// TTL for recent problems entries (24 hours).
pub const PROBE_RECENT_PROBLEMS_TTL_SECS: i64 = 24 * 60 * 60;
/// Maximum replicas kept per probe in recent problems hash.
pub const MAX_PROBE_RECENT_PROBLEMS_REPLICAS: usize = 20;
/// Maximum log lines retained per replica in recent problems.
pub const MAX_PROBE_RECENT_LOG_LINES: usize = 50;
/// Maximum length of a recent problem log line.
pub const MAX_PROBE_RECENT_LOG_LINE_LENGTH: usize = 1024;
/// Maximum disconnections retained per replica.
pub const MAX_PROBE_DISCONNECTIONS: usize = 20;
/// Maximum length of startup settings text.
pub const MAX_PROBE_STARTUP_SETTINGS_LENGTH: usize = 8 * 1024;
pub(super) const MAX_DISCONNECTION_ERROR_LENGTH: usize = 500;
pub(super) const MAX_SELF_TEST_ERROR_LENGTH: usize = 300;
pub(super) const MAX_FAILED_REQUEST_COUNT: u64 = 1_000_000_000;
pub(super) const MAX_ELAPSED_MS: u64 = 24 * 60 * 60 * 1000;

/// Check-in field carrying a global probe's recent warning/error log lines (`CHECK_IN_LOG_LINES_FIELD`).
pub const CHECK_IN_LOG_LINES_FIELD: &str = "recentLogLines";
/// Maximum check-in log lines processed per heartbeat.
pub const CHECK_IN_LOG_LINES_MAX: usize = 50;
/// Valkey stream key for global probe warning/error log lines (`fleet-logs:probe`).
pub const FLEET_LOG_PROBE_STREAM_KEY: &str = "fleet-logs:probe";
/// Valkey stream key for raised (INFO/DEBUG) global probe log lines (`fleet-logs-raised:probe`).
pub const FLEET_LOG_RAISED_PROBE_STREAM_KEY: &str = "fleet-logs-raised:probe";
/// Valkey hash tracking fleet log replicas (`fleet-logs-replicas`).
pub const FLEET_LOG_REPLICAS_KEY: &str = "fleet-logs-replicas";
/// Maximum entries kept in the probe fleet log stream.
pub const FLEET_LOG_STREAM_MAX_LENGTH: u64 = 2000;
/// Maximum entries kept in the raised probe fleet log stream.
pub const FLEET_LOG_RAISED_STREAM_MAX_LENGTH: u64 = 1000;

/// TTL for fleet log keys (25 hours).
pub const FLEET_LOG_TTL_SECS: i64 = 25 * 60 * 60;
pub(super) const FLEET_LOG_KEPT_FOR_MS: i64 = 24 * 60 * 60 * 1000;
pub(super) const FLEET_LOG_MAX_MESSAGE_LENGTH: usize = 2000;
pub(super) const FLEET_LOG_MAX_STACK_LENGTH: usize = 4000;
pub(super) const FLEET_LOG_MAX_REPLICA_LENGTH: usize = 255;

/// Valkey hash key for running fleet processes (`fleet-processes`).
pub const FLEET_PROCESSES_KEY: &str = "fleet-processes";
/// TTL for fleet processes hash (25.2 hours, matching `24h * 1.05`).
pub const FLEET_PROCESSES_TTL_SECS: i64 = 90_720;

/// Valkey/cache key holding a raised log level for global probes (`log-level-probe`).
pub const RAISED_LOG_LEVEL_PROBE_KEY: &str = "log-level-probe";
/// Maximum duration of a raised log level in minutes (4 hours).
pub(super) const MAX_RAISED_LOG_LEVEL_MINUTES: i64 = 240;

/// Refresh interval advertised in `/alive` and `/probe/pending-work` responses (10 seconds).
pub const PROBE_PENDING_WORK_REFRESH_INTERVAL_MS: u64 = 10_000;
/// Maximum due-in horizon advertised in `/alive` (`MAX_PROBE_PENDING_WORK_DUE_IN_MS`).
pub const MAX_PROBE_PENDING_WORK_DUE_IN_MS: i64 = 24 * 60 * 60 * 1000;

/// Strict fail-open timeout for ephemeral Valkey operations on `/alive` (250ms).
pub(super) const VALKEY_FAST_TIMEOUT: Duration = Duration::from_millis(250);
/// Write timeout for fleet process / fleet log streams (5s, matching Node).
const FLEET_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// In-process cache TTL for self-monitoring ingestion key lookups (60s).
pub(super) const SELF_MONITORING_CACHE_TTL: Duration = Duration::from_secs(60);

// ============================================================================
// 1. Interface Addresses (`ProbeInterfaceAddresses`)
// ============================================================================

fn is_prefix_length(text: &str) -> bool {
    !text.is_empty() && text.len() <= 3 && text.bytes().all(|b| b.is_ascii_digit())
}

fn is_local_scope_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_local_scope_ip(IpAddr::V4(mapped));
            }
            let seg0 = v6.segments()[0];
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || is_link_local
        }
    }
}

fn parse_interface_entry(entry: &Value) -> Option<String> {
    let text = entry.as_str()?.trim();
    let address_text = match text.find('/') {
        Some(slash) => {
            if !is_prefix_length(&text[slash + 1..]) {
                return None;
            }
            &text[..slash]
        }
        None => text,
    };
    let canonical = canonical_address(address_text)?;
    let parsed: IpAddr = canonical.parse().ok()?;
    if is_local_scope_ip(parsed) {
        return None;
    }
    Some(canonical)
}

fn compare_canonical_ips(a: &str, b: &str) -> std::cmp::Ordering {
    let a_v4 = a.parse::<std::net::Ipv4Addr>().ok();
    let b_v4 = b.parse::<std::net::Ipv4Addr>().ok();
    match (a_v4, b_v4) {
        (Some(av), Some(bv)) => av.octets().cmp(&bv.octets()),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.cmp(b),
    }
}

/// Parses `probeInterfaceAddresses` from a probe check-in body (`ProbeInterfaceAddressesUtil.read`).
///
/// Returns `None` when the field is absent or not an array (leaving stored addresses
/// untouched for older probes). Returns `Some(vec)` (possibly empty) for valid arrays.
pub fn parse_probe_interface_addresses(value: Option<&Value>) -> Option<Vec<String>> {
    let arr = value?.as_array()?;
    let mut kept = HashSet::new();
    for entry in arr.iter().take(MAX_PROBE_INTERFACE_ADDRESS_ENTRIES_READ) {
        if let Some(addr) = parse_interface_entry(entry) {
            kept.insert(addr);
        }
    }
    let mut sorted: Vec<String> = kept.into_iter().collect();
    sorted.sort_by(|a, b| compare_canonical_ips(a, b));
    sorted.truncate(MAX_PROBE_INTERFACE_ADDRESSES);
    Some(sorted)
}

// ============================================================================
// 2. Replica Diagnostics (`ProbeReplicaDiagnosticsStore`)
// ============================================================================

fn read_bounded_string(value: Option<&Value>, max_len: usize) -> Option<String> {
    let s = value?.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    Some(s.chars().take(max_len).collect())
}

pub(super) fn read_non_negative_u64(value: Option<&Value>) -> u64 {
    match value.and_then(Value::as_f64) {
        Some(n) if n.is_finite() && n >= 0.0 => n.floor() as u64,
        _ => 0,
    }
}

pub(super) fn read_nullable_non_negative_u64(value: Option<&Value>) -> Option<u64> {
    let n = value?.as_f64()?;
    (n.is_finite() && n >= 0.0).then_some(n.floor() as u64)
}

fn read_iso_timestamp(value: Option<&Value>, fallback: DateTime<Utc>) -> DateTime<Utc> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(fallback)
}

pub(super) fn read_optional_iso_timestamp(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| {
            dt.with_timezone(&Utc)
                .to_rfc3339_opts(SecondsFormat::Millis, true)
        })
}

fn read_probe_config_env_prefix(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?.trim();
    let rest = text.strip_prefix("GLOBAL_PROBE_")?;
    if rest.is_empty() || rest.len() > 3 {
        return None;
    }
    let bytes = rest.as_bytes();
    if !bytes[0].is_ascii_digit() || bytes[0] == b'0' {
        return None;
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(text.to_string())
}

const MAX_PROBE_EGRESS_ERROR_LENGTH: usize = 500;
const MAX_PROBE_EGRESS_HELD_MONITORS: u64 = 1_000_000;

/// Reads a replica's egress report as Node's `ProbeEgressUtil.read` reads it:
/// `{ reachable, hasReached, lostAt, error, holdsResults, heldMonitorCount, checkedAt }`.
fn sanitize_egress(value: Option<&Value>) -> Option<Value> {
    let obj = value?.as_object()?;
    let reachable = obj.get("reachable")?.as_bool()?;
    let has_reached = obj.get("hasReached")?.as_bool()?;
    let checked_at = read_optional_iso_timestamp(obj.get("checkedAt"))?;
    let lost_at = read_optional_iso_timestamp(obj.get("lostAt"));
    let error = read_bounded_string(obj.get("error"), MAX_PROBE_EGRESS_ERROR_LENGTH);
    let holds_results = obj.get("holdsResults").and_then(Value::as_bool) == Some(true);
    let held_monitor_count = match obj.get("heldMonitorCount").and_then(Value::as_f64) {
        Some(n) if n.is_finite() && n > 0.0 => {
            (n.floor() as u64).min(MAX_PROBE_EGRESS_HELD_MONITORS)
        }
        _ => 0,
    };
    Some(json!({
        "reachable": reachable,
        "hasReached": has_reached,
        "lostAt": lost_at,
        "error": error,
        "holdsResults": holds_results,
        "heldMonitorCount": held_monitor_count,
        "checkedAt": checked_at,
    }))
}

fn sanitize_helm_deployment(value: Option<&Value>) -> Option<Value> {
    let obj = value?.as_object()?;
    let mut out = Map::new();
    for key in ["probeName", "autoscaler", "namespace", "releaseName"] {
        if let Some(v) = read_bounded_string(obj.get(key), 128) {
            out.insert(key.to_string(), Value::String(v));
        }
    }
    for key in ["minReplicas", "maxReplicas"] {
        if let Some(n) = read_nullable_non_negative_u64(obj.get(key)) {
            out.insert(key.to_string(), json!(n));
        }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

/// Validates and bounds a replica diagnostics payload sent on `POST /alive`
/// (`parseProbeReplicaDiagnostics`), stamping `receivedAt` and `clockSkewMs`.
pub fn parse_probe_replica_diagnostics(raw: &Value, now: DateTime<Utc>) -> Option<Value> {
    let obj = raw.as_object()?;
    let instance_id =
        read_bounded_string(obj.get("instanceId"), MAX_REPLICA_DIAGNOSTICS_ID_LENGTH)?;
    let hostname =
        read_bounded_string(obj.get("hostname"), MAX_REPLICA_DIAGNOSTICS_HOSTNAME_LENGTH)
            .unwrap_or_else(|| instance_id.clone());
    let reported_version = read_bounded_string(
        obj.get("reportedVersion"),
        MAX_REPLICA_DIAGNOSTICS_VERSION_LENGTH,
    );
    let reported_dt = read_iso_timestamp(obj.get("reportedAt"), now);
    let reported_at = reported_dt.to_rfc3339_opts(SecondsFormat::Millis, true);
    let received_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let clock_skew_ms = now.timestamp_millis() - reported_dt.timestamp_millis();

    let monitoring_workers = read_non_negative_u64(obj.get("monitoringWorkers"));
    let monitor_fetch_limit = read_non_negative_u64(obj.get("monitorFetchLimit"));
    let inverted_batching = obj
        .get("invertedBatching")
        .and_then(Value::as_bool)
        .unwrap_or(monitoring_workers > 10 && monitor_fetch_limit > 0 && monitor_fetch_limit < 10);

    let mut out = Map::new();
    out.insert("instanceId".to_string(), Value::String(instance_id));
    out.insert("hostname".to_string(), Value::String(hostname));
    out.insert(
        "reportedVersion".to_string(),
        reported_version.map_or(Value::Null, Value::String),
    );
    out.insert("reportedAt".to_string(), Value::String(reported_at));
    out.insert("receivedAt".to_string(), Value::String(received_at));
    out.insert("clockSkewMs".to_string(), json!(clock_skew_ms));
    out.insert(
        "uptimeSeconds".to_string(),
        json!(read_non_negative_u64(obj.get("uptimeSeconds"))),
    );
    out.insert("monitoringWorkers".to_string(), json!(monitoring_workers));
    out.insert("monitorFetchLimit".to_string(), json!(monitor_fetch_limit));
    out.insert(
        "invertedBatching".to_string(),
        Value::Bool(inverted_batching),
    );
    if let Some(prefix) = read_probe_config_env_prefix(obj.get("configEnvPrefix")) {
        out.insert("configEnvPrefix".to_string(), Value::String(prefix));
    }
    if let Some(helm) = sanitize_helm_deployment(obj.get("helmDeployment")) {
        out.insert("helmDeployment".to_string(), helm);
    }
    for key in [
        "monitorSlotsUsed",
        "monitorSlotsTotal",
        "syntheticSlotsUsed",
        "syntheticSlotsTotal",
        "syntheticWaiterCount",
        "syntheticRejectedCount",
        "devicePollSlotsUsed",
        "devicePollSlotsTotal",
        "monitorBatcherQueueSize",
        "monitorBatcherDroppedCount",
        "deviceBatcherQueueSize",
        "deviceBatcherDroppedCount",
        "eventLoopMaxDriftMs",
        "rssBytes",
        "heapUsedBytes",
    ] {
        out.insert(key.to_string(), json!(read_non_negative_u64(obj.get(key))));
    }
    out.insert(
        "devicePollSaturated".to_string(),
        Value::Bool(
            obj.get("devicePollSaturated")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        ),
    );
    out.insert(
        "icmpCapable".to_string(),
        Value::Bool(
            obj.get("icmpCapable")
                .and_then(Value::as_bool)
                .unwrap_or(true),
        ),
    );
    out.insert(
        "icmpError".to_string(),
        read_bounded_string(obj.get("icmpError"), MAX_REPLICA_DIAGNOSTICS_ERROR_LENGTH)
            .map_or(Value::Null, Value::String),
    );
    out.insert(
        "icmpFallbackActive".to_string(),
        Value::Bool(
            obj.get("icmpFallbackActive")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        ),
    );
    out.insert(
        "playwrightReady".to_string(),
        Value::Bool(
            obj.get("playwrightReady")
                .and_then(Value::as_bool)
                .unwrap_or(true),
        ),
    );
    out.insert(
        "playwrightError".to_string(),
        read_bounded_string(
            obj.get("playwrightError"),
            MAX_REPLICA_DIAGNOSTICS_ERROR_LENGTH,
        )
        .map_or(Value::Null, Value::String),
    );
    out.insert(
        "devShmFreeBytes".to_string(),
        read_nullable_non_negative_u64(obj.get("devShmFreeBytes"))
            .map_or(Value::Null, |v| json!(v)),
    );
    if let Some(egress) = sanitize_egress(obj.get("egress")) {
        out.insert("egress".to_string(), egress);
    }
    Some(Value::Object(out))
}

fn replica_heard_at_ms(replica: &Value) -> Option<i64> {
    replica
        .get("receivedAt")
        .or_else(|| replica.get("reportedAt"))
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis())
}

pub(super) fn is_replica_fresh(replica: &Value, now_ms: i64, ttl_secs: i64) -> bool {
    replica_heard_at_ms(replica)
        .is_some_and(|heard| now_ms.saturating_sub(heard) <= ttl_secs * 1000)
}

/// Ephemeral store for per-replica probe self-diagnostics (`ProbeReplicaDiagnosticsStore`).
///
/// Writes to Valkey hash `probe-replica-diagnostics:<probeId>` (300s TTL, max 200 replicas,
/// 250ms fail-open timeout) when Valkey is connected, and maintains an in-process bounded
/// map for single-node deployments and unit tests.
#[derive(Clone, Default)]
pub struct ProbeReplicaDiagnosticsStore {
    valkey: Option<ValkeyClient>,
    local: Arc<Mutex<HashMap<String, HashMap<String, Value>>>>,
}

impl std::fmt::Debug for ProbeReplicaDiagnosticsStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeReplicaDiagnosticsStore")
            .field("has_valkey", &self.valkey.is_some())
            .finish_non_exhaustive()
    }
}

impl ProbeReplicaDiagnosticsStore {
    /// Creates a store backed by an optional Valkey client.
    pub fn new(valkey: Option<ValkeyClient>) -> Self {
        Self {
            valkey,
            local: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Valkey hash key for `probe_id`.
    pub fn key_for(probe_id: &str) -> String {
        format!(
            "{PROBE_REPLICA_DIAGNOSTICS_KEY_PREFIX}{}",
            probe_id.trim().to_ascii_lowercase()
        )
    }

    /// Records a validated replica diagnostics snapshot (best-effort, never fails callers).
    pub async fn record(
        &self,
        probe_id: &str,
        raw_diagnostics: &Value,
        now: DateTime<Utc>,
    ) -> bool {
        let Some(kept) = parse_probe_replica_diagnostics(raw_diagnostics, now) else {
            return false;
        };
        let Some(instance_id) = kept.get("instanceId").and_then(Value::as_str) else {
            return false;
        };
        let norm_id = probe_id.trim().to_ascii_lowercase();
        let now_ms = now.timestamp_millis();

        // Always update local bounded store (used in single-node mode and tests).
        {
            let mut guard = self.local.lock();
            let entry = guard.entry(norm_id.clone()).or_default();
            entry.insert(instance_id.to_string(), kept.clone());
            if entry.len() > PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE {
                prune_local_map(
                    entry,
                    now_ms,
                    PROBE_REPLICA_DIAGNOSTICS_TTL_SECS,
                    PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE,
                    instance_id,
                );
            }
        }

        let Some(client) = &self.valkey else {
            return true;
        };
        let redis_key = Self::key_for(&norm_id);
        let Ok(serialized) = serde_json::to_string(&kept) else {
            return false;
        };

        let write_res = tokio::time::timeout(
            VALKEY_FAST_TIMEOUT,
            valkey_hash_set_with_expiry_and_len(
                client,
                &redis_key,
                instance_id,
                &serialized,
                Duration::from_secs(u64::try_from(PROBE_REPLICA_DIAGNOSTICS_TTL_SECS).unwrap_or(1)),
            ),
        )
        .await;

        match write_res {
            Ok(Ok(len)) => {
                if len > PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE {
                    let _ = prune_valkey_hash(
                        client,
                        &redis_key,
                        now_ms,
                        PROBE_REPLICA_DIAGNOSTICS_TTL_SECS,
                        PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE,
                        instance_id,
                    )
                    .await;
                }
                true
            }
            Ok(Err(err)) => {
                tracing::debug!(probe_id = %norm_id, error = %err, "ProbeReplicaDiagnosticsStore Valkey write failed");
                false
            }
            Err(_) => {
                tracing::debug!(probe_id = %norm_id, "ProbeReplicaDiagnosticsStore Valkey write timed out");
                false
            }
        }
    }

    /// Reads fresh replica diagnostics snapshots for `probe_id`.
    pub async fn read_for_probe(&self, probe_id: &str, now: DateTime<Utc>) -> Vec<Value> {
        let norm_id = probe_id.trim().to_ascii_lowercase();
        let now_ms = now.timestamp_millis();

        if let Some(client) = &self.valkey {
            let redis_key = Self::key_for(&norm_id);
            if let Ok(Ok(map)) =
                tokio::time::timeout(VALKEY_FAST_TIMEOUT, valkey_hash_entries(client, &redis_key))
                    .await
            {
                let mut out: Vec<Value> = map
                    .into_values()
                    .filter_map(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .filter(|v| is_replica_fresh(v, now_ms, PROBE_REPLICA_DIAGNOSTICS_TTL_SECS))
                    .collect();
                out.sort_by(|a, b| {
                    replica_heard_at_ms(b)
                        .unwrap_or(0)
                        .cmp(&replica_heard_at_ms(a).unwrap_or(0))
                });
                return out;
            }
        }

        let guard = self.local.lock();
        let mut out: Vec<Value> = guard
            .get(&norm_id)
            .map(|m| {
                m.values()
                    .filter(|v| is_replica_fresh(v, now_ms, PROBE_REPLICA_DIAGNOSTICS_TTL_SECS))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        out.sort_by(|a, b| {
            replica_heard_at_ms(b)
                .unwrap_or(0)
                .cmp(&replica_heard_at_ms(a).unwrap_or(0))
        });
        out
    }
}

// ============================================================================
// 7. Combined Heartbeat Coordinator (`ProbeHeartbeatStores`)
// ============================================================================

/// Holds all heartbeat side-effect stores and `/alive` answer sources for
/// [`crate::probe_ingest::ProbeIngestState`].
#[derive(Clone, Default)]
pub struct ProbeHeartbeatStores {
    /// Optional PostgreSQL pool (for `Probe.interfaceIpAddresses` and self-monitoring).
    pub pool: Option<PgPool>,
    /// Optional shared cache backend (for interface address cache, raised log level, pending work).
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// Optional Valkey client (for hash/stream commands: diagnostics, recent problems, fleet logs/processes).
    pub valkey: Option<ValkeyClient>,
    /// Ephemeral replica diagnostics store.
    pub replica_diagnostics: ProbeReplicaDiagnosticsStore,
    /// Ephemeral recent problems store.
    pub recent_problems: ProbeRecentProblemsStore,
    /// Pending-work hints store (shared with `PgProbeStore` when wired).
    pub pending_work_hints: Option<ProbePendingWorkHints>,
    /// Cached reader for global-probe self-monitoring ingestion key.
    pub self_monitoring: SelfMonitoringKeyReader,
    /// Optional test override for global-probe raised log level.
    pub raised_log_level_override: Arc<Mutex<Option<Value>>>,
    /// In-memory interface addresses fallback (used when no PG pool is attached).
    pub local_interface_addresses: Arc<Mutex<HashMap<String, Vec<String>>>>,
    /// In-memory fleet process registry fallback (used when no Valkey is attached / tests).
    pub local_fleet_processes: Arc<Mutex<HashMap<String, FleetProbeProcess>>>,
}

impl std::fmt::Debug for ProbeHeartbeatStores {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeHeartbeatStores")
            .field("has_pool", &self.pool.is_some())
            .field("has_cache", &self.cache.is_some())
            .field("has_valkey", &self.valkey.is_some())
            .finish_non_exhaustive()
    }
}

impl ProbeHeartbeatStores {
    /// Builds production heartbeat stores backed by Postgres, `CacheBackend`, and optional Valkey.
    pub fn production(
        pool: PgPool,
        secrets: KeySecrets,
        cache: Arc<dyn CacheBackend>,
        valkey: Option<ValkeyClient>,
        pending_work_hints: Option<ProbePendingWorkHints>,
    ) -> Self {
        Self {
            pool: Some(pool.clone()),
            cache: Some(cache),
            valkey: valkey.clone(),
            replica_diagnostics: ProbeReplicaDiagnosticsStore::new(valkey.clone()),
            recent_problems: ProbeRecentProblemsStore::new(valkey),
            pending_work_hints,
            self_monitoring: SelfMonitoringKeyReader::new(pool, secrets),
            raised_log_level_override: Arc::new(Mutex::new(None)),
            local_interface_addresses: Arc::new(Mutex::new(HashMap::new())),
            local_fleet_processes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Schedules all fire-and-forget heartbeat writes from `POST /alive` without blocking
    /// the HTTP response.
    pub fn spawn_record_alive(
        &self,
        probe_id: String,
        is_global_probe: bool,
        body: Value,
        now: DateTime<Utc>,
    ) {
        let stores = self.clone();
        ou_runtime::requests::spawn(async move {
            stores
                .record_alive_now(&probe_id, is_global_probe, &body, now)
                .await;
        });
    }

    /// Executes all heartbeat persistence tasks (called from [`Self::spawn_record_alive`]
    /// or awaited directly in tests).
    pub async fn record_alive_now(
        &self,
        probe_id: &str,
        is_global_probe: bool,
        body: &Value,
        now: DateTime<Utc>,
    ) {
        // 1. Interface addresses (project probes only; global probes never write them).
        if let Some(addresses) =
            parse_probe_interface_addresses(body.get(PROBE_INTERFACE_ADDRESSES_FIELD))
        {
            if !is_global_probe {
                self.record_interface_addresses(probe_id, &addresses).await;
            }
        }

        // 2. Replica diagnostics (`ProbeReplicaDiagnosticsStore`) + global probe process (`ProbeCheckInProcess`).
        if let Some(raw_diag) = body
            .get(PROBE_REPLICA_DIAGNOSTICS_FIELD)
            .filter(|v| !v.is_null())
        {
            let _ = self
                .replica_diagnostics
                .record(probe_id, raw_diag, now)
                .await;
            if is_global_probe {
                if let Some(parsed_diag) = parse_probe_replica_diagnostics(raw_diag, now) {
                    self.record_global_probe_process(&parsed_diag, now).await;
                }
            }
        }

        // 3. Global probe check-in log lines (`ProbeCheckInLogLines` -> `FleetLogStream`).
        if is_global_probe {
            if let Some(raw_logs) = body.get(CHECK_IN_LOG_LINES_FIELD).filter(|v| !v.is_null()) {
                if let Some((hostname, lines)) = parse_check_in_log_lines(raw_logs, now) {
                    self.record_global_probe_log_lines(&hostname, &lines, now)
                        .await;
                }
            }
        }

        // 4. Recent problems (`ProbeRecentProblemsStore`).
        if let Some(raw_problems) = body
            .get(PROBE_RECENT_PROBLEMS_FIELD)
            .filter(|v| !v.is_null())
        {
            let _ = self
                .recent_problems
                .record(probe_id, raw_problems, now)
                .await;
        }
    }

    async fn record_interface_addresses(&self, probe_id: &str, addresses: &[String]) {
        let norm_id = probe_id.trim().to_ascii_lowercase();
        let text = addresses.join(PROBE_INTERFACE_ADDRESS_SEPARATOR);
        let cache_key = format!("{PROBE_INTERFACE_ADDRESSES_CACHE_NAMESPACE}-{norm_id}");

        if let Some(cache) = &self.cache {
            if let Ok(Ok(Some(cached))) =
                tokio::time::timeout(VALKEY_FAST_TIMEOUT, cache.get(&cache_key)).await
            {
                if cached == text {
                    return;
                }
            }
        }

        self.local_interface_addresses
            .lock()
            .insert(norm_id.clone(), addresses.to_vec());

        if let Some(pool) = &self.pool {
            if let Ok(uuid) = Uuid::parse_str(&norm_id) {
                let col_val: Option<&str> = (!text.is_empty()).then_some(text.as_str());
                if let Err(err) = sqlx::query(
                    r#"UPDATE "Probe"
                       SET "interfaceIpAddresses" = $2,
                           "updatedAt" = CURRENT_TIMESTAMP
                       WHERE "_id" = $1
                         AND "isGlobalProbe" = false"#,
                )
                .bind(uuid)
                .bind(col_val)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        probe_id = %norm_id,
                        error = %err,
                        "Failed to keep interface addresses of probe"
                    );
                    return;
                }
            }
        }

        if let Some(cache) = &self.cache {
            let _ = tokio::time::timeout(
                VALKEY_FAST_TIMEOUT,
                cache.set(
                    &cache_key,
                    text,
                    Duration::from_secs(PROBE_INTERFACE_ADDRESSES_CACHE_TTL_SECS),
                ),
            )
            .await;
        }
    }

    async fn record_global_probe_process(&self, diagnostics: &Value, now: DateTime<Utc>) {
        let Some(hostname) = diagnostics
            .get("hostname")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let version = diagnostics
            .get("reportedVersion")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown"))
            .map(ToString::to_string);
        let process = FleetProbeProcess {
            role: "probe".to_string(),
            hostname: hostname.to_string(),
            version,
            started_at: probe_started_at(diagnostics),
            last_seen_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
        };
        let field = fleet_probe_field(hostname);

        self.local_fleet_processes
            .lock()
            .insert(field.clone(), process.clone());

        if let Some(client) = &self.valkey {
            if let Ok(serialized) = serde_json::to_string(&process) {
                let _ = tokio::time::timeout(
                    FLEET_WRITE_TIMEOUT,
                    valkey_hash_set_with_expiry(
                        client,
                        FLEET_PROCESSES_KEY,
                        &field,
                        &serialized,
                        Duration::from_secs(u64::try_from(FLEET_PROCESSES_TTL_SECS).unwrap_or(1)),
                    ),
                )
                .await;
            }
        }
    }

    async fn record_global_probe_log_lines(
        &self,
        hostname: &str,
        lines: &[FleetProbeLogLine],
        now: DateTime<Utc>,
    ) {
        if lines.is_empty() {
            return;
        }
        let Some(client) = &self.valkey else {
            // This process answers for them, as for its own lines.
            for line in lines {
                fleet_logs::this_process().hold(line.held());
            }
            return;
        };
        let mut normal_lines = Vec::new();
        let mut raised_lines = Vec::new();
        for line in lines {
            if let Ok(serialized) = serde_json::to_string(line) {
                if matches!(line.level.as_str(), "WARN" | "ERROR" | "FATAL") {
                    normal_lines.push(serialized);
                } else {
                    raised_lines.push(serialized);
                }
            }
        }
        let replica_field = fleet_probe_field(hostname);
        let now_ms = now.timestamp_millis().to_string();
        let fleet_log_ttl = Duration::from_secs(u64::try_from(FLEET_LOG_TTL_SECS).unwrap_or(1));
        let _ = tokio::time::timeout(FLEET_WRITE_TIMEOUT, async {
            valkey_stream_add_capped_with_expiry(
                client,
                FLEET_LOG_PROBE_STREAM_KEY,
                "line",
                &normal_lines,
                FLEET_LOG_STREAM_MAX_LENGTH,
                fleet_log_ttl,
            )
            .await?;
            valkey_stream_add_capped_with_expiry(
                client,
                FLEET_LOG_RAISED_PROBE_STREAM_KEY,
                "line",
                &raised_lines,
                FLEET_LOG_RAISED_STREAM_MAX_LENGTH,
                fleet_log_ttl,
            )
            .await?;
            valkey_hash_set_with_expiry(
                client,
                FLEET_LOG_REPLICAS_KEY,
                &replica_field,
                &now_ms,
                fleet_log_ttl,
            )
            .await?;
            Ok::<(), ou_cache::CacheError>(())
        })
        .await;
    }

    /// Assembles the JSON answer for `POST /alive` (empty `{}` when no hints,
    /// raised log level, or self-monitoring config are active).
    pub async fn build_alive_answer(
        &self,
        probe_id: &str,
        is_global_probe: bool,
        now: DateTime<Utc>,
    ) -> Value {
        let mut out = Map::new();

        if let Some(hints) = &self.pending_work_hints {
            if let Some(pw) = hints.get_hints(probe_id).await {
                out.extend(pending_work_to_response_fields(&pw, now.timestamp_millis()));
            }
        }

        if is_global_probe {
            let raised = {
                let override_val = self.raised_log_level_override.lock().clone();
                match override_val {
                    Some(v) => parse_active_raised_log_level(&v, now),
                    None => read_probe_raised_log_level(self.cache.as_ref(), now).await,
                }
            };
            if let Some(level) = raised {
                out.insert("raisedLogLevel".to_string(), level);
            }

            if let Some(ingestion_key) = self.self_monitoring.get_ingestion_key().await {
                out.insert(
                    "selfMonitoring".to_string(),
                    json!({ "ingestionKey": ingestion_key }),
                );
            }
        }

        Value::Object(out)
    }

    /// Assembles the fresh JSON answer for `POST /probe/pending-work` (bypassing
    /// any process-local L1 pending-work cache when backed by shared cache).
    pub async fn build_pending_work_answer(&self, probe_id: &str, now: DateTime<Utc>) -> Value {
        // Read directly from shared cache first so freshly marked work on another pod is visible immediately.
        let fresh_from_shared: Option<ProbePendingWork> = if let Some(cache) = &self.cache {
            let key = ProbePendingWorkHints::key_for(probe_id);
            tokio::time::timeout(VALKEY_FAST_TIMEOUT, cache.get(&key))
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
                .and_then(|raw| ProbePendingWork::from_json_str(&raw))
                .filter(|pw| !pw.is_empty())
                .map(|pw| pw.resolved())
        } else {
            None
        };

        let pending_work = match fresh_from_shared {
            Some(pw) => Some(pw),
            None => match &self.pending_work_hints {
                Some(hints) => hints.get_hints_fresh(probe_id).await,
                None => None,
            },
        };

        match pending_work {
            Some(pw) => Value::Object(pending_work_to_response_fields(&pw, now.timestamp_millis())),
            None => json!({}),
        }
    }
}

// ============================================================================
// Internal Pruning Helpers
// ============================================================================

pub(super) fn prune_local_map(
    map: &mut HashMap<String, Value>,
    now_ms: i64,
    ttl_secs: i64,
    max_entries: usize,
    keep_key: &str,
) {
    let mut to_remove = Vec::new();
    let mut surviving: Vec<(String, i64)> = Vec::new();
    for (k, v) in map.iter() {
        if k == keep_key {
            continue;
        }
        if !is_replica_fresh(v, now_ms, ttl_secs) {
            to_remove.push(k.clone());
        } else {
            surviving.push((k.clone(), replica_heard_at_ms(v).unwrap_or(0)));
        }
    }
    let max_others = max_entries.saturating_sub(1);
    if surviving.len() > max_others {
        surviving.sort_by_key(|(_, ts)| *ts);
        let drop_count = surviving.len() - max_others;
        for (k, _) in surviving.into_iter().take(drop_count) {
            to_remove.push(k);
        }
    }
    for k in to_remove {
        map.remove(&k);
    }
}

pub(super) async fn prune_valkey_hash(
    client: &ValkeyClient,
    redis_key: &str,
    now_ms: i64,
    ttl_secs: i64,
    max_entries: usize,
    keep_field: &str,
) -> Result<(), ou_cache::CacheError> {
    let Ok(Ok(raw)) =
        tokio::time::timeout(VALKEY_FAST_TIMEOUT, valkey_hash_entries(client, redis_key)).await
    else {
        return Ok(());
    };
    let mut to_delete: Vec<String> = Vec::new();
    let mut surviving: Vec<(String, i64)> = Vec::new();
    for (field, val) in raw {
        if field == keep_field {
            continue;
        }
        let parsed = serde_json::from_str::<Value>(&val).ok();
        match parsed {
            Some(v) if is_replica_fresh(&v, now_ms, ttl_secs) => {
                surviving.push((field, replica_heard_at_ms(&v).unwrap_or(0)));
            }
            _ => to_delete.push(field),
        }
    }
    let max_others = max_entries.saturating_sub(1);
    if surviving.len() > max_others {
        surviving.sort_by_key(|(_, ts)| *ts);
        let drop_count = surviving.len() - max_others;
        for (field, _) in surviving.into_iter().take(drop_count) {
            to_delete.push(field);
        }
    }
    if !to_delete.is_empty() {
        let _ = tokio::time::timeout(
            VALKEY_FAST_TIMEOUT,
            valkey_hash_delete(client, redis_key, &to_delete),
        )
        .await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;

    #[test]
    fn interface_addresses_canonicalize_filter_local_and_sort_v4_before_v6() {
        let parsed = parse_probe_interface_addresses(Some(&json!([
            "127.0.0.1",
            "::1",
            "fe80::1/64",
            "169.254.1.2",
            "fd00::4/64",
            "::ffff:10.0.0.5",
            "10.0.0.2/24",
            "10.0.0.5",
            "not-an-ip",
            "10.0.0.9/bad"
        ])));
        assert_eq!(
            parsed,
            Some(vec![
                "10.0.0.2".to_string(),
                "10.0.0.5".to_string(),
                "fd00::4".to_string()
            ])
        );
        assert_eq!(parse_probe_interface_addresses(None), None);
        assert_eq!(
            parse_probe_interface_addresses(Some(&json!([]))),
            Some(vec![])
        );
    }

    #[test]
    fn diagnostics_parser_keeps_icmp_egress_and_clock_skew() {
        let now = Utc::now();
        let reported = now - ChronoDuration::seconds(5);
        let raw = json!({
            "instanceId": "replica-a",
            "hostname": "probe-pod-1",
            "reportedVersion": "18.7.0",
            "reportedAt": reported.to_rfc3339(),
            "uptimeSeconds": 120,
            "icmpCapable": false,
            "icmpError": "EPERM: raw socket denied",
            "icmpFallbackActive": true,
            "egress": {
                "reachable": false,
                "hasReached": true,
                "lostAt": reported.to_rfc3339(),
                "error": "DNS lookup failed",
                "holdsResults": true,
                "heldMonitorCount": 2,
                "checkedAt": now.to_rfc3339()
            },
            "configEnvPrefix": "GLOBAL_PROBE_2"
        });
        let parsed = parse_probe_replica_diagnostics(&raw, now);
        assert!(parsed.is_some());
        if let Some(p) = parsed {
            assert_eq!(p["instanceId"], "replica-a");
            assert_eq!(p["icmpCapable"], false);
            assert_eq!(p["icmpError"], "EPERM: raw socket denied");
            assert_eq!(p["icmpFallbackActive"], true);
            assert_eq!(p["egress"]["reachable"], false);
            assert_eq!(p["egress"]["hasReached"], true);
            assert_eq!(p["egress"]["holdsResults"], true);
            assert_eq!(p["egress"]["heldMonitorCount"], 2);
            assert_eq!(p["configEnvPrefix"], "GLOBAL_PROBE_2");
            let skew = p["clockSkewMs"].as_i64().unwrap_or(0);
            assert!((4900..=5100).contains(&skew), "unexpected skew: {skew}");
        }
    }

    #[test]
    fn recent_problems_redacts_secrets_and_merges_lines() {
        let t1 = Utc::now();
        let r1 = parse_recent_problems_report(
            &json!({
                "instanceId": "inst-1",
                "hostname": "probe-1",
                "startupSettings": "PROBE_KEY=super-secret-value\nWORKERS=4",
                "lines": [{
                    "time": t1.to_rfc3339(),
                    "level": "ERROR",
                    "message": "Auth failed with Bearer eyJhbGciOiJIUzI1NiJ9"
                }],
                "disconnections": [{
                    "from": t1.to_rfc3339(),
                    "to": t1.to_rfc3339(),
                    "failedRequestCount": 3,
                    "stalledAt": "TlsHandshake",
                    "error": "timeout"
                }]
            }),
            t1,
        );
        assert!(r1.is_some());
        if let Some(r1) = r1 {
            assert!(r1
                .startup_settings
                .as_deref()
                .is_some_and(|s| !s.contains("super-secret-value") && s.contains("[REDACTED]")));
            assert!(!r1.lines[0].message.contains("eyJhbGciOiJIUzI1NiJ9"));
            assert!(r1.lines[0].message.contains("[REDACTED]"));

            let r2 = parse_recent_problems_report(
                &json!({
                    "instanceId": "inst-1",
                    "hostname": "probe-1",
                    "lines": [
                        {
                            "time": t1.to_rfc3339(),
                            "level": "ERROR",
                            "message": "Auth failed with Bearer eyJhbGciOiJIUzI1NiJ9"
                        },
                        {
                            "time": (t1 + ChronoDuration::seconds(1)).to_rfc3339(),
                            "level": "WARN",
                            "message": "second warning"
                        }
                    ]
                }),
                t1 + ChronoDuration::seconds(2),
            );
            assert!(r2.is_some());
            if let Some(r2) = r2 {
                let merged = merge_recent_problems(Some(r1), r2);
                assert_eq!(merged.lines.len(), 2);
                assert!(merged.startup_settings.is_some());
                assert_eq!(merged.disconnections.len(), 1);
            }
        }
    }

    #[test]
    fn a_probe_that_says_it_ran_for_ages_started_as_early_as_times_go() {
        let started = |uptime: Value| {
            probe_started_at(&json!({
                "reportedAt": "2026-12-17T10:00:00Z", "uptimeSeconds": uptime,
            }))
        };
        assert_eq!(
            started(json!(3_600)).as_deref(),
            Some("2026-12-17T09:00:00.000Z")
        );
        for uptime in [json!(i64::MAX), json!(1_000_000_000_000_000i64)] {
            assert_eq!(started(uptime).as_deref(), Some("1970-01-01T00:00:00.000Z"));
        }
    }

    #[tokio::test]
    async fn heartbeat_parsers_stores_pruning_and_alive_answers_cover_all_paths() {
        let now = Utc::now();

        // Interface addresses edge cases: IPv4-mapped loopback, v6 vs v4 ordering, invalid prefix
        let parsed_ips = parse_probe_interface_addresses(Some(&json!([
            "::ffff:127.0.0.1",
            "2001:db8::2/64",
            "2001:db8::1",
            "192.0.2.10",
            "192.0.2.2/24",
            "192.0.2.3/1234",
            ""
        ])));
        assert_eq!(
            parsed_ips,
            Some(vec![
                "192.0.2.2".to_string(),
                "192.0.2.10".to_string(),
                "2001:db8::1".to_string(),
                "2001:db8::2".to_string()
            ])
        );

        // Diagnostics edge cases: helmDeployment, invertedBatching inferred, invalid configEnvPrefix, egress clamping
        assert!(parse_probe_replica_diagnostics(&json!({}), now).is_none());
        let diag = parse_probe_replica_diagnostics(
            &json!({
                "instanceId": "rep-1",
                "monitoringWorkers": 20,
                "monitorFetchLimit": 5,
                "configEnvPrefix": "GLOBAL_PROBE_0",
                "helmDeployment": {
                    "probeName": "us-east",
                    "autoscaler": "hpa",
                    "namespace": "obs",
                    "releaseName": "ou",
                    "minReplicas": 2,
                    "maxReplicas": 8
                },
                "devShmFreeBytes": 4096,
                "egress": {
                    "reachable": true,
                    "hasReached": true,
                    "checkedAt": now.to_rfc3339(),
                    "heldMonitorCount": 9_999_999,
                    "holdsResults": false
                }
            }),
            now,
        );
        assert!(diag.is_some());
        if let Some(d) = diag {
            assert_eq!(d["hostname"], "rep-1");
            assert_eq!(d["invertedBatching"], true);
            assert!(d.get("configEnvPrefix").is_none());
            assert_eq!(d["helmDeployment"]["minReplicas"], 2);
            assert_eq!(d["egress"]["heldMonitorCount"], 1_000_000);
        }
        assert!(read_probe_config_env_prefix(Some(&json!("GLOBAL_PROBE_1234"))).is_none());
        assert!(read_probe_config_env_prefix(Some(&json!("GLOBAL_PROBE_1a"))).is_none());
        assert!(read_probe_config_env_prefix(Some(&json!("OTHER_1"))).is_none());

        // Redaction: URL userinfo, Bearer, key=value, headers, cut_text truncation
        let redacted = redact_problem_text(
            "https://alice:hunter2@example.com/a?probeKey=secret123&api_key=k9 authorization: Bearer tok_xyz",
        );
        assert!(!redacted.contains("hunter2"));
        assert!(!redacted.contains("secret123"));
        assert!(!redacted.contains("tok_xyz"));
        assert!(redacted.contains("[REDACTED]@example.com"));

        // Recent problems with selfTest stages, truncation, control chars, disconnections cap
        let long_msg = "x".repeat(MAX_PROBE_RECENT_LOG_LINE_LENGTH + 50);
        let rp = parse_recent_problems_report(
            &json!({
                "instanceId": "inst-a\x00",
                "startupSettings": "  \x01  ",
                "lines": [
                    "bad-item",
                    { "time": "not-a-time", "level": "ERROR", "message": "x" },
                    { "time": now.to_rfc3339(), "level": "INFO", "message": "ignored" },
                    { "time": now.to_rfc3339(), "level": "WARNING", "message": "  \x07 " },
                    { "time": now.to_rfc3339(), "level": "FATAL", "message": long_msg }
                ],
                "disconnections": [
                    "bad-disc",
                    { "from": "bad", "to": now.to_rfc3339() },
                    { "from": now.to_rfc3339(), "to": "bad" },
                    {
                        "from": now.to_rfc3339(),
                        "to": now.to_rfc3339(),
                        "failedRequestCount": 5,
                        "stalledAt": "BogusStage",
                        "selfTest": {
                            "testedAt": now.to_rfc3339(),
                            "throughProxy": true,
                            "stages": [
                                "skip",
                                { "stage": "bogus", "outcome": "passed" },
                                { "stage": "dns", "outcome": "bogus" },
                                { "stage": "dns", "outcome": "passed", "elapsedInMs": 12 },
                                { "stage": "tcp", "outcome": "failed", "elapsedInMs": 50, "error": "refused" },
                                { "stage": "tls", "outcome": "skipped" },
                                { "stage": "http", "outcome": "passed" }
                            ]
                        }
                    }
                ]
            }),
            now,
        );
        assert!(rp.is_some());
        if let Some(report) = rp {
            assert_eq!(report.lines.len(), 1);
            assert!(report.lines[0].message.ends_with('\u{2026}'));
            assert_eq!(report.disconnections[0].stalled_at, "Unknown");
            assert_eq!(
                report.disconnections[0]
                    .self_test
                    .as_ref()
                    .map(|st| st.stages.len()),
                Some(4)
            );
        }
        // Empty report returns None
        assert!(parse_recent_problems_report(&json!({ "instanceId": "empty" }), now).is_none());

        // Check-in log lines (all 5 levels, future/expired filtering, truncation, reference)
        let log_res = parse_check_in_log_lines(
            &json!({
                "hostname": "global-probe-1",
                "lines": [
                    "not-an-obj",
                    { "time": "bad", "level": "ERROR", "message": "m" },
                    { "time": (now - ChronoDuration::hours(48)).to_rfc3339(), "level": "ERROR", "message": "old" },
                    { "time": (now + ChronoDuration::hours(1)).to_rfc3339(), "level": "ERROR", "message": "future" },
                    { "time": now.to_rfc3339(), "level": "TRACE", "message": "skip" },
                    { "time": now.to_rfc3339(), "level": "FATAL", "message": "f", "stack": "s", "reference": "ref-1" },
                    { "time": now.to_rfc3339(), "level": "ERROR", "message": "e" },
                    { "time": now.to_rfc3339(), "level": "WARNING", "message": "w" },
                    { "time": now.to_rfc3339(), "level": "INFO", "message": "i" },
                    { "time": now.to_rfc3339(), "level": "DEBUG", "message": "d".repeat(2100) }
                ]
            }),
            now,
        );
        assert!(log_res.is_some());
        if let Some((host, lines)) = log_res {
            assert_eq!(host, "global-probe-1");
            assert_eq!(lines.len(), 5);
            assert!(lines[4].message.contains("(truncated)"));
        }

        // Raised log level validation: non-probe, invalid level, > 4h duration, expired, active
        let until_ok = (now + ChronoDuration::minutes(30)).to_rfc3339();
        let raised_at = now.to_rfc3339();
        assert!(parse_active_raised_log_level(
            &json!({ "service": "app", "level": "DEBUG", "raisedAt": raised_at, "until": until_ok }),
            now
        )
        .is_none());
        assert!(parse_active_raised_log_level(
            &json!({ "service": "probe", "level": "NOPE", "raisedAt": raised_at, "until": until_ok }),
            now
        )
        .is_none());
        assert!(parse_active_raised_log_level(
            &json!({ "service": "probe", "level": "DEBUG", "raisedAt": raised_at, "until": (now + ChronoDuration::hours(5)).to_rfc3339() }),
            now
        )
        .is_none());
        assert!(parse_active_raised_log_level(
            &json!({ "service": "probe", "level": "DEBUG", "raisedAt": (now - ChronoDuration::minutes(10)).to_rfc3339(), "until": (now - ChronoDuration::minutes(1)).to_rfc3339() }),
            now
        )
        .is_none());
        let active_raise = parse_active_raised_log_level(
            &json!({ "service": "probe", "level": "DEBUG", "raisedAt": raised_at, "until": until_ok, "raisedByUserId": "u1" }),
            now,
        );
        assert!(active_raise.is_some());
        if let Some(v) = &active_raise {
            assert!(v["raisedByUserId"].is_null());
        }

        // Local stores, Debug impls, pruning, record_alive_now, build_alive_answer, build_pending_work_answer
        let local_cache: Arc<dyn CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(256));
        let mut stores = ProbeHeartbeatStores {
            cache: Some(Arc::clone(&local_cache)),
            ..ProbeHeartbeatStores::default()
        };
        assert!(format!("{stores:?}").contains("ProbeHeartbeatStores"));
        assert!(
            format!("{:?}", stores.replica_diagnostics).contains("ProbeReplicaDiagnosticsStore")
        );
        assert!(format!("{:?}", stores.recent_problems).contains("ProbeRecentProblemsStore"));
        assert!(format!("{:?}", stores.self_monitoring).contains("SelfMonitoringKeyReader"));

        // Local diagnostics & recent problems pruning over max entries
        let mut local_map = HashMap::new();
        local_map.insert(
            "stale".to_string(),
            json!({ "receivedAt": (now - ChronoDuration::hours(2)).to_rfc3339() }),
        );
        local_map.insert(
            "old".to_string(),
            json!({ "receivedAt": (now - ChronoDuration::seconds(30)).to_rfc3339() }),
        );
        local_map.insert(
            "newer".to_string(),
            json!({ "receivedAt": (now - ChronoDuration::seconds(10)).to_rfc3339() }),
        );
        local_map.insert(
            "keep".to_string(),
            json!({ "receivedAt": now.to_rfc3339() }),
        );
        prune_local_map(&mut local_map, now.timestamp_millis(), 300, 2, "keep");
        assert_eq!(local_map.len(), 2);
        assert!(local_map.contains_key("keep") && local_map.contains_key("newer"));

        // Project probe heartbeat writes interface addresses (and second write hits cache), diagnostics, recent problems
        let probe_id = Uuid::new_v4().to_string();
        let body = json!({
            "probeInterfaceAddresses": ["198.51.100.1"],
            "diagnostics": { "instanceId": "p-rep-1", "hostname": "p-host", "reportedVersion": "18.8.0", "uptimeSeconds": 60 },
            "recentProblems": { "instanceId": "p-rep-1", "lines": [{ "time": now.to_rfc3339(), "level": "ERROR", "message": "err" }] },
            "recentLogLines": { "hostname": "g-host", "lines": [{ "time": now.to_rfc3339(), "level": "WARN", "message": "w" }, { "time": now.to_rfc3339(), "level": "INFO", "message": "i" }] }
        });
        stores.record_alive_now(&probe_id, false, &body, now).await;
        stores.record_alive_now(&probe_id, false, &body, now).await;
        assert_eq!(
            stores
                .replica_diagnostics
                .read_for_probe(&probe_id, now)
                .await
                .len(),
            1
        );
        assert_eq!(
            stores
                .recent_problems
                .read_for_probe(&probe_id, now)
                .await
                .len(),
            1
        );

        // Global probe heartbeat writes fleet process and fleet log lines
        stores.record_alive_now(&probe_id, true, &body, now).await;
        assert_eq!(stores.local_fleet_processes.lock().len(), 1);
        let kept: Vec<_> = fleet_logs::this_process()
            .lines()
            .iter()
            .filter(|line| {
                line.sent_by
                    .as_ref()
                    .is_some_and(|by| (by.role, by.replica.as_str()) == ("probe", "g-host"))
            })
            .map(|line| (line.level, line.text.clone(), line.at.timestamp_millis()))
            .collect();
        let at = now.timestamp_millis();
        assert_eq!(
            kept,
            [("WARN", "w".to_string(), at), ("INFO", "i".to_string(), at)]
        );

        // Self-monitoring override, cache clear, raised log level from cache, pending work formatting
        stores
            .self_monitoring
            .set_override(Some("ingest-secret".to_string()));
        stores.self_monitoring.clear_cache();
        let _ = local_cache
            .set(
                RAISED_LOG_LEVEL_PROBE_KEY,
                json!({ "service": "probe", "level": "DEBUG", "raisedAt": raised_at, "until": until_ok }).to_string(),
                Duration::from_secs(60),
            )
            .await;
        let alive = stores.build_alive_answer(&probe_id, true, now).await;
        assert_eq!(alive["selfMonitoring"]["ingestionKey"], "ingest-secret");
        assert_eq!(alive["raisedLogLevel"]["level"], "DEBUG");

        let mut pw = ProbePendingWork::default();
        pw.flags.insert("monitors".to_string(), false);
        pw.flags.insert("synthetic".to_string(), true);
        pw.due_at_ms
            .insert("monitors".to_string(), now.timestamp_millis() + 5_000);
        let pw_fields = pending_work_to_response_fields(&pw, now.timestamp_millis());
        assert_eq!(pw_fields["pendingWork"]["synthetic"], true);
        assert_eq!(pw_fields["pendingWorkDueInMs"]["monitors"], 5_000);
        assert!(pending_work_to_response_fields(&ProbePendingWork::default(), 0).is_empty());

        let pw_key = ProbePendingWorkHints::key_for(&probe_id);
        let pw_json = json!({
            "flags": pw.flags,
            "dueAtMs": pw.due_at_ms,
        })
        .to_string();
        let _ = local_cache
            .set(&pw_key, pw_json, Duration::from_secs(60))
            .await;
        let pw_ans = stores.build_pending_work_answer(&probe_id, now).await;
        assert_eq!(pw_ans["pendingWork"]["synthetic"], true);

        // Live Valkey path for diagnostics, recent problems, pruning, fleet logs, and fleet processes
        if let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") {
            if let Ok(vb) = ou_cache::ValkeyCacheBackend::connect(&url).await {
                let client = vb.client().clone();
                let v_probe = format!("test-hb-{}", Uuid::new_v4().simple());
                stores.valkey = Some(client.clone());
                stores.replica_diagnostics =
                    ProbeReplicaDiagnosticsStore::new(Some(client.clone()));
                stores.recent_problems = ProbeRecentProblemsStore::new(Some(client.clone()));

                stores.record_alive_now(&v_probe, true, &body, now).await;
                let mut body2 = body.clone();
                if let Some(obj) = body2.as_object_mut() {
                    obj.insert(
                        "recentProblems".to_string(),
                        json!({
                            "instanceId": "rep-2",
                            "hostname": "probe-2",
                            "lines": [{
                                "time": now.to_rfc3339(),
                                "level": "ERROR",
                                "message": "dns timeout"
                            }]
                        }),
                    );
                }
                stores
                    .record_alive_now(&v_probe, true, &body2, now + ChronoDuration::seconds(5))
                    .await;
                // Second report for same instance merges into existing Valkey entry
                stores
                    .record_alive_now(&v_probe, true, &body, now + ChronoDuration::seconds(10))
                    .await;
                assert_eq!(
                    stores
                        .replica_diagnostics
                        .read_for_probe(&v_probe, now)
                        .await
                        .len(),
                    1
                );
                assert_eq!(
                    stores
                        .recent_problems
                        .read_for_probe(&v_probe, now)
                        .await
                        .len(),
                    2
                );
                let _ = prune_valkey_hash(
                    &client,
                    &ProbeReplicaDiagnosticsStore::key_for(&v_probe),
                    now.timestamp_millis(),
                    300,
                    1,
                    "other",
                )
                .await;
                let _ = vb
                    .delete(&ProbeReplicaDiagnosticsStore::key_for(&v_probe))
                    .await;
                let _ = vb
                    .delete(&ProbeRecentProblemsStore::key_for(&v_probe))
                    .await;
            }
        }
    }
}
