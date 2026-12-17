//! PostgreSQL + Valkey telemetry ingestion budget gate (`budget_gate.rs`).
//!
//! Mirrors Node's `TelemetryIngestionBudget`, `TelemetryIngestionBudgetSettings`,
//! and `TelemetryIngestionBudgetCounter`:
//! - Reads instance defaults from `GlobalConfig` (`_id = 00000000-0000-0000-0000-000000000000`),
//!   project overrides and project-admin signal shares from `Project`, and
//!   per-key limits from `TelemetryIngestionKey`.
//! - Caches PostgreSQL reads in-process (`60s` positive, `10s` failed-read) so
//!   unlimited projects pay zero Valkey round trips and at most one PG query/min.
//! - Resolves the exact 3-tier hierarchy:
//!   1. Project total across all signals (`total` slug)
//!   2. Project per-signal (including project-admin signal shares bounded by admin/total caps)
//!   3. Ingestion key per-signal (bounded by the tighter of project signal & total)
//! - Tracks daily usage and per-second GCRA rate limits atomically in Valkey
//!   with Node's exact Lua script (`BUDGET_SCRIPT`) and key prefixes:
//!   - `telemetry:budget:day:<day>:<scope>:<id>:<signal>`
//!   - `telemetry:budget:rate:<scope>:<id>:<signal>`
//!   - `telemetry:budget:active:<day>`
//! - Fails OPEN when PostgreSQL or Valkey is unavailable (logging throttled once/min).

use crate::auth::{
    BudgetRefusal, BudgetRefusalKind, BudgetScope, BudgetSignal, IngestionBudgetGate,
    BYTES_PER_GIB, BYTES_PER_MIB,
};
use crate::ttl_cache::{CacheClock, SystemClock, TtlCache};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, NaiveTime, TimeZone, Utc};
use fred::clients::Client;
use fred::interfaces::{ClientLike, LuaInterface};
use fred::types::Value as ValkeyValue;
use ou_tz::Tz;
use parking_lot::Mutex;
use sha1::{Digest, Sha1};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Valkey day-counter hash key prefix (`DAY_KEY_PREFIX`).
pub const BUDGET_DAY_KEY_PREFIX: &str = "telemetry:budget:day:";
/// Valkey GCRA rate key prefix (`RATE_KEY_PREFIX`).
pub const BUDGET_RATE_KEY_PREFIX: &str = "telemetry:budget:rate:";
/// Valkey active-scopes set key prefix (`ACTIVE_SET_KEY_PREFIX`).
pub const BUDGET_ACTIVE_SET_KEY_PREFIX: &str = "telemetry:budget:active:";
/// Total across-all-signals slug (`TELEMETRY_INGESTION_BUDGET_TOTAL_SIGNAL_SLUG`).
pub const BUDGET_TOTAL_SIGNAL_SLUG: &str = "total";

/// Zero UUID identifying the singleton `GlobalConfig` row.
pub const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// Positive cache TTL for budget settings (`TELEMETRY_INGESTION_BUDGET_SETTINGS_TTL_MS`).
pub const BUDGET_SETTINGS_TTL: Duration = Duration::from_secs(60);
/// Failed-read cache TTL (`FAILED_READ_TTL_MS`).
const FAILED_READ_TTL: Duration = Duration::from_secs(10);
/// Max cached projects / keys in-process (`PROJECT_CACHE_MAX_ENTRIES`).
const MAX_CACHED_ENTRIES: usize = 50_000;
/// Day hashes outlive their budget day by 24h (`DAY_COUNTERS_KEPT_AFTER_RESET_SECONDS`).
const DAY_COUNTERS_KEPT_AFTER_RESET_SECS: i64 = 24 * 60 * 60;
/// Minimum interval between repeated unavailable warning logs (60s).
const UNAVAILABLE_LOG_INTERVAL_MS: i64 = 60_000;
/// Default warning threshold percentage (`DEFAULT_TELEMETRY_INGESTION_BUDGET_WARNING_PERCENT`).
const DEFAULT_WARNING_PERCENT: u32 = 80;

/// Node's exact atomic Valkey budget Lua script (`BUDGET_SCRIPT`).
pub const BUDGET_LUA_SCRIPT: &str = r#"
local now = tonumber(ARGV[1])
local bytes = tonumber(ARGV[2])
local mode = ARGV[3]
local n = tonumber(ARGV[4])
local ttl = tonumber(ARGV[5])
local active = KEYS[2 * n + 1]
local nowUs = now * 1000

local function arg(i, k)
  return ARGV[5 + (i - 1) * 5 + k]
end

local function num(i, k)
  return tonumber(arg(i, k)) or 0
end

local function touch(i)
  local day = KEYS[2 * i - 1]
  if redis.call('HSETNX', day, 'createdAt', now) == 1 then
    redis.call('EXPIRE', day, ttl)
    if redis.call('SADD', active, arg(i, 5)) == 1 then
      redis.call('EXPIRE', active, ttl)
    end
  end
end

local function readTat(i)
  local tat = tonumber(redis.call('GET', KEYS[2 * i]) or '0') or 0
  if tat < nowUs then
    tat = nowUs
  end
  return tat
end

if mode ~= 'charge' then
  for i = 1, n do
    local daily = num(i, 1)
    if daily > 0 then
      local day = KEYS[2 * i - 1]
      local used = tonumber(redis.call('HGET', day, 'used') or '0') or 0
      if used >= daily then
        touch(i)
        if bytes > 0 then
          redis.call('HINCRBY', day, 'dropped', bytes)
        end
        redis.call('HINCRBY', day, 'droppedRequests', 1)
        local first = redis.call('HSETNX', day, 'exhaustedAt', now)
        return {1, i, 0, first}
      end
    end
  end
end

