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

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use fred::interfaces::LuaInterface;
use fred::prelude::Client as ValkeyClient;
use ou_cache::CacheBackend;
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::probe_extras::{ProbePendingWork, ProbePendingWorkHints};
use ou_monitor::probe_store::canonical_address;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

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
const MAX_REPLICA_DIAGNOSTICS_ID_LENGTH: usize = 128;
const MAX_REPLICA_DIAGNOSTICS_HOSTNAME_LENGTH: usize = 255;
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
const MAX_DISCONNECTION_ERROR_LENGTH: usize = 500;
const MAX_SELF_TEST_ERROR_LENGTH: usize = 300;
const MAX_FAILED_REQUEST_COUNT: u64 = 1_000_000_000;
const MAX_ELAPSED_MS: u64 = 24 * 60 * 60 * 1000;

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

const HSET_EXPIRE_HLEN_LUA: &str = r#"
redis.call('HSET', KEYS[1], ARGV[1], ARGV[2])
redis.call('EXPIRE', KEYS[1], ARGV[3])
return redis.call('HLEN', KEYS[1])
"#;

const HSET_EXPIRE_LUA: &str = r#"
redis.call('HSET', KEYS[1], ARGV[1], ARGV[2])
redis.call('EXPIRE', KEYS[1], ARGV[3])
return 1
"#;

const HGET_LUA: &str = "return redis.call('HGET', KEYS[1], ARGV[1])";
const HGETALL_LUA: &str = "return redis.call('HGETALL', KEYS[1])";
const HDEL_LUA: &str = "return redis.call('HDEL', KEYS[1], unpack(ARGV))";

const XADD_CAPPED_EXPIRE_LUA: &str = r#"
local max_len = ARGV[1]
local ttl = ARGV[2]
for i = 3, #ARGV do
  redis.call('XADD', KEYS[1], 'MAXLEN', '~', max_len, '*', 'line', ARGV[i])
end
redis.call('EXPIRE', KEYS[1], ttl)
return #ARGV - 2
"#;

async fn valkey_hset_expire_hlen(
    client: &ValkeyClient,
    key: &str,
    field: &str,
    value: &str,
    ttl_secs: i64,
) -> Result<usize, fred::error::Error> {
    let len: i64 = client
        .eval(
            HSET_EXPIRE_HLEN_LUA,
            vec![key.to_string()],
            vec![field.to_string(), value.to_string(), ttl_secs.to_string()],
        )
        .await?;
    Ok(usize::try_from(len).unwrap_or(0))
}

async fn valkey_hset_expire(
    client: &ValkeyClient,
    key: &str,
    field: &str,
    value: &str,
    ttl_secs: i64,
) -> Result<(), fred::error::Error> {
    let _: i64 = client
        .eval(
            HSET_EXPIRE_LUA,
            vec![key.to_string()],
            vec![field.to_string(), value.to_string(), ttl_secs.to_string()],
        )
        .await?;
    Ok(())
}

async fn valkey_hget(
    client: &ValkeyClient,
    key: &str,
    field: &str,
) -> Result<Option<String>, fred::error::Error> {
    client
        .eval(HGET_LUA, vec![key.to_string()], vec![field.to_string()])
        .await
}

async fn valkey_hgetall(
    client: &ValkeyClient,
    key: &str,
) -> Result<HashMap<String, String>, fred::error::Error> {
    let flat: Vec<String> = client
        .eval(HGETALL_LUA, vec![key.to_string()], Vec::<String>::new())
        .await?;
    let mut map = HashMap::with_capacity(flat.len() / 2);
    let mut iter = flat.into_iter();
    while let (Some(field), Some(val)) = (iter.next(), iter.next()) {
        map.insert(field, val);
    }
    Ok(map)
}

async fn valkey_hdel(
    client: &ValkeyClient,
    key: &str,
    fields: Vec<String>,
) -> Result<i64, fred::error::Error> {
    if fields.is_empty() {
        return Ok(0);
    }
    client.eval(HDEL_LUA, vec![key.to_string()], fields).await
}

async fn valkey_xadd_capped_expire(
    client: &ValkeyClient,
    stream_key: &str,
    max_len: u64,
    ttl_secs: i64,
    lines: Vec<String>,
) -> Result<(), fred::error::Error> {
    if lines.is_empty() {
        return Ok(());
    }
    let mut args = Vec::with_capacity(lines.len() + 2);
    args.push(max_len.to_string());
    args.push(ttl_secs.to_string());
    args.extend(lines);
    let _: i64 = client
        .eval(XADD_CAPPED_EXPIRE_LUA, vec![stream_key.to_string()], args)
        .await?;
    Ok(())
}
/// TTL for fleet log keys (25 hours).
pub const FLEET_LOG_TTL_SECS: i64 = 25 * 60 * 60;
const FLEET_LOG_KEPT_FOR_MS: i64 = 24 * 60 * 60 * 1000;
const FLEET_LOG_MAX_MESSAGE_LENGTH: usize = 2000;
const FLEET_LOG_MAX_STACK_LENGTH: usize = 4000;
const FLEET_LOG_MAX_REPLICA_LENGTH: usize = 255;

