//! What Node's on-call workers keep in Valkey about the policy runs they page, read and written
//! here under Node's keys and in Node's JSON, so a run either server started is settled by
//! either. Each is kept as `GlobalCache` keeps a string: under `<namespace>-<key>`, with its
//! moments in milliseconds since the epoch, for six hours.
//!
//! - The pages again in flight (`OnCallPageAgainClaimsInFlight`): every page again a page-again
//!   tick claimed and has not yet seen through, under one key, by the run whose clock it stopped.
//! - The escalation levels in flight (`OnCallLevelsInFlight`): the level a run is paging, one key
//!   a run, kept from just after its rule is recorded until every person it names was paged.
//! - The runs whose "started" feed entry is still to be written (`OnCallRunStartedFeedPending`).
//!
//! Nothing here fails what calls it, as in Node: a Valkey that cannot be read reads as nothing
//! kept, and one that cannot be written keeps nothing.

use chrono::{DateTime, TimeZone, Utc};
use futures::future::{join_all, BoxFuture};
use ou_cache::{CacheBackend, CacheError};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::time::Duration;
use uuid::Uuid;

/// How long each of these is kept (`CACHE_EXPIRES_IN_SECONDS`): six hours, far longer than any
/// level takes to page or any page again takes to start.
pub const KEPT_FOR: Duration = Duration::from_secs(6 * 60 * 60);

/// Where the pages again in flight are kept, all under [`PAGES_AGAIN_IN_FLIGHT_KEY`].
pub const PAGES_AGAIN_IN_FLIGHT_NAMESPACE: &str = "on-call-pages-again-in-flight";

/// The one key the pages again in flight are kept under.
pub const PAGES_AGAIN_IN_FLIGHT_KEY: &str = "claims";

/// Where the escalation levels in flight are kept, one key a run: its id.
pub const LEVELS_IN_FLIGHT_NAMESPACE: &str = "on-call-levels-in-flight";

/// Where the escalation move-ons in flight are kept, one key a run: its id (`OnCallMoveOnsInFlight`).
pub const MOVE_ONS_IN_FLIGHT_NAMESPACE: &str = "on-call-move-ons-in-flight";

/// How long after its claim a move-on is left to finish before being given back (`GIVE_BACK_AFTER_MS`).
pub const MOVE_ON_GIVE_BACK_AFTER_MS: i64 = 2 * 60 * 1000;

/// Tick cadence slack subtracted from [`MOVE_ON_GIVE_BACK_AFTER_MS`] (`TICK_SLACK_MS`, issue #8515).
pub const MOVE_ON_TICK_SLACK_MS: i64 = 30 * 1000;

/// How long an escalation level in flight may show no heartbeat before being resumed (`RESUME_AFTER_MS`).
pub const LEVEL_RESUME_AFTER_MS: i64 = 2 * 60 * 1000;

/// Where the runs whose "started" feed entry is pending are kept, one key a run: its id.
pub const STARTED_FEEDS_PENDING_NAMESPACE: &str = "on-call-run-started-feed-pending";

/// How many failed tries before a broken feed is given up on so the run keeps paging
/// (`ON_CALL_RUN_STARTED_FEED_MAX_TRIES`).
pub const ON_CALL_RUN_STARTED_FEED_MAX_TRIES: u32 = 10;

/// The schedules a send a level timed may name (`NotificationSchedule`).
const NOTIFICATION_SCHEDULES: [&str; 4] = ["rule_wait", "repeat", "escalation", "policy_repeat"];

/// What a page's start may say it started from (`OnCallPageStart`).
const PAGE_STARTS: [&str; 3] = ["monitor_data_received", "record_created", "page_started"];

/// A page's start that is neither a monitor's data nor a record's creation: a worker's, or a
/// person's (`OnCallPageStart.PageStarted`).
pub const PAGE_STARTED: &str = "page_started";