if mode == 'refuse' or mode == 'check' then
  for i = 1, n do
    local rate = num(i, 3)
    if rate > 0 then
      local tat = readTat(i)
      local burstUs = num(i, 4) / rate * 1000000
      if tat - nowUs > burstUs then
        touch(i)
        redis.call('HINCRBY', KEYS[2 * i - 1], 'throttledRequests', 1)
        local wait = math.ceil((tat - nowUs - burstUs) / 1000000)
        if wait < 1 then
          wait = 1
        end
        return {2, i, wait, 0}
      end
    end
  end
end

if mode == 'check' then
  return {0, 0, 0, 0}
end

local crossed = 0
for i = 1, n do
  local day = KEYS[2 * i - 1]
  touch(i)
  local after = redis.call('HINCRBY', day, 'used', bytes)
  local warn = num(i, 2)
  if warn > 0 and after >= warn then
    if redis.call('HSETNX', day, 'warnedAt', now) == 1 then
      crossed = crossed + 2 ^ (i - 1)
    end
  end
  local rate = num(i, 3)
  if rate > 0 and mode ~= 'drop' then
    local tat = readTat(i) + bytes / rate * 1000000
    redis.call('SET', KEYS[2 * i], string.format('%.0f', tat), 'PX', math.ceil((tat - nowUs) / 1000) + 1000)
  end
end

return {0, 0, 0, crossed}
"#;

/// Node's exact Valkey budget reconciliation Lua script (`RECONCILE_SCRIPT`).
pub const BUDGET_RECONCILE_LUA_SCRIPT: &str = r#"
local delta = tonumber(ARGV[1])
local now = ARGV[2]
for i = 1, #KEYS do
  if redis.call('EXISTS', KEYS[i]) == 1 then
    local after = redis.call('HINCRBY', KEYS[i], 'used', delta)
    if after < 0 then
      redis.call('HSET', KEYS[i], 'used', 0)
      after = 0
    end
    local warn = tonumber(ARGV[2 + i]) or 0
    if warn > 0 and after >= warn then
      redis.call('HSETNX', KEYS[i], 'warnedAt', now)
    end
  end
end
return 1
"#;

const GLOBAL_CONFIG_BUDGET_SQL: &str = r#"
SELECT
    "logsDailyIngestionBudgetInGB"::float8 AS logs_daily,
    "tracesDailyIngestionBudgetInGB"::float8 AS traces_daily,
    "metricsDailyIngestionBudgetInGB"::float8 AS metrics_daily,
    "profilesDailyIngestionBudgetInGB"::float8 AS profiles_daily,
    "securityEventsDailyIngestionBudgetInGB"::float8 AS security_daily,
    "logsIngestionRateLimitInMBPerSecond"::float8 AS logs_rate,
    "tracesIngestionRateLimitInMBPerSecond"::float8 AS traces_rate,
    "metricsIngestionRateLimitInMBPerSecond"::float8 AS metrics_rate,
    "profilesIngestionRateLimitInMBPerSecond"::float8 AS profiles_rate,
    "securityEventsIngestionRateLimitInMBPerSecond"::float8 AS security_rate,
    "totalDailyIngestionBudgetInGB"::float8 AS total_daily,
    "totalIngestionRateLimitInMBPerSecond"::float8 AS total_rate,
    "telemetryIngestionBudgetWarningPercent" AS warning_percent,
    "telemetryIngestionBudgetResetTime" AS reset_time,
    "telemetryIngestionBudgetResetTimezone" AS reset_timezone
FROM "GlobalConfig"
WHERE "_id" = $1 AND "deletedAt" IS NULL
LIMIT 1
"#;

const PROJECT_BUDGET_SQL: &str = r#"
SELECT
    "logsDailyIngestionBudgetInGB"::float8 AS logs_daily,
    "tracesDailyIngestionBudgetInGB"::float8 AS traces_daily,
    "metricsDailyIngestionBudgetInGB"::float8 AS metrics_daily,
    "profilesDailyIngestionBudgetInGB"::float8 AS profiles_daily,
    "securityEventsDailyIngestionBudgetInGB"::float8 AS security_daily,
    "logsIngestionRateLimitInMBPerSecond"::float8 AS logs_rate,
    "tracesIngestionRateLimitInMBPerSecond"::float8 AS traces_rate,
    "metricsIngestionRateLimitInMBPerSecond"::float8 AS metrics_rate,
    "profilesIngestionRateLimitInMBPerSecond"::float8 AS profiles_rate,
    "securityEventsIngestionRateLimitInMBPerSecond"::float8 AS security_rate,
    "totalDailyIngestionBudgetInGB"::float8 AS total_daily,
    "totalIngestionRateLimitInMBPerSecond"::float8 AS total_rate,
    "projectLogsDailyIngestionBudgetInGB"::float8 AS share_logs,
    "projectTracesDailyIngestionBudgetInGB"::float8 AS share_traces,
    "projectMetricsDailyIngestionBudgetInGB"::float8 AS share_metrics,
    "projectProfilesDailyIngestionBudgetInGB"::float8 AS share_profiles,
    "projectSecurityEventsDailyIngestionBudgetInGB"::float8 AS share_security
FROM "Project"
WHERE "_id" = $1 AND "deletedAt" IS NULL
LIMIT 1
"#;

const KEY_BUDGET_SQL: &str = r#"
SELECT
    "logsDailyIngestionBudgetInGB"::float8 AS logs_daily,
    "tracesDailyIngestionBudgetInGB"::float8 AS traces_daily,
    "metricsDailyIngestionBudgetInGB"::float8 AS metrics_daily,
    "profilesDailyIngestionBudgetInGB"::float8 AS profiles_daily,
    "securityEventsDailyIngestionBudgetInGB"::float8 AS security_daily,
    "logsIngestionRateLimitInMBPerSecond"::float8 AS logs_rate,
    "tracesIngestionRateLimitInMBPerSecond"::float8 AS traces_rate,
    "metricsIngestionRateLimitInMBPerSecond"::float8 AS metrics_rate,
    "profilesIngestionRateLimitInMBPerSecond"::float8 AS profiles_rate,
    "securityEventsIngestionRateLimitInMBPerSecond"::float8 AS security_rate