/// Valkey hash key for running fleet processes (`fleet-processes`).
pub const FLEET_PROCESSES_KEY: &str = "fleet-processes";
/// TTL for fleet processes hash (25.2 hours, matching `24h * 1.05`).
pub const FLEET_PROCESSES_TTL_SECS: i64 = 90_720;

/// Valkey/cache key holding a raised log level for global probes (`log-level-probe`).
pub const RAISED_LOG_LEVEL_PROBE_KEY: &str = "log-level-probe";
/// Maximum duration of a raised log level in minutes (4 hours).
const MAX_RAISED_LOG_LEVEL_MINUTES: i64 = 240;

/// Refresh interval advertised in `/alive` and `/probe/pending-work` responses (10 seconds).
pub const PROBE_PENDING_WORK_REFRESH_INTERVAL_MS: u64 = 10_000;
/// Maximum due-in horizon advertised in `/alive` (`MAX_PROBE_PENDING_WORK_DUE_IN_MS`).
pub const MAX_PROBE_PENDING_WORK_DUE_IN_MS: i64 = 24 * 60 * 60 * 1000;

/// Strict fail-open timeout for ephemeral Valkey operations on `/alive` (250ms).
const VALKEY_FAST_TIMEOUT: Duration = Duration::from_millis(250);
/// Write timeout for fleet process / fleet log streams (5s, matching Node).
const FLEET_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// In-process cache TTL for self-monitoring ingestion key lookups (60s).
const SELF_MONITORING_CACHE_TTL: Duration = Duration::from_secs(60);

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

fn read_non_negative_u64(value: Option<&Value>) -> u64 {
    match value.and_then(Value::as_f64) {
        Some(n) if n.is_finite() && n >= 0.0 => n.floor() as u64,
        _ => 0,
    }
}

fn read_nullable_non_negative_u64(value: Option<&Value>) -> Option<u64> {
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

fn read_optional_iso_timestamp(value: Option<&Value>) -> Option<String> {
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

fn is_replica_fresh(replica: &Value, now_ms: i64, ttl_secs: i64) -> bool {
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
            valkey_hset_expire_hlen(
                client,
                &redis_key,
                instance_id,
                &serialized,
                PROBE_REPLICA_DIAGNOSTICS_TTL_SECS,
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
                tokio::time::timeout(VALKEY_FAST_TIMEOUT, valkey_hgetall(client, &redis_key)).await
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
// 3. Recent Problems (`ProbeRecentProblemsStore`)
// ============================================================================

fn cut_text(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let prefix: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}\u{2026}")
}

fn clean_single_line(value: Option<&Value>, max_len: usize) -> Option<String> {
    let raw = value?.as_str()?;
    let cleaned: String = raw
        .chars()
        .filter(|&c| !((c as u32) < 0x20 || (c as u32) == 0x7f))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(cut_text(trimmed, max_len))
}

fn clean_multiline(value: Option<&Value>, max_len: usize) -> Option<String> {
    let raw = value?.as_str()?;
    let cleaned: String = raw
        .chars()
        .filter(|&c| matches!(c, '\n' | '\r' | '\t') || !((c as u32) < 0x20 || (c as u32) == 0x7f))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(cut_text(trimmed, max_len))
}

/// Redacts common credential patterns (`Bearer ...`, `key=...`, `secret=...`,
/// `password=...`, `token=...`, URL userinfo) before persisting recent problem texts.
pub fn redact_problem_text(text: &str) -> String {
    let mut result = text.to_string();
    // Redact Bearer tokens (case-insensitive)
    result = redact_bearer_tokens(&result);
    // Redact URL embedded credentials (`scheme://user:pass@host`)
    result = redact_url_userinfo(&result);
    // Redact sensitive key=value / key: value pairs
    for marker in [
        "probeKey=",
        "probe_key=",
        "PROBE_KEY=",
        "apiKey=",
        "api_key=",
        "password=",
        "secret=",
        "token=",
        "authorization:",
        "x-oneuptime-probe-key:",
    ] {
        result = redact_after_marker(&result, marker);
    }
    result
}

fn redact_url_userinfo(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = input[cursor..].find("://") {
        let scheme_end = cursor + rel + 3;
        out.push_str(&input[cursor..scheme_end]);
        let rest = &input[scheme_end..];
        let auth_end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\''))
            .unwrap_or(rest.len());
        let authority = &rest[..auth_end];
        if let Some(at_pos) = authority.rfind('@') {
            out.push_str("[REDACTED]@");
            out.push_str(&authority[at_pos + 1..]);
        } else {
            out.push_str(authority);
        }
        cursor = scheme_end + auth_end;
    }
    out.push_str(&input[cursor..]);
    out
}

fn redact_bearer_tokens(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find("bearer ") {
        let pos = cursor + rel;
        out.push_str(&input[cursor..pos + 7]);
        let rest = &input[pos + 7..];
        let token_len = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';'))
            .unwrap_or(rest.len());
        if token_len > 0 {
            out.push_str("[REDACTED]");
        }
        cursor = pos + 7 + token_len;
    }
    out.push_str(&input[cursor..]);
    out
}

