//! Which of the results of a probe is the newest (`MonitorProbeResultOrder.ts`).
//!
//! Results are not always judged in the order they were made: they wait for the lock of their
//! monitor, are tried again when they do not get it, and a probe sends one again that was not
//! taken. One that is judged after a newer one would put the monitor back to where it was, so it
//! is dropped.
//!
//! The clock of the probe says which one it made first, but it is believed for minutes only.
//! After it was put back every result looks older than the last one before it, until the time it
//! had shown is reached, and the monitor may be down by then.

use super::helpers::parse_payload_timestamp;
use super::{id_in, PgMonitorEvaluator};
use crate::criteria::stored_id;
use crate::evaluation_summary::OnCallPageTiming;
use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, CacheError};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The namespace of the newest results in the shared cache.
const NAMESPACE: &str = "monitor-probe-newest-result";
/// Longer than any backlog worth ordering: every result makes it last as long again.
const KEPT_FOR: Duration = Duration::from_secs(60 * 60);

const MINUTE_MS: i64 = 60_000;
/// How long after a newer result an older one can still arrive: a probe sends each four times in a
/// row at most, waits 45 seconds for an answer, and ten more before it sends it again. One that it
/// keeps for longer, while OneUptime is away, it does not send after a newer one.
const LATEST_ARRIVAL_MS: i64 = 5 * MINUTE_MS;
/// How far two clocks can be apart that are both right.
const CLOCKS_APART_MS: i64 = MINUTE_MS;
/// How long after a newer result the log says that the results of a probe are still dropped.
const TOLD_AFTER_MS: i64 = 4 * MINUTE_MS;
/// How long it says so of a probe only once.
const TOLD_ONCE_IN_MS: i64 = 60 * MINUTE_MS;

/// Whose results are ordered: those of one probe for one step of a monitor.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Source {
    monitor_id: Uuid,
    probe_id: Uuid,
    step_id: String,
}

impl Source {
    fn cache_key(&self) -> String {
        let Self {
            monitor_id,
            probe_id,
            step_id,
        } = self;
        format!("{NAMESPACE}:{monitor_id}-{probe_id}-{step_id}")
    }
}

/// When a probe made a result, by its clock, and when the result arrived, by OneUptime's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Times {
    made_at: i64,
    arrived_at: i64,
}

impl Times {
    /// Whether it was made at a time that was still to come when it arrived.
    fn is_ahead(self) -> bool {
        self.made_at - self.arrived_at > CLOCKS_APART_MS
    }

    /// Whether the probe made this result before `newest`, as far as can be told at `now_ms`.
    fn is_older_than(self, newest: Self, now_ms: i64) -> bool {
        let arrived_later_by = self.arrived_at - newest.arrived_at;
        // OneUptime's own clock was put back since, or an older one cannot be on its way any more.
        if newest.arrived_at - now_ms > CLOCKS_APART_MS || arrived_later_by > LATEST_ARRIVAL_MS {
            return false;
        }
        if self.is_ahead() == newest.is_ahead() {
            self.made_at < newest.made_at
        } else {
            // The clock of the probe was set between the two.
            arrived_later_by < 0
        }
    }
}

/// The result of a check, as far as its place among the others of its probe goes.
#[derive(Debug, Clone)]
pub(super) struct ProbeResult {
    source: Source,
    times: Times,
}

impl ProbeResult {
    /// `None` for a check that names no probe, or no time it was made at.
    pub(super) fn of_check(monitor_id: Uuid, response: &Value, now: DateTime<Utc>) -> Option<Self> {
        let made_at = response
            .get("monitoredAt")
            .or_else(|| response.get("checkedAt"));
        let arrived_at = OnCallPageTiming::monitor_data_received_at(response).unwrap_or(now);
        Some(Self {
            source: Source {
                monitor_id,
                probe_id: id_in(response, "probeId")?,
                step_id: stored_id(response.get("monitorStepId")).unwrap_or_default(),
            },
            times: Times {
                made_at: parse_payload_timestamp(made_at)?.timestamp_millis(),
                arrived_at: arrived_at.timestamp_millis(),
            },
        })
    }
}