FROM "TelemetryIngestionKey"
WHERE "_id" = $1 AND "deletedAt" IS NULL
LIMIT 1
"#;

/// Stored daily (GiB) and rate (MiB/s) limit pair from a PG row.
/// `None` = not set; `Some(0.0)` on a Project lifts the instance default.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StoredLimitPair {
    /// Daily limit in GiB (`None` = unset, `Some(0.0)` = explicitly unlimited override).
    pub daily_gb: Option<f64>,
    /// Per-second rate limit in MiB/s (`None` = unset, `Some(0.0)` = explicitly unlimited override).
    pub rate_mb_per_sec: Option<f64>,
}

/// Per-signal stored limits map.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoredSignalLimits {
    /// Limits per signal.
    pub by_signal: HashMap<BudgetSignal, StoredLimitPair>,
}

impl StoredSignalLimits {
    /// Returns the stored pair for `signal`.
    pub fn get(&self, signal: BudgetSignal) -> StoredLimitPair {
        self.by_signal.get(&signal).copied().unwrap_or_default()
    }
}

/// Instance-wide default budget settings from `GlobalConfig`.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceBudgetSettings {
    /// Per-signal instance defaults.
    pub signals: StoredSignalLimits,
    /// Instance-wide total across all signals.
    pub total: StoredLimitPair,
    /// Warning percentage (`1..=99`, default `80`).
    pub warning_percent: u32,
    /// Daily reset time `"HH:MM"` (default `"00:00"`).
    pub reset_time: String,
    /// IANA timezone (default `"UTC"`).
    pub timezone: String,
}

impl Default for InstanceBudgetSettings {
    fn default() -> Self {
        Self {
            signals: StoredSignalLimits::default(),
            total: StoredLimitPair::default(),
            warning_percent: DEFAULT_WARNING_PERCENT,
            reset_time: "00:00".to_string(),
            timezone: "UTC".to_string(),
        }
    }
}

/// Per-project budget overrides and signal shares from `Project`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectBudgetOverrides {
    /// Admin per-signal overrides.
    pub signals: StoredSignalLimits,
    /// Admin total across-all-signals override.
    pub total: StoredLimitPair,
    /// Project-admin per-signal daily shares in GiB.
    pub signal_shares_gb: HashMap<BudgetSignal, f64>,
}

/// Resolved budget day window (`TelemetryIngestionBudgetDay`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetDay {
    /// UTC start timestamp formatted `YYYYMMDDTHHmmZ` (matching Node's Valkey keys).
    pub id: String,
    /// Start of the budget day in UTC.
    pub starts_at: DateTime<Utc>,
    /// Next reset instant in UTC.
    pub resets_at: DateTime<Utc>,
}

/// Computes the active budget day window for `now` under `reset_time` (`HH:MM`) and IANA `timezone`
/// (`getTelemetryIngestionBudgetDay`).
pub fn compute_budget_day(
    now: DateTime<Utc>,
    reset_time: Option<&str>,
    timezone: Option<&str>,
) -> BudgetDay {
    let tz: Tz = timezone
        .and_then(|s| s.trim().parse::<Tz>().ok())
        .unwrap_or(ou_tz::UTC);
    let (hour, minute) = parse_reset_time(reset_time).unwrap_or((0, 0));
    let target_time = NaiveTime::from_hms_opt(hour, minute, 0).unwrap_or(NaiveTime::MIN);

    let local_now = now.with_timezone(&tz);
    let reset_on = |date: chrono::NaiveDate| -> DateTime<Utc> {
        let naive = date.and_time(target_time);
        match tz.from_local_datetime(&naive) {
            chrono::LocalResult::Single(dt) => dt.with_timezone(&Utc),
            chrono::LocalResult::Ambiguous(earliest, _) => earliest.with_timezone(&Utc),
            chrono::LocalResult::None => {
                // Spring-forward gap: step forward 1 hour to the first valid local instant.
                let shifted = naive + ChronoDuration::hours(1);
                tz.from_local_datetime(&shifted)
                    .earliest()
                    .map_or(now, |dt| dt.with_timezone(&Utc))
            }
        }
    };

    let mut day_date = local_now.date_naive();
    let mut start = reset_on(day_date);
    if start > now {
        day_date -= ChronoDuration::days(1);
        start = reset_on(day_date);
    }
    let mut next_date = day_date + ChronoDuration::days(1);
    let mut resets_at = reset_on(next_date);

    // Guard against unusual DST shifts (matching Node's while loops).
    let mut guard = 0;
    while start > now && guard < 4 {
        day_date -= ChronoDuration::days(1);
        start = reset_on(day_date);
        guard += 1;
    }
    guard = 0;
    while resets_at <= now && guard < 4 {
        start = resets_at;
        next_date += ChronoDuration::days(1);
        resets_at = reset_on(next_date);
        guard += 1;
    }

    BudgetDay {
        id: start.format("%Y%m%dT%H%MZ").to_string(),
        starts_at: start,
        resets_at,
    }
}

fn parse_reset_time(raw: Option<&str>) -> Option<(u32, u32)> {
    let trimmed = raw?.trim();
    let (h, m) = trimmed.split_once(':')?;
    let hour = h.parse::<u32>().ok()?;
    let minute = m.parse::<u32>().ok()?;
    if hour < 24 && minute < 60 {
        Some((hour, minute))
    } else {
        None
    }
}

/// Formats a Valkey day-counter hash key (`TelemetryIngestionBudgetCounter.getDayKey`).
pub fn budget_day_key(day_id: &str, scope: &str, scope_id: &str, signal_slug: &str) -> String {
    format!("{BUDGET_DAY_KEY_PREFIX}{day_id}:{scope}:{scope_id}:{signal_slug}")
}