/// `GlobalCache`'s key of `key` in `namespace`.
pub fn cache_key(namespace: &str, key: &str) -> String {
    format!("{namespace}-{key}")
}

/// A moment as Node keeps one: a positive, finite number of milliseconds since the epoch.
fn moment(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let millis = value?.as_f64()?;
    if !millis.is_finite() || millis <= 0.0 {
        return None;
    }
    Utc.timestamp_millis_opt(millis.trunc() as i64).single()
}

/// Text Node keeps, or `None` for anything else, the empty text included (`textOrNull`).
fn text(value: Option<&Value>) -> Option<String> {
    value?
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// What Valkey holds under `key`, or `None` for nothing, an empty value, or a Valkey that cannot
/// be read (`GlobalCache.getString`, whose callers here read a failure as nothing kept).
async fn read_kept(cache: &dyn CacheBackend, key: &str, what: &str) -> Option<String> {
    match cache.get(key).await {
        Ok(value) => value.filter(|value| !value.is_empty()),
        Err(err) => {
            tracing::debug!(error = %err, "Could not read {what}; reading none");
            None
        }
    }
}

/// Keeps `value` under `key` for [`KEPT_FOR`]; a Valkey that cannot be written keeps nothing.
async fn keep(cache: &dyn CacheBackend, key: &str, value: String, what: &str) {
    if let Err(err) = cache.set(key, value, KEPT_FOR).await {
        tracing::debug!(error = %err, "Could not keep {what}");
    }
}

/// A page again a page-again tick claimed (it stopped the run's acknowledgement clock) and has
/// not yet seen through (`OnCallPageAgainClaim`).
#[derive(Debug, Clone, PartialEq)]
pub struct PageAgainClaim {
    /// When the clock was stopped: the claim.
    pub claimed_at: DateTime<Utc>,
    /// The clock's moment, which a give-back puts back.
    pub clock_started_at: DateTime<Utc>,
    /// The page again's number among its record's pages again by its policy.
    pub page_again_number: f64,
    /// The rule it starts at; none for its policy's first.
    pub start_at_rule_id: Option<String>,
    /// Who acknowledged the record, whom it pages first.
    pub acknowledged_by_user_id: Option<String>,
    /// Its timeout's minutes, for its status message.
    pub minutes: f64,
    /// When it was due.
    pub due_at: DateTime<Utc>,
    /// Its run, once written.
    pub page_again_run_id: Option<String>,
}

impl PageAgainClaim {
    /// Serializes the claim in Node's exact Valkey JSON shape (`OnCallPageAgainClaims.toKept`).
    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert(
            "claimedAt".into(),
            json!(self.claimed_at.timestamp_millis()),
        );
        obj.insert(
            "clockStartedAt".into(),
            json!(self.clock_started_at.timestamp_millis()),
        );
        obj.insert(
            "pageAgainNumber".into(),
            js::number_value(self.page_again_number),
        );
        if let Some(ref rule_id) = self.start_at_rule_id {
            obj.insert("startAtRuleId".into(), json!(rule_id));
        }
        if let Some(ref uid) = self.acknowledged_by_user_id {
            obj.insert("acknowledgedByUserId".into(), json!(uid));
        }
        obj.insert("minutes".into(), js::number_value(self.minutes));
        obj.insert("dueAt".into(), json!(self.due_at.timestamp_millis()));
        if let Some(ref run_id) = self.page_again_run_id {
            obj.insert("pageAgainRunId".into(), json!(run_id));
        }
        Value::Object(obj)
    }

    /// The start of the page again it claimed, kept in flight until its first level is recorded
    /// (`getPageAgainStart`), so that whoever starts it in its place knows where, and whom to
    /// page first. A page is never due later than `now` (`OnCallPageTiming.getDueMoment`).
    pub(crate) fn start_in_flight(&self, now: DateTime<Utc>) -> LevelInFlight {
        LevelInFlight {
            rule_id: self.start_at_rule_id.clone().unwrap_or_default(),
            started_at: now,
            heartbeat_at: now,
            stopped: false,
            first_user_ids: self.acknowledged_by_user_id.iter().cloned().collect(),
            scheduled_send: None,
            page_start: Some(PageStart {
                started_at: self.due_at.min(now),
                start: PAGE_STARTED.to_string(),
            }),
            page_again: Some(PageAgainInFlight {
                start_at_rule_id: self.start_at_rule_id.clone(),
                acknowledged_by_user_id: self.acknowledged_by_user_id.clone(),
                minutes: self.minutes,
            }),
        }
    }

    /// The claim `entry` keeps, or `None` for one that is not a claim (`fromKept`).
    fn from_kept(entry: &Value) -> Option<Self> {
        Some(Self {
            claimed_at: moment(entry.get("claimedAt"))?,
            clock_started_at: moment(entry.get("clockStartedAt"))?,
            due_at: moment(entry.get("dueAt"))?,
            page_again_number: entry.get("pageAgainNumber")?.as_f64()?,
            minutes: entry.get("minutes")?.as_f64()?,
            start_at_rule_id: text(entry.get("startAtRuleId")),
            acknowledged_by_user_id: text(entry.get("acknowledgedByUserId")),
            page_again_run_id: text(entry.get("pageAgainRunId")),
        })
    }
}

