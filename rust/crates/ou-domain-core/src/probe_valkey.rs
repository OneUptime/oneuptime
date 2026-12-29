//! Valkey telemetry readers for `ProbeAPI` routes (`#14074`), matching Node's exact
//! Redis keys, freshness windows, and response shapes:
//! - `probe-scheduling-metrics` (Hash) -> `/probe/work-status` & device-poll-capacity gating
//! - `probe-replica-diagnostics:<probeId>` (Hash) -> `/probe/:id/self-checks` & poll capacity
//! - what [`probe_disagreement`] counts -> `/probe/:id/self-checks` disagreement
//! - `probe-device-polls-claimed:<probeId>:<minute>` (String) -> `/probe/:id/device-poll-capacity`
//! - `probe-refusal-<probeId>` (String, hyphenated `GlobalCache`) -> `/probe/:id/key-refusal`
//! - `probe-recent-problems:<probeId>` (Hash) -> `/probe/:id/recent-problems` & `/global-recent-problems`

use crate::state::ProbeRecord;
use chrono::{DateTime, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError, CacheStructures};
use ou_model_hooks::probe_disagreement::{self, ProbeDisagreement};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Valkey hash holding app-replica scheduling snapshots (`ProbeSchedulingMetricsSnapshot`).
pub const PROBE_SCHEDULING_METRICS_KEY: &str = "probe-scheduling-metrics";
/// Valkey hash prefix for per-probe replica diagnostics (`probe-replica-diagnostics:<probeId>`).
pub const PROBE_REPLICA_DIAGNOSTICS_PREFIX: &str = "probe-replica-diagnostics:";
/// Valkey string prefix for per-minute claimed device polls (`probe-device-polls-claimed:<probeId>:<minute>`).
pub const PROBE_DEVICE_POLLS_CLAIMED_PREFIX: &str = "probe-device-polls-claimed:";
/// Valkey string prefix for probe key refusal (`GlobalCache` hyphenated: `probe-refusal-<probeId>`).
pub const PROBE_REFUSAL_PREFIX: &str = "probe-refusal-";
/// Valkey hash prefix for recent probe problems (`probe-recent-problems:<probeId>`).
pub const PROBE_RECENT_PROBLEMS_PREFIX: &str = "probe-recent-problems:";

const VALKEY_READ_TIMEOUT: Duration = Duration::from_millis(250);
const SCHEDULING_STALE_AFTER_MS: i64 = 30_000;
const REPLICA_DIAGNOSTICS_FRESH_MS: i64 = 300_000;
const LIVE_COPY_WITHIN_MS: i64 = 180_000;
const RECENT_PROBLEMS_FRESH_MS: i64 = 86_400_000;
const POLL_MINUTES_COUNTED: i64 = 10;
const POLL_MIN_MINUTES_COUNTED: usize = 3;
/// How long a minute's claimed polls are kept: the minutes that are read, twice over.
const POLLS_CLAIMED_KEPT_FOR: Duration = Duration::from_secs(POLL_MINUTES_COUNTED as u64 * 2 * 60);
const POLL_HEADROOM: f64 = 1.25;
const MAX_POLLS_AT_ONCE_PER_COPY: u64 = 250;
const POLLS_AT_ONCE_STEP: u64 = 5;
const MAX_SHORTFALL_MULTIPLIER: f64 = 100.0;

/// Every field of the hash at `key` with its value, or `None` when the cache does not answer.
pub async fn read_hash_all(
    cache: Option<&Arc<dyn CacheBackend>>,
    key: &str,
) -> Option<HashMap<String, String>> {
    let read = cache?.hash_entries(key);
    let entries = tokio::time::timeout(VALKEY_READ_TIMEOUT, read).await;
    entries.ok()?.ok()
}