/// Formats a Valkey GCRA rate key (`TelemetryIngestionBudgetCounter.getRateKey`).
pub fn budget_rate_key(scope: &str, scope_id: &str, signal_slug: &str) -> String {
    format!("{BUDGET_RATE_KEY_PREFIX}{scope}:{scope_id}:{signal_slug}")
}

/// Formats a Valkey active-scopes set key (`TelemetryIngestionBudgetCounter.getActiveSetKey`).
pub fn budget_active_set_key(day_id: &str) -> String {
    format!("{BUDGET_ACTIVE_SET_KEY_PREFIX}{day_id}")
}

fn budget_active_member(
    project_id: &str,
    scope: &str,
    scope_id: &str,
    signal_slug: &str,
) -> String {
    format!("{project_id}|{scope}|{scope_id}|{signal_slug}")
}

pub(crate) fn gb_to_bytes(gb: f64) -> Option<u64> {
    if !gb.is_finite() || gb <= 0.0 {
        return None;
    }
    let bytes = (gb * (BYTES_PER_GIB as f64)).floor();
    if !bytes.is_finite() || bytes < 1.0 {
        None
    } else if bytes >= u64::MAX as f64 {
        Some(u64::MAX)
    } else {
        Some(bytes as u64)
    }
}

fn mb_to_bytes(mb: f64) -> Option<u64> {
    if !mb.is_finite() || mb <= 0.0 {
        return None;
    }
    let bytes = (mb * (BYTES_PER_MIB as f64)).floor();
    if !bytes.is_finite() || bytes < 1.0 {
        None
    } else if bytes >= u64::MAX as f64 {
        Some(u64::MAX)
    } else {
        Some(bytes as u64)
    }
}

fn resolve_project_limit(
    override_val: Option<f64>,
    instance_default: Option<f64>,
    to_bytes: fn(f64) -> Option<u64>,
) -> Option<u64> {
    if let Some(ov) = override_val {
        return to_bytes(ov);
    }
    instance_default.and_then(to_bytes)
}

