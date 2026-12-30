//! What attributed batches count in Valkey (Node's
//! `TelemetryIngestAttributionCounter`): the day counters of the team and
//! label budgets they count in, the ones the ingest gate keeps for the
//! project and its keys, and each resource's usage, in five-minute buckets
//! `TelemetryUsage:PublishTelemetryUsageMetrics` posts as metrics.
//!
//! A bucket is one hash a project, `telemetry:usage:bucket:<bucket>:<project>`,
//! a field per signal and resource and its bytes, and the set of the
//! projects that counted in it, `telemetry:usage:active:<bucket>`. Both are
//! kept for an hour, and forgotten once posted.

use crate::auth::BudgetSignal;
use crate::budget_gate::{budget_active_member, budget_active_set_key, budget_day_key};
use chrono::{DateTime, Utc};
use fred::types::Value;
use futures::future::try_join_all;
use ou_cache::{CacheBackend, CacheError, CacheScript, CacheStructures, OwnKeys, ScriptInput};

/// The usage a project's resources counted in a bucket (`USAGE_KEY_PREFIX`).
pub const USAGE_KEY_PREFIX: &str = "telemetry:usage:bucket:";
/// The projects that counted usage in a bucket (`USAGE_ACTIVE_SET_KEY_PREFIX`).
pub const USAGE_ACTIVE_SET_KEY_PREFIX: &str = "telemetry:usage:active:";
/// How long a bucket is kept (`TELEMETRY_USAGE_COUNTER_TTL_SECONDS`).
pub const USAGE_COUNTER_TTL_SECONDS: i64 = 60 * 60;
/// What a bucket covers (`TELEMETRY_USAGE_BUCKET_MINUTES`).
pub const USAGE_BUCKET_MINUTES: i64 = 5;
const USAGE_BUCKET_MS: i64 = USAGE_BUCKET_MINUTES * 60 * 1000;

/// Charges the team and label budgets a batch counts in, then adds its
/// resources' usage, in one round trip (Node's `SETTLE_SCRIPT`, without its
/// refund: the project's and the key's charge is settled to the batch's
/// stored bytes on its own).
///
/// Keys: each budget's day, then the day's set of scopes, the project's
/// usage and the bucket's set of projects. Arguments: now, the days' time to
/// live, how many budgets, the usage's time to live, how many usage fields
/// and the project; then per budget its admitted bytes, dropped bytes,
/// dropped requests, daily budget, warning line and member of the day's set;
/// then per usage field its name and bytes.
static SETTLE: CacheScript = CacheScript::new(
    r"
local now = ARGV[1]
local ttl = tonumber(ARGV[2])
local n = tonumber(ARGV[3])
local usageTtl = tonumber(ARGV[4])
local k = tonumber(ARGV[5])
local projectMember = ARGV[6]
local budgetActive = KEYS[n + 1]
local usageKey = KEYS[n + 2]
local usageActive = KEYS[n + 3]
local base = 6
local used = {}

for i = 1, n do
  local o = base + (i - 1) * 6
  local admitted = tonumber(ARGV[o + 1]) or 0
  local dropped = tonumber(ARGV[o + 2]) or 0
  local droppedRequests = tonumber(ARGV[o + 3]) or 0
  local warn = tonumber(ARGV[o + 5]) or 0
  local day = KEYS[i]
  if redis.call('HSETNX', day, 'createdAt', now) == 1 then
    redis.call('EXPIRE', day, ttl)
    if redis.call('SADD', budgetActive, ARGV[o + 6]) == 1 then
      redis.call('EXPIRE', budgetActive, ttl)
    end
  end
  local after = tonumber(redis.call('HGET', day, 'used') or '0') or 0
  if admitted > 0 then
    after = redis.call('HINCRBY', day, 'used', admitted)
    if warn > 0 and after >= warn then
      redis.call('HSETNX', day, 'warnedAt', now)
    end
  end
  if dropped > 0 then
    redis.call('HINCRBY', day, 'dropped', dropped)
  end
  if droppedRequests > 0 then
    redis.call('HINCRBY', day, 'droppedRequests', droppedRequests)
    redis.call('HSETNX', day, 'exhaustedAt', now)
  end
  used[i] = after
end

if k > 0 then
  local u = base + n * 6
  for j = 1, k do
    local bytes = tonumber(ARGV[u + (j - 1) * 2 + 2]) or 0
    if bytes > 0 then
      redis.call('HINCRBY', usageKey, ARGV[u + (j - 1) * 2 + 1], bytes)
    end
  end
  redis.call('EXPIRE', usageKey, usageTtl)
  if redis.call('SADD', usageActive, projectMember) == 1 then
    redis.call('EXPIRE', usageActive, usageTtl)
  end
end

return used
",
    settle_in_rust,
);

