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
use crate::budget_gate::{
    budget_active_member, budget_active_set_key, budget_day_key, run_lua, sha1_hex,
};
use chrono::{DateTime, Utc};
use fred::clients::Client;
use fred::interfaces::ClientLike;
use fred::types::{ClusterHash, CustomCommand};
use std::collections::HashMap;
use std::sync::OnceLock;

/// The usage a project's resources counted in a bucket (`USAGE_KEY_PREFIX`).
pub const USAGE_KEY_PREFIX: &str = "telemetry:usage:bucket:";
/// The projects that counted usage in a bucket (`USAGE_ACTIVE_SET_KEY_PREFIX`).
pub const USAGE_ACTIVE_SET_KEY_PREFIX: &str = "telemetry:usage:active:";
/// How long a bucket is kept (`TELEMETRY_USAGE_COUNTER_TTL_SECONDS`).
pub const USAGE_COUNTER_TTL_SECONDS: i64 = 60 * 60;
/// What a bucket covers (`TELEMETRY_USAGE_BUCKET_MINUTES`).
pub const USAGE_BUCKET_MINUTES: i64 = 5;
const USAGE_BUCKET_MS: i64 = USAGE_BUCKET_MINUTES * 60 * 1000;
/// How many projects one `SSCAN` asks for (`USAGE_SCAN_COUNT`).
const USAGE_SCAN_COUNT: &str = "1000";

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
pub const SETTLE_LUA_SCRIPT: &str = r"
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
";

fn settle_script_sha() -> &'static str {
    static SHA: OnceLock<String> = OnceLock::new();
    SHA.get_or_init(|| sha1_hex(SETTLE_LUA_SCRIPT))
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
    client: &Client,
    settlement: &Settlement<'_>,
) -> Result<Vec<u64>, fred::error::Error> {
    if settlement.scopes.is_empty() && settlement.usage.is_empty() {
        return Ok(Vec::new());
    }
    let signal_slug = settlement.signal.slug();
    let bucket_id = usage_bucket_id(settlement.now);
    let mut keys: Vec<String> = settlement
        .scopes
        .iter()
        .map(|scope| {
            budget_day_key(
                settlement.day_id,
                scope.scope,
                &scope.scope_id,
                signal_slug,
            )
        })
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
    let used: Vec<i64> = run_lua(client, SETTLE_LUA_SCRIPT, settle_script_sha(), keys, args)
        .await?
        .convert()?;
    Ok(used
        .into_iter()
        .map(|bytes| u64::try_from(bytes).unwrap_or(0))
        .collect())
}

/// A command on one key.
fn command(name: &'static str) -> CustomCommand {
    CustomCommand::new_static(name, ClusterHash::FirstKey, false)
}

/// What each of `scopes` has used of `signal` on `day_id`, in their order
/// (`readDayCounters`, its used bytes).
pub async fn read_used_bytes(
    client: &Client,
    day_id: &str,
    signal: BudgetSignal,
    scopes: &[(&'static str, String)],
) -> Result<Vec<u64>, fred::error::Error> {
    let pipeline = client.pipeline();
    for (scope, scope_id) in scopes {
        let _: () = pipeline
            .custom(
                command("HGET"),
                vec![
                    budget_day_key(day_id, scope, scope_id, signal.slug()),
                    "used".to_string(),
                ],
            )
            .await?;
    }
    let used: Vec<Option<String>> = pipeline.all().await?;
    Ok(used
        .into_iter()
        .map(|bytes| {
            bytes
                .and_then(|bytes| bytes.parse::<i64>().ok())
                .and_then(|bytes| u64::try_from(bytes).ok())
                .unwrap_or(0)
        })
        .collect())
}

/// Every project that counted usage in a bucket, each once
/// (`listUsageProjects`).
pub async fn list_usage_projects(
    client: &Client,
    bucket_id: i64,
) -> Result<Vec<String>, fred::error::Error> {
    let key = usage_active_set_key(bucket_id);
    let mut projects: Vec<String> = Vec::new();
    let mut cursor = "0".to_string();
    loop {
        let (next, batch): (String, Vec<String>) = client
            .custom(
                command("SSCAN"),
                vec![
                    key.clone(),
                    cursor,
                    "COUNT".to_string(),
                    USAGE_SCAN_COUNT.to_string(),
                ],
            )
            .await?;
        projects.extend(batch.into_iter().filter(|project| !project.is_empty()));
        if next == "0" {
            break;
        }
        cursor = next;
    }
    projects.sort();
    projects.dedup();
    Ok(projects)
}

/// What each project's resources counted in a bucket, in the projects'
/// order (`readUsage`).
pub async fn read_usage(
    client: &Client,
    bucket_id: i64,
    project_ids: &[String],
) -> Result<Vec<Vec<UsageEntry>>, fred::error::Error> {
    let pipeline = client.pipeline();
    for project_id in project_ids {
        let _: () = pipeline
            .custom(
                command("HGETALL"),
                vec![usage_key(bucket_id, project_id)],
            )
            .await?;
    }
    let hashes: Vec<HashMap<String, String>> = pipeline.all().await?;
    Ok(hashes
        .into_iter()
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
    client: &Client,
    bucket_id: i64,
    project_ids: &[String],
) -> Result<(), fred::error::Error> {
    if project_ids.is_empty() {
        return Ok(());
    }
    let pipeline = client.pipeline();
    for project_id in project_ids {
        let _: () = pipeline
            .custom(command("DEL"), vec![usage_key(bucket_id, project_id)])
            .await?;
        let _: () = pipeline
            .custom(
                command("SREM"),
                vec![usage_active_set_key(bucket_id), project_id.clone()],
            )
            .await?;
    }
    let _: Vec<i64> = pipeline.all().await?;
    Ok(())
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
        assert_eq!(
            usage_bucket_id(usage_bucket_start(bucket + 1)),
            bucket + 1
        );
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