fn tighter(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

fn warning_bytes(daily_bytes: Option<u64>, warning_percent: u32) -> Option<u64> {
    let daily = daily_bytes?;
    if daily == 0 {
        return None;
    }
    let pct = u64::from(warning_percent.clamp(1, 99));
    let raw = ((daily as f64) * (pct as f64) / 100.0).ceil();
    Some((raw as u64).max(1))
}

#[derive(Debug, Clone)]
struct ResolvedScopeSpec {
    scope: BudgetScope,
    scope_slug: &'static str,
    scope_id: String,
    signal_slug: String,
    is_total: bool,
    daily_bytes: Option<u64>,
    warning_bytes: Option<u64>,
    rate_bytes_per_sec: Option<u64>,
}

fn resolve_scopes(
    project_id: &str,
    ingestion_key_id: &str,
    signal: BudgetSignal,
    instance: &InstanceBudgetSettings,
    project: Option<&ProjectBudgetOverrides>,
    key: Option<&StoredSignalLimits>,
) -> Vec<ResolvedScopeSpec> {
    let inst_sig = instance.signals.get(signal);
    let proj_sig = project.map(|p| p.signals.get(signal)).unwrap_or_default();
    let proj_total = project.map(|p| p.total).unwrap_or_default();

    let total_daily =
        resolve_project_limit(proj_total.daily_gb, instance.total.daily_gb, gb_to_bytes);
    let total_rate = resolve_project_limit(
        proj_total.rate_mb_per_sec,
        instance.total.rate_mb_per_sec,
        mb_to_bytes,
    );

    let admin_sig_daily = resolve_project_limit(proj_sig.daily_gb, inst_sig.daily_gb, gb_to_bytes);
    let proj_sig_daily = match project
        .and_then(|p| p.signal_shares_gb.get(&signal).copied())
        .and_then(gb_to_bytes)
    {
        None => admin_sig_daily,
        Some(share_bytes) => {
            if admin_sig_daily.is_some_and(|a| a <= share_bytes) {
                admin_sig_daily
            } else if total_daily.is_some_and(|t| t < share_bytes) {
                total_daily
            } else {
                Some(share_bytes)
            }
        }
    };
    let proj_sig_rate = resolve_project_limit(
        proj_sig.rate_mb_per_sec,
        inst_sig.rate_mb_per_sec,
        mb_to_bytes,
    );

    let key_pair = key.map(|k| k.get(signal)).unwrap_or_default();
    let key_daily_ceiling = tighter(proj_sig_daily, total_daily);
    let key_rate_ceiling = tighter(proj_sig_rate, total_rate);
    let key_daily = key_pair
        .daily_gb
        .and_then(gb_to_bytes)
        .map(|own| key_daily_ceiling.map_or(own, |cap| own.min(cap)));
    let key_rate = key_pair
        .rate_mb_per_sec
        .and_then(mb_to_bytes)
        .map(|own| key_rate_ceiling.map_or(own, |cap| own.min(cap)));

    let any_limited = total_daily.is_some()
        || total_rate.is_some()
        || proj_sig_daily.is_some()
        || proj_sig_rate.is_some()
        || key_daily.is_some()
        || key_rate.is_some();

    if !any_limited {
        return Vec::new();
    }

    let mut scopes = Vec::with_capacity(3);
    if total_daily.is_some() || total_rate.is_some() {
        scopes.push(ResolvedScopeSpec {
            scope: BudgetScope::ProjectTotal,
            scope_slug: "project",
            scope_id: project_id.to_string(),
            signal_slug: BUDGET_TOTAL_SIGNAL_SLUG.to_string(),
            is_total: true,
            daily_bytes: total_daily,
            warning_bytes: warning_bytes(total_daily, instance.warning_percent),
            rate_bytes_per_sec: total_rate,
        });
    }

    // Project per-signal is always counted while anything is limited (matches Node).
    scopes.push(ResolvedScopeSpec {
        scope: BudgetScope::ProjectSignal,
        scope_slug: "project",
        scope_id: project_id.to_string(),
        signal_slug: signal.slug().to_string(),
        is_total: false,
        daily_bytes: proj_sig_daily,
        warning_bytes: warning_bytes(proj_sig_daily, instance.warning_percent),
        rate_bytes_per_sec: proj_sig_rate,
    });

    if !ingestion_key_id.is_empty() && (key_daily.is_some() || key_rate.is_some()) {
        scopes.push(ResolvedScopeSpec {
            scope: BudgetScope::IngestionKey,
            scope_slug: "ingestion-key",
            scope_id: ingestion_key_id.to_string(),
            signal_slug: signal.slug().to_string(),
            is_total: false,
            daily_bytes: key_daily,
            warning_bytes: warning_bytes(key_daily, instance.warning_percent),
            rate_bytes_per_sec: key_rate,
        });
    }

    scopes
}

fn format_amount(value: f64) -> String {
    if !value.is_finite() || value <= 0.0 {
        return "0".to_string();
    }
    if value.fract() == 0.0 && value < 1e15 {
        return format_with_commas(value as u64);
    }
    if value >= 1.0 {
        let rounded = (value * 1000.0).round() / 1000.0;
        if rounded.fract() == 0.0 && rounded < 1e15 {
            return format_with_commas(rounded as u64);
        }
        let whole = rounded.trunc() as u64;
        let frac = format!("{:.3}", rounded - (whole as f64));
        let trimmed_frac = frac
            .trim_start_matches('0')
            .trim_end_matches('0')
            .trim_end_matches('.');
        if trimmed_frac.is_empty() {
            return format_with_commas(whole);
        }
        return format!("{}{trimmed_frac}", format_with_commas(whole));
    }
    // 3 significant digits for values < 1
    let log10 = value.log10().floor() as i32;
    let decimals = (2 - log10).max(0) as usize;
    let s = format!("{value:.decimals$}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn format_with_commas(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

pub(crate) fn format_budget_gb(bytes: u64) -> String {
    format!("{} GB", format_amount(bytes as f64 / BYTES_PER_GIB as f64))
}

fn format_budget_mb_per_sec(bytes: u64) -> String {
    format!(
        "{} MB per second",
        format_amount(bytes as f64 / BYTES_PER_MIB as f64)
    )
}

fn format_resets_at(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M UTC").to_string()
}

fn refusal_message(
    kind: BudgetRefusalKind,
    scope: &ResolvedScopeSpec,
    signal: BudgetSignal,
    resets_at: DateTime<Utc>,
    retry_after_seconds: Option<u64>,
) -> String {
    let limit_bytes = match kind {
        BudgetRefusalKind::RateLimited => scope.rate_bytes_per_sec.unwrap_or(0),
        BudgetRefusalKind::DailyBudgetExhausted => scope.daily_bytes.unwrap_or(0),
    };
    if scope.is_total {
        return match kind {
            BudgetRefusalKind::RateLimited => {
                let secs = retry_after_seconds.unwrap_or(1).max(1);
                let plural = if secs == 1 { "" } else { "s" };
                format!(
                    "This project is sending telemetry faster than its total ingestion rate limit of {}. Retry in {secs} second{plural}.",
                    format_budget_mb_per_sec(limit_bytes)
                )
            }
            BudgetRefusalKind::DailyBudgetExhausted => format!(
                "This project's total daily ingestion budget of {} is used up, so OneUptime is not storing telemetry from this project until the budget resets at {}.",
                format_budget_gb(limit_bytes),
                format_resets_at(resets_at)
            ),
        };
    }

    let words = signal.words();
    let is_key = scope.scope == BudgetScope::IngestionKey;
    match kind {
        BudgetRefusalKind::RateLimited => {
            let secs = retry_after_seconds.unwrap_or(1).max(1);
            let plural = if secs == 1 { "" } else { "s" };
            let subject = if is_key {
                "This ingestion key is"
            } else {
                "This project is"
            };
            format!(
                "{subject} sending {words} faster than its ingestion rate limit of {}. Retry in {secs} second{plural}.",
                format_budget_mb_per_sec(limit_bytes)
            )
        }
        BudgetRefusalKind::DailyBudgetExhausted => {
            let owner = if is_key {
                "This ingestion key's"
            } else {
                "This project's"
            };
            let source = if is_key {
                "sent with this key"
            } else {
                "from this project"
            };
            format!(
                "{owner} daily {words} ingestion budget of {} is used up, so OneUptime is not storing {words} {source} until the budget resets at {}.",
                format_budget_gb(limit_bytes),
                format_resets_at(resets_at)
            )
        }
    }
}

fn sha1_hex(script: &str) -> String {
    hex::encode(Sha1::digest(script.as_bytes()))
}

fn non_negative_finite(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite() && *x >= 0.0)
}

fn read_signal_limits_from_row(row: &PgRow) -> StoredSignalLimits {
    let mut by_signal = HashMap::with_capacity(5);
    let pairs = [
        (BudgetSignal::Logs, "logs_daily", "logs_rate"),
        (BudgetSignal::Traces, "traces_daily", "traces_rate"),
        (BudgetSignal::Metrics, "metrics_daily", "metrics_rate"),
        (BudgetSignal::Profiles, "profiles_daily", "profiles_rate"),
        (
            BudgetSignal::SecurityEvents,
            "security_daily",
            "security_rate",
        ),
    ];
    for (sig, daily_col, rate_col) in pairs {
        let daily_gb = non_negative_finite(row.try_get::<Option<f64>, _>(daily_col).ok().flatten());
        let rate_mb_per_sec =
            non_negative_finite(row.try_get::<Option<f64>, _>(rate_col).ok().flatten());
        if daily_gb.is_some() || rate_mb_per_sec.is_some() {
            by_signal.insert(
                sig,
                StoredLimitPair {
                    daily_gb,
                    rate_mb_per_sec,
                },
            );
        }
    }
    StoredSignalLimits { by_signal }
}

#[derive(Debug)]
struct CachedInstance {
    settings: InstanceBudgetSettings,
    expires_at: Instant,
}

#[derive(Debug)]
struct BudgetSettingsCaches {
    instance: Option<CachedInstance>,
    projects: TtlCache<Option<ProjectBudgetOverrides>>,
    keys: TtlCache<Option<StoredSignalLimits>>,
}

/// PostgreSQL + Valkey implementation of [`IngestionBudgetGate`].
pub struct PgValkeyBudgetGate {
    pool: PgPool,
    valkey: Option<Client>,
    clock: Arc<dyn CacheClock>,
    caches: Mutex<BudgetSettingsCaches>,
    budget_script_sha: String,
    reconcile_script_sha: String,
    last_unavailable_log_ms: AtomicI64,
}

impl fmt::Debug for PgValkeyBudgetGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgValkeyBudgetGate")
            .field("has_valkey", &self.valkey.is_some())
            .finish_non_exhaustive()
    }
}

