//! Valkey telemetry readers for `ProbeAPI` routes (`#14074`), matching Node's exact
//! Redis keys, freshness windows, and response shapes:
//! - `probe-scheduling-metrics` (Hash) -> `/probe/work-status` & device-poll-capacity gating
//! - `probe-replica-diagnostics:<probeId>` (Hash) -> `/probe/:id/self-checks` & poll capacity
//! - `probe-agreement:<probeId>:<minute>` (Hash) -> `/probe/:id/self-checks` disagreement
//! - `probe-device-polls-claimed:<probeId>:<minute>` (String) -> `/probe/:id/device-poll-capacity`
//! - `probe-refusal-<probeId>` (String, hyphenated `GlobalCache`) -> `/probe/:id/key-refusal`
//! - `probe-recent-problems:<probeId>` (Hash) -> `/probe/:id/recent-problems` & `/global-recent-problems`

use crate::state::ProbeRecord;
use chrono::{DateTime, Utc};
use fred::interfaces::LuaInterface;
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// Valkey hash holding app-replica scheduling snapshots (`ProbeSchedulingMetricsSnapshot`).
pub const PROBE_SCHEDULING_METRICS_KEY: &str = "probe-scheduling-metrics";
/// Valkey hash prefix for per-probe replica diagnostics (`probe-replica-diagnostics:<probeId>`).
pub const PROBE_REPLICA_DIAGNOSTICS_PREFIX: &str = "probe-replica-diagnostics:";
/// Valkey string prefix for per-minute claimed device polls (`probe-device-polls-claimed:<probeId>:<minute>`).
pub const PROBE_DEVICE_POLLS_CLAIMED_PREFIX: &str = "probe-device-polls-claimed:";
/// Valkey hash prefix for per-probe per-minute agreement counters (`probe-agreement:<probeId>:<minute>`).
pub const PROBE_AGREEMENT_PREFIX: &str = "probe-agreement:";
/// Valkey string prefix for probe key refusal (`GlobalCache` hyphenated: `probe-refusal-<probeId>`).
pub const PROBE_REFUSAL_PREFIX: &str = "probe-refusal-";
/// Valkey string prefix for probe key reset record (`probe-key-reset-<probeId>`).
pub const PROBE_KEY_RESET_PREFIX: &str = "probe-key-reset-";
/// Valkey hash prefix for recent probe problems (`probe-recent-problems:<probeId>`).
pub const PROBE_RECENT_PROBLEMS_PREFIX: &str = "probe-recent-problems:";

const VALKEY_READ_TIMEOUT: Duration = Duration::from_millis(250);
const SCHEDULING_STALE_AFTER_MS: i64 = 30_000;
const REPLICA_DIAGNOSTICS_FRESH_MS: i64 = 300_000;
const LIVE_COPY_WITHIN_MS: i64 = 180_000;
const RECENT_PROBLEMS_FRESH_MS: i64 = 86_400_000;
const DISAGREEMENT_WINDOW_MINUTES: i64 = 10;
const POLL_MINUTES_COUNTED: i64 = 10;
const POLL_MIN_MINUTES_COUNTED: usize = 3;
const POLL_HEADROOM: f64 = 1.25;
const MAX_POLLS_AT_ONCE_PER_COPY: u64 = 250;
const POLLS_AT_ONCE_STEP: u64 = 5;
const MAX_SHORTFALL_MULTIPLIER: f64 = 100.0;

const HGETALL_LUA: &str = "return redis.call('HGETALL', KEYS[1])";

/// Reads all field->value pairs of a Redis HASH key via Valkey (`HGETALL`), or
/// falls back to a JSON object stored under `key` in `CacheBackend` (single-node / tests).
pub async fn read_hash_all(
    valkey: Option<&Arc<ValkeyCacheBackend>>,
    cache: Option<&Arc<dyn CacheBackend>>,
    key: &str,
) -> Option<HashMap<String, String>> {
    if let Some(vk) = valkey {
        let client = vk.client();
        let fut = client.eval::<Vec<String>, _, _, _>(
            HGETALL_LUA,
            vec![key.to_string()],
            Vec::<String>::new(),
        );
        if let Ok(Ok(flat)) = tokio::time::timeout(VALKEY_READ_TIMEOUT, fut).await {
            let mut map = HashMap::with_capacity(flat.len() / 2);
            let mut iter = flat.into_iter();
            while let (Some(field), Some(val)) = (iter.next(), iter.next()) {
                map.insert(field, val);
            }
            return Some(map);
        }
        return None;
    }

    let cache = cache?;
    let raw = match tokio::time::timeout(VALKEY_READ_TIMEOUT, cache.get(key)).await {
        Ok(Ok(Some(v))) => v,
        Ok(Ok(None)) => return Some(HashMap::new()),
        _ => return None,
    };
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    let obj = parsed.as_object()?;
    let mut map = HashMap::with_capacity(obj.len());
    for (k, v) in obj {
        let s = match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        map.insert(k.clone(), s);
    }
    Some(map)
}