/// Reads a plain string key from `cache` (Valkey, or in-process) with a 250ms timeout.
pub async fn read_string(cache: Option<&Arc<dyn CacheBackend>>, key: &str) -> Option<String> {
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

/// A probe's page says OneUptime is not handing it work while a replica refuses, and this
/// long after (`PROBE_WORK_REFUSED_PAGE_AFTER_MS`).
pub const PROBE_WORK_REFUSED_PAGE_AFTER_MS: i64 = 10 * 60 * 1000;

/// Whether a value counts in JavaScript's sense: present, and not `null`, `false`, `0` or "".
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// A replica's view as one App replica writes it into `probe-scheduling-metrics`
/// (`ProbeSchedulingFleetMetrics.isSnapshot`): anything else is dropped.
pub fn is_scheduling_view(view: &Value) -> bool {
    view.get("at").is_some_and(Value::is_number)
        && view.get("replica").is_some_and(Value::is_string)
        && view.get("lanes").is_some_and(Value::is_object)
        && is_truthy(view.get("dispatchLagSeconds"))
        && is_truthy(view.get("monitorTestWaitSeconds"))
}

/// The views of `probe-scheduling-metrics` written in the last 30 seconds: those of the
/// App replicas still running (`STALE_AFTER_MS`). `None` when the hash cannot be read.
pub async fn read_scheduling_views(
    cache: Option<&Arc<dyn CacheBackend>>,
    now_ms: i64,
) -> Option<Vec<Value>> {
    let entries = read_hash_all(cache, PROBE_SCHEDULING_METRICS_KEY).await?;
    Some(
        entries
            .values()
            .filter_map(|raw| serde_json::from_str::<Value>(raw).ok())
            .filter(|view| {
                is_scheduling_view(view)
                    && view
                        .get("at")
                        .and_then(Value::as_i64)
                        .is_some_and(|at| now_ms - at <= SCHEDULING_STALE_AFTER_MS)
            })
            .collect(),
    )
}

/// One App replica's episode of refusing the probes their work (`getWorkRefusal`): the
/// first of its work, monitor list and network device lanes' episodes read strictly, as
/// `(since, lastRefusingAt, isRefusingNow)` in ms. Never its Test Monitor lane's.
fn work_refusal(view: &Value) -> Option<(i64, i64, bool)> {
    view.get("refusalEpisodes")?
        .as_array()?
        .iter()
        .find_map(|episode| {
            let lane = episode.get("lane").and_then(Value::as_str)?;
            if !matches!(lane, "work" | "monitor-list" | "network-devices") {
                return None;
            }
            let count = |name: &str| {
                episode
                    .get(name)
                    .and_then(Value::as_f64)
                    .filter(|count| count.is_finite() && *count >= 0.0)
            };
            let since = count("since")?;
            let last_refusing_at = count("lastRefusingAt")?;
            count("asked")?;
            count("refused")?;
            count("probes")?;
            Some((
                since as i64,
                last_refusing_at as i64,
                episode.get("isRefusingNow") == Some(&Value::Bool(true)),
            ))
        })
}

/// Evaluates `GET /probe/work-status` from `"probe-scheduling-metrics"`
/// (`ProbeWorkRefusalsUtil.getWorkStatus` over `readWorkRefusals`): known whenever the
/// replicas' views can be read, and since when the replicas that refuse the probes their
/// work now, or did in the last ten minutes, began. Returns `(is_known, refused_since_iso)`.
pub async fn read_probe_work_status(
    cache: Option<&Arc<dyn CacheBackend>>,
    now_ms: i64,
) -> (bool, Option<String>) {
    let Some(views) = read_scheduling_views(cache, now_ms).await else {
        return (false, None);
    };
    let since = views
        .iter()
        .filter_map(work_refusal)
        .filter(|(_, last_refusing_at, is_refusing_now)| {
            *is_refusing_now || now_ms - last_refusing_at < PROBE_WORK_REFUSED_PAGE_AFTER_MS
        })
        .map(|(since, _, _)| since)
        .min();
    (true, since.map(iso_from_ms))
}

/// Reads `probe-refusal-<probeId>` (hyphenated `GlobalCache` key) matching Node's `ProbeKeyRefusalStore`.
pub async fn read_probe_key_refusal(
    cache: Option<&Arc<dyn CacheBackend>>,
    probe_id: &str,
) -> Option<Value> {
    let key = format!(
        "{PROBE_REFUSAL_PREFIX}{}",
        probe_id.trim().to_ascii_lowercase()
    );
    let raw = read_string(cache, &key).await?;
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
    cache: Option<&Arc<dyn CacheBackend>>,
    probe_id: &str,
    now_ms: i64,
) -> Vec<Value> {
    let key = format!(
        "{PROBE_RECENT_PROBLEMS_PREFIX}{}",
        probe_id.trim().to_ascii_lowercase()
    );
    let Some(entries) = read_hash_all(cache, &key).await else {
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

/// Reads `probe-replica-diagnostics:<probeId>`, and whether the probe fails what the others pass,
/// matching Node's `ProbeSelfChecks` answer: `{ replicas, disagreement? }`.
pub async fn read_probe_self_checks(
    cache: Option<&Arc<dyn CacheBackend>>,
    probe_id: &str,
    now_ms: i64,
) -> Value {
    let pid_lower = probe_id.trim().to_ascii_lowercase();
    let diag_key = format!("{PROBE_REPLICA_DIAGNOSTICS_PREFIX}{pid_lower}");
    let mut replicas_with_sort: Vec<(String, String, Value)> = Vec::new();

    if let Some(entries) = read_hash_all(cache, &diag_key).await {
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
            item.insert(
                "internetAccessCheckEnabled".to_string(),
                Value::Bool(
                    obj.get("internetAccessCheckEnabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                ),
            );
            replicas_with_sort.push((hostname, instance_id, Value::Object(item)));
        }
    }
    replicas_with_sort.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let replicas: Vec<Value> = replicas_with_sort.into_iter().map(|(_, _, v)| v).collect();

    let mut out = Map::new();
    out.insert("replicas".to_string(), Value::Array(replicas));
    if let Some(disagreement) = read_disagreement(cache, probe_id, now_ms).await {
        out.insert("disagreement".to_string(), json!(disagreement));
    }
    Value::Object(out)
}

/// Whether the probe fails what the other probes pass; none when the cache does not answer.
async fn read_disagreement(
    cache: Option<&Arc<dyn CacheBackend>>,
    probe_id: &str,
    now_ms: i64,
) -> Option<ProbeDisagreement> {
    let probe = Uuid::parse_str(probe_id.trim()).ok()?;
    let now = DateTime::from_timestamp_millis(now_ms)?;
    let read = probe_disagreement::disagreement_of(cache?.as_ref(), probe, now);
    let read = tokio::time::timeout(VALKEY_READ_TIMEOUT, read).await;
    read.ok()?.ok()?
}

fn round_up_step(val: u64, step: u64) -> u64 {
    if step == 0 {
        return val;
    }
    val.div_ceil(step).saturating_mul(step)
}

fn polls_claimed_key(probe_id: &str, minute: i64) -> String {
    let probe_id = probe_id.trim().to_ascii_lowercase();
    format!("{PROBE_DEVICE_POLLS_CLAIMED_PREFIX}{probe_id}:{minute}")
}

/// Adds the network devices that a probe claimed at `now_ms` to its count of that minute
/// (`ProbeDevicePollRate.recordClaimed`). All copies of a probe add to the same count.
pub async fn count_claimed_device_polls(
    cache: &dyn AtomicCacheBackend,
    probe_id: &str,
    claimed: u64,
    now_ms: i64,
) -> Result<(), CacheError> {
    let key = polls_claimed_key(probe_id, now_ms / 60_000);
    cache
        .increment_by_with_expiry(&key, claimed, POLLS_CLAIMED_KEPT_FOR)
        .await?;
    Ok(())
}

/// The devices that a probe polled a minute since `since_ms`, over the last
/// [`POLL_MINUTES_COUNTED`] whole minutes at most (`ProbeDevicePollRate.getPollsPerMinute`): the
/// minutes before the first one with a claim are not counted. None when too few are.
async fn device_polls_per_minute(
    cache: Option<&Arc<dyn CacheBackend>>,
    probe_id: &str,
    since_ms: i64,
    now_ms: i64,
) -> Option<f64> {
    let current_minute = now_ms / 60_000;
    let first_minute = (since_ms / 60_000 + 1).max(current_minute - POLL_MINUTES_COUNTED);
    let keys: Vec<String> = (first_minute..current_minute)
        .map(|minute| polls_claimed_key(probe_id, minute))
        .collect();
    if keys.len() < POLL_MIN_MINUTES_COUNTED {
        return None;
    }
    let read = cache?.get_many(&keys);
    let read = tokio::time::timeout(VALKEY_READ_TIMEOUT, read).await;
    let counted: Vec<u64> = read
        .ok()?
        .ok()?
        .into_iter()
        .map(|count| count.and_then(|count| count.trim().parse().ok()))
        .map(Option::unwrap_or_default)
        .skip_while(|count| *count == 0)
        .collect();
    let total = counted.iter().copied().fold(0, u64::saturating_add);
    (counted.len() >= POLL_MIN_MINUTES_COUNTED).then_some(total as f64 / counted.len() as f64)
}

/// Computes `GET /probe/:id/device-poll-capacity` matching Node's `ProbeDevicePollCapacity`.
pub async fn compute_probe_device_poll_capacity(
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
    let (_, refused_since) = read_probe_work_status(cache, now_ms).await;
    if refused_since.is_some() {
        return unknown(device_count, polls_due_per_minute, 0.0);
    }
    if device_count == 0 || polls_due_per_minute <= 0.0 {
        return unknown(device_count, polls_due_per_minute, 0.0);
    }

    let pid_lower = probe.id.trim().to_ascii_lowercase();
    let polls_per_minute =
        device_polls_per_minute(cache, &pid_lower, behind_since_ms, now_ms).await;
    let Some(polls_per_minute) = polls_per_minute else {
        return unknown(device_count, polls_due_per_minute, 0.0);
    };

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
    if let Some(entries) = read_hash_all(cache, &diag_key).await {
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
/// and all refusal items while keeping `isEnabled`, `port`, `listenError`, `engineId`,
/// `closedPorts`, `refusals: []`.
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
    if let Some(ports) = obj.get("closedPorts").filter(|v| v.is_array()) {
        out.insert("closedPorts".to_string(), ports.clone());
    }
    out.insert("refusals".to_string(), Value::Array(Vec::new()));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_model_hooks::probe_disagreement::ProbeCheck;

    /// Keeps `fields` as the hash at `key`.
    async fn keep(cache: &LocalCacheBackend, key: &str, fields: Value) -> Result<(), CacheError> {
        let ttl = Duration::from_secs(60);
        for (field, value) in fields.as_object().into_iter().flatten() {
            let value = value.as_str().unwrap_or_default();
            cache.hash_set_with_expiry(key, field, value, ttl).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn probe_valkey_readers_and_capacity_verdicts_work_across_all_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mem = Arc::new(LocalCacheBackend::new(1024));
        let cache: Arc<dyn CacheBackend> = mem.clone();
        let now_ms = 1_766_000_000_000i64;
        let ttl = Duration::from_secs(60);

        // 1. Work status: None cache -> (false, None); empty -> (true, None); refusal -> (true, Some(iso))
        assert_eq!(read_probe_work_status(None, now_ms).await, (false, None));
        assert_eq!(
            read_probe_work_status(Some(&cache), now_ms).await,
            (true, None)
        );
        let fresh_view = json!({
            "at": now_ms - 5_000,
            "replica": "app-1",
            "lanes": {},
            "dispatchLagSeconds": 1,
            "monitorTestWaitSeconds": 1,
            "refusalEpisodes": [
                { "lane": "test-monitor", "since": now_ms - 10_000, "lastRefusingAt": now_ms - 1_000, "asked": 5, "refused": 2, "probes": 1, "isRefusingNow": true },
                { "lane": "work", "since": now_ms - 60_000, "lastRefusingAt": now_ms - 5_000, "asked": 10, "refused": 4, "probes": 2, "isRefusingNow": true }
            ]
        });
        let stale_view = json!({
            "at": now_ms - 120_000,
            "replica": "app-old",
            "lanes": {},
            "dispatchLagSeconds": 1,
            "monitorTestWaitSeconds": 1
        });
        let views =
            json!({ "r1": fresh_view.to_string(), "r2": stale_view.to_string(), "bad": "{" });
        keep(&mem, PROBE_SCHEDULING_METRICS_KEY, views).await?;
        let (known, refused_since) = read_probe_work_status(Some(&cache), now_ms).await;
        assert!(known);
        assert_eq!(
            refused_since.as_deref(),
            Some(iso_from_ms(now_ms - 60_000).as_str())
        );

        // 2. Key refusal: valid wrongKey, invalid reason, empty refusedAt
        let pid = "5e1f0000-0000-4000-8000-000000000001";
        mem.set(
            &format!("{PROBE_REFUSAL_PREFIX}{pid}"),
            json!({"refusedAt": "2026-12-18T10:00:00Z", "reason": "wrongKey", "clientAddress": "1.2.3.4", "sentVersion": "1.0"}).to_string(),
            ttl,
        )
        .await?;
        let refusal = read_probe_key_refusal(Some(&cache), &format!(" {} ", pid.to_uppercase()))
            .await
            .ok_or("refusal")?;
        assert_eq!(refusal["reason"], "wrongKey");
        mem.set(
            &format!("{PROBE_REFUSAL_PREFIX}bad"),
            json!({"refusedAt": "2026-12-18T10:00:00Z", "reason": "unknown"}).to_string(),
            ttl,
        )
        .await?;
        assert!(read_probe_key_refusal(Some(&cache), "bad").await.is_none());

        // 3. Recent problems: fresh vs stale, sorted by receivedAt DESC, hostname ASC
        keep(
            &mem,
            &format!("{PROBE_RECENT_PROBLEMS_PREFIX}{pid}"),
            json!({
                "i1": json!({"receivedAt": iso_from_ms(now_ms - 10_000), "hostname": "b-host"}).to_string(),
                "i2": json!({"receivedAt": iso_from_ms(now_ms - 10_000), "hostname": "a-host"}).to_string(),
                "i3": json!({"receivedAt": iso_from_ms(now_ms - 90_000_000), "hostname": "old"}).to_string(),
                "i4": "not-json"
            }),
        )
        .await?;
        let probs = read_probe_recent_problems(Some(&cache), pid, now_ms).await;
        assert_eq!(probs.len(), 2);
        assert_eq!(probs[0]["hostname"], "a-host");
        assert_eq!(probs[1]["hostname"], "b-host");

        // 4. Self-checks + disagreement (>80% failures across >=10 monitors)
        keep(
            &mem,
            &format!("{PROBE_REPLICA_DIAGNOSTICS_PREFIX}{pid}"),
            json!({
                "rep-1": json!({
                    "receivedAt": iso_from_ms(now_ms - 10_000),
                    "hostname": "probe-1",
                    "icmpCapable": false,
                    "icmpFallbackActive": true,
                    "icmpError": "EPERM",
                    "playwrightReady": false,
                    "devShmFreeBytes": 64000,
                    "clockSkewMs": 12,
                    "egress": { "ok": true },
                    "devicePollSlotsTotal": 20,
                    "devicePollSaturated": true
                }).to_string(),
                // Its internet check is turned off.
                "rep-2": json!({
                    "receivedAt": iso_from_ms(now_ms - 10_000),
                    "hostname": "probe-2",
                    "internetAccessCheckEnabled": false
                }).to_string(),
                "rep-stale": json!({"receivedAt": iso_from_ms(now_ms - 400_000), "hostname": "stale"}).to_string()
            }),
        )
        .await?;
        let at = DateTime::from_timestamp_millis(now_ms).ok_or("a time")?;
        for _ in 0..12 {
            let monitor = Uuid::new_v4();
            for (probe, is_online) in [(Uuid::new_v4(), true), (Uuid::parse_str(pid)?, false)] {
                let check = ProbeCheck {
                    probe,
                    monitor,
                    is_online,
                    at,
                };
                probe_disagreement::count_check(cache.as_ref(), check).await?;
            }
        }
        let checks = read_probe_self_checks(Some(&cache), pid, now_ms).await;
        let replicas = checks["replicas"].as_array().ok_or("replicas")?;
        assert_eq!(replicas.len(), 2);
        // Whether each checks its internet access: one that says nothing of it does.
        assert_eq!(
            replicas
                .iter()
                .map(|replica| replica["internetAccessCheckEnabled"].clone())
                .collect::<Vec<_>>(),
            [json!(true), json!(false)]
        );
        assert_eq!(replicas[0]["egress"], json!({ "ok": true }));
        assert_eq!(replicas[1].get("egress"), None);
        assert_eq!(
            checks["disagreement"],
            json!({ "checkCount": 12, "failedCheckCount": 12, "monitorCount": 12, "failedPercent": 100 })
        );

        // 5. Device poll capacity: Unknown (disconnected / not late / refusing), NeedsMore (saturated & unsaturated), CatchingUp
        let mut probe = ProbeRecord {
            id: pid.to_string(),
            project_id: Some("proj-1".to_string()),
            name: "Probe 1".to_string(),
            connection_status: "Disconnected".to_string(),
            last_alive_ms: Some(now_ms),
            device_polls_late_since_ms: Some(now_ms - 10 * 60_000),
            ..ProbeRecord::default()
        };
        assert_eq!(
            compute_probe_device_poll_capacity(Some(&cache), &probe, 50, 100.0, now_ms).await
                ["verdict"],
            "Unknown"
        );
        probe.connection_status = "Connected".to_string();
        // Currently scheduling view is refusing -> Unknown
        assert_eq!(
            compute_probe_device_poll_capacity(Some(&cache), &probe, 50, 100.0, now_ms).await
                ["verdict"],
            "Unknown"
        );
        // Clear refusal so capacity evaluates
        mem.delete(PROBE_SCHEDULING_METRICS_KEY).await?;
        let cur_min = now_ms / 60_000;
        // Two copies of the probe claim devices, for the last five minutes, and in this one.
        for off in 0..=5 {
            for claimed in [25, 15] {
                let at = now_ms - off * 60_000;
                count_claimed_device_polls(mem.as_ref(), &pid.to_uppercase(), claimed, at).await?;
            }
        }
        let last = format!("{PROBE_DEVICE_POLLS_CLAIMED_PREFIX}{pid}:{}", cur_min - 1);
        assert_eq!(mem.get(&last).await?.as_deref(), Some("40"));
        let needs =
            compute_probe_device_poll_capacity(Some(&cache), &probe, 50, 100.0, now_ms).await;
        assert_eq!(needs["verdict"], "NeedsMore");
        // The minutes before the first claim are not counted.
        assert_eq!(needs["pollsPerMinute"], 40.0);
        assert!(needs["suggestedCopies"].as_u64().unwrap_or(0) >= 1);
        assert!(needs["suggestedPollsAtOnceEach"].as_u64().is_some());

        // CatchingUp when rate >= due (40 >= 20)
        let catching =
            compute_probe_device_poll_capacity(Some(&cache), &probe, 50, 20.0, now_ms).await;
        assert_eq!(catching["verdict"], "CatchingUp");

        // Unsaturated NeedsMore (suggestedPollsAtOnceEach = Null)
        mem.delete(&format!("{PROBE_REPLICA_DIAGNOSTICS_PREFIX}{pid}"))
            .await?;
        let unsat =
            compute_probe_device_poll_capacity(Some(&cache), &probe, 50, 100.0, now_ms).await;
        assert_eq!(unsat["verdict"], "NeedsMore");
        assert!(unsat["suggestedPollsAtOnceEach"].is_null());

        // 6. sanitize_snmp_trap_receiver
        assert_eq!(sanitize_snmp_trap_receiver(None), Value::Null);
        let sanitized = sanitize_snmp_trap_receiver(Some(&json!({
            "isEnabled": true,
            "port": 162,
            "listenError": "bind failed",
            "engineId": "80001f88",
            "userCount": 4,
            "lastReceivedAt": "2026-12-18T10:00:00Z",
            "refusals": [{"ip": "1.2.3.4"}],
            "closedPorts": [{"receiver": "syslog", "port": 514}]
        })));
        assert_eq!(sanitized["isEnabled"], true);
        assert_eq!(sanitized["port"], 162);
        assert_eq!(sanitized["refusals"], json!([]));
        assert_eq!(sanitized["closedPorts"][0]["port"], 514);
        assert!(sanitized.get("userCount").is_none());
        Ok(())
    }
}
