//! Monitor evaluation summaries (`MonitorEvaluationSummary.ts`) and on-call page
//! timing (`OnCallPageTiming.ts`).
//!
//! - [`MonitorEvaluationSummary`]: structured per-evaluation breakdown stored on
//!   `MonitorLogV4.logBody.evaluationSummary` (and on latest request/server snapshots),
//!   consumed directly by Dashboard's `Monitor/View/Logs.tsx`, `SummaryInfo.tsx`,
//!   and `EvaluationLogList.tsx`.
//! - [`OnCallPageTiming`]: tracks the moment a check/ingest arrived (before queue wait)
//!   so on-call paging latency metrics measure end-to-end delivery from arrival rather
//!   than from when a worker finally picked up the job.

use crate::monitor_keys::PauseReason;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::time::Duration;

/// Cache namespace matching Node's `OnCallPageTiming.CACHE_NAMESPACE`.
pub const PAGE_TIMING_CACHE_NAMESPACE: &str = "on-call-page-start";
/// Cache TTL in seconds matching Node's `OnCallPageTiming.CACHE_EXPIRES_IN_SECONDS` (1 hour).
pub const PAGE_TIMING_CACHE_TTL_SECONDS: u64 = 60 * 60;

/// Single filter evaluation outcome in [`MonitorEvaluationCriteriaResult`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorEvaluationFilterResult {
    pub check_on: String,
    pub filter_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    pub met: bool,
    pub message: String,
}

/// Single criteria evaluation outcome in [`MonitorEvaluationSummary`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorEvaluationCriteriaResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub criteria_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub criteria_name: Option<String>,
    pub filter_condition: String,
    pub met: bool,
    pub message: String,
    pub filters: Vec<MonitorEvaluationFilterResult>,
}

/// Reason code string matching Node's `MonitorEvaluationNotEvaluatedReason`
/// (`"Archived" | "Disabled" | "ManualIncident" | "ScheduledMaintenance"`).
pub type MonitorEvaluationNotEvaluatedReason = String;

/// Structured event emitted during an evaluation (status change, incident/alert
/// opened or resolved, multi-probe agreement, not-evaluated, recovery hold).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorEvaluationEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub related_status_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub related_incident_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub related_alert_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_evaluated_reason: Option<MonitorEvaluationNotEvaluatedReason>,
}

/// Time window judged by a telemetry monitor evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorEvaluationWindow {
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub includes_end: Option<bool>,
}

/// One series row in a grouped check summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorEvaluationSeriesRow {
    pub fingerprint: String,
    pub labels: BTreeMap<String, String>,
    pub value_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metric_name: Option<String>,
    pub met_criteria_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_keeping_status: Option<bool>,
}

/// Series breakdown section of [`MonitorEvaluationSummary`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorEvaluationSeries {
    pub count: usize,
    pub rows: Vec<MonitorEvaluationSeriesRow>,
}

/// Structured evaluation summary matching Node's `MonitorEvaluationSummary`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorEvaluationSummary {
    pub evaluated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judged_window: Option<MonitorEvaluationWindow>,
    pub criteria_results: Vec<MonitorEvaluationCriteriaResult>,
    pub events: Vec<MonitorEvaluationEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series: Option<MonitorEvaluationSeries>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_in_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_judged: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_in_ms: Option<u64>,
}

impl MonitorEvaluationSummary {
    /// Creates an empty evaluation summary stamped at `evaluated_at`.
    pub fn new(evaluated_at: DateTime<Utc>) -> Self {
        Self {
            evaluated_at,
            judged_window: None,
            criteria_results: Vec::new(),
            events: Vec::new(),
            series: None,
            duration_in_ms: None,
            series_judged: None,
            interval_in_ms: None,
        }
    }

    /// Creates a `not-evaluated` summary when a monitor is paused/disabled/archived.
    pub fn not_evaluated(
        evaluated_at: DateTime<Utc>,
        reason_code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        let mut summary = Self::new(evaluated_at);
        summary.events.push(MonitorEvaluationEvent {
            event_type: "not-evaluated".to_string(),
            title: "Not evaluated".to_string(),
            message: Some(message.into()),
            at: Some(evaluated_at),
            related_status_id: None,
            related_incident_id: None,
            related_alert_id: None,
            series_fingerprint: None,
            not_evaluated_reason: Some(reason_code.into()),
        });
        summary
    }