impl PgValkeyBudgetGate {
    /// Creates a new `PgValkeyBudgetGate` reading settings from `pool` and
    /// accounting bytes atomically in `valkey` (fails open when `valkey` is
    /// `None` or disconnected).
    pub fn new(pool: PgPool, valkey: Option<Client>) -> Self {
        Self::with_clock(pool, valkey, Arc::new(SystemClock))
    }

    /// Creates a `PgValkeyBudgetGate` with an explicit `CacheClock` (for tests).
    pub fn with_clock(pool: PgPool, valkey: Option<Client>, clock: Arc<dyn CacheClock>) -> Self {
        Self {
            pool,
            valkey,
            clock,
            caches: Mutex::new(BudgetSettingsCaches {
                instance: None,
                projects: TtlCache::new(MAX_CACHED_ENTRIES),
                keys: TtlCache::new(MAX_CACHED_ENTRIES),
            }),
            budget_script_sha: sha1_hex(BUDGET_LUA_SCRIPT),
            reconcile_script_sha: sha1_hex(BUDGET_RECONCILE_LUA_SCRIPT),
            last_unavailable_log_ms: AtomicI64::new(0),
        }
    }

    /// The most `project_id` may send of `signal` a day, in bytes: the tighter of its budget
    /// for it and its total; `None` for no limit.
    pub async fn daily_limit_of_project(
        &self,
        project_id: &str,
        signal: BudgetSignal,
    ) -> Option<u64> {
        let instance = self.load_instance_settings().await;
        let project = self.load_project_overrides(project_id).await;
        resolve_scopes(project_id, "", signal, &instance, project.as_ref(), None)
            .iter()
            .filter_map(|scope| scope.daily_bytes)
            .min()
    }

    /// Clears the cached instance settings from `GlobalConfig`.
    pub fn clear_instance_cache(&self) {
        self.caches.lock().instance = None;
    }

    /// Clears cached project overrides for `project_id` (or all projects if `None`).
    pub fn clear_project_cache(&self, project_id: Option<&str>) {
        let mut guard = self.caches.lock();
        match project_id {
            Some(id) => guard.projects.delete(&id.to_ascii_lowercase()),
            None => guard.projects.clear(),
        }
    }

    /// Clears cached ingestion key budgets for `ingestion_key_id` (or all keys if `None`).
    pub fn clear_key_cache(&self, ingestion_key_id: Option<&str>) {
        let mut guard = self.caches.lock();
        match ingestion_key_id {
            Some(id) => guard.keys.delete(&id.to_ascii_lowercase()),
            None => guard.keys.clear(),
        }
    }

    fn log_unavailable_throttled(&self, message: &str, err: &dyn fmt::Display) {
        let now_ms = Utc::now().timestamp_millis();
        let last = self.last_unavailable_log_ms.load(Ordering::Relaxed);
        if now_ms.saturating_sub(last) < UNAVAILABLE_LOG_INTERVAL_MS {
            return;
        }
        self.last_unavailable_log_ms
            .store(now_ms, Ordering::Relaxed);
        tracing::warn!(error = %err, "{message}");
    }

    async fn load_instance_settings(&self) -> InstanceBudgetSettings {
        let now = self.clock.now();
        if let Some(cached) = self.caches.lock().instance.as_ref() {
            if now < cached.expires_at {
                return cached.settings.clone();
            }
        }

        let (settings, ttl) = match sqlx::query(GLOBAL_CONFIG_BUDGET_SQL)
            .bind(GLOBAL_CONFIG_ID)
            .fetch_optional(&self.pool)
            .await
        {
            Ok(Some(row)) => {
                let signals = read_signal_limits_from_row(&row);
                let total = StoredLimitPair {
                    daily_gb: non_negative_finite(
                        row.try_get::<Option<f64>, _>("total_daily").ok().flatten(),
                    ),
                    rate_mb_per_sec: non_negative_finite(
                        row.try_get::<Option<f64>, _>("total_rate").ok().flatten(),
                    ),
                };
                let warning_percent = row
                    .try_get::<Option<i32>, _>("warning_percent")
                    .ok()
                    .flatten()
                    .and_then(|v| u32::try_from(v).ok())
                    .filter(|&v| (1..=99).contains(&v))
                    .unwrap_or(DEFAULT_WARNING_PERCENT);
                let reset_time = row
                    .try_get::<Option<String>, _>("reset_time")
                    .ok()
                    .flatten()
                    .filter(|s| parse_reset_time(Some(s)).is_some())
                    .unwrap_or_else(|| "00:00".to_string());
                let timezone = row
                    .try_get::<Option<String>, _>("reset_timezone")
                    .ok()
                    .flatten()
                    .filter(|s| s.trim().parse::<Tz>().is_ok())
                    .unwrap_or_else(|| "UTC".to_string());
                (
                    InstanceBudgetSettings {
                        signals,
                        total,
                        warning_percent,
                        reset_time,
                        timezone,
                    },
                    BUDGET_SETTINGS_TTL,
                )
            }
            Ok(None) => (InstanceBudgetSettings::default(), BUDGET_SETTINGS_TTL),
            Err(err) => {
                self.log_unavailable_throttled(
                    "PgValkeyBudgetGate: could not read GlobalConfig ingestion budgets; admitting without instance defaults",
                    &err,
                );
                (InstanceBudgetSettings::default(), FAILED_READ_TTL)
            }
        };

        self.caches.lock().instance = Some(CachedInstance {
            settings: settings.clone(),
            expires_at: self.clock.now() + ttl,
        });
        settings
    }

