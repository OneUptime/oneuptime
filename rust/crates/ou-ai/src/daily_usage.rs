//! Today's AI usage of a project, kept as running counters in Valkey, as Node's
//! `AiDailyUsageCounter` keeps them (#12384) - the same keys, fields and scripts, so the
//! Node and Rust servers of one installation count one day together:
//!
//! ```text
//! ai:daily-usage:<day>:project:<projectId>   every call's tokens, and the cents billed
//! ai:daily-usage:<day>:incident:<projectId>  the incident lane's tokens
//! ai:daily-usage:<day>:alert:<projectId>     the alert lane's tokens
//! ```
//!
//! A hash holds, for each model, its tokens (`t:` and the model's name as JSON), those read
//! from the provider's prompt cache (`r:`) and those written to it (`w:`), and the billed
//! cents (`c`). A call that completes adds to the day's hashes that exist; a check reads the
//! hash, builds it from the AI Logs when there is none, and sums the AI Logs again at most once
//! a minute on any server, raising every field below them and never lowering one. Without
//! Valkey every check sums the AI Logs, as it always did (the reads answer `None`).

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};

use chrono::{DateTime, Utc};
use fred::clients::Client;
use fred::interfaces::{ClientLike, LuaInterface};
use fred::types::Value as ValkeyValue;
use ou_db_pg::DbError;
use sha1::{Digest, Sha1};
use uuid::Uuid;

use crate::daily_limits::day_start;
use crate::governance::AiDailyUsageLane;
use crate::store::AiDayUsage;
use crate::tokens::{count_all, to_token_count, AiTokenUsageSum};

/// What every key of the counters starts with.
pub const AI_DAILY_USAGE_KEY_PREFIX: &str = "ai:daily-usage:";

/// How often a check sums the AI Logs again, on any server.
pub const AI_DAILY_USAGE_RECONCILE_EVERY_MS: u64 = 60 * 1000;

/// How long a day's hash lives after it was last summed: past its day.
pub const AI_DAILY_USAGE_TTL_SECONDS: u64 = 48 * 60 * 60;

/// Node's `AI_DAILY_USAGE_READ_SCRIPT`, to the byte: a day's hash, and whether to sum it again.
pub const AI_DAILY_USAGE_READ_SCRIPT: &str = "
local fields = redis.call('HGETALL', KEYS[1])
if #fields == 0 then
  return {0}
end
local state = 2
if redis.call('SET', KEYS[2], '1', 'NX', 'PX', ARGV[1]) then
  state = 1
end
local reply = {state}
for i = 1, #fields do
  reply[i + 1] = fields[i]
end
return reply
";

/// Node's `AI_DAILY_USAGE_MERGE_SCRIPT`: raises a day's hash to what the AI Logs say.
pub const AI_DAILY_USAGE_MERGE_SCRIPT: &str = "
for i = 3, #ARGV, 2 do
  local value = tonumber(ARGV[i + 1]) or 0
  local current = tonumber(redis.call('HGET', KEYS[1], ARGV[i]) or '0') or 0
  if value > current then
    redis.call('HSET', KEYS[1], ARGV[i], ARGV[i + 1])
  end
end
redis.call('HSETNX', KEYS[1], 'n', '1')
redis.call('EXPIRE', KEYS[1], ARGV[1])
redis.call('SET', KEYS[2], '1', 'PX', ARGV[2])
return redis.call('HGETALL', KEYS[1])
";

/// Node's `AI_DAILY_USAGE_RECORD_SCRIPT`: counts a completed call in the day's hashes that
/// exist.
pub const AI_DAILY_USAGE_RECORD_SCRIPT: &str = "
local shared = tonumber(ARGV[1])
for k = 1, #KEYS do
  if redis.call('EXISTS', KEYS[k]) == 1 then
    for i = 2, 1 + shared * 2, 2 do
      redis.call('HINCRBY', KEYS[k], ARGV[i], ARGV[i + 1])
    end
    if k == 1 then
      for i = 2 + shared * 2, #ARGV, 2 do
        redis.call('HINCRBY', KEYS[k], ARGV[i], ARGV[i + 1])
      end
    end
  end
end
return 1
";

const TOKENS_FIELD: &str = "t:";
const CACHE_READ_FIELD: &str = "r:";
const CACHE_WRITE_FIELD: &str = "w:";
const BILLED_CENTS_FIELD: &str = "c";

/// The read script's states: no hash (the caller builds it), and sum the AI Logs again.
const NO_HASH: i64 = 0;
const SUM_AGAIN: i64 = 1;

/// One line a minute while Valkey fails: enough to see it, not to bury it.
const UNAVAILABLE_LOG_INTERVAL_MS: i64 = 60 * 1000;