fn redact_after_marker(input: &str, marker: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let m_lower = marker.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find(&m_lower) {
        let pos = cursor + rel;
        let after = pos + marker.len();
        out.push_str(&input[cursor..after]);
        let rest = &input[after..];
        let ws_len = rest.len() - rest.trim_start().len();
        out.push_str(&rest[..ws_len]);
        let val = &rest[ws_len..];
        let val_len = val
            .find(|c: char| c.is_whitespace() || matches!(c, '&' | '"' | '\'' | ',' | ';' | '}'))
            .unwrap_or(val.len());
        if val_len > 0 {
            out.push_str("[REDACTED]");
        }
        cursor = after + ws_len + val_len;
    }
    out.push_str(&input[cursor..]);
    out
}

/// One log line inside `ProbeRecentProblems`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeRecentLogLine {
    pub time: String,
    pub level: String,
    pub message: String,
}

/// One connectivity self-test stage inside a `ProbeDisconnection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSelfTestStage {
    pub stage: String,
    pub outcome: String,
    pub elapsed_in_ms: Option<u64>,
    pub error: Option<String>,
}

/// Connectivity self-test summary inside a `ProbeDisconnection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSelfTest {
    pub tested_at: String,
    pub through_proxy: bool,
    pub stages: Vec<ProbeSelfTestStage>,
}

/// Disconnection period reported by a probe replica.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeDisconnection {
    pub from: String,
    pub to: String,
    pub failed_request_count: u64,
    pub stalled_at: String,
    pub error: Option<String>,
    pub self_test: Option<ProbeSelfTest>,
}

/// Stored per-replica recent problems snapshot (`ProbeReplicaRecentProblems`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeReplicaRecentProblems {
    pub instance_id: String,
    pub hostname: String,
    pub received_at: String,
    pub startup_settings: Option<String>,
    pub lines: Vec<ProbeRecentLogLine>,
    pub disconnections: Vec<ProbeDisconnection>,
}

fn parse_recent_problems_report(
    raw: &Value,
    received_at: DateTime<Utc>,
) -> Option<ProbeReplicaRecentProblems> {
    let obj = raw.as_object()?;
    let instance_id = clean_single_line(obj.get("instanceId"), MAX_REPLICA_DIAGNOSTICS_ID_LENGTH)?;
    let hostname = clean_single_line(obj.get("hostname"), MAX_REPLICA_DIAGNOSTICS_HOSTNAME_LENGTH)
        .unwrap_or_else(|| instance_id.clone());
    let startup_settings = clean_multiline(
        obj.get("startupSettings"),
        MAX_PROBE_STARTUP_SETTINGS_LENGTH,
    )
    .map(|s| redact_problem_text(&s));

    let mut lines = Vec::new();
    if let Some(arr) = obj.get("lines").and_then(Value::as_array) {
        let start = arr.len().saturating_sub(MAX_PROBE_RECENT_LOG_LINES);
        for item in &arr[start..] {
            let Some(lo) = item.as_object() else {
                continue;
            };
            let Some(time) = read_optional_iso_timestamp(lo.get("time")) else {
                continue;
            };
            let level = match lo
                .get("level")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_uppercase())
                .as_deref()
            {
                Some("WARN" | "WARNING") => "WARN".to_string(),
                Some("ERROR" | "FATAL") => "ERROR".to_string(),
                _ => continue,
            };
            let Some(msg) = clean_multiline(lo.get("message"), MAX_PROBE_RECENT_LOG_LINE_LENGTH)
            else {
                continue;
            };
            lines.push(ProbeRecentLogLine {
                time,
                level,
                message: redact_problem_text(&msg),
            });
        }
    }

    let mut disconnections = Vec::new();
    if let Some(arr) = obj.get("disconnections").and_then(Value::as_array) {
        let start = arr.len().saturating_sub(MAX_PROBE_DISCONNECTIONS);
        for item in &arr[start..] {
            let Some(d) = item.as_object() else {
                continue;
            };
            let Some(from) = read_optional_iso_timestamp(d.get("from")) else {
                continue;
            };
            let Some(to) = read_optional_iso_timestamp(d.get("to")) else {
                continue;
            };
            let failed_request_count =
                read_non_negative_u64(d.get("failedRequestCount")).min(MAX_FAILED_REQUEST_COUNT);
            let stalled_at = match d.get("stalledAt").and_then(Value::as_str) {
                Some(
                    s @ ("SocketAssignment"
                    | "TcpConnect"
                    | "TlsHandshake"
                    | "RequestSend"
                    | "WaitingForServerResponse"
                    | "ResponseBody"
                    | "Unknown"),
                ) => s.to_string(),
                _ => "Unknown".to_string(),
            };
            let error = clean_multiline(d.get("error"), MAX_DISCONNECTION_ERROR_LENGTH)
                .map(|s| redact_problem_text(&s));
            let self_test = d.get("selfTest").and_then(parse_self_test);
            disconnections.push(ProbeDisconnection {
                from,
                to,
                failed_request_count,
                stalled_at,
                error,
                self_test,
            });
        }
    }

    if startup_settings.is_none() && lines.is_empty() && disconnections.is_empty() {
        return None;
    }

    Some(ProbeReplicaRecentProblems {
        instance_id,
        hostname,
        received_at: received_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        startup_settings,
        lines,
        disconnections,
    })
}