    /// Creates a `not-evaluated` summary matching Node's `MonitorNotEvaluated.getEvent`
    /// (`getNotEvaluatedWords`) for a paused monitor (`PauseReason`).
    pub fn not_evaluated_for_pause(evaluated_at: DateTime<Utc>, reason: PauseReason) -> Self {
        let (title, message) = match reason {
            PauseReason::ManualIncident => (
                "Not evaluated: monitoring is paused by an incident",
                "An incident declared by hand paused this monitor's checks, so this was not evaluated against its criteria and opened or resolved nothing. Checks resume when the incident is resolved. To keep checking during incidents, turn on Keep monitoring during incidents in the monitor's settings.",
            ),
            PauseReason::ScheduledMaintenance => (
                "Not evaluated: monitoring is paused for scheduled maintenance",
                "A maintenance event paused this monitor's checks, so this was not evaluated against its criteria and opened or resolved nothing. Checks resume when the event ends.",
            ),
            PauseReason::Disabled => (
                "Not evaluated: monitoring is turned off",
                "This monitor's monitoring is turned off, so this was not evaluated against its criteria and opened or resolved nothing.",
            ),
            PauseReason::Archived => (
                "Not evaluated: the monitor is archived",
                "This monitor is archived, so this was not evaluated against its criteria and opened or resolved nothing.",
            ),
        };
        let mut summary = Self::new(evaluated_at);
        summary.events.push(MonitorEvaluationEvent {
            event_type: "not-evaluated".to_string(),
            title: title.to_string(),
            message: Some(message.to_string()),
            at: Some(evaluated_at),
            related_status_id: None,
            related_incident_id: None,
            related_alert_id: None,
            series_fingerprint: None,
            not_evaluated_reason: Some(reason.as_str().to_string()),
        });
        summary
    }

    /// Appends an event to `events`.
    pub fn push_event(&mut self, event: MonitorEvaluationEvent) {
        self.events.push(event);
    }

    /// Serializes into a JSON [`Value`], returning `Value::Null` only on impossible serializer error.
    pub fn to_json_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| json!({}))
    }
}

/// Where an on-call page's latency clock started (`OnCallPageStart`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnCallPageStart {
    #[serde(rename = "check-received")]
    CheckReceived,
    #[serde(rename = "record-created")]
    RecordCreated,
    #[serde(rename = "page-started")]
    PageStarted,
}

/// Start moment carried across evaluation & paging (`OnCallPageStartMoment`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnCallPageStartMoment {
    pub started_at: DateTime<Utc>,
    pub start: OnCallPageStart,
}

impl OnCallPageStartMoment {
    /// Serializes to the JSON cache representation Node uses (`OnCallPageTiming.toCacheValue`).
    pub fn to_cache_value(&self) -> String {
        json!({
            "startedAt": self.started_at.timestamp_millis(),
            "start": self.start,
        })
        .to_string()
    }

    /// Parses a cached page start (`OnCallPageTiming.fromCacheValue`).
    pub fn from_cache_value(raw: &str) -> Option<Self> {
        let parsed: Value = serde_json::from_str(raw).ok()?;
        let started_at_ms = parsed.get("startedAt")?.as_i64()?;
        let start: OnCallPageStart = serde_json::from_value(parsed.get("start")?.clone()).ok()?;
        let started_at = DateTime::from_timestamp_millis(started_at_ms)?;
        Some(Self { started_at, start })
    }
}

tokio::task_local! {
    static RECORD_CREATION_START: OnCallPageStartMoment;
    static PAGE_START: OnCallPageStartMoment;
}

/// Task-local + cache-backed page timing matching Node's `OnCallPageTiming`.
#[derive(Debug, Clone, Copy, Default)]
pub struct OnCallPageTiming;