static UNAVAILABLE_LAST_LOGGED_AT: AtomicI64 = AtomicI64::new(i64::MIN);

/// The AI Logs' own sum of a day, run only when a hash is built or summed again.
type SumOfAiLogs<'a> = Pin<Box<dyn Future<Output = Result<AiDayUsage, DbError>> + Send + 'a>>;

/// One model call that completed, as its AI Log records it (`AiDailyUsageCall`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiDailyUsageCall {
    /// The project it was made for.
    pub project_id: Uuid,
    /// When it completed: the UTC day it counts in.
    pub now: DateTime<Utc>,
    /// The model (`LlmLog.modelName`).
    pub model_name: Option<String>,
    /// Its tokens.
    pub total_tokens: i64,
    /// Those read from the provider's prompt cache.
    pub cached_input_tokens: i64,
    /// Those written to it.
    pub cache_creation_tokens: i64,
    /// What was billed for it (`costInUSDCents` when `wasBilled`, else 0).
    pub billed_cost_in_usd_cents: i64,
    /// The lanes its tokens count in (`get_daily_usage_lanes`).
    pub lanes: Vec<AiDailyUsageLane>,
}

/// The day's running counters in Valkey, or none (`AiDailyUsageCounter`).
#[derive(Clone)]
pub struct AiDailyUsageCounter {
    client: Option<Client>,
}

impl std::fmt::Debug for AiDailyUsageCounter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiDailyUsageCounter")
            .field("on_valkey", &self.client.is_some())
            .finish()
    }
}

/// The UTC day `at` falls in, as the keys name it: `2026-12-03` (`getDayId`).
pub fn day_id(at: DateTime<Utc>) -> String {
    day_start(at).format("%Y-%m-%d").to_string()
}

/// The project's hash of the day `day_id` (`getProjectKey`).
pub fn project_key(project_id: Uuid, day_id: &str) -> String {
    format!("{AI_DAILY_USAGE_KEY_PREFIX}{day_id}:project:{project_id}")
}

/// A lane's hash of the day `day_id` (`getLaneKey`); none for the project's own lane, which
/// is the project's hash.
pub fn lane_key(project_id: Uuid, lane: AiDailyUsageLane, day_id: &str) -> Option<String> {
    let lane = match lane {
        AiDailyUsageLane::Incident => "incident",
        AiDailyUsageLane::Alert => "alert",
        AiDailyUsageLane::Project => return None,
    };
    Some(format!(
        "{AI_DAILY_USAGE_KEY_PREFIX}{day_id}:{lane}:{project_id}"
    ))
}

/// Set while `hash_key` was summed within the last minute (`getMarkerKey`).
pub fn marker_key(hash_key: &str) -> String {
    format!("{hash_key}:summed")
}

/// A model's name as a field names it: JSON, so a call that named no model is `null`
/// (`toModelField`).
fn to_model_field(model_name: Option<&str>) -> String {
    serde_json::to_string(&model_name).unwrap_or_default()
}

/// A field's model again (`fromModelField`): text that is not JSON is the name itself.
fn from_model_field(model: &str) -> Option<String> {
    match serde_json::from_str::<serde_json::Value>(model) {
        Ok(serde_json::Value::String(name)) => Some(name),
        Ok(_) => None,
        Err(_) => Some(model.to_string()),
    }
}

/// A whole, positive amount as a field/amount pair; none is left out (`pushAmount`).
fn push_amount(pairs: &mut Vec<String>, field: String, amount: i64) {
    if amount > 0 {
        pairs.push(field);
        pairs.push(amount.to_string());
    }
}

/// A day's usage as the hash keeps it, field/value pairs (`toFields`).
fn to_fields(usage: &AiDayUsage, with_billed_cents: bool) -> Vec<String> {
    let mut fields = Vec::new();
    for sum in &usage.by_model {
        let model = to_model_field(sum.model_name.as_deref());
        let amount = |tokens: u64| i64::try_from(tokens).unwrap_or(i64::MAX);
        push_amount(
            &mut fields,
            format!("{TOKENS_FIELD}{model}"),
            amount(sum.total_tokens),
        );
        push_amount(
            &mut fields,
            format!("{CACHE_READ_FIELD}{model}"),
            amount(sum.cached_input_tokens),
        );
        push_amount(
            &mut fields,
            format!("{CACHE_WRITE_FIELD}{model}"),
            amount(sum.cache_creation_tokens),
        );
    }
    if with_billed_cents {
        push_amount(
            &mut fields,
            BILLED_CENTS_FIELD.to_string(),
            usage.billed_cost_in_usd_cents,
        );
    }
    fields
}

/// A reply's value as text.
fn text_of(value: &ValkeyValue) -> String {
    value.as_string().unwrap_or_default()
}