fn parse_self_test(raw: &Value) -> Option<ProbeSelfTest> {
    let obj = raw.as_object()?;
    let tested_at = read_optional_iso_timestamp(obj.get("testedAt"))?;
    let through_proxy = obj
        .get("throughProxy")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut stages = Vec::new();
    if let Some(arr) = obj.get("stages").and_then(Value::as_array) {
        for item in arr.iter().take(8) {
            let Some(so) = item.as_object() else {
                continue;
            };
            let stage = match so.get("stage").and_then(Value::as_str) {
                Some(s @ ("dns" | "tcp" | "tls" | "http")) => s.to_string(),
                _ => continue,
            };
            let outcome = match so.get("outcome").and_then(Value::as_str) {
                Some(o @ ("passed" | "failed" | "skipped")) => o.to_string(),
                _ => continue,
            };
            let elapsed_in_ms = read_nullable_non_negative_u64(so.get("elapsedInMs"))
                .map(|v| v.min(MAX_ELAPSED_MS));
            let error = clean_multiline(so.get("error"), MAX_SELF_TEST_ERROR_LENGTH)
                .map(|s| redact_problem_text(&s));
            stages.push(ProbeSelfTestStage {
                stage,
                outcome,
                elapsed_in_ms,
                error,
            });
        }
    }
    Some(ProbeSelfTest {
        tested_at,
        through_proxy,
        stages,
    })
}

fn merge_recent_problems(
    kept: Option<ProbeReplicaRecentProblems>,
    report: ProbeReplicaRecentProblems,
) -> ProbeReplicaRecentProblems {
    let kept = kept.filter(|k| k.instance_id == report.instance_id);
    let line_key = |l: &ProbeRecentLogLine| format!("{}\n{}\n{}", l.time, l.level, l.message);

    let mut lines: Vec<ProbeRecentLogLine> =
        kept.as_ref().map(|k| k.lines.clone()).unwrap_or_default();
    let mut seen: HashSet<String> = lines.iter().map(line_key).collect();
    for line in report.lines {
        if seen.insert(line_key(&line)) {
            lines.push(line);
        }
    }
    if lines.len() > MAX_PROBE_RECENT_LOG_LINES {
        lines.drain(..lines.len() - MAX_PROBE_RECENT_LOG_LINES);
    }

    let mut disc_by_start: BTreeMap<String, ProbeDisconnection> = BTreeMap::new();
    if let Some(k) = &kept {
        for d in &k.disconnections {
            disc_by_start.insert(d.from.clone(), d.clone());
        }
    }
    for d in report.disconnections {
        disc_by_start.insert(d.from.clone(), d);
    }
    let mut disconnections: Vec<ProbeDisconnection> = disc_by_start.into_values().collect();
    if disconnections.len() > MAX_PROBE_DISCONNECTIONS {
        disconnections.drain(..disconnections.len() - MAX_PROBE_DISCONNECTIONS);
    }

    let startup_settings = report
        .startup_settings
        .or_else(|| kept.and_then(|k| k.startup_settings));

    ProbeReplicaRecentProblems {
        instance_id: report.instance_id,
        hostname: report.hostname,
        received_at: report.received_at,
        startup_settings,
        lines,
        disconnections,
    }
}

/// Ephemeral Valkey/local store for per-replica recent probe problems (`ProbeRecentProblemsStore`).
#[derive(Clone, Default)]
pub struct ProbeRecentProblemsStore {
    valkey: Option<ValkeyClient>,
    local: Arc<Mutex<HashMap<String, HashMap<String, Value>>>>,
}

impl std::fmt::Debug for ProbeRecentProblemsStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeRecentProblemsStore")
            .field("has_valkey", &self.valkey.is_some())
            .finish_non_exhaustive()
    }
}