/// Every page again in flight, by the run whose clock it stopped, in the order Valkey's JSON
/// names them (`OnCallPageAgainClaims.readAll`). None when Valkey cannot be read, and none of
/// what it holds that is not a claim.
pub async fn pages_again_in_flight(cache: &dyn CacheBackend) -> Vec<(String, PageAgainClaim)> {
    read_pages_again(cache).await.unwrap_or_else(|error| {
        tracing::debug!(%error, "Could not read the pages again in flight; reading none");
        Vec::new()
    })
}

/// What Valkey holds of them (`OnCallPageAgainClaims.readKept`); an error when it cannot be read.
async fn read_pages_again(
    cache: &dyn CacheBackend,
) -> Result<Vec<(String, PageAgainClaim)>, CacheError> {
    let key = cache_key(PAGES_AGAIN_IN_FLIGHT_NAMESPACE, PAGES_AGAIN_IN_FLIGHT_KEY);
    let value = cache.get(&key).await?.unwrap_or_default();
    let Ok(Entries(kept)) = serde_json::from_str::<Entries>(&value) else {
        return Ok(Vec::new());
    };
    Ok(kept
        .into_iter()
        .filter_map(|(run, entry)| Some((run, PageAgainClaim::from_kept(&entry)?)))
        .collect())
}

/// Changes what Valkey holds of them, when `change` says that it changed something
/// (`OnCallPageAgainClaims.write`). A read that fails writes nothing: written over what could not
/// be read, the other pages again in flight would be lost, and nobody reminded.
async fn change_pages_again(
    cache: &dyn CacheBackend,
    change: impl FnOnce(&mut Vec<(String, PageAgainClaim)>) -> bool,
) {
    let mut all = match read_pages_again(cache).await {
        Ok(all) => all,
        Err(error) => {
            tracing::debug!(%error, "Could not read the pages again in flight; changing none");
            return;
        }
    };
    if !change(&mut all) {
        return;
    }
    let key = cache_key(PAGES_AGAIN_IN_FLIGHT_NAMESPACE, PAGES_AGAIN_IN_FLIGHT_KEY);
    if all.is_empty() {
        if let Err(err) = cache.delete(&key).await {
            tracing::debug!(error = %err, "Could not delete empty pages-again-in-flight key");
        }
        return;
    }
    let kept: Map<String, Value> = all
        .into_iter()
        .map(|(run, claim)| (run, claim.to_json()))
        .collect();
    let kept = Value::Object(kept).to_string();
    keep(cache, &key, kept, "the pages again in flight").await;
}

