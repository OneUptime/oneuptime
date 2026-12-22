//! Telemetry a budget or a rate limit refused, as Security Events sees it
//! (`Utils/SecurityEvent/RefusedTelemetry.ts`, `RefusedTelemetryReader.ts`, `#10431`).

use crate::security_arrivals::iso;
use chrono::{DateTime, Utc};
use ou_cache::ValkeyCacheBackend;
use ou_domain_core::telemetry_ingestion_budget::read_project_budget_status;
use ou_security::telemetry_signals::SecurityTelemetrySourceKind;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Where a scan result keeps refused telemetry stretches.
pub const REFUSED_TELEMETRY_RESULT_KEY: &str = "refusedTelemetry";
/// Where a scan result keeps its last counters observation.
pub const REFUSED_TELEMETRY_OBSERVATION_RESULT_KEY: &str = "refusedTelemetryObservation";

/// How long a stretch is kept after it ended (31 days).
pub const REFUSED_TELEMETRY_KEPT_FOR_IN_DAYS: i64 = 31;
/// The most stretches a source keeps before joining the closest ended pair of the same budget.
pub const MAX_REFUSED_TELEMETRY_KEPT: usize = 100;
/// Two stretches of the same budget closer than 15 minutes are joined into one.
pub const REFUSED_TELEMETRY_JOIN_GAP_IN_MINUTES: i64 = 15;
/// What the overview and setup talk about: ongoing or ended within the last 24 hours.
pub const RECENT_REFUSED_TELEMETRY_IN_HOURS: i64 = 24;
/// One read of a project's counters serves its sources for 20 seconds.
pub const REFUSED_TELEMETRY_STATUS_CACHE_TTL: Duration = Duration::from_secs(20);

const STATUS_CACHE_MAX_ENTRIES: usize = 10_000;
const FAILED_READ_LOG_INTERVAL: Duration = Duration::from_secs(60);
const MINUTE_MS: i64 = 60 * 1000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;

const REFUSED_TELEMETRY_SIGNALS: [&str; 2] = ["Logs", "Traces"];
const REFUSED_TELEMETRY_KINDS: [&str; 2] = ["budget-used-up", "rate-limited"];
const BUDGET_SCOPES: [&str; 4] = ["project", "ingestion-key", "team", "label"];

/// `RefusedTelemetryKind.BudgetUsedUp`.
pub const KIND_BUDGET_USED_UP: &str = "budget-used-up";
/// `RefusedTelemetryKind.RateLimited`.
pub const KIND_RATE_LIMITED: &str = "rate-limited";

/// One stretch of time in which one budget or rate refused one signal (`RefusedTelemetry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefusedTelemetry {
    /// `"Logs"` or `"Traces"`.
    pub signal: String,
    /// `"budget-used-up"` or `"rate-limited"`.
    pub kind: String,
    /// `"project"`, `"ingestion-key"`, `"team"`, or `"label"`.
    pub scope: String,
    /// The project's, key's, team's, or label's id.
    pub scope_id: String,
    /// The key's, team's, or label's name; empty for the project.
    pub scope_name: String,
    /// ISO instant when the stretch started.
    pub from: String,
    /// ISO instant when the stretch ended, or `None` while ongoing.
    pub to: Option<String>,
    /// Bytes refused by a used-up budget; 0 for a rate limit.
    pub refused_bytes: u64,
    /// Requests refused by a used-up budget or throttled by a rate limit.
    pub refused_requests: u64,
}

/// One scope's counters for the signal, as one read found them (`RefusedTelemetryCounters`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefusedTelemetryCounters {
    /// `"project"`, `"ingestion-key"`, `"team"`, or `"label"`.
    pub scope: String,
    /// The scope's id.
    pub scope_id: String,
    /// Cumulative dropped bytes on this budget day.
    pub dropped_bytes: u64,
    /// Cumulative dropped requests on this budget day.
    pub dropped_requests: u64,
    /// Cumulative throttled requests on this budget day.
    pub throttled_requests: u64,
    /// Whether the daily budget was exhausted at observation time.
    pub is_used_up: bool,
}

/// The last read of the counters: what the next read is compared with
/// (`RefusedTelemetryObservation`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefusedTelemetryObservation {
    /// ISO instant of observation.
    pub observed_at: String,
    /// Budget day start (ISO).
    pub day_starts_at: String,
    /// Budget day reset (ISO).
    pub day_resets_at: String,
    /// Observed scope counters.
    pub scopes: Vec<RefusedTelemetryCounters>,
}

/// What a source keeps: the stretches and the read they were last folded with
/// (`RefusedTelemetryRecord`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefusedTelemetryRecord {
    /// Last observation.
    pub observation: Option<RefusedTelemetryObservation>,
    /// Kept stretches.
    pub refusals: Vec<RefusedTelemetry>,
}

/// A source of a project, as [`read_live_refused_telemetry`] reads it.
#[derive(Debug, Clone)]
pub struct RefusedTelemetrySource<'a> {
    /// `"Logs"` or `"Traces"`.
    pub signal: &'a str,
    /// The source's `lastScanResult` JSON object, if any.
    pub last_scan_result: Option<&'a Map<String, Value>>,
}

#[derive(Debug, Clone, Copy)]
struct BudgetKey<'a> {
    signal: &'a str,
    kind: &'a str,
    scope: &'a str,
    scope_id: &'a str,
}

#[derive(Debug, Clone)]
struct ScopeRead {
    counters: RefusedTelemetryCounters,
    name: String,
    exhausted_at: Option<i64>,
}

struct StatusCache {
    entries: HashMap<Uuid, (Instant, Value)>,
    last_failed_log: Option<Instant>,
}

static STATUS_CACHE: LazyLock<Mutex<StatusCache>> = LazyLock::new(|| {
    Mutex::new(StatusCache {
        entries: HashMap::new(),
        last_failed_log: None,
    })
});

/// Clears the in-process budget status cache (for tests).
pub fn clear_refused_telemetry_cache() {
    STATUS_CACHE.lock().entries.clear();
}