impl ProbeRecentProblemsStore {
    /// Creates a recent-problems store backed by an optional Valkey client.
    pub fn new(valkey: Option<ValkeyClient>) -> Self {
        Self {
            valkey,
            local: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Valkey hash key for `probe_id` (`probe-recent-problems:<lowercaseProbeId>`).
    pub fn key_for(probe_id: &str) -> String {
        format!(
            "{PROBE_RECENT_PROBLEMS_KEY_PREFIX}{}",
            probe_id.trim().to_ascii_lowercase()
        )
    }

    /// Parses, redacts, merges, and persists a `recentProblems` report (best-effort).
    pub async fn record(&self, probe_id: &str, raw_report: &Value, now: DateTime<Utc>) -> bool {
        let Some(report) = parse_recent_problems_report(raw_report, now) else {
            return false;
        };
        let norm_id = probe_id.trim().to_ascii_lowercase();
        let instance_id = report.instance_id.clone();
        let now_ms = now.timestamp_millis();

        // Read existing kept entry from Valkey (if connected) or local fallback to merge.
        let existing_valkey: Option<ProbeReplicaRecentProblems> = if let Some(client) = &self.valkey
        {
            let redis_key = Self::key_for(&norm_id);
            tokio::time::timeout(
                VALKEY_FAST_TIMEOUT,
                valkey_hget(client, &redis_key, &instance_id),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
            .and_then(|s| serde_json::from_str::<ProbeReplicaRecentProblems>(&s).ok())
            .filter(|k| {
                DateTime::parse_from_rfc3339(&k.received_at)
                    .map(|dt| {
                        now_ms.saturating_sub(dt.timestamp_millis())
                            <= PROBE_RECENT_PROBLEMS_TTL_SECS * 1000
                    })
                    .unwrap_or(false)
            })
        } else {
            None
        };

        let existing = existing_valkey.or_else(|| {
            let guard = self.local.lock();
            guard
                .get(&norm_id)
                .and_then(|m| m.get(&instance_id))
                .and_then(|v| serde_json::from_value::<ProbeReplicaRecentProblems>(v.clone()).ok())
                .filter(|k| {
                    DateTime::parse_from_rfc3339(&k.received_at)
                        .map(|dt| {
                            now_ms.saturating_sub(dt.timestamp_millis())
                                <= PROBE_RECENT_PROBLEMS_TTL_SECS * 1000
                        })
                        .unwrap_or(false)
                })
        });

        let merged = merge_recent_problems(existing, report);
        let Ok(merged_val) = serde_json::to_value(&merged) else {
            return false;
        };

        // Keep local copy for single-node & unit tests.
        {
            let mut guard = self.local.lock();
            let entry = guard.entry(norm_id.clone()).or_default();
            entry.insert(instance_id.clone(), merged_val.clone());
            if entry.len() > MAX_PROBE_RECENT_PROBLEMS_REPLICAS {
                prune_local_map(
                    entry,
                    now_ms,
                    PROBE_RECENT_PROBLEMS_TTL_SECS,
                    MAX_PROBE_RECENT_PROBLEMS_REPLICAS,
                    &instance_id,
                );
            }
        }

        let Some(client) = &self.valkey else {
            return true;
        };
        let redis_key = Self::key_for(&norm_id);
        let Ok(serialized) = serde_json::to_string(&merged) else {
            return false;
        };

        let write_res = tokio::time::timeout(
            VALKEY_FAST_TIMEOUT,
            valkey_hset_expire_hlen(
                client,
                &redis_key,
                &instance_id,
                &serialized,
                PROBE_RECENT_PROBLEMS_TTL_SECS,
            ),
        )
        .await;

        match write_res {
            Ok(Ok(len)) => {
                if len > MAX_PROBE_RECENT_PROBLEMS_REPLICAS {
                    let _ = prune_valkey_hash(
                        client,
                        &redis_key,
                        now_ms,
                        PROBE_RECENT_PROBLEMS_TTL_SECS,
                        MAX_PROBE_RECENT_PROBLEMS_REPLICAS,
                        &instance_id,
                    )
                    .await;
                }
                true
            }
            Ok(Err(err)) => {
                tracing::debug!(probe_id = %norm_id, error = %err, "ProbeRecentProblemsStore Valkey write failed");
                false
            }
            Err(_) => {
                tracing::debug!(probe_id = %norm_id, "ProbeRecentProblemsStore Valkey write timed out");
                false
            }
        }
    }

    /// Reads fresh recent problems for `probe_id` (most recently heard replica first).
    pub async fn read_for_probe(
        &self,
        probe_id: &str,
        now: DateTime<Utc>,
    ) -> Vec<ProbeReplicaRecentProblems> {
        let norm_id = probe_id.trim().to_ascii_lowercase();
        let now_ms = now.timestamp_millis();

        let raw_values: Vec<Value> = if let Some(client) = &self.valkey {
            let redis_key = Self::key_for(&norm_id);
            if let Ok(Ok(map)) =
                tokio::time::timeout(VALKEY_FAST_TIMEOUT, valkey_hgetall(client, &redis_key)).await
            {
                map.into_values()
                    .filter_map(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .collect()
            } else {
                self.local
                    .lock()
                    .get(&norm_id)
                    .map(|m| m.values().cloned().collect())
                    .unwrap_or_default()
            }
        } else {
            self.local
                .lock()
                .get(&norm_id)
                .map(|m| m.values().cloned().collect())
                .unwrap_or_default()
        };

        let mut replicas: Vec<ProbeReplicaRecentProblems> = raw_values
            .into_iter()
            .filter(|v| is_replica_fresh(v, now_ms, PROBE_RECENT_PROBLEMS_TTL_SECS))
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect();
        replicas.sort_by(|a, b| {
            let ta = DateTime::parse_from_rfc3339(&a.received_at)
                .map(|dt| dt.timestamp_millis())
                .unwrap_or(0);
            let tb = DateTime::parse_from_rfc3339(&b.received_at)
                .map(|dt| dt.timestamp_millis())
                .unwrap_or(0);
            tb.cmp(&ta).then_with(|| a.hostname.cmp(&b.hostname))
        });
        replicas.truncate(MAX_PROBE_RECENT_PROBLEMS_REPLICAS);
        replicas
    }
}

// ============================================================================
// 4. Global Probe Fleet Logs & Running Processes (`ProbeCheckInLogLines`, `ProbeCheckInProcess`)
// ============================================================================

/// A fleet log line written by a global probe (`FleetLogRecord` without stream `id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetProbeLogLine {
    pub time: String,
    pub level: String,
    pub role: String,
    pub replica: String,
    pub reference: Option<String>,
    pub message: String,
    pub stack: Option<String>,
}

/// Running global probe process record kept in `fleet-processes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetProbeProcess {
    pub role: String,
    pub hostname: String,
    pub version: Option<String>,
    pub started_at: Option<String>,
    pub last_seen_at: String,
}

fn truncate_fleet_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let prefix: String = text.chars().take(max_chars).collect();
    format!("{prefix}\u{2026} (truncated)")
}

/// Parses `recentLogLines` from a global probe's `/alive` check-in (`parseCheckInLogLines`).
pub fn parse_check_in_log_lines(
    raw: &Value,
    now: DateTime<Utc>,
) -> Option<(String, Vec<FleetProbeLogLine>)> {
    let obj = raw.as_object()?;
    let hostname = obj
        .get("hostname")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_fleet_text(s, FLEET_LOG_MAX_REPLICA_LENGTH))?;
    let arr = obj.get("lines")?.as_array()?;
    let now_ms = now.timestamp_millis();
    let allowed_ahead_ms = 5 * 60 * 1000;
    let start = arr.len().saturating_sub(CHECK_IN_LOG_LINES_MAX);
    let mut kept = Vec::new();