/// Records or updates `claim` for `run_id` in Valkey (`OnCallPageAgainClaims.keep`).
pub async fn keep_page_again_claim(cache: &dyn CacheBackend, run_id: &str, claim: &PageAgainClaim) {
    change_pages_again(cache, |all| {
        let kept = all
            .iter_mut()
            .find(|(id, _)| id.eq_ignore_ascii_case(run_id));
        match kept {
            Some((_, kept)) => *kept = claim.clone(),
            None => all.push((run_id.to_string(), claim.clone())),
        }
        true
    })
    .await;
}

/// Removes `run_id` from the pages-again-in-flight map (`OnCallPageAgainClaims.forget`).
pub async fn forget_page_again_claim(cache: &dyn CacheBackend, run_id: &str) {
    change_pages_again(cache, |all| {
        let before = all.len();
        all.retain(|(id, _)| !id.eq_ignore_ascii_case(run_id));
        all.len() < before
    })
    .await;
}

/// A JSON object's entries in the order its text names them, a key named twice keeping its
/// first place and its last value, as `JSON.parse` keeps them (serde_json's map sorts them).
struct Entries(Vec<(String, Value)>);

impl<'de> serde::Deserialize<'de> for Entries {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(EntriesVisitor)
    }
}

/// Reads [`Entries`].
struct EntriesVisitor;

impl<'de> serde::de::Visitor<'de> for EntriesVisitor {
    type Value = Entries;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Entries, A::Error> {
        let mut entries: Vec<(String, Value)> = Vec::new();
        while let Some((key, value)) = map.next_entry::<String, Value>()? {
            match entries.iter_mut().find(|(named, _)| *named == key) {
                Some(entry) => entry.1 = value,
                None => entries.push((key, value)),
            }
        }
        Ok(Entries(entries))
    }
}

/// A page again's start, kept before its rule is recorded (`OnCallPageAgainInFlight`).
#[derive(Debug, Clone, PartialEq)]
pub struct PageAgainInFlight {
    /// Where it starts; none for its policy's first rule.
    pub start_at_rule_id: Option<String>,
    /// Who acknowledged, whom it pages first.
    pub acknowledged_by_user_id: Option<String>,
    /// Its timeout's minutes, for its status message.
    pub minutes: f64,
}

/// A send a level timed from the wait before it (`scheduledSend`).
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledSend {
    /// When the wait before it ran out.
    pub due_at: DateTime<Utc>,
    /// Which wait it was (`NotificationSchedule`: `rule_wait`, `repeat`, `escalation` or
    /// `policy_repeat`).
    pub schedule: String,
}

/// A page's start (`OnCallPageStartMoment`).
#[derive(Debug, Clone, PartialEq)]
pub struct PageStart {
    /// When it started.
    pub started_at: DateTime<Utc>,
    /// What it started from (`OnCallPageStart`: `monitor_data_received`, `record_created` or
    /// `page_started`).
    pub start: String,
}

/// An escalation level while it pages its people (`OnCallLevelInFlight`).
#[derive(Debug, Clone, PartialEq)]
pub struct LevelInFlight {
    /// The level's escalation rule; empty for a page again's start that names none.
    pub rule_id: String,
    /// When it started paging.
    pub started_at: DateTime<Utc>,
    /// The last sign of life of whoever pages it.
    pub heartbeat_at: DateTime<Utc>,
    /// Its paging failed part way: it is resumed at the run's next try.
    pub stopped: bool,
    /// People it pages before its own: a page again's acknowledger.
    pub first_user_ids: Vec<String>,
    /// How its pages were timed, when from the wait before it.
    pub scheduled_send: Option<ScheduledSend>,
    /// How its pages were timed, when from a page's start.
    pub page_start: Option<PageStart>,
    /// A page again's start, before its rule is recorded.
    pub page_again: Option<PageAgainInFlight>,
}