/// A hash's fields (a flat field, value, ... list) as a day's usage (`toUsage`).
fn to_usage(fields: &[ValkeyValue]) -> AiDayUsage {
    let mut usage = AiDayUsage::default();
    for [field, value] in fields.as_chunks::<2>().0 {
        let (field, value) = (text_of(field), to_token_count(&text_of(value)));
        if field == BILLED_CENTS_FIELD {
            usage.billed_cost_in_usd_cents = i64::try_from(value).unwrap_or(i64::MAX);
            continue;
        }
        let Some((part, model)) = [TOKENS_FIELD, CACHE_READ_FIELD, CACHE_WRITE_FIELD]
            .into_iter()
            .find_map(|part| field.strip_prefix(part).map(|model| (part, model)))
        else {
            continue;
        };
        let model_name = from_model_field(model);
        let at = match usage
            .by_model
            .iter()
            .position(|sum| sum.model_name == model_name)
        {
            Some(at) => at,
            None => {
                usage.by_model.push(AiTokenUsageSum {
                    model_name,
                    ..AiTokenUsageSum::default()
                });
                usage.by_model.len() - 1
            }
        };
        let sum = &mut usage.by_model[at];
        match part {
            TOKENS_FIELD => sum.total_tokens = value,
            CACHE_READ_FIELD => sum.cached_input_tokens = value,
            _ => sum.cache_creation_tokens = value,
        }
    }
    usage
}

fn sha1_hex(script: &str) -> String {
    hex::encode(Sha1::digest(script.as_bytes()))
}

/// Logs that Valkey failed, once a minute at most (`logUnavailable`).
fn log_unavailable(message: &str, error: &fred::error::Error) {
    let now = Utc::now().timestamp_millis();
    let last = UNAVAILABLE_LAST_LOGGED_AT.load(Ordering::Relaxed);
    if now.saturating_sub(last) < UNAVAILABLE_LOG_INTERVAL_MS {
        return;
    }
    UNAVAILABLE_LAST_LOGGED_AT.store(now, Ordering::Relaxed);
    tracing::warn!(%error, "{message}");
}

impl AiDailyUsageCounter {
    /// Counters in the Valkey `client` reaches.
    pub fn on_valkey(client: Client) -> Self {
        Self {
            client: Some(client),
        }
    }

    /// No counters: every check sums the AI Logs.
    pub fn without_valkey() -> Self {
        Self { client: None }
    }

    fn connected(&self) -> Option<&Client> {
        self.client.as_ref().filter(|client| client.is_connected())
    }

    /// Runs `script` on `client`: EVALSHA, and EVAL the first time a server sees the script
    /// (NOSCRIPT), so the script crosses the wire once per Valkey restart, not per call
    /// (`runScript`).
    pub async fn run_script(
        client: &Client,
        script: &str,
        keys: Vec<String>,
        args: Vec<String>,
    ) -> Result<ValkeyValue, fred::error::Error> {
        match client
            .evalsha::<ValkeyValue, _, _, _>(sha1_hex(script), keys.clone(), args.clone())
            .await
        {
            Err(error) if error.details().contains("NOSCRIPT") => {
                client.eval(script, keys, args).await
            }
            answer => answer,
        }
    }

    /// Counts a completed call in its day's hashes, on every server at once (`recordCall`).
    /// Never fails: a call that could not be counted is counted at the next sum, from its AI
    /// Log.
    pub async fn record_call(&self, call: &AiDailyUsageCall) {
        let Some(client) = self.connected() else {
            return;
        };
        let model = to_model_field(call.model_name.as_deref());
        let mut every_hash = Vec::new();
        let mut project_hash_only = Vec::new();
        push_amount(
            &mut every_hash,
            format!("{TOKENS_FIELD}{model}"),
            call.total_tokens,
        );
        push_amount(
            &mut every_hash,
            format!("{CACHE_READ_FIELD}{model}"),
            call.cached_input_tokens,
        );
        push_amount(
            &mut every_hash,
            format!("{CACHE_WRITE_FIELD}{model}"),
            call.cache_creation_tokens,
        );
        push_amount(
            &mut project_hash_only,
            BILLED_CENTS_FIELD.to_string(),
            call.billed_cost_in_usd_cents,
        );
        if every_hash.is_empty() && project_hash_only.is_empty() {
            return;
        }
        let day = day_id(call.now);
        let keys: Vec<String> = std::iter::once(project_key(call.project_id, &day))
            .chain(
                call.lanes
                    .iter()
                    .filter_map(|lane| lane_key(call.project_id, *lane, &day)),
            )
            .collect();
        let args: Vec<String> = std::iter::once((every_hash.len() / 2).to_string())
            .chain(every_hash)
            .chain(project_hash_only)
            .collect();
        if let Err(error) = Self::run_script(client, AI_DAILY_USAGE_RECORD_SCRIPT, keys, args).await
        {
            log_unavailable(
                "AI: could not count an AI call in today's usage in Valkey; the next sum of the AI Logs counts it",
                &error,
            );
        }
    }