    for item in &arr[start..] {
        let Some(lo) = item.as_object() else {
            continue;
        };
        let Some(time_dt) = lo
            .get("time")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
            .map(|dt| dt.with_timezone(&Utc))
        else {
            continue;
        };
        let t_ms = time_dt.timestamp_millis();
        if t_ms < now_ms - FLEET_LOG_KEPT_FOR_MS || t_ms > now_ms + allowed_ahead_ms {
            continue;
        }
        let level = match lo
            .get("level")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase())
            .as_deref()
        {
            Some("FATAL") => "FATAL",
            Some("ERROR") => "ERROR",
            Some("WARN" | "WARNING") => "WARN",
            Some("INFO") => "INFO",
            Some("DEBUG") => "DEBUG",
            _ => continue,
        };
        let Some(msg) = lo.get("message").and_then(Value::as_str) else {
            continue;
        };
        let message = truncate_fleet_text(&redact_problem_text(msg), FLEET_LOG_MAX_MESSAGE_LENGTH);
        let stack = lo
            .get("stack")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_fleet_text(&redact_problem_text(s), FLEET_LOG_MAX_STACK_LENGTH));
        let reference = lo
            .get("reference")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 128)
            .map(ToString::to_string);

        kept.push(FleetProbeLogLine {
            time: time_dt.to_rfc3339_opts(SecondsFormat::Millis, true),
            level: level.to_string(),
            role: "probe".to_string(),
            replica: hostname.clone(),
            reference,
            message,
            stack,
        });
    }

    (!kept.is_empty()).then_some((hostname, kept))
}