impl LevelInFlight {
    /// The JSON Node keeps the level as (`toCacheValue`).
    pub fn to_cache_value(&self) -> String {
        let mut kept = Map::new();
        kept.insert("ruleId".into(), json!(self.rule_id));
        kept.insert(
            "startedAt".into(),
            json!(self.started_at.timestamp_millis()),
        );
        kept.insert(
            "heartbeatAt".into(),
            json!(self.heartbeat_at.timestamp_millis()),
        );
        kept.insert("stopped".into(), json!(self.stopped));
        if !self.first_user_ids.is_empty() {
            kept.insert("firstUserIds".into(), json!(self.first_user_ids));
        }
        if let Some(send) = &self.scheduled_send {
            kept.insert(
                "scheduledSend".into(),
                json!({"dueAt": send.due_at.timestamp_millis(), "schedule": send.schedule}),
            );
        }
        if let Some(start) = &self.page_start {
            kept.insert(
                "pageStart".into(),
                json!({"startedAt": start.started_at.timestamp_millis(), "start": start.start}),
            );
        }
        if let Some(again) = &self.page_again {
            kept.insert(
                "pageAgain".into(),
                json!({
                    "startAtRuleId": again.start_at_rule_id,
                    "acknowledgedByUserId": again.acknowledged_by_user_id,
                    "minutes": js::number_value(again.minutes),
                }),
            );
        }
        Value::Object(kept).to_string()
    }

    /// The level `value` keeps, or `None` for nothing, or for something that is not a level
    /// (`fromCacheValue`).
    pub fn from_cache_value(value: &str) -> Option<Self> {
        let kept = serde_json::from_str::<Value>(value).ok()?;
        let rule_id = kept.get("ruleId")?.as_str()?.to_string();
        let started_at = moment(kept.get("startedAt"))?;
        let heartbeat_at = moment(kept.get("heartbeatAt"))?;
        let page_again = kept.get("pageAgain").and_then(|again| {
            let minutes = again.get("minutes")?.as_f64()?;
            Some(PageAgainInFlight {
                start_at_rule_id: text(again.get("startAtRuleId")),
                acknowledged_by_user_id: text(again.get("acknowledgedByUserId")),
                minutes,
            })
        });
        // Only a page again's start may name no rule.
        if rule_id.is_empty() && page_again.is_none() {
            return None;
        }
        let first_user_ids = kept
            .get("firstUserIds")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| text(Some(id)))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let scheduled_send = kept.get("scheduledSend").and_then(|send| {
            let schedule = send.get("schedule")?.as_str()?;
            let due_at = moment(send.get("dueAt"))?;
            NOTIFICATION_SCHEDULES
                .contains(&schedule)
                .then(|| ScheduledSend {
                    due_at,
                    schedule: schedule.to_string(),
                })
        });
        let page_start = kept.get("pageStart").and_then(|start| {
            let begun = start.get("start")?.as_str()?;
            let started_at = moment(start.get("startedAt"))?;
            PAGE_STARTS.contains(&begun).then(|| PageStart {
                started_at,
                start: begun.to_string(),
            })
        });
        Some(Self {
            rule_id,
            started_at,
            heartbeat_at,
            stopped: kept.get("stopped") == Some(&Value::Bool(true)),
            first_user_ids,
            scheduled_send,
            page_start,
            page_again,
        })
    }

    /// Whether a level in flight never finished paging and should be resumed now
    /// (`OnCallLevels.isToResume`): stopped, or no heartbeat for [`LEVEL_RESUME_AFTER_MS`].
    pub fn is_to_resume(&self, now: DateTime<Utc>) -> bool {
        self.stopped
            || now.timestamp_millis() - self.heartbeat_at.timestamp_millis()
                >= LEVEL_RESUME_AFTER_MS
    }
}