/// Reads a plain string key from Valkey or `CacheBackend` with a 250ms timeout.
pub async fn read_string(
    valkey: Option<&Arc<ValkeyCacheBackend>>,
    cache: Option<&Arc<dyn CacheBackend>>,
    key: &str,
) -> Option<String> {
    if let Some(vk) = valkey {
        if let Ok(Ok(val)) = tokio::time::timeout(VALKEY_READ_TIMEOUT, vk.get(key)).await {
            return val;
        }
        return None;
    }
    let cache = cache?;
    match tokio::time::timeout(VALKEY_READ_TIMEOUT, cache.get(key)).await {
        Ok(Ok(val)) => val,
        _ => None,
    }
}

fn parse_iso_ms(val: Option<&Value>) -> Option<i64> {
    match val? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => DateTime::parse_from_rfc3339(s.trim())
            .ok()
            .map(|dt| dt.timestamp_millis()),
        _ => None,
    }
}

fn iso_from_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

/// Evaluates `GET /probe/work-status` from `"probe-scheduling-metrics"`.
/// Returns `(is_known, refused_since_iso)`.
pub async fn read_probe_work_status(
    valkey: Option<&Arc<ValkeyCacheBackend>>,
    cache: Option<&Arc<dyn CacheBackend>>,
    now_ms: i64,
) -> (bool, Option<String>) {
    let Some(entries) = read_hash_all(valkey, cache, PROBE_SCHEDULING_METRICS_KEY).await else {
        return (false, None);
    };
    let mut fresh_replicas = 0usize;
    let mut earliest_refusal_ms: Option<i64> = None;

    for raw in entries.values() {
        let Ok(snap) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let reported_ms = parse_iso_ms(
            snap.get("reportedAt")
                .or_else(|| snap.get("updatedAt"))
                .or_else(|| snap.get("timestamp")),
        );
        if let Some(ts) = reported_ms {
            if now_ms.saturating_sub(ts) > SCHEDULING_STALE_AFTER_MS {
                continue;
            }
        }
        fresh_replicas += 1;

        if let Some(episodes) = snap.get("refusalEpisodes").and_then(Value::as_array) {
            for ep in episodes {
                let lane = ep.get("lane").and_then(Value::as_str).unwrap_or_default();
                if !matches!(lane, "Work" | "MonitorList" | "NetworkDevices") {
                    continue;
                }
                let is_open = ep
                    .get("endedAt")
                    .is_none_or(|v| v.is_null() || v.as_str().is_some_and(str::is_empty));
                if !is_open {
                    continue;
                }
                if let Some(since_ms) =
                    parse_iso_ms(ep.get("startedAt").or_else(|| ep.get("since")))
                {
                    earliest_refusal_ms = Some(match earliest_refusal_ms {
                        Some(prev) => prev.min(since_ms),
                        None => since_ms,
                    });
                }
            }
        }
        // Also honor direct refusedSince / isRefusingWork fields if present on snapshot.
        if let Some(since_ms) = parse_iso_ms(snap.get("refusedSince")) {
            earliest_refusal_ms = Some(match earliest_refusal_ms {
                Some(prev) => prev.min(since_ms),
                None => since_ms,
            });
        }
    }

    let is_known = fresh_replicas > 0;
    (is_known, earliest_refusal_ms.map(iso_from_ms))
}

/// Reads `probe-refusal-<probeId>` (hyphenated `GlobalCache` key) matching Node's `ProbeKeyRefusalStore`.
pub async fn read_probe_key_refusal(
    valkey: Option<&Arc<ValkeyCacheBackend>>,
    cache: Option<&Arc<dyn CacheBackend>>,
    probe_id: &str,
) -> Option<Value> {
    let key = format!(
        "{PROBE_REFUSAL_PREFIX}{}",
        probe_id.trim().to_ascii_lowercase()
    );
    let raw = read_string(valkey, cache, &key).await?;
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    let obj = parsed.as_object()?;
    let refused_at = obj.get("refusedAt")?.as_str()?.trim();
    if refused_at.is_empty() {
        return None;
    }
    let reason = obj.get("reason")?.as_str()?;
    if !matches!(reason, "wrongKey" | "keyReset") {
        return None;
    }
    Some(json!({
        "refusedAt": refused_at,
        "reason": reason,
        "clientAddress": obj.get("clientAddress").and_then(Value::as_str),
        "sentVersion": obj.get("sentVersion").and_then(Value::as_str),
        "keyResetAt": obj.get("keyResetAt").and_then(Value::as_str),
    }))
}

