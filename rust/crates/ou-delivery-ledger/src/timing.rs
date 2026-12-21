//! On-call page latency and send-lag timing (`OnCallPageTiming.ts`, `OnCallSendLag.ts`).
//!
//! Tracks the two on-call timing histograms in [`ou_runtime::app_metrics::notification`]:
//! - `notification.time_to_send`: from a page's trigger (monitor data arrival, record creation,
//!   or when a delayed/manual/page-again run started or came due) to its provider accepting the
//!   notification, for the notifications due as the page starts.
//! - `notification.send.lag`: from when a notification sent later (a person's rule that waits,
//!   a repeating push, a later escalation level, or the policy repeating) was due to its provider
//!   accepting it.
//!
//! Within a single process, timing context flows through `tokio::task_local!` scopes matching
//! Node's `AsyncLocalStorage`. Across processes (and across the `Scheduled` run handoff from
//! record creation to the escalation worker), moments are kept in Valkey under Node's exact
//! `GlobalCache` keys (`<namespace>-<id>`) and JSON shapes, and taken atomically via
//! [`ou_cache::AtomicCacheBackend::take`] on Valkey so each accepted notification is recorded at
//! most once.

use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError};
use ou_runtime::app_metrics::notification::{self, PageStartKind, SendSchedule, TriggerType};

use crate::{CustomChannelIdentity, DeliveryChannel};

/// Valkey namespace for per-notification page starts (`OnCallPageTiming.CACHE_NAMESPACE`).
pub const PAGE_START_CACHE_NAMESPACE: &str = "on-call-page-start";

/// Valkey namespace for a newly scheduled record-creation run's page start, handed from record
/// creation to the escalation worker that promotes `Scheduled` -> `Executing`.
pub const RUN_PAGE_START_CACHE_NAMESPACE: &str = "on-call-run-page-start";

/// Valkey namespace for per-notification scheduled send due times (`OnCallSendLag.CACHE_NAMESPACE`).
pub const SEND_LAG_CACHE_NAMESPACE: &str = "on-call-notification-due";

/// Valkey namespace for when the rules worker last checked a `UserOnCallLog`'s rules
/// (`OnCallSendLag.RULES_CHECKED_CACHE_NAMESPACE`).
pub const RULES_CHECKED_CACHE_NAMESPACE: &str = "on-call-log-rules-checked";

/// TTL for kept page starts and scheduled send due times (`CACHE_EXPIRES_IN_SECONDS`, 6 hours).
pub const TIMING_CACHE_TTL: Duration = Duration::from_secs(6 * 60 * 60);

/// TTL for kept rule-check timestamps (`RULES_CHECKED_CACHE_EXPIRES_IN_SECONDS`, 1 hour).
pub const RULES_CHECKED_CACHE_TTL: Duration = Duration::from_secs(60 * 60);

/// A page's start moment (`OnCallPageStartMoment`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageStartMoment {
    /// When the page's latency clock started.
    pub started_at: DateTime<Utc>,
    /// What the clock runs from (`monitor_data_received`, `record_created`, or `page_started`).
    pub start: PageStartKind,
}

impl PageStartMoment {
    /// Serializes in Node's exact Valkey JSON shape (`OnCallPageTiming.toCacheValue`).
    pub fn to_cache_value(self) -> String {
        format!(
            r#"{{"startedAt":{},"start":"{}"}}"#,
            self.started_at.timestamp_millis(),
            self.start.as_str()
        )
    }

    /// Parses a serialized page start (`OnCallPageTiming.fromCacheValue`); returns `None` for
    /// malformed or unknown values.
    pub fn from_cache_value(raw: &str) -> Option<Self> {
        let started_at_ms = parse_json_i64_field(raw, "startedAt")?;
        if started_at_ms <= 0 {
            return None;
        }
        let start_str = parse_json_str_field(raw, "start")?;
        let start = PageStartKind::parse(start_str)?;
        let started_at = Utc.timestamp_millis_opt(started_at_ms).single()?;
        Some(Self { started_at, start })
    }
}

/// A delayed notification's scheduled due moment (`OnCallScheduledSend`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduledSendMoment {
    /// When the wait before this notification ran out.
    pub due_at: DateTime<Utc>,
    /// Which wait ran out (`rule_wait`, `repeat`, `escalation`, or `policy_repeat`).
    pub schedule: SendSchedule,
}