/// Computes `startedAt` from `diagnostics.reportedAt` and `diagnostics.uptimeSeconds`
/// (`ProbeCheckInProcess.probeStartedAt`).
pub fn probe_started_at(diagnostics: &Value) -> Option<String> {
    let reported = diagnostics
        .get("reportedAt")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))?;
    let uptime_secs = diagnostics.get("uptimeSeconds").and_then(Value::as_u64)?;
    let started = ou_tz::earlier(
        reported,
        ChronoDuration::try_seconds(i64::try_from(uptime_secs).unwrap_or(0)),
    );
    Some(started.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// Fleet field key format matching Node (`["probe","<hostname>"]`).
pub fn fleet_probe_field(hostname: &str) -> String {
    json!(["probe", hostname]).to_string()
}

// ============================================================================
// 5. Raised Log Level & Self-Monitoring (`/alive` answers for global probes)
// ============================================================================

/// Reads an active raised log level for global probes from `cache` (`log-level-probe`),
/// stripping `raisedByUserId` (`raisedLogLevelAnswer`).
pub async fn read_probe_raised_log_level(
    cache: Option<&Arc<dyn CacheBackend>>,
    now: DateTime<Utc>,
) -> Option<Value> {
    let cache = cache?;
    let raw = tokio::time::timeout(VALKEY_FAST_TIMEOUT, cache.get(RAISED_LOG_LEVEL_PROBE_KEY))
        .await
        .ok()?
        .ok()??;
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    parse_active_raised_log_level(&parsed, now)
}

fn parse_active_raised_log_level(value: &Value, now: DateTime<Utc>) -> Option<Value> {
    let obj = value.as_object()?;
    let service = obj.get("service").and_then(Value::as_str)?;
    if service != "probe" {
        return None;
    }
    let level = obj.get("level").and_then(Value::as_str)?;
    if !matches!(level, "TRACE" | "DEBUG" | "INFO" | "WARN" | "ERROR") {
        return None;
    }
    let raised_at_str = obj.get("raisedAt").and_then(Value::as_str)?;
    let until_str = obj.get("until").and_then(Value::as_str)?;
    let raised_at = DateTime::parse_from_rfc3339(raised_at_str)
        .ok()?
        .with_timezone(&Utc);
    let until = DateTime::parse_from_rfc3339(until_str)
        .ok()?
        .with_timezone(&Utc);
    let lasts_ms = until.timestamp_millis() - raised_at.timestamp_millis();
    if lasts_ms <= 0 || lasts_ms > MAX_RAISED_LOG_LEVEL_MINUTES * 60 * 1000 {
        return None;
    }
    if until <= now {
        return None;
    }
    Some(json!({
        "service": service,
        "level": level,
        "raisedAt": raised_at_str,
        "until": until_str,
        "raisedByUserId": Value::Null,
    }))
}

#[derive(Debug, Default)]
struct CachedSelfMonitoringKey {
    fetched_at: Option<Instant>,
    ingestion_key: Option<String>,
}

/// Cached reader for `"GlobalConfig"."selfMonitoring"` + decrypted `"TelemetryIngestionKey"`
/// matching Node's `SelfMonitoringWatcher` + `ProbeSelfMonitoring`.
#[derive(Clone, Default)]
pub struct SelfMonitoringKeyReader {
    pool: Option<PgPool>,
    secrets: Option<KeySecrets>,
    cache: Arc<Mutex<CachedSelfMonitoringKey>>,
    override_key: Arc<Mutex<Option<String>>>,
}

impl std::fmt::Debug for SelfMonitoringKeyReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelfMonitoringKeyReader")
            .field("has_pool", &self.pool.is_some())
            .finish_non_exhaustive()
    }
}

impl SelfMonitoringKeyReader {
    /// Creates a reader querying PostgreSQL with `secrets` to decrypt the ingestion key.
    pub fn new(pool: PgPool, secrets: KeySecrets) -> Self {
        Self {
            pool: Some(pool),
            secrets: Some(secrets),
            cache: Arc::new(Mutex::new(CachedSelfMonitoringKey::default())),
            override_key: Arc::new(Mutex::new(None)),
        }
    }

    /// Sets an explicit ingestion key override (useful in unit tests without PG).
    pub fn set_override(&self, key: Option<String>) {
        *self.override_key.lock() = key;
    }

    /// Clears the 60s in-process cache so the next read re-queries Postgres.
    pub fn clear_cache(&self) {
        let mut guard = self.cache.lock();
        guard.fetched_at = None;
        guard.ingestion_key = None;
    }

    /// Returns the active self-monitoring ingestion key, or `None` when disabled or unreadable.
    pub async fn get_ingestion_key(&self) -> Option<String> {
        if let Some(key) = self.override_key.lock().clone() {
            return (!key.trim().is_empty()).then_some(key);
        }
        {
            let guard = self.cache.lock();
            if let Some(at) = guard.fetched_at {
                if at.elapsed() < SELF_MONITORING_CACHE_TTL {
                    return guard.ingestion_key.clone();
                }
            }
        }
        let (Some(pool), Some(secrets)) = (&self.pool, &self.secrets) else {
            return None;
        };
        let resolved = load_self_monitoring_key_from_pg(pool, secrets).await;
        let mut guard = self.cache.lock();
        guard.fetched_at = Some(Instant::now());
        guard.ingestion_key = resolved.clone();
        resolved
    }
}