fn settle_in_rust(own: &mut OwnKeys<'_>, input: ScriptInput<'_>) -> Result<Value, CacheError> {
    let now = input.arg(1);
    let ttl = input.seconds(2);
    let budgets = usize::try_from(input.number(3)).unwrap_or(0);
    let budgets_active = input.key(budgets + 1);
    let mut used = Vec::with_capacity(budgets);
    for budget in 1..=budgets {
        let day = input.key(budget);
        let num = |of_budget: usize| input.number(6 + (budget - 1) * 6 + of_budget);
        let (admitted, dropped, dropped_requests, warn) = (num(1), num(2), num(3), num(5));
        if own.hsetnx(day, "createdAt", now)? {
            own.expire(day, ttl);
            if own.sadd(budgets_active, input.arg(6 + budget * 6))? {
                own.expire(budgets_active, ttl);
            }
        }
        let mut after = own.hget_number(day, "used")?;
        if admitted > 0 {
            after = own.hincrby(day, "used", admitted)?;
            if warn > 0 && after >= warn {
                own.hsetnx(day, "warnedAt", now)?;
            }
        }
        if dropped > 0 {
            own.hincrby(day, "dropped", dropped)?;
        }
        if dropped_requests > 0 {
            own.hincrby(day, "droppedRequests", dropped_requests)?;
            own.hsetnx(day, "exhaustedAt", now)?;
        }
        used.push(Value::Integer(after));
    }

    let usage = input.args_from(7 + budgets * 6).as_chunks::<2>().0;
    if !usage.is_empty() {
        let (key, active) = (input.key(budgets + 2), input.key(budgets + 3));
        let ttl = input.seconds(4);
        for [field, bytes] in usage {
            let bytes = bytes.parse().unwrap_or(0);
            if bytes > 0 {
                own.hincrby(key, field, bytes)?;
            }
        }
        own.expire(key, ttl);
        if own.sadd(active, input.arg(6))? {
            own.expire(active, ttl);
        }
    }
    Ok(Value::Array(used))
}

/// The bucket `at` falls in (`getUsageBucketId`).
pub fn usage_bucket_id(at: DateTime<Utc>) -> i64 {
    at.timestamp_millis().div_euclid(USAGE_BUCKET_MS)
}

/// When a bucket started (`getUsageBucketStart`).
pub fn usage_bucket_start(bucket_id: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(bucket_id.saturating_mul(USAGE_BUCKET_MS)).unwrap_or_default()
}

/// A project's usage in a bucket (`getUsageKey`).
pub fn usage_key(bucket_id: i64, project_id: &str) -> String {
    format!("{USAGE_KEY_PREFIX}{bucket_id}:{project_id}")
}

/// The projects that counted usage in a bucket (`getUsageActiveSetKey`).
pub fn usage_active_set_key(bucket_id: i64) -> String {
    format!("{USAGE_ACTIVE_SET_KEY_PREFIX}{bucket_id}")
}

/// One resource's usage of one signal in a bucket (`TelemetryUsageCounterEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageEntry {
    /// The signal's slug.
    pub signal_slug: String,
    /// The resource's type (`primaryEntityType`).
    pub resource_type: String,
    /// Its id (`primaryEntityId`).
    pub resource_id: String,
    /// What it is called: a service's name, or `host/<name>` and the like.
    pub resource_name: String,
    /// The bytes it counted.
    pub bytes: u64,
}

impl UsageEntry {
    /// The field it is counted under (`getUsageField`).
    pub fn field(&self) -> String {
        usage_field(
            &self.signal_slug,
            &self.resource_type,
            &self.resource_id,
            &self.resource_name,
        )
    }