    /// The project's usage today - every call's tokens, counted, and the cents billed
    /// (`readProjectDay`). `sum_ai_logs` is the AI Logs' own sum, run when the hash has to be
    /// built or summed again. `None` without Valkey: the caller sums the AI Logs itself.
    pub async fn read_project_day<F, Fut>(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
        sum_ai_logs: F,
    ) -> Result<Option<(u64, i64)>, DbError>
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = Result<AiDayUsage, DbError>> + Send,
    {
        let sum: SumOfAiLogs<'_> = Box::pin(async move { sum_ai_logs().await });
        let key = project_key(project_id, &day_id(now));
        let usage = self.read_day(key, sum, true).await?;
        Ok(usage.map(|usage| (count_all(&usage.by_model), usage.billed_cost_in_usd_cents)))
    }

    /// A lane's tokens today, counted, as `read_project_day` reads the project's
    /// (`readLaneDay`).
    pub async fn read_lane_day<F, Fut>(
        &self,
        project_id: Uuid,
        lane: AiDailyUsageLane,
        now: DateTime<Utc>,
        sum_ai_logs: F,
    ) -> Result<Option<u64>, DbError>
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = Result<Vec<AiTokenUsageSum>, DbError>> + Send,
    {
        let sum: SumOfAiLogs<'_> = Box::pin(async move {
            let by_model = sum_ai_logs().await?;
            Ok(AiDayUsage {
                by_model,
                billed_cost_in_usd_cents: 0,
            })
        });
        self.read_lane(project_id, lane, now, sum).await
    }

    async fn read_lane(
        &self,
        project_id: Uuid,
        lane: AiDailyUsageLane,
        now: DateTime<Utc>,
        sum: SumOfAiLogs<'_>,
    ) -> Result<Option<u64>, DbError> {
        let Some(key) = lane_key(project_id, lane, &day_id(now)) else {
            return Ok(None);
        };
        let usage = self.read_day(key, sum, false).await?;
        Ok(usage.map(|usage| count_all(&usage.by_model)))
    }

    async fn read_day(
        &self,
        key: String,
        sum_ai_logs: SumOfAiLogs<'_>,
        with_billed_cents: bool,
    ) -> Result<Option<AiDayUsage>, DbError> {
        let Some(client) = self.connected() else {
            return Ok(None);
        };
        let marker = marker_key(&key);
        let reply = match Self::run_script(
            client,
            AI_DAILY_USAGE_READ_SCRIPT,
            vec![key.clone(), marker.clone()],
            vec![AI_DAILY_USAGE_RECONCILE_EVERY_MS.to_string()],
        )
        .await
        .and_then(ValkeyValue::convert::<Vec<ValkeyValue>>)
        {
            Ok(reply) => reply,
            Err(error) => {
                log_unavailable(
                    "AI: could not read today's AI usage from Valkey; the daily AI limits are checked against the AI Logs",
                    &error,
                );
                return Ok(None);
            }
        };
        let state = reply.first().map_or(NO_HASH, |state| {
            text_of(state).trim().parse::<i64>().unwrap_or(-1)
        });
        let counted = reply.get(1..).unwrap_or_default();
        if state != NO_HASH && state != SUM_AGAIN {
            return Ok(Some(to_usage(counted)));
        }
        let summed = match sum_ai_logs.await {
            Ok(summed) => summed,
            // Nothing to fall back on: an error here is the check's, as it was.
            Err(error) if state == NO_HASH => return Err(error),
            Err(error) => {
                // The hash still counts every call since it was last summed.
                tracing::error!(
                    %error,
                    "AI: could not sum today's AI Logs again; the running count in Valkey is used"
                );
                return Ok(Some(to_usage(counted)));
            }
        };
        let args: Vec<String> = [
            AI_DAILY_USAGE_TTL_SECONDS.to_string(),
            AI_DAILY_USAGE_RECONCILE_EVERY_MS.to_string(),
        ]
        .into_iter()
        .chain(to_fields(&summed, with_billed_cents))
        .collect();
        match Self::run_script(client, AI_DAILY_USAGE_MERGE_SCRIPT, vec![key, marker], args)
            .await
            .and_then(ValkeyValue::convert::<Vec<ValkeyValue>>)
        {
            Ok(merged) => Ok(Some(to_usage(&merged))),
            Err(error) => {
                log_unavailable(
                    "AI: could not keep today's AI usage in Valkey; this check used the AI Logs' sum",
                    &error,
                );
                Ok(Some(summed))
            }
        }
    }
}