async fn load_self_monitoring_key_from_pg(pool: &PgPool, secrets: &KeySecrets) -> Option<String> {
    let raw_settings: Option<Value> = sqlx::query_scalar(
        r#"SELECT "selfMonitoring"
           FROM "GlobalConfig"
           WHERE "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 1"#,
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten();

    let obj = raw_settings?.as_object()?.clone();
    if obj.get("enabled").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let key_id = obj
        .get("telemetryIngestionKeyId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())?;
    let project_id = obj
        .get("projectId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())?;

    let row = sqlx::query(
        r#"SELECT "secretKey", "isEnabled", "expiresAt"
           FROM "TelemetryIngestionKey"
           WHERE "_id" = $1
             AND "projectId" = $2
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(key_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()??;

    let is_enabled: bool = row
        .try_get::<Option<bool>, _>("isEnabled")
        .ok()
        .flatten()
        .unwrap_or(true);
    if !is_enabled {
        return None;
    }
    let expires_at: Option<DateTime<Utc>> = row.try_get("expiresAt").ok().flatten();
    if expires_at.is_some_and(|exp| exp <= Utc::now()) {
        return None;
    }
    let raw_secret: String = row
        .try_get::<Option<String>, _>("secretKey")
        .ok()
        .flatten()?;
    secrets.reveal(&raw_secret).filter(|s| !s.trim().is_empty())
}

// ============================================================================
// 6. Pending-Work Hints Wire Formatting (`ProbePendingWorkState.toResponse`)
// ============================================================================

/// Formats a [`ProbePendingWork`] snapshot into Node's wire response fields:
/// `pendingWork`, `pendingWorkRefreshInMs`, and optional relative `pendingWorkDueInMs`.
pub fn pending_work_to_response_fields(
    pending_work: &ProbePendingWork,
    now_ms: i64,
) -> Map<String, Value> {
    let mut out = Map::new();
    if pending_work.flags.is_empty() {
        return out;
    }
    out.insert("pendingWork".to_string(), json!(pending_work.flags));
    out.insert(
        "pendingWorkRefreshInMs".to_string(),
        json!(PROBE_PENDING_WORK_REFRESH_INTERVAL_MS),
    );
    let mut due_in = BTreeMap::new();
    for (feature, &due_at) in &pending_work.due_at_ms {
        if pending_work.flags.get(feature) == Some(&false) {
            let delta = (due_at - now_ms).clamp(0, MAX_PROBE_PENDING_WORK_DUE_IN_MS);
            due_in.insert(feature.clone(), delta);
        }
    }
    if !due_in.is_empty() {
        out.insert("pendingWorkDueInMs".to_string(), json!(due_in));
    }
    out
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
    /// In-memory fleet log lines fallback (used when no Valkey is attached / tests).
    pub local_fleet_log_lines: Arc<Mutex<VecDeque<FleetProbeLogLine>>>,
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
            local_fleet_log_lines: Arc::new(Mutex::new(VecDeque::new())),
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
        tokio::spawn(async move {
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
                    valkey_hset_expire(
                        client,
                        FLEET_PROCESSES_KEY,
                        &field,
                        &serialized,
                        FLEET_PROCESSES_TTL_SECS,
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
        {
            let mut guard = self.local_fleet_log_lines.lock();
            for line in lines {
                if guard.len() >= FLEET_LOG_STREAM_MAX_LENGTH as usize {
                    guard.pop_front();
                }
                guard.push_back(line.clone());
            }
        }

        let Some(client) = &self.valkey else {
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
        let _ = tokio::time::timeout(FLEET_WRITE_TIMEOUT, async {
            valkey_xadd_capped_expire(
                client,
                FLEET_LOG_PROBE_STREAM_KEY,
                FLEET_LOG_STREAM_MAX_LENGTH,
                FLEET_LOG_TTL_SECS,
                normal_lines,
            )
            .await?;
            valkey_xadd_capped_expire(
                client,
                FLEET_LOG_RAISED_PROBE_STREAM_KEY,
                FLEET_LOG_RAISED_STREAM_MAX_LENGTH,
                FLEET_LOG_TTL_SECS,
                raised_lines,
            )
            .await?;
            valkey_hset_expire(
                client,
                FLEET_LOG_REPLICAS_KEY,
                &replica_field,
                &now_ms,
                FLEET_LOG_TTL_SECS,
            )
            .await?;
            Ok::<(), fred::error::Error>(())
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

fn prune_local_map(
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

async fn prune_valkey_hash(
    client: &ValkeyClient,
    redis_key: &str,
    now_ms: i64,
    ttl_secs: i64,
    max_entries: usize,
    keep_field: &str,
) -> Result<(), fred::error::Error> {
    let Ok(Ok(raw)) =
        tokio::time::timeout(VALKEY_FAST_TIMEOUT, valkey_hgetall(client, redis_key)).await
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
            valkey_hdel(client, redis_key, to_delete),
        )
        .await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