impl OnCallPageTiming {
    /// Clamps `due_at` so a clock-skewed future timestamp never exceeds `now`
    /// (`OnCallPageTiming.getDueMoment`).
    pub fn get_due_moment(due_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> DateTime<Utc> {
        match due_at {
            Some(dt) if dt <= now => dt,
            _ => now,
        }
    }

    /// Runs `fut` with the check/record arrival moment bound in task-local storage
    /// (`OnCallPageTiming.runWithCheckReceivedAt`).
    pub async fn run_with_check_received_at<T, F: Future<Output = T>>(
        received_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
        fut: F,
    ) -> T {
        let moment = OnCallPageStartMoment {
            started_at: Self::get_due_moment(received_at, now),
            start: OnCallPageStart::CheckReceived,
        };
        RECORD_CREATION_START.scope(moment, fut).await
    }

    /// Runs `fut` inside an active page start scope (`OnCallPageTiming.runInPageStart`).
    pub async fn run_in_page_start<T, F: Future<Output = T>>(
        moment: OnCallPageStartMoment,
        fut: F,
    ) -> T {
        PAGE_START.scope(moment, fut).await
    }

    /// Returns the active check/record start moment if inside one, otherwise a fresh
    /// `PageStarted` moment clamped to `now` (`OnCallPageTiming.startPage`).
    pub fn start_page(due_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> OnCallPageStartMoment {
        if let Ok(moment) = RECORD_CREATION_START.try_with(|m| *m) {
            return moment;
        }
        OnCallPageStartMoment {
            started_at: Self::get_due_moment(due_at, now),
            start: OnCallPageStart::PageStarted,
        }
    }

    /// Returns the current task's active `PageStart` moment, if any.
    pub fn current_page_start() -> Option<OnCallPageStartMoment> {
        PAGE_START.try_with(|m| *m).ok()
    }

    /// Returns the current task's active check-received moment, if any.
    pub fn current_record_start() -> Option<OnCallPageStartMoment> {
        RECORD_CREATION_START.try_with(|m| *m).ok()
    }

    /// Stores the current page start for `notification_id` in `cache` (best-effort).
    pub async fn remember_page_start_of(cache: &dyn CacheBackend, notification_id: &str) {
        let Some(moment) = Self::current_page_start().or_else(Self::current_record_start) else {
            return;
        };
        if notification_id.trim().is_empty() {
            return;
        }
        let key = format!("{PAGE_TIMING_CACHE_NAMESPACE}:{notification_id}");
        let _ = cache
            .set(
                &key,
                moment.to_cache_value(),
                Duration::from_secs(PAGE_TIMING_CACHE_TTL_SECONDS),
            )
            .await;
    }

    /// Reads and deletes the stored page start for `notification_id` (best-effort).
    pub async fn take_page_start_of(
        cache: &dyn CacheBackend,
        notification_id: &str,
    ) -> Option<OnCallPageStartMoment> {
        if notification_id.trim().is_empty() {
            return None;
        }
        let key = format!("{PAGE_TIMING_CACHE_NAMESPACE}:{notification_id}");
        let raw = cache.get(&key).await.ok()??;
        let _ = cache.delete(&key).await;
        OnCallPageStartMoment::from_cache_value(&raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;
    use ou_cache::LocalCacheBackend;

    #[test]
    fn summary_serializes_with_node_camel_case_keys() {
        let now = Utc::now();
        let mut summary = MonitorEvaluationSummary::new(now);
        summary.duration_in_ms = Some(42);
        summary
            .criteria_results
            .push(MonitorEvaluationCriteriaResult {
                criteria_id: Some("c-1".to_string()),
                criteria_name: Some("Offline".to_string()),
                filter_condition: "All".to_string(),
                met: true,
                message: "Is Online is false.".to_string(),
                filters: vec![MonitorEvaluationFilterResult {
                    check_on: "Is Online".to_string(),
                    filter_type: "False".to_string(),
                    value: None,
                    met: true,
                    message: "Is Online is false.".to_string(),
                }],
            });
        let val = summary.to_json_value();
        assert_eq!(val["durationInMs"], 42);
        assert_eq!(val["criteriaResults"][0]["criteriaId"], "c-1");
        assert_eq!(
            val["criteriaResults"][0]["filters"][0]["checkOn"],
            "Is Online"
        );
    }

    #[tokio::test]
    async fn page_timing_tracks_received_at_and_roundtrips_through_cache() {
        let now = Utc::now();
        let received = now - ChronoDuration::seconds(15);
        let future = now + ChronoDuration::seconds(60);

        assert_eq!(
            OnCallPageTiming::get_due_moment(Some(received), now),
            received
        );
        assert_eq!(OnCallPageTiming::get_due_moment(Some(future), now), now);

        let cache = LocalCacheBackend::new(1024);
        OnCallPageTiming::run_with_check_received_at(Some(received), now, async {
            let started = OnCallPageTiming::start_page(None, now);
            assert_eq!(started.start, OnCallPageStart::CheckReceived);
            assert_eq!(started.started_at, received);

            OnCallPageTiming::run_in_page_start(started, async {
                OnCallPageTiming::remember_page_start_of(&cache, "notif-1").await;
            })
            .await;
        })
        .await;

        let taken = OnCallPageTiming::take_page_start_of(&cache, "notif-1").await;
        assert!(taken.is_some());
        if let Some(m) = taken {
            assert_eq!(m.start, OnCallPageStart::CheckReceived);
            assert_eq!(m.started_at.timestamp_millis(), received.timestamp_millis());
        }
        // Taken once: deleted afterwards.
        assert!(OnCallPageTiming::take_page_start_of(&cache, "notif-1")
            .await
            .is_none());
    }
}