    /// The entry a field and its value hold, if they hold one (`parseUsageField`).
    pub fn parse(field: &str, bytes: &str) -> Option<Self> {
        let [signal_slug, resource_type, resource_id, resource_name]: [String; 4] =
            serde_json::from_str(field).ok()?;
        let bytes = bytes
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|bytes| bytes.is_finite() && *bytes >= 1.0)? as u64;
        (!signal_slug.is_empty() && !resource_id.is_empty()).then_some(Self {
            signal_slug,
            resource_type,
            resource_id,
            resource_name,
            bytes,
        })
    }
}

/// The field a resource's usage of a signal is counted under: the four texts
/// as a JSON array, so no name can be mistaken for another (`getUsageField`).
pub fn usage_field(
    signal_slug: &str,
    resource_type: &str,
    resource_id: &str,
    resource_name: &str,
) -> String {
    serde_json::json!([signal_slug, resource_type, resource_id, resource_name]).to_string()
}

/// What a batch counts against one team's or label's budget
/// (`TelemetryIngestAttributionScopeCharge`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeCharge {
    /// `team` or `label`, as the day keys spell it.
    pub scope: &'static str,
    /// The team's or the label's id.
    pub scope_id: String,
    /// The stored bytes of the resources admitted under it.
    pub admitted_bytes: u64,
    /// The bytes of the resources it dropped.
    pub dropped_bytes: u64,
    /// Whether it dropped any resource of the batch.
    pub dropped_any: bool,
    /// Its daily budget.
    pub daily_budget_bytes: u64,
    /// Its warning line.
    pub warning_bytes: u64,
}

/// What a batch counts, once its rows are stored (`TelemetryIngestAttributionSettle`).
#[derive(Debug, Clone)]
pub struct Settlement<'a> {
    /// Whose batch it is.
    pub project_id: &'a str,
    /// Its signal.
    pub signal: BudgetSignal,
    /// The budget day it counts in.
    pub day_id: &'a str,
    /// How long the day's counters are kept.
    pub day_ttl_seconds: i64,
    /// When it counts.
    pub now: DateTime<Utc>,
    /// The team and label budgets it counts in.
    pub scopes: &'a [ScopeCharge],
    /// Each resource's usage: its field and its bytes.
    pub usage: &'a [(String, u64)],
}

/// Counts a batch in one round trip; what each budget has used after it, in
/// the scopes' order (`settle`).
pub async fn settle(
    cache: &dyn CacheBackend,
    settlement: &Settlement<'_>,
) -> Result<Vec<u64>, CacheError> {
    if settlement.scopes.is_empty() && settlement.usage.is_empty() {
        return Ok(Vec::new());
    }
    let signal_slug = settlement.signal.slug();
    let bucket_id = usage_bucket_id(settlement.now);
    let mut keys: Vec<String> = settlement
        .scopes
        .iter()
        .map(|scope| budget_day_key(settlement.day_id, scope.scope, &scope.scope_id, signal_slug))
        .collect();
    keys.push(budget_active_set_key(settlement.day_id));
    keys.push(usage_key(bucket_id, settlement.project_id));
    keys.push(usage_active_set_key(bucket_id));

    let mut args = vec![
        settlement.now.timestamp_millis().to_string(),
        settlement.day_ttl_seconds.max(60).to_string(),
        settlement.scopes.len().to_string(),
        USAGE_COUNTER_TTL_SECONDS.to_string(),
        settlement.usage.len().to_string(),
        settlement.project_id.to_string(),
    ];
    for scope in settlement.scopes {
        args.extend([
            scope.admitted_bytes.to_string(),
            scope.dropped_bytes.to_string(),
            u8::from(scope.dropped_any).to_string(),
            scope.daily_budget_bytes.to_string(),
            scope.warning_bytes.to_string(),
            budget_active_member(
                settlement.project_id,
                scope.scope,
                &scope.scope_id,
                signal_slug,
            ),
        ]);
    }
    for (field, bytes) in settlement.usage {
        args.push(field.clone());
        args.push(bytes.to_string());
    }
    let used: Vec<i64> = cache.run_script(&SETTLE, keys, args).await?.convert()?;
    Ok(used
        .into_iter()
        .map(|bytes| u64::try_from(bytes).unwrap_or(0))
        .collect())
}