/// An escalation move-on claim while it is under way (`OnCallMoveOnInFlight`, issue #8410).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveOnInFlight {
    /// The moment the claim wrote on `lastEscalationRuleExecutedAt`.
    pub claimed_at: DateTime<Utc>,
    /// What `lastEscalationRuleExecutedAt` held before the claim, restored on give-back.
    pub previous_last_escalation_rule_executed_at: Option<DateTime<Utc>>,
    /// The escalation rule the run was on when the claim was taken.
    pub last_executed_escalation_rule_id: Option<String>,
    /// The run's repeat pass count when the claim was taken (`onCallPolicyExecutionRepeatCount`).
    pub on_call_policy_execution_repeat_count: Option<i64>,
    /// Whether the claim passes an empty level at once (`passesEmptyLevel`, issue #8515).
    pub passes_empty_level: bool,
}

impl MoveOnInFlight {
    /// Whether this move-on claim has timed out and should be given back now
    /// (`OnCallMoveOns.isToGiveBack`).
    pub fn is_to_give_back(&self, now: DateTime<Utc>) -> bool {
        now.timestamp_millis() - self.claimed_at.timestamp_millis()
            >= MOVE_ON_GIVE_BACK_AFTER_MS - MOVE_ON_TICK_SLACK_MS
    }

    /// The JSON Node keeps the move-on as (`OnCallMoveOns.toCacheValue`).
    pub fn to_cache_value(&self) -> String {
        let mut kept = Map::new();
        kept.insert(
            "claimedAt".into(),
            json!(self.claimed_at.timestamp_millis()),
        );
        kept.insert(
            "previousLastEscalationRuleExecutedAt".into(),
            match self.previous_last_escalation_rule_executed_at {
                Some(dt) => json!(dt.timestamp_millis()),
                None => Value::Null,
            },
        );
        kept.insert(
            "lastExecutedEscalationRuleId".into(),
            match &self.last_executed_escalation_rule_id {
                Some(id) => json!(id),
                None => Value::Null,
            },
        );
        kept.insert(
            "onCallPolicyExecutionRepeatCount".into(),
            match self.on_call_policy_execution_repeat_count {
                Some(n) => json!(n),
                None => Value::Null,
            },
        );
        if self.passes_empty_level {
            kept.insert("passesEmptyLevel".into(), json!(true));
        }
        Value::Object(kept).to_string()
    }

    /// Parses the JSON Node keeps (`OnCallMoveOns.fromCacheValue`); `None` for invalid values.
    pub fn from_cache_value(value: &str) -> Option<Self> {
        let parsed = serde_json::from_str::<Value>(value).ok()?;
        let kept = parsed.as_object()?;
        let claimed_at = moment(kept.get("claimedAt"))?;
        let previous_last_escalation_rule_executed_at =
            match kept.get("previousLastEscalationRuleExecutedAt") {
                Some(Value::Null) | None => None,
                other => Some(moment(other)?),
            };
        let last_executed_escalation_rule_id = match kept.get("lastExecutedEscalationRuleId") {
            Some(Value::Null) | None => None,
            Some(Value::String(s)) => (!s.is_empty()).then(|| s.clone()),
            Some(_) => return None,
        };
        let on_call_policy_execution_repeat_count =
            match kept.get("onCallPolicyExecutionRepeatCount") {
                Some(Value::Null) | None => None,
                Some(v) => Some(v.as_i64().or_else(|| {
                    let f = v.as_f64()?;
                    f.is_finite().then_some(f.trunc() as i64)
                })?),
            };
        Some(Self {
            claimed_at,
            previous_last_escalation_rule_executed_at,
            last_executed_escalation_rule_id,
            on_call_policy_execution_repeat_count,
            passes_empty_level: kept.get("passesEmptyLevel") == Some(&Value::Bool(true)),
        })
    }
}