/// Reads `probe-recent-problems:<probeId>` matching Node's `ProbeRecentProblemsStore`:
/// fresh within 24h, sorted by `receivedAt DESC, hostname ASC`.
pub async fn read_probe_recent_problems(
    valkey: Option<&Arc<ValkeyCacheBackend>>,
    cache: Option<&Arc<dyn CacheBackend>>,
    probe_id: &str,
    now_ms: i64,
) -> Vec<Value> {
    let key = format!(
        "{PROBE_RECENT_PROBLEMS_PREFIX}{}",
        probe_id.trim().to_ascii_lowercase()
    );
    let Some(entries) = read_hash_all(valkey, cache, &key).await else {
        return Vec::new();
    };
    let mut rows: Vec<(i64, String, Value)> = Vec::new();
    for (instance_id, raw) in entries {
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(obj) = val.as_object() else {
            continue;
        };
        let Some(received_ms) = parse_iso_ms(obj.get("receivedAt")) else {
            continue;
        };
        if now_ms.saturating_sub(received_ms) > RECENT_PROBLEMS_FRESH_MS {
            continue;
        }
        let hostname = obj
            .get("hostname")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut normalized = obj.clone();
        normalized
            .entry("instanceId".to_string())
            .or_insert_with(|| Value::String(instance_id));
        normalized
            .entry("hostname".to_string())
            .or_insert_with(|| Value::String(hostname.clone()));
        normalized
            .entry("startupSettings".to_string())
            .or_insert(Value::Null);
        normalized
            .entry("lines".to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        normalized
            .entry("disconnections".to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        rows.push((received_ms, hostname, Value::Object(normalized)));
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    rows.into_iter().map(|(_, _, v)| v).collect()
}

/// Reads `probe-replica-diagnostics:<probeId>` and `probe-agreement:<probeId>:<minute>`
/// matching Node's `ProbeSelfChecks` answer: `{ replicas, disagreement? }`.
pub async fn read_probe_self_checks(
    valkey: Option<&Arc<ValkeyCacheBackend>>,
    cache: Option<&Arc<dyn CacheBackend>>,
    probe_id: &str,
    now_ms: i64,
) -> Value {
    let pid_lower = probe_id.trim().to_ascii_lowercase();
    let diag_key = format!("{PROBE_REPLICA_DIAGNOSTICS_PREFIX}{pid_lower}");
    let mut replicas_with_sort: Vec<(String, String, Value)> = Vec::new();

    if let Some(entries) = read_hash_all(valkey, cache, &diag_key).await {
        for (instance_id, raw) in entries {
            let Ok(val) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let Some(obj) = val.as_object() else {
                continue;
            };
            let ts_ms = parse_iso_ms(obj.get("receivedAt").or_else(|| obj.get("reportedAt")));
            if let Some(ts) = ts_ms {
                if now_ms.saturating_sub(ts) > REPLICA_DIAGNOSTICS_FRESH_MS {
                    continue;
                }
            }
            let hostname = obj
                .get("hostname")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let mut item = Map::new();
            item.insert(
                "icmpCapable".to_string(),
                Value::Bool(
                    obj.get("icmpCapable")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                ),
            );
            item.insert(
                "icmpFallbackActive".to_string(),
                Value::Bool(
                    obj.get("icmpFallbackActive")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                ),
            );
            item.insert(
                "icmpError".to_string(),
                obj.get("icmpError").cloned().unwrap_or(Value::Null),
            );
            item.insert(
                "playwrightReady".to_string(),
                Value::Bool(
                    obj.get("playwrightReady")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                ),
            );
            item.insert(
                "playwrightError".to_string(),
                obj.get("playwrightError").cloned().unwrap_or(Value::Null),
            );
            item.insert(
                "devShmFreeBytes".to_string(),
                obj.get("devShmFreeBytes").cloned().unwrap_or(Value::Null),
            );
            item.insert(
                "clockSkewMs".to_string(),
                obj.get("clockSkewMs").cloned().unwrap_or(Value::Null),
            );
            if let Some(egress) = obj.get("egress").filter(|v| !v.is_null()) {
                item.insert("egress".to_string(), egress.clone());
            }
            replicas_with_sort.push((hostname, instance_id, Value::Object(item)));
        }
    }
    replicas_with_sort.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let replicas: Vec<Value> = replicas_with_sort.into_iter().map(|(_, _, v)| v).collect();

    // Agreement window: last 10 minutes (`probe-agreement:<probeId>:<minute>`).
    let current_minute = now_ms / 60_000;
    let mut check_count = 0u64;
    let mut failed_check_count = 0u64;
    let mut monitors: HashSet<String> = HashSet::new();

    for offset in 0..DISAGREEMENT_WINDOW_MINUTES {
        let minute = current_minute - offset;
        let agree_key = format!("{PROBE_AGREEMENT_PREFIX}{pid_lower}:{minute}");
        if let Some(map) = read_hash_all(valkey, cache, &agree_key).await {
            if let Some(c) = map.get("c").and_then(|s| s.parse::<u64>().ok()) {
                check_count = check_count.saturating_add(c);
            }
            if let Some(f) = map.get("f").and_then(|s| s.parse::<u64>().ok()) {
                failed_check_count = failed_check_count.saturating_add(f);
            }
            for field in map.keys() {
                if let Some(mid) = field.strip_prefix("m:") {
                    monitors.insert(mid.to_string());
                }
            }
        }
    }

    let monitor_count = monitors.len() as u64;
    let mut out = Map::new();
    out.insert("replicas".to_string(), Value::Array(replicas));
    if check_count > 0 && monitor_count >= 10 {
        let ratio = (failed_check_count as f64) / (check_count as f64);
        if ratio > 0.8 {
            let failed_percent = ((ratio * 100.0).round() as u64).min(100);
            out.insert(
                "disagreement".to_string(),
                json!({
                    "checkCount": check_count,
                    "failedCheckCount": failed_check_count,
                    "monitorCount": monitor_count,
                    "failedPercent": failed_percent,
                }),
            );
        }
    }
    Value::Object(out)
}

fn round_up_step(val: u64, step: u64) -> u64 {
    if step == 0 {
        return val;
    }
    val.div_ceil(step).saturating_mul(step)
}

/// Computes `GET /probe/:id/device-poll-capacity` matching Node's `ProbeDevicePollCapacity`.
pub async fn compute_probe_device_poll_capacity(
    valkey: Option<&Arc<ValkeyCacheBackend>>,
    cache: Option<&Arc<dyn CacheBackend>>,
    probe: &ProbeRecord,
    device_count: u64,
    polls_due_per_minute: f64,
    now_ms: i64,
) -> Value {
    let unknown = |dc: u64, due: f64, rate: f64| {
        json!({
            "verdict": "Unknown",
            "deviceCount": dc,
            "pollsDuePerMinute": (due * 100.0).round() / 100.0,
            "pollsPerMinute": (rate * 100.0).round() / 100.0,
            "suggestedCopies": Value::Null,
            "suggestedPollsAtOnceEach": Value::Null,
        })
    };

    if !probe.connection_status.eq_ignore_ascii_case("Connected") {
        return unknown(device_count, polls_due_per_minute, 0.0);
    }
    let Some(behind_since_ms) = probe.device_polls_late_since_ms else {
        return unknown(device_count, polls_due_per_minute, 0.0);
    };
    let (_, refused_since) = read_probe_work_status(valkey, cache, now_ms).await;
    if refused_since.is_some() {
        return unknown(device_count, polls_due_per_minute, 0.0);
    }
    if device_count == 0 || polls_due_per_minute <= 0.0 {
        return unknown(device_count, polls_due_per_minute, 0.0);
    }

    let pid_lower = probe.id.trim().to_ascii_lowercase();
    let current_minute = now_ms / 60_000;
    let first_minute = (behind_since_ms / 60_000 + 1).max(current_minute - POLL_MINUTES_COUNTED);
    let last_minute = current_minute - 1;
    if last_minute < first_minute {
        return unknown(device_count, polls_due_per_minute, 0.0);
    }

    let mut total_claimed = 0u64;
    let mut minutes_counted = 0usize;
    for minute in first_minute..=last_minute {
        let key = format!("{PROBE_DEVICE_POLLS_CLAIMED_PREFIX}{pid_lower}:{minute}");
        if let Some(raw) = read_string(valkey, cache, &key).await {
            if let Ok(n) = raw.trim().parse::<u64>() {
                total_claimed = total_claimed.saturating_add(n);
            }
        }
        minutes_counted += 1;
    }

    if minutes_counted < POLL_MIN_MINUTES_COUNTED {
        return unknown(device_count, polls_due_per_minute, 0.0);
    }

    let polls_per_minute = (total_claimed as f64) / (minutes_counted as f64);
    if polls_per_minute <= 0.0 {
        return unknown(device_count, polls_due_per_minute, 0.0);
    }

    let rounded_due = (polls_due_per_minute * 100.0).round() / 100.0;
    let rounded_rate = (polls_per_minute * 100.0).round() / 100.0;

    if polls_per_minute >= polls_due_per_minute {
        return json!({
            "verdict": "CatchingUp",
            "deviceCount": device_count,
            "pollsDuePerMinute": rounded_due,
            "pollsPerMinute": rounded_rate,
            "suggestedCopies": Value::Null,
            "suggestedPollsAtOnceEach": Value::Null,
        });
    }

    // Count live copies and read current slot configuration from replica diagnostics.
    let diag_key = format!("{PROBE_REPLICA_DIAGNOSTICS_PREFIX}{pid_lower}");
    let mut live_copies = 0u64;
    let mut total_slots = 0u64;
    let mut any_saturated = false;
    if let Some(entries) = read_hash_all(valkey, cache, &diag_key).await {
        for raw in entries.values() {
            let Ok(val) = serde_json::from_str::<Value>(raw) else {
                continue;
            };
            if let Some(ts) = parse_iso_ms(val.get("receivedAt").or_else(|| val.get("reportedAt")))
            {
                if now_ms.saturating_sub(ts) > LIVE_COPY_WITHIN_MS {
                    continue;
                }
            }
            live_copies += 1;
            if let Some(slots) = val.get("devicePollSlotsTotal").and_then(Value::as_u64) {
                total_slots = total_slots.saturating_add(slots);
            }
            if val
                .get("devicePollSaturated")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                any_saturated = true;
            }
        }
    }

    let shortfall =
        ((polls_due_per_minute * POLL_HEADROOM) / polls_per_minute).min(MAX_SHORTFALL_MULTIPLIER);
    let current_copies = live_copies.max(1);
    let (suggested_copies, suggested_polls_at_once) = if any_saturated && total_slots > 0 {
        let needed_total_slots = ((total_slots as f64) * shortfall).ceil().max(1.0) as u64;
        let copies = needed_total_slots
            .div_ceil(MAX_POLLS_AT_ONCE_PER_COPY)
            .max(current_copies);
        let per_copy = round_up_step(
            needed_total_slots
                .div_ceil(copies)
                .min(MAX_POLLS_AT_ONCE_PER_COPY),
            POLLS_AT_ONCE_STEP,
        )
        .min(MAX_POLLS_AT_ONCE_PER_COPY);
        (Some(copies), Some(per_copy))
    } else {
        let copies = ((current_copies as f64) * shortfall).ceil().max(1.0) as u64;
        (Some(copies), None)
    };

    json!({
        "verdict": "NeedsMore",
        "deviceCount": device_count,
        "pollsDuePerMinute": rounded_due,
        "pollsPerMinute": rounded_rate,
        "suggestedCopies": suggested_copies,
        "suggestedPollsAtOnceEach": suggested_polls_at_once,
    })
}

/// Sanitizes `Probe.snmpTrapReceiver` for global-probe sharing (Node's
/// `SnmpTrapReceiverUtil.toSharedReport`): strips `userCount`, `lastReceivedAt`,
/// and all refusal items while keeping `isEnabled`, `port`, `listenError`, `engineId`, `refusals: []`.
pub fn sanitize_snmp_trap_receiver(raw: Option<&Value>) -> Value {
    let Some(obj) = raw.and_then(Value::as_object) else {
        return Value::Null;
    };
    let mut out = Map::new();
    out.insert(
        "isEnabled".to_string(),
        Value::Bool(
            obj.get("isEnabled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        ),
    );
    if let Some(port) = obj.get("port").filter(|v| !v.is_null()) {
        out.insert("port".to_string(), port.clone());
    }
    if let Some(err) = obj.get("listenError").filter(|v| !v.is_null()) {
        out.insert("listenError".to_string(), err.clone());
    }
    if let Some(eid) = obj.get("engineId").filter(|v| !v.is_null()) {
        out.insert("engineId".to_string(), eid.clone());
    }
    out.insert("refusals".to_string(), Value::Array(Vec::new()));
    Value::Object(out)
}