/// What each of `scopes` has used of `signal` on `day_id`, in their order
/// (`readDayCounters`, its used bytes).
pub async fn read_used_bytes(
    cache: &dyn CacheBackend,
    day_id: &str,
    signal: BudgetSignal,
    scopes: &[(&'static str, String)],
) -> Result<Vec<u64>, CacheError> {
    let used = scopes.iter().map(|(scope, scope_id)| async move {
        let day = budget_day_key(day_id, scope, scope_id, signal.slug());
        cache.hash_get(&day, "used").await
    });
    let used = try_join_all(used).await?.into_iter();
    Ok(used
        .map(|bytes| bytes.and_then(|bytes| bytes.parse().ok()).unwrap_or(0))
        .collect())
}

/// Every project that counted usage in a bucket, each once
/// (`listUsageProjects`).
pub async fn list_usage_projects(
    cache: &dyn CacheBackend,
    bucket_id: i64,
) -> Result<Vec<String>, CacheError> {
    let mut projects = cache.set_members(&usage_active_set_key(bucket_id)).await?;
    projects.retain(|project| !project.is_empty());
    projects.sort();
    Ok(projects)
}

/// What each project's resources counted in a bucket, in the projects'
/// order (`readUsage`).
pub async fn read_usage(
    cache: &dyn CacheBackend,
    bucket_id: i64,
    project_ids: &[String],
) -> Result<Vec<Vec<UsageEntry>>, CacheError> {
    let hashes = project_ids.iter().map(|project_id| async move {
        let key = usage_key(bucket_id, project_id);
        cache.hash_entries(&key).await
    });
    let hashes = try_join_all(hashes).await?.into_iter();
    Ok(hashes
        .map(|hash| {
            let mut entries: Vec<UsageEntry> = hash
                .iter()
                .filter_map(|(field, bytes)| UsageEntry::parse(field, bytes))
                .collect();
            entries.sort_by_key(UsageEntry::field);
            entries
        })
        .collect())
}

/// Forgets what the projects' resources counted in a bucket: it was posted
/// (`deleteUsage`).
pub async fn delete_usage(
    cache: &dyn CacheBackend,
    bucket_id: i64,
    project_ids: &[String],
) -> Result<(), CacheError> {
    let deleted = project_ids.iter().map(|project_id| async move {
        let key = usage_key(bucket_id, project_id);
        cache.delete(&key).await
    });
    try_join_all(deleted).await?;
    cache
        .set_remove(&usage_active_set_key(bucket_id), project_ids)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn a_bucket_covers_five_minutes_and_its_keys_are_nodes() {
        let at = Utc
            .with_ymd_and_hms(2026, 12, 14, 10, 7, 59)
            .single()
            .unwrap_or_default();
        let bucket = usage_bucket_id(at);
        assert_eq!(bucket, at.timestamp_millis() / 300_000);
        assert_eq!(
            usage_bucket_start(bucket),
            Utc.with_ymd_and_hms(2026, 12, 14, 10, 5, 0)
                .single()
                .unwrap_or_default()
        );
        assert_eq!(usage_bucket_id(usage_bucket_start(bucket + 1)), bucket + 1);
        assert_eq!(usage_key(7, "p1"), "telemetry:usage:bucket:7:p1");
        assert_eq!(usage_active_set_key(7), "telemetry:usage:active:7");
    }

    #[test]
    fn a_field_names_its_signal_and_resource_whatever_they_are_called() {
        let entry = UsageEntry {
            signal_slug: "logs".to_string(),
            resource_type: "Host".to_string(),
            resource_id: "h1".to_string(),
            resource_name: "host/web \"1\",\n2".to_string(),
            bytes: 42,
        };
        assert_eq!(
            entry.field(),
            r#"["logs","Host","h1","host/web \"1\",\n2"]"#
        );
        assert_eq!(UsageEntry::parse(&entry.field(), "42"), Some(entry));
    }

    #[test]
    fn what_is_no_usage_is_left_out() {
        for (field, bytes) in [
            ("not json", "1"),
            (r#"["logs","Host","h1"]"#, "1"),
            (r#"["logs","Host","h1",4]"#, "1"),
            (r#"["","Host","h1","n"]"#, "1"),
            (r#"["logs","Host","","n"]"#, "1"),
            (r#"["logs","Host","h1","n"]"#, "0"),
            (r#"["logs","Host","h1","n"]"#, "many"),
        ] {
            assert_eq!(UsageEntry::parse(field, bytes), None, "{field} {bytes}");
        }
        // A resource with no type or no name still counts.
        assert!(UsageEntry::parse(r#"["logs","","h1",""]"#, "5").is_some());
    }
}