/// The newest result of each probe for each step of a monitor, in memory and, with Valkey, for
/// all servers. A cache that does not answer orders nothing: every result is judged then.
#[derive(Clone, Default)]
pub(super) struct ProbeResultOrder {
    shared: Option<Arc<dyn CacheBackend>>,
    local: Arc<Mutex<HashMap<Source, Times>>>,
    /// When the log last said of a probe that its results are dropped.
    told_at: Arc<Mutex<HashMap<Uuid, i64>>>,
}

impl fmt::Debug for ProbeResultOrder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProbeResultOrder")
            .field("is_shared", &self.shared.is_some())
            .finish_non_exhaustive()
    }
}

impl ProbeResultOrder {
    pub(super) fn with_cache(cache: Arc<dyn CacheBackend>) -> Self {
        Self {
            shared: Some(cache),
            ..Self::default()
        }
    }

    /// Notes that a result came in, for those that wait beside it.
    pub(super) async fn record(&self, result: &ProbeResult, now: DateTime<Utc>) {
        let ProbeResult { source, times } = result;
        let now_ms = now.timestamp_millis();
        {
            let mut local = self.local.lock();
            let newest = local.entry(source.clone()).or_insert(*times);
            if !times.is_older_than(*newest, now_ms) {
                *newest = *times;
            }
        }
        let Some(cache) = &self.shared else {
            return;
        };
        let Ok(newest) = self.shared_newest(source).await else {
            return;
        };
        if newest.is_some_and(|newest| newest == *times || times.is_older_than(newest, now_ms)) {
            return;
        }
        let Ok(kept) = serde_json::to_string(times) else {
            return;
        };
        if let Err(error) = cache.set(&source.cache_key(), kept, KEPT_FOR).await {
            tracing::debug!(%error, "could not keep which result of a probe is the newest");
        }
    }

    async fn shared_newest(&self, source: &Source) -> Result<Option<Times>, CacheError> {
        let Some(cache) = &self.shared else {
            return Ok(None);
        };
        let kept = cache.get(&source.cache_key()).await.inspect_err(|error| {
            tracing::debug!(%error, "could not read which result of a probe is the newest");
        })?;
        Ok(kept.and_then(|kept| serde_json::from_str(&kept).ok()))
    }

    /// The result that makes this one an old one.
    async fn newer_than(&self, result: &ProbeResult, now: DateTime<Utc>) -> Option<Times> {
        let now_ms = now.timestamp_millis();
        let is_newer = |newest: &Times| result.times.is_older_than(*newest, now_ms);
        let local = self.local.lock().get(&result.source).copied();
        match local.filter(is_newer) {
            Some(newest) => Some(newest),
            None => {
                let shared = self.shared_newest(&result.source).await;
                shared.ok().flatten().filter(is_newer)
            }
        }
    }

    /// For how many minutes the results of a probe have been dropped, when it is time to say so:
    /// one that is only late has arrived by then.
    fn minutes_to_tell(
        &self,
        dropped: &ProbeResult,
        newest: Times,
        now: DateTime<Utc>,
    ) -> Option<i64> {
        let dropped_for = dropped.times.arrived_at - newest.arrived_at;
        if dropped_for < TOLD_AFTER_MS {
            return None;
        }
        let now_ms = now.timestamp_millis();
        let mut told_at = self.told_at.lock();
        let told = told_at.get(&dropped.source.probe_id).copied();
        if told.is_some_and(|told| (0..TOLD_ONCE_IN_MS).contains(&(now_ms - told))) {
            return None;
        }
        told_at.insert(dropped.source.probe_id, now_ms);
        Some(dropped_for / MINUTE_MS)
    }
}