impl ScheduledSendMoment {
    /// Serializes in Node's exact Valkey JSON shape (`OnCallSendLag.toCacheValue`).
    pub fn to_cache_value(self) -> String {
        format!(
            r#"{{"dueAt":{},"schedule":"{}"}}"#,
            self.due_at.timestamp_millis(),
            self.schedule.as_str()
        )
    }

    /// Parses a serialized scheduled send (`OnCallSendLag.fromCacheValue`); returns `None` for
    /// malformed or unknown values.
    pub fn from_cache_value(raw: &str) -> Option<Self> {
        let due_at_ms = parse_json_i64_field(raw, "dueAt")?;
        if due_at_ms <= 0 {
            return None;
        }
        let schedule_str = parse_json_str_field(raw, "schedule")?;
        let schedule = SendSchedule::parse(schedule_str)?;
        let due_at = Utc.timestamp_millis_opt(due_at_ms).single()?;
        Some(Self { due_at, schedule })
    }
}

tokio::task_local! {
    static MONITOR_DATA_RECEIVED_AT: Option<DateTime<Utc>>;
    static RECORD_CREATION_START: Option<PageStartMoment>;
    static PAGE_START: Option<PageStartMoment>;
    static SCHEDULED_SEND: Option<ScheduledSendMoment>;
}

/// Node's `GlobalCache` key format (`<namespace>-<key>`).
pub fn cache_key(namespace: &str, key: &str) -> String {
    format!("{namespace}-{key}")
}