/// The move-on in flight of `run_id`, or `None` when none or unreadable (`OnCallMoveOns.read`).
pub async fn move_on_in_flight(cache: &dyn CacheBackend, run_id: &str) -> Option<MoveOnInFlight> {
    let key = cache_key(MOVE_ONS_IN_FLIGHT_NAMESPACE, run_id);
    let value = read_kept(cache, &key, "the escalation move-on in flight of a run").await?;
    MoveOnInFlight::from_cache_value(&value)
}

/// Keeps `move_on` as the run's move-on in flight (`OnCallMoveOns.keep`).
pub async fn keep_move_on_in_flight(
    cache: &dyn CacheBackend,
    run_id: &str,
    move_on: &MoveOnInFlight,
) {
    let key = cache_key(MOVE_ONS_IN_FLIGHT_NAMESPACE, run_id);
    keep(
        cache,
        &key,
        move_on.to_cache_value(),
        "the escalation move-on in flight of a run",
    )
    .await;
}

/// Clears the run's move-on in flight once finished or given back (`OnCallMoveOns.forget`).
pub async fn forget_move_on_in_flight(cache: &dyn CacheBackend, run_id: &str) {
    let key = cache_key(MOVE_ONS_IN_FLIGHT_NAMESPACE, run_id);
    if let Err(err) = cache.delete(&key).await {
        tracing::debug!(error = %err, "Could not clear escalation move-on in flight");
    }
}

/// The level in flight of the run `run_id`, or `None` for none, for one Valkey cannot read, and
/// for what is not a level (`OnCallLevels.read`, for one run).
pub async fn level_in_flight(cache: &dyn CacheBackend, run_id: &str) -> Option<LevelInFlight> {
    let key = cache_key(LEVELS_IN_FLIGHT_NAMESPACE, run_id);
    let value = read_kept(cache, &key, "the escalation level in flight of a run").await?;
    LevelInFlight::from_cache_value(&value)
}

/// Keeps `level` as the run's level in flight (`OnCallLevels.keep`).
pub async fn keep_level_in_flight(cache: &dyn CacheBackend, run_id: &str, level: &LevelInFlight) {
    let key = cache_key(LEVELS_IN_FLIGHT_NAMESPACE, run_id);
    keep(
        cache,
        &key,
        level.to_cache_value(),
        "the escalation level in flight of a run",
    )
    .await;
}

/// Clears the run's level in flight once paging finishes (`OnCallLevels.forget`).
pub async fn forget_level_in_flight(cache: &dyn CacheBackend, run_id: &str) {
    let key = cache_key(LEVELS_IN_FLIGHT_NAMESPACE, run_id);
    if let Err(err) = cache.delete(&key).await {
        tracing::debug!(error = %err, "Could not clear escalation level in flight");
    }
}

/// Why a run's "started" feed entry is pending (`OnCallRunStartedFeedKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartedFeedKind {
    /// The run started.
    Started,
    /// The run began waiting for its on-call hours.
    Waiting,
}

impl StartedFeedKind {
    /// Node's word for it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Started => "Started",
            Self::Waiting => "Waiting",
        }
    }
}

/// A run whose "started" feed entry the worker still writes (`OnCallRunStartedFeedPendingItem`).
#[derive(Debug, Clone, PartialEq)]
pub struct StartedFeedPending {
    /// Why it is pending.
    pub kind: StartedFeedKind,
    /// The tries that failed so far.
    pub failed_tries: u32,
    /// When the run started (or began waiting).
    pub since: Option<DateTime<Utc>>,
    /// For a waiting run started before its moment.
    pub started_early_reason: Option<String>,
}