impl PgMonitorEvaluator {
    /// Whether the probe has sent a newer result since: this one is dropped then.
    pub(super) async fn is_old_result(
        &self,
        result: Option<&ProbeResult>,
        now: DateTime<Utc>,
    ) -> bool {
        let Some(result) = result else {
            return false;
        };
        let Some(newest) = self.probe_result_order.newer_than(result, now).await else {
            return false;
        };
        let probe_id = result.source.probe_id;
        tracing::debug!(
            monitor_id = %result.source.monitor_id,
            %probe_id,
            "a probe's result was dropped: a newer one came in before it was judged"
        );
        if let Some(minutes) = self.probe_result_order.minutes_to_tell(result, newest, now) {
            let name = sqlx::query_scalar(r#"SELECT "name" FROM "Probe" WHERE "_id" = $1"#)
                .bind(probe_id)
                .fetch_optional(&self.pool)
                .await;
            let name: String = name.ok().flatten().unwrap_or_else(|| probe_id.to_string());
            tracing::warn!(
                "The results that the probe \"{name}\" sent in the last {minutes} minutes were dropped: by its clock they are older than one it had sent before them. Its clock was probably put back. Its results count again five minutes after that one."
            );
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use serde_json::json;

    const HOUR: i64 = 60 * MINUTE_MS;

    fn at(ms: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(1_800_000_000_000 + ms).unwrap_or_default()
    }

    /// The results of one probe for one step.
    struct Probe {
        monitor_id: Uuid,
        probe_id: Uuid,
        /// How far its clock is ahead.
        ahead: i64,
    }

    impl Probe {
        fn with_a_clock_ahead_by(ahead: i64) -> Self {
            Self {
                monitor_id: Uuid::new_v4(),
                probe_id: Uuid::new_v4(),
                ahead,
            }
        }

        /// What it found at one time, as it arrived at another.
        fn found(&self, made_at: i64, arrived_at: i64) -> Result<ProbeResult, &'static str> {
            let response = json!({
                "probeId": self.probe_id.to_string(),
                "monitorStepId": "step",
                "monitoredAt": at(made_at + self.ahead).to_rfc3339(),
                "dataReceivedAt": at(arrived_at).to_rfc3339(),
            });
            ProbeResult::of_check(self.monitor_id, &response, at(arrived_at)).ok_or("a result")
        }
    }

    type TestResult = Result<(), &'static str>;

    #[tokio::test]
    async fn results_that_piled_up_are_told_apart_by_the_clock_of_the_probe() -> TestResult {
        // Right, slow, and wrong by a time zone.
        for ahead in [0, 20_000, -20_000, 2 * HOUR, -3 * HOUR] {
            let probe = Probe::with_a_clock_ahead_by(ahead);
            let order = ProbeResultOrder::default();
            let newest = probe.found(0, 1_000)?;
            order.record(&newest, at(1_000)).await;
            let now = at(2 * MINUTE_MS);
            assert_eq!(order.newer_than(&newest, now).await, None, "{ahead}");
            for (made_at, arrived_at, is_old) in [
                // Waited in the queue behind the newest, for half an hour.
                (-30 * MINUTE_MS, -30 * MINUTE_MS, true),
                (-MINUTE_MS, -MINUTE_MS + 1_000, true),
                // Came with it, after OneUptime could not be reached.
                (-10 * MINUTE_MS, 1_000, true),
                // Sent again by the probe, and here after the newest.
                (-MINUTE_MS, 90_000, true),
                // The next one.
                (MINUTE_MS, MINUTE_MS + 1_000, false),
            ] {
                let result = probe.found(made_at, arrived_at)?;
                let newer = order.newer_than(&result, now).await;
                assert_eq!(newer.is_some(), is_old, "{ahead}: {made_at}, {arrived_at}");
            }
            // One that is older does not take the place of the newest.
            order.record(&probe.found(-MINUTE_MS, 90_000)?, now).await;
            assert_eq!(order.newer_than(&newest, now).await, None, "{ahead}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_result_is_not_old_because_the_clock_of_the_probe_was_put_right() -> TestResult {
        let mut probe = Probe::with_a_clock_ahead_by(2 * HOUR);
        let order = ProbeResultOrder::default();
        let ahead = probe.found(0, 1_000)?;
        let waiting = probe.found(-MINUTE_MS, -MINUTE_MS + 1_000)?;
        order.record(&ahead, at(1_000)).await;

        probe.ahead = 0;
        let right = probe.found(MINUTE_MS, MINUTE_MS + 1_000)?;
        let now = at(MINUTE_MS + 1_000);
        assert_eq!(order.newer_than(&right, now).await, None);
        // From here on those from before are the old ones.
        order.record(&right, now).await;
        for old in [&ahead, &waiting] {
            assert_eq!(order.newer_than(old, now).await, Some(right.times));
        }
        let next = probe.found(2 * MINUTE_MS, 2 * MINUTE_MS + 1_000)?;
        assert_eq!(order.newer_than(&next, at(2 * MINUTE_MS)).await, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_clock_that_was_put_back_is_believed_for_five_minutes_and_told_of_once() -> TestResult
    {
        let mut probe = Probe::with_a_clock_ahead_by(0);
        let order = ProbeResultOrder::default();
        order.record(&probe.found(0, 0)?, at(0)).await;

        // Somebody sets the time of another zone.
        probe.ahead = -2 * HOUR;
        let mut dropped = Vec::new();
        let mut told = Vec::new();
        for minute in 1..=9 {
            let result = probe.found(minute * MINUTE_MS, minute * MINUTE_MS)?;
            let now = at(minute * MINUTE_MS);
            order.record(&result, now).await;
            if let Some(newest) = order.newer_than(&result, now).await {
                dropped.push(minute);
                told.extend(order.minutes_to_tell(&result, newest, now));
            }
        }
        assert_eq!(dropped, [1, 2, 3, 4, 5]);
        assert_eq!(told, [4]);
        Ok(())
    }

    #[tokio::test]
    async fn a_result_is_not_old_because_the_clock_of_oneuptime_was_put_back() -> TestResult {
        // The probe runs on the same machine.
        let mut probe = Probe::with_a_clock_ahead_by(0);
        let order = ProbeResultOrder::default();
        order
            .record(&probe.found(2 * HOUR, 2 * HOUR)?, at(2 * HOUR))
            .await;
        let next = probe.found(MINUTE_MS, MINUTE_MS)?;
        assert_eq!(order.newer_than(&next, at(MINUTE_MS)).await, None);
        order.record(&next, at(MINUTE_MS)).await;
        assert_eq!(order.local.lock().get(&next.source), Some(&next.times));

        // Or on another one, whose clock was right all the time.
        probe.probe_id = Uuid::new_v4();
        order.record(&probe.found(0, 2 * HOUR)?, at(2 * HOUR)).await;
        let next = probe.found(MINUTE_MS, MINUTE_MS)?;
        assert_eq!(order.newer_than(&next, at(MINUTE_MS)).await, None);
        Ok(())
    }

    #[tokio::test]
    async fn the_servers_share_the_order_and_no_step_or_probe_makes_another_one_old() -> TestResult
    {
        let cache = Arc::new(LocalCacheBackend::new(100));
        let [one, other] = [(); 2].map(|()| ProbeResultOrder::with_cache(cache.clone()));
        assert!(format!("{one:?}").starts_with("ProbeResultOrder"));
        let mut probe = Probe::with_a_clock_ahead_by(0);
        let now = at(MINUTE_MS);
        let old = probe.found(0, 0)?;
        let newest = probe.found(MINUTE_MS, MINUTE_MS)?;
        one.record(&old, now).await;
        one.record(&newest, now).await;
        // Twice, as when it is tried again.
        one.record(&newest, now).await;
        other.record(&old, now).await;
        for order in [&one, &other] {
            assert_eq!(order.newer_than(&old, now).await, Some(newest.times));
            assert_eq!(order.newer_than(&newest, now).await, None);
        }

        let mut of_another_step = old.clone();
        of_another_step.source.step_id = "another step".to_string();
        probe.probe_id = Uuid::new_v4();
        for result in [of_another_step, probe.found(0, 0)?] {
            assert_eq!(one.newer_than(&result, now).await, None, "{result:?}");
        }
        // What names no probe, or no time, has no place among the others.
        for response in [
            json!({ "monitoredAt": "2026-12-24T10:00:00Z" }),
            json!({ "probeId": probe.probe_id.to_string() }),
        ] {
            assert!(ProbeResult::of_check(probe.monitor_id, &response, now).is_none());
        }
        Ok(())
    }
}