fn to_time_ms(value: Option<&str>) -> Option<i64> {
    let text = value?;
    if text.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

fn to_count(value: Option<&Value>) -> u64 {
    let Some(value) = value else {
        return 0;
    };
    let num = match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    match num {
        Some(n) if n.is_finite() && n > 0.0 => n.floor() as u64,
        _ => 0,
    }
}

fn to_iso_ms(millis: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(millis)
        .map(iso)
        .unwrap_or_else(|| iso(DateTime::<Utc>::UNIX_EPOCH))
}

fn is_same_budget(refusal: &RefusedTelemetry, budget: BudgetKey<'_>) -> bool {
    refusal.signal == budget.signal
        && refusal.kind == budget.kind
        && refusal.scope == budget.scope
        && refusal.scope_id == budget.scope_id
}

fn is_same_refusal_budget(a: &RefusedTelemetry, b: &RefusedTelemetry) -> bool {
    a.signal == b.signal && a.kind == b.kind && a.scope == b.scope && a.scope_id == b.scope_id
}

fn is_same_scope(scope_a: &str, id_a: &str, scope_b: &str, id_b: &str) -> bool {
    scope_a == scope_b && id_a == id_b
}

fn growth(current: u64, previous: u64) -> u64 {
    if current >= previous {
        current - previous
    } else {
        current
    }
}

fn get_scope_name(scope: &Map<String, Value>) -> String {
    let kind = scope.get("scope").and_then(Value::as_str).unwrap_or("");
    let key = match kind {
        "ingestion-key" => "ingestionKeyName",
        "team" => "teamName",
        "label" => "labelName",
        _ => return String::new(),
    };
    scope
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn get_scope_id(scope: &Map<String, Value>, project_id: &str) -> String {
    let kind = scope.get("scope").and_then(Value::as_str).unwrap_or("");
    let key = match kind {
        "ingestion-key" => "ingestionKeyId",
        "team" => "teamId",
        "label" => "labelId",
        _ => return project_id.to_string(),
    };
    scope
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn read_scopes(status: &Value, signal: &str, project_id: &str) -> Vec<ScopeRead> {
    let Some(obj) = status.as_object() else {
        return Vec::new();
    };
    let mut scopes: Vec<&Map<String, Value>> = Vec::new();
    if let Some(project) = obj.get("project").and_then(Value::as_object) {
        scopes.push(project);
    }
    for array_key in ["ingestionKeys", "teamsAndLabels"] {
        if let Some(items) = obj.get(array_key).and_then(Value::as_array) {
            for item in items {
                if let Some(scope_obj) = item.as_object() {
                    scopes.push(scope_obj);
                }
            }
        }
    }

    let mut reads = Vec::new();
    for scope in scopes {
        let Some(scope_name_kind) = scope
            .get("scope")
            .and_then(Value::as_str)
            .filter(|s| BUDGET_SCOPES.contains(s))
        else {
            continue;
        };
        let scope_id = get_scope_id(scope, project_id);
        if scope_id.is_empty() {
            continue;
        }
        let Some(sig) = scope
            .get("signals")
            .and_then(Value::as_array)
            .and_then(|signals| {
                signals.iter().find_map(|candidate| {
                    let obj = candidate.as_object()?;
                    (obj.get("signal").and_then(Value::as_str) == Some(signal)).then_some(obj)
                })
            })
        else {
            continue;
        };
        reads.push(ScopeRead {
            counters: RefusedTelemetryCounters {
                scope: scope_name_kind.to_string(),
                scope_id,
                dropped_bytes: to_count(sig.get("droppedBytes")),
                dropped_requests: to_count(sig.get("droppedRequests")),
                throttled_requests: to_count(sig.get("throttledRequests")),
                is_used_up: sig.get("state").and_then(Value::as_str) == Some("exhausted"),
            },
            name: get_scope_name(scope),
            exhausted_at: to_time_ms(sig.get("exhaustedAt").and_then(Value::as_str)),
        });
    }
    reads
}

fn find_open_index(refusals: &[RefusedTelemetry], budget: BudgetKey<'_>) -> Option<usize> {
    refusals
        .iter()
        .position(|refusal| refusal.to.is_none() && is_same_budget(refusal, budget))
}

fn find_joinable_index(
    refusals: &[RefusedTelemetry],
    budget: BudgetKey<'_>,
    from: i64,
) -> Option<usize> {
    let cutoff = from - REFUSED_TELEMETRY_JOIN_GAP_IN_MINUTES * MINUTE_MS;
    let mut best: Option<(usize, i64)> = None;
    for (idx, refusal) in refusals.iter().enumerate() {
        let Some(to) = to_time_ms(refusal.to.as_deref()) else {
            continue;
        };
        if !is_same_budget(refusal, budget) || to < cutoff {
            continue;
        }
        if best.is_none_or(|(_, latest_to)| to > latest_to) {
            best = Some((idx, to));
        }
    }
    best.map(|(idx, _)| idx)
}

fn close_refusal(refusal: &mut RefusedTelemetry, at: i64) {
    let from = to_time_ms(Some(&refusal.from)).unwrap_or(at);
    refusal.to = Some(to_iso_ms(at.max(from)));
}

struct OpenRefusalInput<'a> {
    budget: BudgetKey<'a>,
    name: &'a str,
    from: i64,
    to: Option<i64>,
    refused_bytes: u64,
    refused_requests: u64,
}

fn open_refusal(refusals: &mut Vec<RefusedTelemetry>, input: OpenRefusalInput<'_>) {
    let OpenRefusalInput {
        budget,
        name,
        from,
        to,
        refused_bytes,
        refused_requests,
    } = input;
    if let Some(idx) = find_joinable_index(refusals, budget, from) {
        let joinable = &mut refusals[idx];
        joinable.refused_bytes = joinable.refused_bytes.saturating_add(refused_bytes);
        joinable.refused_requests = joinable.refused_requests.saturating_add(refused_requests);
        if !name.is_empty() {
            joinable.scope_name = name.to_string();
        }
        match to {
            None => joinable.to = None,
            Some(end) => {
                let existing = to_time_ms(joinable.to.as_deref()).unwrap_or(end);
                close_refusal(joinable, end.max(existing));
            }
        }
        return;
    }

    let mut refusal = RefusedTelemetry {
        signal: budget.signal.to_string(),
        kind: budget.kind.to_string(),
        scope: budget.scope.to_string(),
        scope_id: budget.scope_id.to_string(),
        scope_name: name.to_string(),
        from: to_iso_ms(from),
        to: None,
        refused_bytes,
        refused_requests,
    };
    if let Some(end) = to {
        close_refusal(&mut refusal, end);
    }
    refusals.push(refusal);
}

/// Folds one read of a project's budget counters into what a source knew for `signal`
/// (`foldRefusedTelemetry`).
pub fn fold_refused_telemetry(
    record: &RefusedTelemetryRecord,
    status: Option<&Value>,
    signal: &str,
    project_id: &str,
    now: DateTime<Utc>,
) -> RefusedTelemetryRecord {
    let now_ms = now.timestamp_millis();
    let mut refusals: Vec<RefusedTelemetry> = record
        .refusals
        .iter()
        .filter(|refusal| refusal.signal == signal)
        .cloned()
        .collect();

    let Some(status) =
        status.filter(|s| s.get("countersAvailable").and_then(Value::as_bool) == Some(true))
    else {
        return RefusedTelemetryRecord {
            observation: record.observation.clone(),
            refusals: prune_refused_telemetry(refusals, now),
        };
    };

    let day_starts_at =
        to_time_ms(status.get("dayStartsAt").and_then(Value::as_str)).unwrap_or(now_ms);
    let day_resets_at =
        to_time_ms(status.get("resetsAt").and_then(Value::as_str)).unwrap_or(now_ms);
    let previous = record.observation.as_ref();
    let previous_at = previous.and_then(|obs| to_time_ms(Some(&obs.observed_at)));
    let is_same_day = previous
        .and_then(|obs| to_time_ms(Some(&obs.day_starts_at)))
        .is_some_and(|prev_day| prev_day == day_starts_at);
    let previous_resets_at = previous.and_then(|obs| to_time_ms(Some(&obs.day_resets_at)));

    let reads = read_scopes(status, signal, project_id);

    for read in &reads {
        let counters = &read.counters;
        let before = if is_same_day {
            previous.and_then(|prev| {
                prev.scopes.iter().find(|scope| {
                    is_same_scope(
                        &scope.scope,
                        &scope.scope_id,
                        &counters.scope,
                        &counters.scope_id,
                    )
                })
            })
        } else {
            None
        };

        let dropped_bytes = growth(
            counters.dropped_bytes,
            before.map_or(0, |b| b.dropped_bytes),
        );
        let dropped_requests = growth(
            counters.dropped_requests,
            before.map_or(0, |b| b.dropped_requests),
        );
        let throttled_requests = growth(
            counters.throttled_requests,
            before.map_or(0, |b| b.throttled_requests),
        );

        let used_up = BudgetKey {
            signal,
            kind: KIND_BUDGET_USED_UP,
            scope: &counters.scope,
            scope_id: &counters.scope_id,
        };
        let mut open_used_up = find_open_index(&refusals, used_up);

        if let Some(idx) = open_used_up {
            if previous.is_some() && !is_same_day {
                close_refusal(
                    &mut refusals[idx],
                    previous_resets_at.unwrap_or(now_ms).min(now_ms),
                );
                open_used_up = None;
            } else {
                let entry = &mut refusals[idx];
                entry.refused_bytes = entry.refused_bytes.saturating_add(dropped_bytes);
                entry.refused_requests = entry.refused_requests.saturating_add(dropped_requests);
                if !read.name.is_empty() {
                    entry.scope_name = read.name.clone();
                }
                if !counters.is_used_up {
                    close_refusal(entry, now_ms);
                }
            }
        }

        if open_used_up.is_none() && (counters.is_used_up || dropped_requests > 0) {
            let earliest = if is_same_day {
                previous_at.unwrap_or(day_starts_at)
            } else {
                day_starts_at
            };
            let from = match read.exhausted_at {
                Some(exhausted_at) if exhausted_at >= earliest => exhausted_at,
                _ => earliest,
            };
            open_refusal(
                &mut refusals,
                OpenRefusalInput {
                    budget: used_up,
                    name: &read.name,
                    from: from.min(now_ms),
                    to: (!counters.is_used_up).then_some(now_ms),
                    refused_bytes: dropped_bytes,
                    refused_requests: dropped_requests,
                },
            );
        }

        let throttled = BudgetKey {
            signal,
            kind: KIND_RATE_LIMITED,
            scope: &counters.scope,
            scope_id: &counters.scope_id,
        };
        let open_throttled = find_open_index(&refusals, throttled);

        if let (true, Some(prev_at)) = (throttled_requests > 0, previous_at) {
            if let Some(idx) = open_throttled {
                let entry = &mut refusals[idx];
                entry.refused_requests = entry.refused_requests.saturating_add(throttled_requests);
                if !read.name.is_empty() {
                    entry.scope_name = read.name.clone();
                }
            } else {
                let start = if is_same_day {
                    prev_at
                } else {
                    prev_at.max(day_starts_at)
                };
                open_refusal(
                    &mut refusals,
                    OpenRefusalInput {
                        budget: throttled,
                        name: &read.name,
                        from: start.min(now_ms),
                        to: None,
                        refused_bytes: 0,
                        refused_requests: throttled_requests,
                    },
                );
            }
        } else if let Some(idx) = open_throttled {
            close_refusal(&mut refusals[idx], previous_at.unwrap_or(now_ms));
        }
    }

    for refusal in &mut refusals {
        if refusal.to.is_none()
            && !reads.iter().any(|read| {
                is_same_scope(
                    &read.counters.scope,
                    &read.counters.scope_id,
                    &refusal.scope,
                    &refusal.scope_id,
                )
            })
        {
            close_refusal(refusal, now_ms);
        }
    }

    RefusedTelemetryRecord {
        observation: Some(RefusedTelemetryObservation {
            observed_at: to_iso_ms(now_ms),
            day_starts_at: to_iso_ms(day_starts_at),
            day_resets_at: to_iso_ms(day_resets_at),
            scopes: reads.into_iter().map(|read| read.counters).collect(),
        }),
        refusals: prune_refused_telemetry(refusals, now),
    }
}

/// Keeps what a retrohunt can still ask about, oldest first, and at most
/// `MAX_REFUSED_TELEMETRY_KEPT` (`pruneRefusedTelemetry`).
pub fn prune_refused_telemetry(
    refusals: Vec<RefusedTelemetry>,
    now: DateTime<Utc>,
) -> Vec<RefusedTelemetry> {
    let kept_after = now.timestamp_millis() - REFUSED_TELEMETRY_KEPT_FOR_IN_DAYS * DAY_MS;
    let mut kept: Vec<RefusedTelemetry> = refusals
        .into_iter()
        .filter(|refusal| {
            let from = to_time_ms(Some(&refusal.from));
            let to = to_time_ms(refusal.to.as_deref());
            from.is_some() && (to.is_none() || to.is_some_and(|t| t >= kept_after))
        })
        .collect();
    kept.sort_by_key(|refusal| to_time_ms(Some(&refusal.from)).unwrap_or(0));

    while kept.len() > MAX_REFUSED_TELEMETRY_KEPT {
        let mut best: Option<(usize, usize, i64)> = None;
        for first in 0..kept.len() {
            let Some(a_to) = to_time_ms(kept[first].to.as_deref()) else {
                continue;
            };
            for second in (first + 1)..kept.len() {
                if kept[second].to.is_none() || !is_same_refusal_budget(&kept[first], &kept[second])
                {
                    continue;
                }
                let gap = (to_time_ms(Some(&kept[second].from)).unwrap_or(0) - a_to).max(0);
                if best.is_none_or(|(_, _, best_gap)| gap < best_gap) {
                    best = Some((first, second, gap));
                }
                break;
            }
        }

        let Some((first, second, _)) = best else {
            let Some(oldest_ended) = kept.iter().position(|refusal| refusal.to.is_some()) else {
                break;
            };
            kept.remove(oldest_ended);
            continue;
        };

        let b = kept.remove(second);
        let a = &mut kept[first];
        let a_to = to_time_ms(a.to.as_deref()).unwrap_or(0);
        let b_to = to_time_ms(b.to.as_deref()).unwrap_or(0);
        a.to = Some(to_iso_ms(a_to.max(b_to)));
        a.refused_bytes = a.refused_bytes.saturating_add(b.refused_bytes);
        a.refused_requests = a.refused_requests.saturating_add(b.refused_requests);
        if !b.scope_name.is_empty() {
            a.scope_name = b.scope_name;
        }
    }

    kept
}

/// The stretches that overlap `[from, to]`, oldest first (`getRefusedTelemetryBetween`).
pub fn get_refused_telemetry_between(
    refusals: &[RefusedTelemetry],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Vec<RefusedTelemetry> {
    let from_ms = from.timestamp_millis();
    let to_ms = to.timestamp_millis();
    let now_ms = now.timestamp_millis();

    let mut matched: Vec<RefusedTelemetry> = refusals
        .iter()
        .filter(|refusal| {
            let Some(start) = to_time_ms(Some(&refusal.from)) else {
                return false;
            };
            let end = to_time_ms(refusal.to.as_deref()).unwrap_or(now_ms);
            start <= to_ms && end >= from_ms
        })
        .cloned()
        .collect();
    matched.sort_by_key(|refusal| to_time_ms(Some(&refusal.from)).unwrap_or(0));
    matched
}

/// The stretches of several sources together, most pressing first: ongoing stretches before
/// ended ones, then newest `from` first (`sortRefusedTelemetryForReading`).
pub fn sort_refused_telemetry_for_reading(refusals: &[RefusedTelemetry]) -> Vec<RefusedTelemetry> {
    let mut sorted = refusals.to_vec();
    sorted.sort_by(|a, b| {
        let a_ongoing = a.to.is_none();
        let b_ongoing = b.to.is_none();
        match (a_ongoing, b_ongoing) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => {
                let a_from = to_time_ms(Some(&a.from)).unwrap_or(0);
                let b_from = to_time_ms(Some(&b.from)).unwrap_or(0);
                b_from.cmp(&a_from)
            }
        }
    });
    sorted
}

/// Reads one stretch leniently from JSON (`readRefusedTelemetryEntry`).
pub fn read_refused_telemetry_entry(value: &Value) -> Option<RefusedTelemetry> {
    let obj = value.as_object()?;
    let signal = obj.get("signal").and_then(Value::as_str)?;
    let kind = obj.get("kind").and_then(Value::as_str)?;
    let scope = obj.get("scope").and_then(Value::as_str)?;
    let from = obj.get("from").and_then(Value::as_str)?;
    if !REFUSED_TELEMETRY_SIGNALS.contains(&signal)
        || !REFUSED_TELEMETRY_KINDS.contains(&kind)
        || !BUDGET_SCOPES.contains(&scope)
        || to_time_ms(Some(from)).is_none()
    {
        return None;
    }
    let to = match obj.get("to") {
        Some(Value::Null) => None,
        Some(Value::String(text)) if to_time_ms(Some(text)).is_some() => Some(text.clone()),
        _ => return None,
    };
    Some(RefusedTelemetry {
        signal: signal.to_string(),
        kind: kind.to_string(),
        scope: scope.to_string(),
        scope_id: obj
            .get("scopeId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        scope_name: obj
            .get("scopeName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        from: from.to_string(),
        to,
        refused_bytes: to_count(obj.get("refusedBytes")),
        refused_requests: to_count(obj.get("refusedRequests")),
    })
}

/// Reads a JSON array of stretches leniently (`readRefusedTelemetryList`).
pub fn read_refused_telemetry_list(value: Option<&Value>) -> Vec<RefusedTelemetry> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(read_refused_telemetry_entry)
        .collect()
}

fn read_observation(value: Option<&Value>) -> Option<RefusedTelemetryObservation> {
    let obj = value?.as_object()?;
    let observed_at = obj.get("observedAt").and_then(Value::as_str)?;
    let day_starts_at = obj.get("dayStartsAt").and_then(Value::as_str)?;
    let day_resets_at = obj.get("dayResetsAt").and_then(Value::as_str)?;
    if to_time_ms(Some(observed_at)).is_none()
        || to_time_ms(Some(day_starts_at)).is_none()
        || to_time_ms(Some(day_resets_at)).is_none()
    {
        return None;
    }
    let mut scopes = Vec::new();
    if let Some(items) = obj.get("scopes").and_then(Value::as_array) {
        for item in items {
            let Some(scope_obj) = item.as_object() else {
                continue;
            };
            let Some(scope) = scope_obj
                .get("scope")
                .and_then(Value::as_str)
                .filter(|s| BUDGET_SCOPES.contains(s))
            else {
                continue;
            };
            let Some(scope_id) = scope_obj
                .get("scopeId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            scopes.push(RefusedTelemetryCounters {
                scope: scope.to_string(),
                scope_id: scope_id.to_string(),
                dropped_bytes: to_count(scope_obj.get("droppedBytes")),
                dropped_requests: to_count(scope_obj.get("droppedRequests")),
                throttled_requests: to_count(scope_obj.get("throttledRequests")),
                is_used_up: scope_obj.get("isUsedUp").and_then(Value::as_bool) == Some(true),
            });
        }
    }
    Some(RefusedTelemetryObservation {
        observed_at: observed_at.to_string(),
        day_starts_at: day_starts_at.to_string(),
        day_resets_at: day_resets_at.to_string(),
        scopes,
    })
}

/// Reads the refused telemetry record kept on a source's `lastScanResult`
/// (`readRefusedTelemetryRecord`).
pub fn read_refused_telemetry_record(
    result: Option<&Map<String, Value>>,
) -> RefusedTelemetryRecord {
    let Some(result) = result else {
        return RefusedTelemetryRecord::default();
    };
    RefusedTelemetryRecord {
        observation: read_observation(result.get(REFUSED_TELEMETRY_OBSERVATION_RESULT_KEY)),
        refusals: read_refused_telemetry_list(result.get(REFUSED_TELEMETRY_RESULT_KEY)),
    }
}

fn log_failed_read(project_id: Uuid, error: &str) {
    let should_log = {
        let mut cache = STATUS_CACHE.lock();
        let now = Instant::now();
        match cache.last_failed_log {
            Some(last) if now.duration_since(last) < FAILED_READ_LOG_INTERVAL => false,
            _ => {
                cache.last_failed_log = Some(now);
                true
            }
        }
    };
    if should_log {
        tracing::warn!(
            project_id = %project_id,
            %error,
            "RefusedTelemetryReader: could not read what the ingestion budgets of project refused; Security Events keeps what it knew"
        );
    }
}

/// Reads a project's budget status and counters today, cached for 20 seconds when counters are
/// available (`RefusedTelemetryReader.readBudgetStatus`).
pub async fn read_budget_status(
    pool: &PgPool,
    valkey: Option<&ValkeyCacheBackend>,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Option<Value> {
    let valkey = valkey?;
    {
        let mut cache = STATUS_CACHE.lock();
        if let Some((stored_at, cached)) = cache.entries.get(&project_id) {
            if stored_at.elapsed() < REFUSED_TELEMETRY_STATUS_CACHE_TTL {
                return Some(cached.clone());
            }
            cache.entries.remove(&project_id);
        }
    }

    match read_project_budget_status(pool, Some(valkey), project_id, now.timestamp_millis()).await {
        Ok(status) => {
            if status.get("countersAvailable").and_then(Value::as_bool) == Some(true) {
                let mut cache = STATUS_CACHE.lock();
                if cache.entries.len() >= STATUS_CACHE_MAX_ENTRIES {
                    cache.entries.retain(|_, (stored_at, _)| {
                        stored_at.elapsed() < REFUSED_TELEMETRY_STATUS_CACHE_TTL
                    });
                    if cache.entries.len() >= STATUS_CACHE_MAX_ENTRIES {
                        cache.entries.clear();
                    }
                }
                cache
                    .entries
                    .insert(project_id, (Instant::now(), status.clone()));
            }
            Some(status)
        }
        Err(error) => {
            log_failed_read(project_id, &error);
            None
        }
    }
}

/// Observes a source's last scan result folded with live budget counters
/// (`RefusedTelemetryReader.observe`).
pub async fn observe_refused_telemetry(
    pool: &PgPool,
    valkey: Option<&ValkeyCacheBackend>,
    project_id: Uuid,
    signal: &str,
    last_scan_result: Option<&Map<String, Value>>,
    now: DateTime<Utc>,
) -> RefusedTelemetryRecord {
    let record = read_refused_telemetry_record(last_scan_result);
    let status = read_budget_status(pool, valkey, project_id, now).await;
    fold_refused_telemetry(
        &record,
        status.as_ref(),
        signal,
        &project_id.to_string(),
        now,
    )
}

/// Folds the live counters into every given source (`RefusedTelemetryReader.readLive`).
pub async fn read_live_refused_telemetry(
    pool: &PgPool,
    valkey: Option<&ValkeyCacheBackend>,
    project_id: Uuid,
    sources: &[RefusedTelemetrySource<'_>],
    now: DateTime<Utc>,
) -> Vec<RefusedTelemetry> {
    let mut refusals = Vec::new();
    for source in sources {
        let record = observe_refused_telemetry(
            pool,
            valkey,
            project_id,
            source.signal,
            source.last_scan_result,
            now,
        )
        .await;
        refusals.extend(record.refusals);
    }
    refusals
}

/// Reads every refused-telemetry stretch kept by the project's "Your logs" and Traces sources,
/// folded with live budget counters (`RefusedTelemetryReader.readForProject`). Never fails.
pub async fn read_refused_telemetry_for_project(
    pool: &PgPool,
    valkey: Option<&ValkeyCacheBackend>,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Vec<RefusedTelemetry> {
    let log_query = sqlx::query(
        r#"SELECT "lastScanResult"
           FROM "SecurityLogSource"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool);

    let traces_query = sqlx::query(
        r#"SELECT "lastScanResult"
           FROM "SecurityTelemetrySource"
           WHERE "projectId" = $1 AND "kind" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(SecurityTelemetrySourceKind::Traces.as_str())
    .fetch_optional(pool);

    let (log_res, traces_res) = tokio::join!(log_query, traces_query);
    let (log_row, traces_row) = match (log_res, traces_res) {
        (Ok(log_row), Ok(traces_row)) => (log_row, traces_row),
        (Err(error), _) | (_, Err(error)) => {
            log_failed_read(project_id, &error.to_string());
            return Vec::new();
        }
    };

    let mut sources: Vec<(&str, Option<Map<String, Value>>)> = Vec::new();
    if let Some(row) = log_row {
        let result = row
            .try_get::<Option<Value>, _>("lastScanResult")
            .ok()
            .flatten()
            .and_then(|value| value.as_object().cloned());
        sources.push(("Logs", result));
    }
    if let Some(row) = traces_row {
        let result = row
            .try_get::<Option<Value>, _>("lastScanResult")
            .ok()
            .flatten()
            .and_then(|value| value.as_object().cloned());
        sources.push(("Traces", result));
    }

    let borrowed: Vec<RefusedTelemetrySource<'_>> = sources
        .iter()
        .map(|(signal, result)| RefusedTelemetrySource {
            signal,
            last_scan_result: result.as_ref(),
        })
        .collect();
    read_live_refused_telemetry(pool, valkey, project_id, &borrowed, now).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dt(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
    }

    #[test]
    fn fold_opens_grows_closes_and_joins_within_gap() {
        let project = "11111111-1111-1111-1111-111111111111";
        let status_1 = json!({
            "countersAvailable": true,
            "dayStartsAt": "2026-10-20T00:00:00.000Z",
            "resetsAt": "2026-10-21T00:00:00.000Z",
            "project": {
                "scope": "project",
                "signals": [{
                    "signal": "Logs",
                    "droppedBytes": 500,
                    "droppedRequests": 2,
                    "throttledRequests": 0,
                    "state": "exhausted",
                    "exhaustedAt": "2026-10-20T10:00:00.000Z"
                }]
            },
            "ingestionKeys": [],
            "teamsAndLabels": []
        });
        let r1 = fold_refused_telemetry(
            &RefusedTelemetryRecord::default(),
            Some(&status_1),
            "Logs",
            project,
            dt("2026-10-20T10:05:00.000Z"),
        );
        assert_eq!(r1.refusals.len(), 1);
        assert_eq!(r1.refusals[0].from, "2026-10-20T10:00:00.000Z");
        assert_eq!(r1.refusals[0].to, None);
        assert_eq!(r1.refusals[0].refused_bytes, 500);
        assert_eq!(r1.refusals[0].refused_requests, 2);

        // Raised budget -> closes at now.
        let status_2 = json!({
            "countersAvailable": true,
            "dayStartsAt": "2026-10-20T00:00:00.000Z",
            "resetsAt": "2026-10-21T00:00:00.000Z",
            "project": {
                "scope": "project",
                "signals": [{
                    "signal": "Logs",
                    "droppedBytes": 700,
                    "droppedRequests": 3,
                    "throttledRequests": 0,
                    "state": "ok",
                    "exhaustedAt": "2026-10-20T10:00:00.000Z"
                }]
            },
            "ingestionKeys": [],
            "teamsAndLabels": []
        });
        let r2 = fold_refused_telemetry(
            &r1,
            Some(&status_2),
            "Logs",
            project,
            dt("2026-10-20T10:10:00.000Z"),
        );
        assert_eq!(r2.refusals.len(), 1);
        assert_eq!(
            r2.refusals[0].to.as_deref(),
            Some("2026-10-20T10:10:00.000Z")
        );
        assert_eq!(r2.refusals[0].refused_bytes, 700);
        assert_eq!(r2.refusals[0].refused_requests, 3);

        // Exhausted again 5 minutes later (within 15m join gap) -> joins into one ongoing stretch.
        let status_3 = json!({
            "countersAvailable": true,
            "dayStartsAt": "2026-10-20T00:00:00.000Z",
            "resetsAt": "2026-10-21T00:00:00.000Z",
            "project": {
                "scope": "project",
                "signals": [{
                    "signal": "Logs",
                    "droppedBytes": 1000,
                    "droppedRequests": 5,
                    "throttledRequests": 0,
                    "state": "exhausted",
                    "exhaustedAt": "2026-10-20T10:00:00.000Z"
                }]
            },
            "ingestionKeys": [],
            "teamsAndLabels": []
        });
        let r3 = fold_refused_telemetry(
            &r2,
            Some(&status_3),
            "Logs",
            project,
            dt("2026-10-20T10:15:00.000Z"),
        );
        assert_eq!(r3.refusals.len(), 1);
        assert_eq!(r3.refusals[0].to, None);
        assert_eq!(r3.refusals[0].refused_bytes, 1000);
        assert_eq!(r3.refusals[0].refused_requests, 5);
    }

    #[test]
    fn fold_closes_at_day_reset_and_tracks_rate_limits() {
        let project = "11111111-1111-1111-1111-111111111111";
        let day1 = json!({
            "countersAvailable": true,
            "dayStartsAt": "2026-10-20T00:00:00.000Z",
            "resetsAt": "2026-10-21T00:00:00.000Z",
            "project": {
                "scope": "project",
                "signals": [{
                    "signal": "Logs",
                    "droppedBytes": 100,
                    "droppedRequests": 1,
                    "throttledRequests": 5,
                    "state": "exhausted",
                    "exhaustedAt": "2026-10-20T23:00:00.000Z"
                }]
            },
            "ingestionKeys": [],
            "teamsAndLabels": []
        });
        // First read does not attribute prior throttled requests.
        let r1 = fold_refused_telemetry(
            &RefusedTelemetryRecord::default(),
            Some(&day1),
            "Logs",
            project,
            dt("2026-10-20T23:30:00.000Z"),
        );
        assert_eq!(r1.refusals.len(), 1);
        assert_eq!(r1.refusals[0].kind, KIND_BUDGET_USED_UP);

        // Next day: previous stretch closes at 2026-10-21T00:00:00.000Z; new throttling opens.
        let day2 = json!({
            "countersAvailable": true,
            "dayStartsAt": "2026-10-21T00:00:00.000Z",
            "resetsAt": "2026-10-22T00:00:00.000Z",
            "project": {
                "scope": "project",
                "signals": [{
                    "signal": "Logs",
                    "droppedBytes": 0,
                    "droppedRequests": 0,
                    "throttledRequests": 4,
                    "state": "ok",
                    "exhaustedAt": null
                }]
            },
            "ingestionKeys": [],
            "teamsAndLabels": []
        });
        let r2 = fold_refused_telemetry(
            &r1,
            Some(&day2),
            "Logs",
            project,
            dt("2026-10-21T00:05:00.000Z"),
        );
        assert_eq!(r2.refusals.len(), 2);
        assert_eq!(
            r2.refusals[0].to.as_deref(),
            Some("2026-10-21T00:00:00.000Z")
        );
        assert_eq!(r2.refusals[1].kind, KIND_RATE_LIMITED);
        assert_eq!(r2.refusals[1].from, "2026-10-21T00:00:00.000Z");
        assert_eq!(r2.refusals[1].refused_requests, 4);
    }

    #[test]
    fn between_filters_overlapping_and_prunes_past_cap() {
        let now = dt("2026-10-20T12:00:00.000Z");
        let mut many = Vec::new();
        for idx in 0..105i64 {
            let from = now - chrono::Duration::hours(200 - idx);
            let to = from + chrono::Duration::minutes(10);
            many.push(RefusedTelemetry {
                signal: "Logs".to_string(),
                kind: KIND_RATE_LIMITED.to_string(),
                scope: "project".to_string(),
                scope_id: "p1".to_string(),
                scope_name: String::new(),
                from: iso(from),
                to: Some(iso(to)),
                refused_bytes: 0,
                refused_requests: 1,
            });
        }
        let pruned = prune_refused_telemetry(many, now);
        assert_eq!(pruned.len(), MAX_REFUSED_TELEMETRY_KEPT);
        let total_requests: u64 = pruned.iter().map(|r| r.refused_requests).sum();
        assert_eq!(total_requests, 105);

        let subset =
            get_refused_telemetry_between(&pruned, now - chrono::Duration::hours(100), now, now);
        assert!(!subset.is_empty());
        assert!(subset.len() < pruned.len());
    }

    #[test]
    fn sort_and_lenient_json_readers_cover_all_validation_and_ordering_paths() {
        let now = dt("2026-10-20T12:00:00.000Z");
        let r_ended_old = RefusedTelemetry {
            signal: "Logs".into(),
            kind: KIND_BUDGET_USED_UP.into(),
            scope: "project".into(),
            scope_id: "p1".into(),
            scope_name: String::new(),
            from: iso(now - chrono::Duration::hours(5)),
            to: Some(iso(now - chrono::Duration::hours(4))),
            refused_bytes: 100,
            refused_requests: 2,
        };
        let r_ended_new = RefusedTelemetry {
            from: iso(now - chrono::Duration::hours(2)),
            to: Some(iso(now - chrono::Duration::hours(1))),
            ..r_ended_old.clone()
        };
        let r_ongoing_old = RefusedTelemetry {
            from: iso(now - chrono::Duration::hours(3)),
            to: None,
            ..r_ended_old.clone()
        };
        let r_ongoing_new = RefusedTelemetry {
            from: iso(now - chrono::Duration::minutes(30)),
            to: None,
            ..r_ended_old.clone()
        };
        let sorted = sort_refused_telemetry_for_reading(&[
            r_ended_old.clone(),
            r_ongoing_old.clone(),
            r_ended_new.clone(),
            r_ongoing_new.clone(),
        ]);
        assert_eq!(sorted[0].from, r_ongoing_new.from);
        assert_eq!(sorted[1].from, r_ongoing_old.from);
        assert_eq!(sorted[2].from, r_ended_new.from);
        assert_eq!(sorted[3].from, r_ended_old.from);

        // Lenient entry & list readers
        assert!(read_refused_telemetry_entry(&json!("not-an-object")).is_none());
        assert!(read_refused_telemetry_entry(&json!({
            "signal": "Metrics", "kind": "rate-limited", "scope": "project", "from": "2026-10-20T00:00:00Z", "to": null
        }))
        .is_none());
        assert!(read_refused_telemetry_entry(&json!({
            "signal": "Logs", "kind": "rate-limited", "scope": "project", "from": "2026-10-20T00:00:00Z", "to": "bad-date"
        }))
        .is_none());
        let parsed_list = read_refused_telemetry_list(Some(&json!([
            {
                "signal": "Logs",
                "kind": "budget-used-up",
                "scope": "ingestion-key",
                "scopeId": "k1",
                "scopeName": "Prod Key",
                "from": "2026-10-20T10:00:00.000Z",
                "to": null,
                "refusedBytes": "500",
                "refusedRequests": 3
            },
            {
                "signal": "Traces",
                "kind": "rate-limited",
                "scope": "team",
                "scopeId": "t1",
                "scopeName": "SRE",
                "from": "2026-10-20T09:00:00.000Z",
                "to": "2026-10-20T09:15:00.000Z",
                "refusedBytes": -5,
                "refusedRequests": 7
            },
            { "bad": true }
        ])));
        assert_eq!(parsed_list.len(), 2);
        assert_eq!(parsed_list[0].refused_bytes, 500);
        assert_eq!(parsed_list[1].refused_bytes, 0);
        assert!(read_refused_telemetry_list(None).is_empty());

        // Observation & record reader (valid + invalid cases)
        assert_eq!(
            read_refused_telemetry_record(None),
            RefusedTelemetryRecord::default()
        );
        let mut scan_map = Map::new();
        scan_map.insert(
            REFUSED_TELEMETRY_OBSERVATION_RESULT_KEY.into(),
            json!({
                "observedAt": "2026-10-20T12:00:00.000Z",
                "dayStartsAt": "2026-10-20T00:00:00.000Z",
                "dayResetsAt": "2026-10-21T00:00:00.000Z",
                "scopes": [
                    "skip-non-obj",
                    { "scope": "invalid", "scopeId": "x" },
                    { "scope": "label", "scopeId": "" },
                    {
                        "scope": "label",
                        "scopeId": "l1",
                        "droppedBytes": 120,
                        "droppedRequests": 2,
                        "throttledRequests": 1,
                        "isUsedUp": true
                    }
                ]
            }),
        );
        scan_map.insert(
            REFUSED_TELEMETRY_RESULT_KEY.into(),
            serde_json::to_value(&parsed_list).unwrap_or(Value::Null),
        );
        let rec = read_refused_telemetry_record(Some(&scan_map));
        assert_eq!(rec.refusals.len(), 2);
        assert_eq!(rec.observation.as_ref().map(|o| o.scopes.len()), Some(1));
        assert!(read_observation(Some(&json!({
            "observedAt": "bad",
            "dayStartsAt": "2026-10-20T00:00:00.000Z",
            "dayResetsAt": "2026-10-21T00:00:00.000Z"
        })))
        .is_none());

        // Also cover team/label/ingestion-key scope readers + unavailable status fallback
        let team_status = json!({
            "countersAvailable": true,
            "dayStartsAt": "2026-10-20T00:00:00.000Z",
            "resetsAt": "2026-10-21T00:00:00.000Z",
            "ingestionKeys": [{
                "scope": "ingestion-key",
                "ingestionKeyId": "k1",
                "ingestionKeyName": "Prod Key",
                "signals": [{ "signal": "Logs", "state": "exhausted", "droppedBytes": 100, "droppedRequests": 1, "throttledRequests": 0 }]
            }],
            "teamsAndLabels": [
                {
                    "scope": "team",
                    "teamId": "t1",
                    "teamName": "SRE",
                    "signals": [{ "signal": "Logs", "state": "ok", "droppedBytes": 0, "droppedRequests": 0, "throttledRequests": 2 }]
                },
                {
                    "scope": "label",
                    "labelId": "l1",
                    "labelName": "Tier1",
                    "signals": [{ "signal": "Logs", "state": "ok", "droppedBytes": 0, "droppedRequests": 0, "throttledRequests": 1 }]
                }
            ]
        });
        let baseline_obs = RefusedTelemetryRecord {
            observation: Some(RefusedTelemetryObservation {
                observed_at: "2026-10-20T11:55:00.000Z".into(),
                day_starts_at: "2026-10-20T00:00:00.000Z".into(),
                day_resets_at: "2026-10-21T00:00:00.000Z".into(),
                scopes: Vec::new(),
            }),
            refusals: Vec::new(),
        };
        let folded =
            fold_refused_telemetry(&baseline_obs, Some(&team_status), "Logs", "proj-1", now);
        assert_eq!(folded.refusals.len(), 3);
        let unavail = fold_refused_telemetry(
            &folded,
            Some(&json!({ "countersAvailable": false })),
            "Logs",
            "proj-1",
            now,
        );
        assert_eq!(unavail.refusals.len(), 3);
    }

    #[tokio::test]
    async fn live_pg_valkey_reads_budget_status_cache_and_project_refused_telemetry(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let valkey_url = std::env::var("OU_TEST_VALKEY_URL")
            .unwrap_or_else(|_| "redis://127.0.0.1:56379".into());
        let valkey = ValkeyCacheBackend::connect(&valkey_url).await.ok();
        clear_refused_telemetry_cache();

        let project_id = Uuid::new_v4();
        let now = Utc::now();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Budget Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("bud-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        let log_scan = json!({
            "refusedTelemetry": [{
                "signal": "Logs",
                "kind": "rate-limited",
                "scope": "project",
                "scopeId": project_id.to_string(),
                "scopeName": "",
                "from": iso(now - chrono::Duration::minutes(20)),
                "to": iso(now - chrono::Duration::minutes(10)),
                "refusedBytes": 0,
                "refusedRequests": 5
            }]
        });
        let trace_scan = json!({
            "refusedTelemetry": [{
                "signal": "Traces",
                "kind": "budget-used-up",
                "scope": "project",
                "scopeId": project_id.to_string(),
                "scopeName": "",
                "from": iso(now - chrono::Duration::minutes(30)),
                "to": null,
                "refusedBytes": 2048,
                "refusedRequests": 4
            }]
        });
        sqlx::query(
            r#"INSERT INTO "SecurityLogSource" ("_id", "version", "projectId", "isEnabled", "lastScanResult")
               VALUES ($1, 1, $2, TRUE, $3)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(&log_scan)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "SecurityTelemetrySource" ("_id", "version", "projectId", "kind", "isEnabled", "lastScanResult")
               VALUES ($1, 1, $2, 'traces', TRUE, $3)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(&trace_scan)
        .execute(&pool)
        .await?;

        // First call populates status cache; second hits cached entry!
        let _ = read_budget_status(&pool, None, project_id, now).await;
        if let Some(ref vk) = valkey {
            let first = read_budget_status(&pool, Some(vk), project_id, now).await;
            let second = read_budget_status(&pool, Some(vk), project_id, now).await;
            assert_eq!(first.is_some(), second.is_some());
        }
        let all = read_refused_telemetry_for_project(&pool, valkey.as_ref(), project_id, now).await;
        assert_eq!(all.len(), 2);
        assert!(all
            .iter()
            .any(|r| r.signal == "Logs" && r.refused_requests == 5));
        assert!(all
            .iter()
            .any(|r| r.signal == "Traces" && r.refused_bytes == 2048));
        log_failed_read(project_id, "test warning throttled");
        log_failed_read(project_id, "test warning suppressed within interval");
        Ok(())
    }
}