    async fn load_project_overrides(&self, project_id: &str) -> Option<ProjectBudgetOverrides> {
        let key = project_id.trim().to_ascii_lowercase();
        let now = self.clock.now();
        if let Some(cached) = self.caches.lock().projects.get(&key, now) {
            return cached;
        }

        let Ok(uuid) = Uuid::parse_str(&key) else {
            self.caches
                .lock()
                .projects
                .set(&key, None, BUDGET_SETTINGS_TTL, now);
            return None;
        };

        let (overrides, ttl) = match sqlx::query(PROJECT_BUDGET_SQL)
            .bind(uuid)
            .fetch_optional(&self.pool)
            .await
        {
            Ok(Some(row)) => {
                let signals = read_signal_limits_from_row(&row);
                let total = StoredLimitPair {
                    daily_gb: non_negative_finite(
                        row.try_get::<Option<f64>, _>("total_daily").ok().flatten(),
                    ),
                    rate_mb_per_sec: non_negative_finite(
                        row.try_get::<Option<f64>, _>("total_rate").ok().flatten(),
                    ),
                };
                let mut signal_shares_gb = HashMap::new();
                for (sig, col) in [
                    (BudgetSignal::Logs, "share_logs"),
                    (BudgetSignal::Traces, "share_traces"),
                    (BudgetSignal::Metrics, "share_metrics"),
                    (BudgetSignal::Profiles, "share_profiles"),
                    (BudgetSignal::SecurityEvents, "share_security"),
                ] {
                    if let Some(v) =
                        non_negative_finite(row.try_get::<Option<f64>, _>(col).ok().flatten())
                    {
                        if v > 0.0 {
                            signal_shares_gb.insert(sig, v);
                        }
                    }
                }
                let has_any = !signals.by_signal.is_empty()
                    || total.daily_gb.is_some()
                    || total.rate_mb_per_sec.is_some()
                    || !signal_shares_gb.is_empty();
                let val = has_any.then_some(ProjectBudgetOverrides {
                    signals,
                    total,
                    signal_shares_gb,
                });
                (val, BUDGET_SETTINGS_TTL)
            }
            Ok(None) => (None, BUDGET_SETTINGS_TTL),
            Err(err) => {
                self.log_unavailable_throttled(
                    "PgValkeyBudgetGate: could not read Project ingestion budgets; admitting without project overrides",
                    &err,
                );
                (None, FAILED_READ_TTL)
            }
        };

        self.caches
            .lock()
            .projects
            .set(&key, overrides.clone(), ttl, self.clock.now());
        overrides
    }

    async fn load_key_limits(&self, ingestion_key_id: &str) -> Option<StoredSignalLimits> {
        let key = ingestion_key_id.trim().to_ascii_lowercase();
        if key.is_empty() {
            return None;
        }
        let now = self.clock.now();
        if let Some(cached) = self.caches.lock().keys.get(&key, now) {
            return cached;
        }
        let Ok(uuid) = Uuid::parse_str(&key) else {
            self.caches
                .lock()
                .keys
                .set(&key, None, BUDGET_SETTINGS_TTL, now);
            return None;
        };

        let (limits, ttl) = match sqlx::query(KEY_BUDGET_SQL)
            .bind(uuid)
            .fetch_optional(&self.pool)
            .await
        {
            Ok(Some(row)) => {
                let parsed = read_signal_limits_from_row(&row);
                let val = (!parsed.by_signal.is_empty()).then_some(parsed);
                (val, BUDGET_SETTINGS_TTL)
            }
            Ok(None) => (None, BUDGET_SETTINGS_TTL),
            Err(err) => {
                self.log_unavailable_throttled(
                    "PgValkeyBudgetGate: could not read TelemetryIngestionKey budgets; admitting without key limits",
                    &err,
                );
                (None, FAILED_READ_TTL)
            }
        };

        self.caches
            .lock()
            .keys
            .set(&key, limits.clone(), ttl, self.clock.now());
        limits
    }

    async fn run_lua(
        client: &Client,
        script: &str,
        sha: &str,
        keys: Vec<String>,
        args: Vec<String>,
    ) -> Result<ValkeyValue, fred::error::Error> {
        match client
            .evalsha::<ValkeyValue, _, _, _>(sha, keys.clone(), args.clone())
            .await
        {
            Err(err) if err.details().contains("NOSCRIPT") => client.eval(script, keys, args).await,
            other => other,
        }
    }