impl StartedFeedPending {
    /// The JSON Node keeps it as (`toCacheValue`).
    pub fn to_cache_value(&self) -> String {
        let mut kept = Map::new();
        kept.insert("kind".into(), json!(self.kind.as_str()));
        kept.insert("failedTries".into(), json!(self.failed_tries));
        if let Some(since) = self.since {
            kept.insert("since".into(), json!(since.timestamp_millis()));
        }
        if let Some(reason) = self
            .started_early_reason
            .as_deref()
            .map(js::trim)
            .filter(|reason| !reason.is_empty())
        {
            kept.insert("startedEarlyReason".into(), json!(reason));
        }
        Value::Object(kept).to_string()
    }

    /// Parses the JSON Node keeps (`OnCallRunStartedFeedsPending.fromCacheValue`); `None` for
    /// empty, invalid, or unrecognised entries.
    pub fn from_cache_value(value: &str) -> Option<Self> {
        let parsed: Value = serde_json::from_str(value).ok()?;
        let obj = parsed.as_object()?;
        let kind = match obj.get("kind")?.as_str()? {
            "Started" => StartedFeedKind::Started,
            "Waiting" => StartedFeedKind::Waiting,
            _ => return None,
        };
        let failed_tries_val = obj.get("failedTries")?.as_u64()?;
        let failed_tries = u32::try_from(failed_tries_val).ok()?;
        let since = obj
            .get("since")
            .and_then(Value::as_i64)
            .filter(|&ms| ms > 0)
            .and_then(|ms| Utc.timestamp_millis_opt(ms).single());
        let started_early_reason = obj
            .get("startedEarlyReason")
            .and_then(Value::as_str)
            .map(js::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Some(Self {
            kind,
            failed_tries,
            since,
            started_early_reason,
        })
    }
}

/// Reads the pending initial feed entry for `run_id`, if any (`OnCallRunStartedFeedPending.read`).
pub async fn read_started_feed_pending(
    cache: &dyn CacheBackend,
    run_id: &str,
) -> Option<StartedFeedPending> {
    let key = cache_key(STARTED_FEEDS_PENDING_NAMESPACE, run_id);
    match cache.get(&key).await {
        Ok(Some(raw)) => StartedFeedPending::from_cache_value(&raw),
        Ok(None) => None,
        Err(err) => {
            tracing::debug!(error = %err, "Could not read pending initial feed entry for on-call run {run_id}");
            None
        }
    }
}

/// Reads pending initial feed entries for a page of runs (`OnCallRunStartedFeedPending.read`),
/// all at the same time.
pub async fn read_started_feeds_pending(
    cache: &dyn CacheBackend,
    run_ids: &[Uuid],
) -> HashMap<Uuid, StartedFeedPending> {
    let reads = run_ids
        .iter()
        .map(|run_id| -> BoxFuture<'_, Option<StartedFeedPending>> {
            let run_id = run_id.to_string();
            Box::pin(async move { read_started_feed_pending(cache, &run_id).await })
        });
    let read = join_all(reads).await;
    let of_runs = run_ids.iter().zip(read);
    of_runs
        .filter_map(|(run_id, pending)| Some((*run_id, pending?)))
        .collect()
}

/// Marks the run `run_id` so the worker writes its "started" feed entry once, if its record's
/// feed does not have it yet (`OnCallRunStartedFeedsPending.remember`).
pub async fn remember_started_feed(
    cache: &dyn CacheBackend,
    run_id: &str,
    pending: &StartedFeedPending,
) {
    let key = cache_key(STARTED_FEEDS_PENDING_NAMESPACE, run_id);
    keep(
        cache,
        &key,
        pending.to_cache_value(),
        "the pending initial feed entry of a run",
    )
    .await;
}

/// Clears a pending initial feed marker once the run has moved on (`OnCallRunStartedFeedsPending.forget`).
pub async fn forget_started_feed(cache: &dyn CacheBackend, run_id: &str) {
    let key = cache_key(STARTED_FEEDS_PENDING_NAMESPACE, run_id);
    if let Err(err) = cache.delete(&key).await {
        tracing::debug!(error = %err, "Could not clear pending initial feed entry");
    }
}