/// Clamps `due_at` so a missing or clock-skewed future timestamp never exceeds `now`
/// (`OnCallPageTiming.getDueMoment`, `OnCallEscalationAdvance.getDueAt`).
pub fn get_due_moment(due_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> DateTime<Utc> {
    match due_at {
        Some(dt) if dt <= now => dt,
        _ => now,
    }
}

/// Runs `fut` with the moment OneUptime received the monitor data that tripped a record bound in
/// task-local storage (`OnCallPageTiming.runAsMonitorTriggered`). Passing `None` explicitly clears
/// any outer monitor trigger (e.g., for an absence check).
pub async fn run_as_monitor_triggered<T, F: Future<Output = T>>(
    data_received_at: Option<DateTime<Utc>>,
    fut: F,
) -> T {
    MONITOR_DATA_RECEIVED_AT.scope(data_received_at, fut).await
}

/// Returns the active task's monitor data receipt timestamp, if any.
pub fn current_monitor_data_received_at() -> Option<DateTime<Utc>> {
    MONITOR_DATA_RECEIVED_AT.try_with(|v| *v).ok().flatten()
}

/// Resolves the page start moment for a record created at `record_created_at`:
/// `monitor_data_received` when inside [`run_as_monitor_triggered`] with a timestamp `<=
/// record_created_at`, otherwise `record_created` at `record_created_at`
/// (`OnCallPageTiming.runAsRecordIsCreated`).
pub fn record_creation_page_start(record_created_at: DateTime<Utc>) -> PageStartMoment {
    match current_monitor_data_received_at() {
        Some(received_at) if received_at <= record_created_at => PageStartMoment {
            started_at: received_at,
            start: PageStartKind::MonitorDataReceived,
        },
        _ => PageStartMoment {
            started_at: record_created_at,
            start: PageStartKind::RecordCreated,
        },
    }
}

/// Runs a record's on-call fan-out inside a record-creation timing scope
/// (`OnCallPageTiming.runAsRecordIsCreated`).
pub async fn run_as_record_is_created<T, F: Future<Output = T>>(
    record_created_at: DateTime<Utc>,
    fut: F,
) -> T {
    let moment = record_creation_page_start(record_created_at);
    RECORD_CREATION_START.scope(Some(moment), fut).await
}

/// Returns the active task's record-creation start moment, if inside
/// [`run_as_record_is_created`].
pub fn current_record_creation_start() -> Option<PageStartMoment> {
    RECORD_CREATION_START.try_with(|v| *v).ok().flatten()
}

/// Resolves when a page starting now began (`OnCallPageTiming.startPage`): the active record
/// creation trigger when inside [`run_as_record_is_created`], otherwise `PageStarted` at
/// `get_due_moment(due_at, now)`.
pub fn start_page(due_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> PageStartMoment {
    if let Some(record_moment) = current_record_creation_start() {
        return record_moment;
    }
    PageStartMoment {
        started_at: get_due_moment(due_at, now),
        start: PageStartKind::PageStarted,
    }
}

/// Runs `fut` inside an active page-start scope (`OnCallPageTiming.runInPageStart`).
pub async fn run_in_page_start<T, F: Future<Output = T>>(moment: PageStartMoment, fut: F) -> T {
    PAGE_START.scope(Some(moment), fut).await
}

/// Returns the active task's page-start moment, if any (`OnCallPageTiming.getPageStart`).
pub fn current_page_start() -> Option<PageStartMoment> {
    PAGE_START.try_with(|v| *v).ok().flatten()
}

/// Runs `fut` inside an active scheduled-send scope (`OnCallSendLag.runAsScheduledSend`).
pub async fn run_as_scheduled_send<T, F: Future<Output = T>>(
    moment: ScheduledSendMoment,
    fut: F,
) -> T {
    SCHEDULED_SEND.scope(Some(moment), fut).await
}

/// Returns the active task's scheduled-send moment, if any (`OnCallSendLag.getScheduledSend`).
pub fn current_scheduled_send() -> Option<ScheduledSendMoment> {
    SCHEDULED_SEND.try_with(|v| *v).ok().flatten()
}

/// Stores `moment` for a newly scheduled policy run `run_id` so the escalation worker that
/// promotes `Scheduled` -> `Executing` times the run from its true trigger. Best-effort.
pub async fn remember_run_page_start(
    cache: &dyn CacheBackend,
    run_id: &str,
    moment: PageStartMoment,
) {
    let id = run_id.trim();
    if id.is_empty() {
        return;
    }
    let key = cache_key(RUN_PAGE_START_CACHE_NAMESPACE, id);
    if let Err(err) = cache
        .set(&key, moment.to_cache_value(), TIMING_CACHE_TTL)
        .await
    {
        tracing::debug!(error = %err, run_id = id, "Could not keep page start of scheduled run");
    }
}

async fn take_cache_key(cache: &dyn CacheBackend, key: &str) -> Result<Option<String>, CacheError> {
    if let Some(valkey) = cache.as_valkey() {
        return AtomicCacheBackend::take(valkey, key).await;
    }
    let value = cache.get(key).await?;
    if value.is_some() {
        cache.delete(key).await?;
    }
    Ok(value)
}

/// Atomically takes the stored page start of a scheduled policy run `run_id`. Best-effort.
pub async fn take_run_page_start(
    cache: &dyn CacheBackend,
    run_id: &str,
) -> Option<PageStartMoment> {
    let id = run_id.trim();
    if id.is_empty() {
        return None;
    }
    let key = cache_key(RUN_PAGE_START_CACHE_NAMESPACE, id);
    match take_cache_key(cache, &key).await {
        Ok(Some(raw)) => PageStartMoment::from_cache_value(&raw),
        Ok(None) => None,
        Err(err) => {
            tracing::debug!(error = %err, run_id = id, "Could not read page start of scheduled run");
            None
        }
    }
}

/// Keeps `moment` as the page start for `notification_id` in `cache`, returning whether it was
/// stored. Best-effort.
pub async fn store_page_start_of(
    cache: &dyn CacheBackend,
    notification_id: &str,
    moment: PageStartMoment,
) -> bool {
    let id = notification_id.trim();
    if id.is_empty() {
        return false;
    }
    let key = cache_key(PAGE_START_CACHE_NAMESPACE, id);
    match cache
        .set(&key, moment.to_cache_value(), TIMING_CACHE_TTL)
        .await
    {
        Ok(()) => true,
        Err(err) => {
            tracing::debug!(
                error = %err,
                notification_id = id,
                "Could not keep page start of on-call notification"
            );
            false
        }
    }
}

/// Keeps the active task's page start for `notification_id` in `cache`
/// (`OnCallPageTiming.rememberPageStartOf`). Best-effort.
pub async fn remember_page_start_of(cache: &dyn CacheBackend, notification_id: &str) {
    let Some(moment) = current_page_start() else {
        return;
    };
    let _ = store_page_start_of(cache, notification_id, moment).await;
}

/// Atomically reads and removes the kept page start for `notification_id`
/// (`OnCallPageTiming.takePageStartOf`). Best-effort.
pub async fn take_page_start_of(
    cache: &dyn CacheBackend,
    notification_id: &str,
) -> Option<PageStartMoment> {
    let id = notification_id.trim();
    if id.is_empty() {
        return None;
    }
    let key = cache_key(PAGE_START_CACHE_NAMESPACE, id);
    match take_cache_key(cache, &key).await {
        Ok(Some(raw)) => PageStartMoment::from_cache_value(&raw),
        Ok(None) => None,
        Err(err) => {
            tracing::debug!(
                error = %err,
                notification_id = id,
                "Could not read page start of on-call notification"
            );
            None
        }
    }
}

/// Keeps `send` as the scheduled send due time for `notification_id` in `cache`, returning
/// whether it was stored. Best-effort.
pub async fn store_due_time_of(
    cache: &dyn CacheBackend,
    notification_id: &str,
    send: ScheduledSendMoment,
) -> bool {
    let id = notification_id.trim();
    if id.is_empty() {
        return false;
    }
    let key = cache_key(SEND_LAG_CACHE_NAMESPACE, id);
    match cache
        .set(&key, send.to_cache_value(), TIMING_CACHE_TTL)
        .await
    {
        Ok(()) => true,
        Err(err) => {
            tracing::debug!(
                error = %err,
                notification_id = id,
                "Could not keep due time of on-call notification"
            );
            false
        }
    }
}

/// Keeps the active task's scheduled send due time for `notification_id` in `cache`
/// (`OnCallSendLag.rememberDueTimeOf`). Skipped inside a page start (which wins). Best-effort.
pub async fn remember_due_time_of(cache: &dyn CacheBackend, notification_id: &str) {
    if current_page_start().is_some() {
        return;
    }
    let Some(send) = current_scheduled_send() else {
        return;
    };
    let _ = store_due_time_of(cache, notification_id, send).await;
}

/// Atomically reads and removes the kept scheduled send due time for `notification_id`
/// (`OnCallSendLag.takeDueTimeOf`). Best-effort.
pub async fn take_due_time_of(
    cache: &dyn CacheBackend,
    notification_id: &str,
) -> Option<ScheduledSendMoment> {
    let id = notification_id.trim();
    if id.is_empty() {
        return None;
    }
    let key = cache_key(SEND_LAG_CACHE_NAMESPACE, id);
    match take_cache_key(cache, &key).await {
        Ok(Some(raw)) => ScheduledSendMoment::from_cache_value(&raw),
        Ok(None) => None,
        Err(err) => {
            tracing::debug!(
                error = %err,
                notification_id = id,
                "Could not read due time of on-call notification"
            );
            None
        }
    }
}

/// Keeps when the rules worker last checked `user_on_call_log_id`'s rules
/// (`OnCallSendLag.rememberRulesCheckedAt`). Best-effort.
pub async fn remember_rules_checked_at(
    cache: &dyn CacheBackend,
    user_on_call_log_id: &str,
    checked_at: DateTime<Utc>,
) {
    let id = user_on_call_log_id.trim();
    if id.is_empty() {
        return;
    }
    let key = cache_key(RULES_CHECKED_CACHE_NAMESPACE, id);
    if let Err(err) = cache
        .set(
            &key,
            checked_at.timestamp_millis().to_string(),
            RULES_CHECKED_CACHE_TTL,
        )
        .await
    {
        tracing::debug!(
            error = %err,
            user_on_call_log_id = id,
            "Could not keep when rules of on-call log were checked"
        );
    }
}

/// Reads when the rules worker last checked `user_on_call_log_id`'s rules
/// (`OnCallSendLag.readRulesCheckedAt`). Best-effort.
pub async fn read_rules_checked_at(
    cache: &dyn CacheBackend,
    user_on_call_log_id: &str,
) -> Option<DateTime<Utc>> {
    let id = user_on_call_log_id.trim();
    if id.is_empty() {
        return None;
    }
    let key = cache_key(RULES_CHECKED_CACHE_NAMESPACE, id);
    match cache.get(&key).await {
        Ok(Some(raw)) if !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) => {
            let ms: i64 = raw.parse().ok()?;
            Utc.timestamp_millis_opt(ms).single()
        }
        Ok(_) => None,
        Err(err) => {
            tracing::debug!(
                error = %err,
                user_on_call_log_id = id,
                "Could not read when rules of on-call log were checked"
            );
            None
        }
    }
}

/// Computes when a delivery of a person's on-call notification rule was due
/// (`OnCallSendLag.getRuleDeliveryDueAt`): `scheduled_at`, never before `rules_checked_at` (when
/// `rules_checked_at <= now`, so a rule added or changed between ticks is due from the previous
/// check rather than reading as platform lateness), and never after `now`.
pub fn get_rule_delivery_due_at(
    scheduled_at: DateTime<Utc>,
    rules_checked_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let mut due_at = scheduled_at;
    if let Some(checked_at) = rules_checked_at {
        if checked_at > due_at && checked_at <= now {
            due_at = checked_at;
        }
    }
    due_at.min(now)
}

/// Records `notification.time_to_send` for an accepted on-call notification.
pub fn record_time_to_send(
    channel: DeliveryChannel,
    page_start: PageStartMoment,
    trigger_type: Option<TriggerType>,
    custom_channel: Option<&CustomChannelIdentity>,
    sent_at: DateTime<Utc>,
) {
    let ms = (sent_at - page_start.started_at).num_milliseconds() as f64;
    let custom = custom_channel.map(|cc| (cc.id.as_str(), cc.name.as_deref()));
    notification::record_time_to_send(channel.as_str(), page_start.start, trigger_type, custom, ms);
}

/// Records `notification.send.lag` for an accepted delayed on-call notification.
pub fn record_send_lag(
    channel: DeliveryChannel,
    scheduled: ScheduledSendMoment,
    trigger_type: Option<TriggerType>,
    custom_channel: Option<&CustomChannelIdentity>,
    sent_at: DateTime<Utc>,
) {
    let ms = (sent_at - scheduled.due_at).num_milliseconds() as f64;
    let custom = custom_channel.map(|cc| (cc.id.as_str(), cc.name.as_deref()));
    notification::record_send_lag(
        channel.as_str(),
        scheduled.schedule,
        trigger_type,
        custom,
        ms,
    );
}

/// Extracts a flat integer field `"<name>":<digits>` from a small JSON object without requiring
/// `serde_json` in `ou-delivery-ledger`.
fn parse_json_i64_field(raw: &str, field: &str) -> Option<i64> {
    let needle = format!(r#""{field}""#);
    let after_key = raw.split_once(&needle)?.1.trim_start();
    let after_colon = after_key.strip_prefix(':')?.trim_start();
    let end = after_colon
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(after_colon.len());
    after_colon[..end].parse::<i64>().ok()
}

/// Extracts a flat unescaped string field `"<name>":"<value>"` from a small JSON object.
fn parse_json_str_field<'a>(raw: &'a str, field: &str) -> Option<&'a str> {
    let needle = format!(r#""{field}""#);
    let after_key = raw.split_once(&needle)?.1.trim_start();
    let after_colon = after_key.strip_prefix(':')?.trim_start();
    let after_quote = after_colon.strip_prefix('"')?;
    let end = after_quote.find('"')?;
    Some(&after_quote[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;
    use ou_cache::LocalCacheBackend;

    #[test]
    fn page_start_and_scheduled_send_roundtrip_node_json() {
        let at = Utc.timestamp_millis_opt(1_760_000_000_123).single();
        assert!(at.is_some());
        let Some(at) = at else {
            return;
        };

        let ps = PageStartMoment {
            started_at: at,
            start: PageStartKind::MonitorDataReceived,
        };
        let encoded = ps.to_cache_value();
        assert_eq!(
            encoded,
            r#"{"startedAt":1760000000123,"start":"monitor_data_received"}"#
        );
        assert_eq!(PageStartMoment::from_cache_value(&encoded), Some(ps));
        assert_eq!(
            PageStartMoment::from_cache_value(
                r#"{"start": "record_created", "startedAt": 1760000000123}"#
            ),
            Some(PageStartMoment {
                started_at: at,
                start: PageStartKind::RecordCreated,
            })
        );
        assert_eq!(
            PageStartMoment::from_cache_value(r#"{"startedAt":0,"start":"page_started"}"#),
            None
        );
        assert_eq!(
            PageStartMoment::from_cache_value(r#"{"startedAt":1760000000123,"start":"unknown"}"#),
            None
        );

        let ss = ScheduledSendMoment {
            due_at: at,
            schedule: SendSchedule::PolicyRepeat,
        };
        let encoded_ss = ss.to_cache_value();
        assert_eq!(
            encoded_ss,
            r#"{"dueAt":1760000000123,"schedule":"policy_repeat"}"#
        );
        assert_eq!(ScheduledSendMoment::from_cache_value(&encoded_ss), Some(ss));
        assert_eq!(
            ScheduledSendMoment::from_cache_value(r#"{"dueAt":1760000000123,"schedule":"bogus"}"#),
            None
        );
    }

    #[test]
    fn get_rule_delivery_due_at_respects_rules_checked_at_and_now() {
        let now = Utc::now();
        let ten_min_ago = now - ChronoDuration::minutes(10);
        let one_min_ago = now - ChronoDuration::minutes(1);
        let future = now + ChronoDuration::minutes(5);

        // No prior check: scheduled time stands.
        assert_eq!(
            get_rule_delivery_due_at(ten_min_ago, None, now),
            ten_min_ago
        );
        // Rule added between ticks: worker checked 1 min ago and didn't see it due then -> due from check.
        assert_eq!(
            get_rule_delivery_due_at(ten_min_ago, Some(one_min_ago), now),
            one_min_ago
        );
        // Prior check was before scheduled time -> scheduled time stands.
        assert_eq!(
            get_rule_delivery_due_at(one_min_ago, Some(ten_min_ago), now),
            one_min_ago
        );
        // Future scheduled time or future check is clamped to now.
        assert_eq!(get_rule_delivery_due_at(future, None, now), now);
        assert_eq!(
            get_rule_delivery_due_at(ten_min_ago, Some(future), now),
            ten_min_ago
        );
    }

    #[tokio::test]
    async fn task_locals_and_cache_enforce_node_precedence_and_single_take() {
        let cache = LocalCacheBackend::new(64);
        let now = Utc::now();
        let received = now - ChronoDuration::seconds(20);
        let created = now - ChronoDuration::seconds(5);
        let later_received = now - ChronoDuration::seconds(2);

        // Monitor data received before record created -> monitor_data_received.
        let m1 = run_as_monitor_triggered(Some(received), async {
            record_creation_page_start(created)
        })
        .await;
        assert_eq!(m1.start, PageStartKind::MonitorDataReceived);
        assert_eq!(m1.started_at, received);

        // Clock-skewed monitor data received after record created -> falls back to record_created.
        let m2 = run_as_monitor_triggered(Some(later_received), async {
            record_creation_page_start(created)
        })
        .await;
        assert_eq!(m2.start, PageStartKind::RecordCreated);
        assert_eq!(m2.started_at, created);

        // Page start wins over scheduled send when remembering due time.
        let scheduled = ScheduledSendMoment {
            due_at: received,
            schedule: SendSchedule::Escalation,
        };
        run_as_scheduled_send(scheduled, async {
            run_in_page_start(m1, async {
                remember_page_start_of(&cache, "n-1").await;
                remember_due_time_of(&cache, "n-1").await;
            })
            .await;
            remember_due_time_of(&cache, "n-2").await;
        })
        .await;

        assert_eq!(
            take_page_start_of(&cache, "n-1")
                .await
                .map(|m| (m.start, m.started_at.timestamp_millis())),
            Some((
                PageStartKind::MonitorDataReceived,
                received.timestamp_millis()
            ))
        );
        // Taken once: second take returns None, and no due time was stored for n-1.
        assert_eq!(take_page_start_of(&cache, "n-1").await, None);
        assert_eq!(take_due_time_of(&cache, "n-1").await, None);

        // Scheduled send was stored for n-2 and is taken once.
        assert_eq!(
            take_due_time_of(&cache, "n-2")
                .await
                .map(|m| (m.schedule, m.due_at.timestamp_millis())),
            Some((SendSchedule::Escalation, received.timestamp_millis()))
        );
        assert_eq!(take_due_time_of(&cache, "n-2").await, None);

        // Rules checked roundtrip.
        remember_rules_checked_at(&cache, "log-1", created).await;
        assert_eq!(
            read_rules_checked_at(&cache, "log-1")
                .await
                .map(|d| d.timestamp_millis()),
            Some(created.timestamp_millis())
        );
    }

    struct FailingCacheBackend;

    impl CacheBackend for FailingCacheBackend {
        fn get<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _key: &'life1 str,
        ) -> std::pin::Pin<
            Box<dyn Future<Output = Result<Option<String>, CacheError>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Err(CacheError::Backend("injected get error".to_string())) })
        }

        fn set<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _key: &'life1 str,
            _value: String,
            _ttl: Duration,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), CacheError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Err(CacheError::Backend("injected set error".to_string())) })
        }

        fn delete<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _key: &'life1 str,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), CacheError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Err(CacheError::Backend("injected delete error".to_string())) })
        }
    }

    #[tokio::test]
    async fn timing_helpers_handle_empty_ids_scopes_histograms_and_cache_errors() {
        let now = Utc::now();
        let past = now - ChronoDuration::seconds(30);
        let future = now + ChronoDuration::seconds(30);

        // ScheduledSendMoment zero/negative rejection and due-moment clamping.
        assert_eq!(
            ScheduledSendMoment::from_cache_value(r#"{"dueAt":0,"schedule":"repeat"}"#),
            None
        );
        assert_eq!(get_due_moment(Some(past), now), past);
        assert_eq!(get_due_moment(Some(future), now), now);
        assert_eq!(get_due_moment(None, now), now);

        // start_page outside vs inside run_as_record_is_created.
        let outside = start_page(Some(past), now);
        assert_eq!(outside.start, PageStartKind::PageStarted);
        assert_eq!(outside.started_at, past);

        let inside = run_as_record_is_created(past, async {
            assert!(current_record_creation_start().is_some());
            start_page(Some(now), now)
        })
        .await;
        assert_eq!(inside.start, PageStartKind::RecordCreated);
        assert_eq!(inside.started_at, past);

        let cache = LocalCacheBackend::new(64);
        // Empty/whitespace ids are ignored without touching cache.
        remember_run_page_start(&cache, "   ", inside).await;
        assert_eq!(take_run_page_start(&cache, "  ").await, None);
        assert!(!store_page_start_of(&cache, " ", inside).await);
        assert_eq!(take_page_start_of(&cache, "").await, None);
        let sched = ScheduledSendMoment {
            due_at: past,
            schedule: SendSchedule::RuleWait,
        };
        assert!(!store_due_time_of(&cache, "", sched).await);
        assert_eq!(take_due_time_of(&cache, " ").await, None);
        remember_rules_checked_at(&cache, "", now).await;
        assert_eq!(read_rules_checked_at(&cache, "").await, None);

        // Calling remember_* outside active scopes is a no-op.
        remember_page_start_of(&cache, "n-outside").await;
        remember_due_time_of(&cache, "n-outside").await;
        assert_eq!(take_page_start_of(&cache, "n-outside").await, None);
        assert_eq!(take_due_time_of(&cache, "n-outside").await, None);

        // Run page start store & single-take roundtrip.
        remember_run_page_start(&cache, "run-1", inside).await;
        assert_eq!(
            take_run_page_start(&cache, "run-1")
                .await
                .map(|m| m.started_at.timestamp_millis()),
            Some(past.timestamp_millis())
        );
        assert_eq!(take_run_page_start(&cache, "run-1").await, None);

        // Non-digit / missing rules-checked cache value returns None.
        assert_eq!(read_rules_checked_at(&cache, "missing-log").await, None);
        let _ = cache
            .set(
                &cache_key(RULES_CHECKED_CACHE_NAMESPACE, "bad-log"),
                "not-a-timestamp".to_string(),
                RULES_CHECKED_CACHE_TTL,
            )
            .await;
        assert_eq!(read_rules_checked_at(&cache, "bad-log").await, None);

        // Failing cache backend never panics and returns None/false.
        let failing = FailingCacheBackend;
        remember_run_page_start(&failing, "run-err", inside).await;
        assert_eq!(take_run_page_start(&failing, "run-err").await, None);
        assert!(!store_page_start_of(&failing, "n-err", inside).await);
        assert_eq!(take_page_start_of(&failing, "n-err").await, None);
        assert!(!store_due_time_of(&failing, "n-err", sched).await);
        assert_eq!(take_due_time_of(&failing, "n-err").await, None);
        remember_rules_checked_at(&failing, "log-err", now).await;
        assert_eq!(read_rules_checked_at(&failing, "log-err").await, None);

        // Recording histograms (with and without custom channel identity) executes cleanly.
        let custom = CustomChannelIdentity::of("chan-1", Some("Pager Bridge"));
        record_time_to_send(
            DeliveryChannel::CustomChannel,
            inside,
            Some(TriggerType::Incident),
            custom.as_ref(),
            now,
        );
        record_send_lag(
            DeliveryChannel::Sms,
            sched,
            Some(TriggerType::Alert),
            None,
            now,
        );
    }
}