    /// Evaluates and charges `bytes` at `now` (exposed for deterministic time testing).
    pub async fn admit_at(
        &self,
        project_id: &str,
        ingestion_key_id: &str,
        signal: BudgetSignal,
        bytes: u64,
        now: DateTime<Utc>,
    ) -> Result<(), BudgetRefusal> {
        let (instance, project, key_limits) = tokio::join!(
            self.load_instance_settings(),
            self.load_project_overrides(project_id),
            self.load_key_limits(ingestion_key_id),
        );

        let scopes = resolve_scopes(
            project_id,
            ingestion_key_id,
            signal,
            &instance,
            project.as_ref(),
            key_limits.as_ref(),
        );
        if scopes.is_empty() {
            return Ok(());
        }

        let Some(client) = self.valkey.as_ref().filter(|c| c.is_connected()) else {
            self.log_unavailable_throttled(
                "PgValkeyBudgetGate: Valkey disconnected; admitting telemetry uncounted (fail-open)",
                &"valkey not connected",
            );
            return Ok(());
        };

        let day = compute_budget_day(now, Some(&instance.reset_time), Some(&instance.timezone));
        let remaining_secs = (day.resets_at - now).num_seconds().max(0);
        let day_ttl_secs = (remaining_secs + DAY_COUNTERS_KEPT_AFTER_RESET_SECS).max(60);

        let mut keys = Vec::with_capacity(scopes.len() * 2 + 1);
        let mut args = Vec::with_capacity(5 + scopes.len() * 5);
        args.push(now.timestamp_millis().to_string());
        args.push(bytes.to_string());
        args.push("refuse".to_string());
        args.push(scopes.len().to_string());
        args.push(day_ttl_secs.to_string());

        for spec in &scopes {
            keys.push(budget_day_key(
                &day.id,
                spec.scope_slug,
                &spec.scope_id,
                &spec.signal_slug,
            ));
            keys.push(budget_rate_key(
                spec.scope_slug,
                &spec.scope_id,
                &spec.signal_slug,
            ));
            args.push(spec.daily_bytes.unwrap_or(0).to_string());
            args.push(spec.warning_bytes.unwrap_or(0).to_string());
            let rate = spec.rate_bytes_per_sec.unwrap_or(0);
            args.push(rate.to_string());
            // Burst = 1 second of rate, matching Node.
            args.push(rate.to_string());
            args.push(budget_active_member(
                project_id,
                spec.scope_slug,
                &spec.scope_id,
                &spec.signal_slug,
            ));
        }
        keys.push(budget_active_set_key(&day.id));

        let reply = match Self::run_lua(
            client,
            BUDGET_LUA_SCRIPT,
            &self.budget_script_sha,
            keys,
            args,
        )
        .await
        {
            Ok(v) => v,
            Err(err) => {
                self.log_unavailable_throttled(
                    "PgValkeyBudgetGate: Valkey budget script failed; admitting telemetry uncounted (fail-open)",
                    &err,
                );
                return Ok(());
            }
        };

        let nums: Vec<i64> = match reply.convert() {
            Ok(v) => v,
            Err(err) => {
                self.log_unavailable_throttled(
                    "PgValkeyBudgetGate: unexpected Valkey budget script reply; admitting uncounted",
                    &err,
                );
                return Ok(());
            }
        };

        if nums.len() < 4 {
            return Ok(());
        }
        let code = nums[0];
        let scope_idx = usize::try_from(nums[1].saturating_sub(1)).unwrap_or(0);
        let retry_secs = u64::try_from(nums[2].max(1)).unwrap_or(1);
        let flags = nums[3];

        match code {
            0 => {
                if flags > 0 {
                    for (idx, spec) in scopes.iter().enumerate() {
                        if idx < 63 && (flags & (1_i64 << idx)) != 0 {
                            tracing::info!(
                                project_id,
                                scope = ?spec.scope,
                                signal = spec.signal_slug,
                                "TelemetryIngestionBudget: scope crossed warning threshold"
                            );
                        }
                    }
                }
                Ok(())
            }
            1 => {
                let Some(spec) = scopes.get(scope_idx) else {
                    return Ok(());
                };
                if flags == 1 {
                    tracing::warn!(
                        project_id,
                        scope = ?spec.scope,
                        signal = spec.signal_slug,
                        "TelemetryIngestionBudget: daily ingestion budget exhausted"
                    );
                }
                Err(BudgetRefusal {
                    kind: BudgetRefusalKind::DailyBudgetExhausted,
                    scope: spec.scope,
                    message: refusal_message(
                        BudgetRefusalKind::DailyBudgetExhausted,
                        spec,
                        signal,
                        day.resets_at,
                        None,
                    ),
                    resets_at: day.resets_at,
                    retry_after_seconds: None,
                })
            }
            2 => {
                let Some(spec) = scopes.get(scope_idx) else {
                    return Ok(());
                };
                let resets_at =
                    now + ChronoDuration::seconds(i64::try_from(retry_secs).unwrap_or(1));
                Err(BudgetRefusal {
                    kind: BudgetRefusalKind::RateLimited,
                    scope: spec.scope,
                    message: refusal_message(
                        BudgetRefusalKind::RateLimited,
                        spec,
                        signal,
                        resets_at,
                        Some(retry_secs),
                    ),
                    resets_at,
                    retry_after_seconds: Some(retry_secs),
                })
            }
            _ => Ok(()),
        }
    }

    /// Reconciles delta bytes against existing day hashes (`TelemetryIngestionBudgetCounter.reconcile`).
    pub async fn reconcile(
        &self,
        day_id: &str,
        scopes: &[(&str, &str, &str, Option<u64>)],
        delta_bytes: i64,
        now: DateTime<Utc>,
    ) -> bool {
        if delta_bytes == 0 || scopes.is_empty() {
            return true;
        }
        let Some(client) = self.valkey.as_ref().filter(|c| c.is_connected()) else {
            return false;
        };
        let keys: Vec<String> = scopes
            .iter()
            .map(|(scope, scope_id, sig, _)| budget_day_key(day_id, scope, scope_id, sig))
            .collect();
        let mut args = Vec::with_capacity(2 + scopes.len());
        args.push(delta_bytes.to_string());
        args.push(now.timestamp_millis().to_string());
        for (_, _, _, warn) in scopes {
            args.push(warn.unwrap_or(0).to_string());
        }
        Self::run_lua(
            client,
            BUDGET_RECONCILE_LUA_SCRIPT,
            &self.reconcile_script_sha,
            keys,
            args,
        )
        .await
        .is_ok()
    }
}

#[async_trait]
impl IngestionBudgetGate for PgValkeyBudgetGate {
    async fn admit(
        &self,
        project_id: &str,
        ingestion_key_id: &str,
        signal: BudgetSignal,
        bytes: u64,
    ) -> Result<(), BudgetRefusal> {
        self.admit_at(project_id, ingestion_key_id, signal, bytes, Utc::now())
            .await
    }
}
