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

use crate::criteria::NotJudged;
use crate::grouping::GroupingNote;
use crate::incoming_request_stores::BYTES_PER_MEGABYTE;
use crate::monitor_keys::PauseReason;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_delivery_ledger::timing::{self as ledger_timing, PageStartMoment};
use ou_monitor_text::evaluation_sentence::{EvaluationSentence, EvaluationText};
use ou_runtime::app_metrics::notification::PageStartKind;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::future::Future;

/// Cache namespace matching Node's `OnCallPageTiming.CACHE_NAMESPACE`.
pub const PAGE_TIMING_CACHE_NAMESPACE: &str = ledger_timing::PAGE_START_CACHE_NAMESPACE;
/// Cache TTL in seconds matching Node's `OnCallPageTiming.CACHE_EXPIRES_IN_SECONDS` (6 hours).
pub const PAGE_TIMING_CACHE_TTL_SECONDS: u64 = ledger_timing::TIMING_CACHE_TTL.as_secs();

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
    /// The sentence `message` was filled from, for each reader's language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_sentence: Option<EvaluationSentence>,
}

/// Why a criteria was not judged (`MonitorEvaluationCriteriaSkipCause`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CriteriaSkipCause {
    Disabled,
    OutsideActiveHours,
    /// An earlier one was met and set the status.
    EarlierCriterionMatched,
    /// The first one that was met changes no status, and a later one set it.
    StatusAlreadySet,
    /// An earlier one was met, and this one has no status to set.
    ChangesNoStatus,
}

impl CriteriaSkipCause {
    pub(crate) const fn reason(self) -> &'static str {
        match self {
            Self::Disabled => "This criterion is disabled, so it was not evaluated.",
            Self::OutsideActiveHours => {
                "This criteria is judged only during its active hours, and this check was outside \
                 them."
            }
            Self::EarlierCriterionMatched => {
                "An earlier criterion already matched. Criteria are evaluated in order for this \
                 monitor, so evaluation stopped at the first match."
            }
            Self::StatusAlreadySet => {
                "An earlier criterion already matched and set the monitor's status. Criteria are \
                 evaluated in order for this monitor, so evaluation stopped at the first match \
                 that changes the status."
            }
            Self::ChangesNoStatus => {
                "An earlier criterion already matched, and this one changes no status, so it was \
                 not evaluated. After the first match, only the criteria that change the status \
                 are evaluated, until one of them matches."
            }
        }
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_cause: Option<CriteriaSkipCause>,
}

impl MonitorEvaluationCriteriaResult {
    /// Which of its conditions were met, in their order.
    pub(crate) fn conditions_met(&self) -> Vec<bool> {
        self.filters.iter().map(|condition| condition.met).collect()
    }
}

/// Reason code string matching Node's `MonitorEvaluationNotEvaluatedReason`
/// (`"Archived" | "Disabled" | "ManualIncident" | "ScheduledMaintenance"`).
pub type MonitorEvaluationNotEvaluatedReason = String;

/// What an evaluation did, as the Dashboard draws it (`MonitorEvaluationEventType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MonitorEvaluationEventType {
    CriteriaMet,
    CriteriaNotMet,
    IncidentCreated,
    IncidentResolved,
    IncidentSkipped,
    AlertCreated,
    AlertResolved,
    AlertSkipped,
    MonitorStatusChanged,
    MonitorStatusKept,
    ProbeAgreement,
    /// How a criteria of an Incoming Request monitor that groups by a field took a request.
    Grouping,
    RequestsSkipped,
    NotEvaluated,
    /// More series meet a criteria, or more values of a request fire, than one check acts on. Or
    /// there are more resources than a monitor expects to hear from.
    SeriesLeftOut,
    /// Nothing is heard any more of series that something is open for.
    SeriesSilent,
    /// A condition names a query that the monitor does not have, and is judged by another.
    QueryGone,
}

/// Something an evaluation did, or did not and why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorEvaluationEvent {
    #[serde(rename = "type")]
    pub event_type: MonitorEvaluationEventType,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The sentences `title` and `message` were filled from, for each reader's language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_sentence: Option<EvaluationSentence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_sentence: Option<EvaluationSentence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_criteria_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_incident_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_incident_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_incident_number_with_prefix: Option<String>,
    /// When it was opened, for one that was open before this evaluation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_incident_created_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_alert_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_alert_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_alert_number_with_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_alert_created_at: Option<DateTime<Utc>>,
    /// The series the event is about; none for one about the whole monitor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_evaluated_reason: Option<MonitorEvaluationNotEvaluatedReason>,
    /// How a criteria that groups took the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grouping: Option<GroupingNote>,
}

impl MonitorEvaluationEvent {
    pub fn new(
        event_type: MonitorEvaluationEventType,
        title: impl Into<EvaluationText>,
        message: impl Into<EvaluationText>,
        at: DateTime<Utc>,
    ) -> Self {
        let (title, title_sentence) = title.into().into_parts();
        let (message, message_sentence) = message.into().into_parts();
        Self {
            event_type,
            title,
            message: Some(message),
            title_sentence,
            message_sentence,
            at: Some(at),
            related_criteria_id: None,
            related_incident_id: None,
            related_incident_number: None,
            related_incident_number_with_prefix: None,
            related_incident_created_at: None,
            related_alert_id: None,
            related_alert_number: None,
            related_alert_number_with_prefix: None,
            related_alert_created_at: None,
            series_fingerprint: None,
            not_evaluated_reason: None,
            grouping: None,
        }
    }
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

impl MonitorEvaluationWindow {
    /// The window as a root cause names it, for readers in every zone
    /// (`TelemetryJudgedWindow.describe`): "2026-11-27 10:00:07 up to, but not including, 10:01:07
    /// UTC". Nothing for one that ends before it starts.
    pub(crate) fn in_words(&self) -> Option<String> {
        let (start, end) = (self.starts_at, self.ends_at);
        if end < start {
            return None;
        }
        let to = if self.includes_end == Some(false) {
            "up to, but not including,"
        } else {
            "to"
        };
        // The date of one day once.
        let end = if start.date_naive() == end.date_naive() {
            end.format("%H:%M:%S")
        } else {
            end.format("%Y-%m-%d %H:%M:%S")
        };
        Some(format!(
            "{} {to} {end} UTC",
            start.format("%Y-%m-%d %H:%M:%S")
        ))
    }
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

/// Counts of incoming requests skipped before an evaluation (`SkippedIncomingRequestsNote`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedIncomingRequestsNote {
    pub over_limit: u64,
    pub over_request_limit: Option<u64>,
    pub request_limit: Option<u64>,
    pub over_byte_limit: Option<u64>,
    pub byte_limit: Option<u64>,
    pub after_failures: u64,
    pub attempts: u64,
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

    /// The summary of a check that judged nothing, with the event that says why.
    fn not_evaluated(
        evaluated_at: DateTime<Utc>,
        title: impl Into<EvaluationText>,
        message: impl Into<EvaluationText>,
    ) -> Self {
        let mut summary = Self::new(evaluated_at);
        summary.events.push(MonitorEvaluationEvent::new(
            MonitorEvaluationEventType::NotEvaluated,
            title,
            message,
            evaluated_at,
        ));
        summary
    }

    /// The summary of a check that cannot be judged as its monitor is set up, for `reason`.
    pub(crate) fn not_judged(evaluated_at: DateTime<Utc>, reason: &NotJudged) -> Self {
        Self::not_evaluated(
            evaluated_at,
            EvaluationSentence::new(
                "Not evaluated: this monitor cannot be checked as it is set up",
            ),
            EvaluationSentence::new(
                "{{reason}} Until that is corrected, this monitor opens and resolves nothing.",
            )
            .with("reason", reason.to_string()),
        )
    }

    /// The summary of a check whose probe, which cannot ping, heard nothing of the host: not when
    /// it connected to TCP port `port` of it instead, if it did.
    pub(crate) fn without_answer(evaluated_at: DateTime<Utc>, port: Option<u64>) -> Self {
        let message = match port {
            Some(port) => EvaluationSentence::new("The probe connected to TCP port {{port}} of the host instead, and nothing came back. That does not say whether the host is up, so this check opened and resolved nothing. Pick a probe that can send pings, or give this one its pings back.")
                .with("port", port.to_string()),
            None => EvaluationSentence::new("The host was not pinged. That does not say whether the host is up, so this check opened and resolved nothing. Pick a probe that can send pings, or give this one its pings back."),
        };
        Self::not_evaluated(
            evaluated_at,
            EvaluationSentence::new("Not evaluated: the probe cannot send pings"),
            message,
        )
    }

    /// The summary of a check that OneUptime failed to evaluate, however often it tried.
    pub(crate) fn given_up(evaluated_at: DateTime<Utc>) -> Self {
        Self::not_evaluated(
            evaluated_at,
            EvaluationSentence::new("Not evaluated: OneUptime failed to evaluate this check"),
            EvaluationSentence::new("Something went wrong on the OneUptime server each time it tried to evaluate this check, so it was given up and opened or resolved nothing. The next check is evaluated as usual. The server's own log says what went wrong."),
        )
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
        let mut summary = Self::not_evaluated(
            evaluated_at,
            EvaluationSentence::new(title),
            EvaluationSentence::new(message),
        );
        for event in &mut summary.events {
            event.not_evaluated_reason = Some(reason.as_str().to_string());
        }
        summary
    }

    /// Appends an event to `events`.
    pub fn push_event(&mut self, event: MonitorEvaluationEvent) {
        self.events.push(event);
    }

    /// The summary as it is kept with what is about `series`, or about the monitor as a whole:
    /// without what happened to other series, and without the list of them all
    /// (`EvaluationEventSeries.keptFor`).
    pub(crate) fn kept_with(&self, series: Option<&str>) -> Self {
        let is_kept = |event: &&MonitorEvaluationEvent| {
            let about = event.series_fingerprint.as_deref();
            about.is_none() || about == series
        };
        Self {
            evaluated_at: self.evaluated_at,
            judged_window: self.judged_window.clone(),
            criteria_results: self.criteria_results.clone(),
            events: self.events.iter().filter(is_kept).cloned().collect(),
            series: None,
            duration_in_ms: self.duration_in_ms,
            series_judged: self.series_judged,
            interval_in_ms: self.interval_in_ms,
        }
    }

    /// Formats `requests-skipped` evaluation summary events matching Node's
    /// `MonitorResourceUtil.describeSkippedIncomingRequests` word-for-word.
    pub fn describe_skipped_incoming_requests(
        skipped: &SkippedIncomingRequestsNote,
        at: DateTime<Utc>,
    ) -> Vec<MonitorEvaluationEvent> {
        let mut events = Vec::new();
        let make = |count: u64, message: EvaluationSentence| {
            let title = EvaluationSentence::new("Requests not evaluated: {{skipped}}");
            let kind = MonitorEvaluationEventType::RequestsSkipped;
            let title = title.with("skipped", count.to_string());
            MonitorEvaluationEvent::new(kind, title, message, at)
        };

        let over_limit = skipped.over_limit;
        let over_request_limit = match (skipped.request_limit, skipped.over_request_limit) {
            (Some(limit), Some(count)) if limit > 0 => over_limit.min(count),
            _ => 0,
        };
        let over_byte_limit = match (skipped.byte_limit, skipped.over_byte_limit) {
            (Some(limit), Some(count)) if limit > 0 => {
                over_limit.saturating_sub(over_request_limit).min(count)
            }
            _ => 0,
        };
        let over_unnamed = over_limit
            .saturating_sub(over_request_limit)
            .saturating_sub(over_byte_limit);

        if over_request_limit > 0 {
            let limit = skipped.request_limit.unwrap_or(0);
            events.push(make(
                over_request_limit,
                EvaluationSentence::new(
                    "More requests were waiting to be evaluated than the {{limit}} this monitor keeps, so the oldest of them were skipped. An incident or alert a skipped request would have opened or resolved may be missing or still open.",
                )
                .with("limit", limit.to_string()),
            ));
        }

        if over_byte_limit > 0 {
            let byte_limit = skipped.byte_limit.unwrap_or(0) as f64;
            let mb = ((byte_limit / (BYTES_PER_MEGABYTE as f64)) * 10.0).round() / 10.0;
            let size = if (mb - mb.trunc()).abs() < f64::EPSILON {
                format!("{}", mb as u64)
            } else {
                format!("{mb:.1}")
            };
            events.push(make(
                over_byte_limit,
                EvaluationSentence::new(
                    "The requests waiting to be evaluated took more than the {{size}} MB this monitor keeps, so the oldest of them were skipped. An incident or alert a skipped request would have opened or resolved may be missing or still open.",
                )
                .with("size", size),
            ));
        }

        if over_unnamed > 0 {
            events.push(make(
                over_unnamed,
                EvaluationSentence::new(
                    "More requests were waiting to be evaluated than this monitor keeps, so the oldest of them were skipped. An incident or alert a skipped request would have opened or resolved may be missing or still open.",
                ),
            ));
        }

        if skipped.after_failures > 0 {
            events.push(make(
                skipped.after_failures,
                EvaluationSentence::new(
                    "A request is skipped once evaluating it has failed {{attempts}} times. An incident or alert a skipped request would have opened or resolved may be missing or still open.",
                )
                .with("attempts", skipped.attempts.to_string()),
            ));
        }

        events
    }

    /// Serializes into a JSON [`Value`], returning `Value::Null` only on impossible serializer error.
    pub fn to_json_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| json!({}))
    }
}

/// Where an on-call page's latency clock started (`OnCallPageStart`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnCallPageStart {
    #[serde(rename = "monitor_data_received")]
    CheckReceived,
    #[serde(rename = "record_created")]
    RecordCreated,
    #[serde(rename = "page_started")]
    PageStarted,
}

impl From<OnCallPageStart> for PageStartKind {
    fn from(value: OnCallPageStart) -> Self {
        match value {
            OnCallPageStart::CheckReceived => Self::MonitorDataReceived,
            OnCallPageStart::RecordCreated => Self::RecordCreated,
            OnCallPageStart::PageStarted => Self::PageStarted,
        }
    }
}

impl From<PageStartKind> for OnCallPageStart {
    fn from(value: PageStartKind) -> Self {
        match value {
            PageStartKind::MonitorDataReceived => Self::CheckReceived,
            PageStartKind::RecordCreated => Self::RecordCreated,
            PageStartKind::PageStarted => Self::PageStarted,
        }
    }
}

/// Start moment carried across evaluation & paging (`OnCallPageStartMoment`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnCallPageStartMoment {
    pub started_at: DateTime<Utc>,
    pub start: OnCallPageStart,
}

impl From<OnCallPageStartMoment> for PageStartMoment {
    fn from(value: OnCallPageStartMoment) -> Self {
        Self {
            started_at: value.started_at,
            start: value.start.into(),
        }
    }
}

impl From<PageStartMoment> for OnCallPageStartMoment {
    fn from(value: PageStartMoment) -> Self {
        Self {
            started_at: value.started_at,
            start: value.start.into(),
        }
    }
}

impl OnCallPageStartMoment {
    /// Serializes to the JSON cache representation Node uses (`OnCallPageTiming.toCacheValue`).
    pub fn to_cache_value(&self) -> String {
        PageStartMoment::from(*self).to_cache_value()
    }

    /// Parses a cached page start (`OnCallPageTiming.fromCacheValue`).
    pub fn from_cache_value(raw: &str) -> Option<Self> {
        PageStartMoment::from_cache_value(raw).map(Self::from)
    }
}

/// Task-local + cache-backed page timing matching Node's `OnCallPageTiming`, delegating to
/// [`ou_delivery_ledger::timing`] so monitor ingestion and on-call paging share the exact same
/// task-local context and Valkey keys.
#[derive(Debug, Clone, Copy, Default)]
pub struct OnCallPageTiming;

impl OnCallPageTiming {
    /// Clamps `due_at` so a clock-skewed future timestamp never exceeds `now`
    /// (`OnCallPageTiming.getDueMoment`).
    pub fn get_due_moment(due_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> DateTime<Utc> {
        ledger_timing::get_due_moment(due_at, now)
    }

    /// Runs `fut` with the monitor data arrival moment bound in the shared task-local storage
    /// (`OnCallPageTiming.runAsMonitorTriggered`). When `received_at` is `None`, clears any outer
    /// monitor trigger so the record's creation time is used instead.
    pub async fn run_with_check_received_at<T, F: Future<Output = T>>(
        received_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
        fut: F,
    ) -> T {
        let clamped = received_at.map(|dt| Self::get_due_moment(Some(dt), now));
        ledger_timing::run_as_monitor_triggered(clamped, fut).await
    }

    /// Runs `fut` inside an active page start scope (`OnCallPageTiming.runInPageStart`).
    pub async fn run_in_page_start<T, F: Future<Output = T>>(
        moment: OnCallPageStartMoment,
        fut: F,
    ) -> T {
        ledger_timing::run_in_page_start(moment.into(), fut).await
    }

    /// Returns the active check/record start moment if inside one, otherwise a fresh
    /// `PageStarted` moment clamped to `now` (`OnCallPageTiming.startPage`).
    pub fn start_page(due_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> OnCallPageStartMoment {
        if let Some(received_at) = ledger_timing::current_monitor_data_received_at() {
            return OnCallPageStartMoment {
                started_at: received_at,
                start: OnCallPageStart::CheckReceived,
            };
        }
        ledger_timing::start_page(due_at, now).into()
    }

    /// Returns the current task's active `PageStart` moment, if any.
    pub fn current_page_start() -> Option<OnCallPageStartMoment> {
        ledger_timing::current_page_start().map(OnCallPageStartMoment::from)
    }

    /// Returns the current task's active monitor check-received moment, if any.
    pub fn current_record_start() -> Option<OnCallPageStartMoment> {
        ledger_timing::current_monitor_data_received_at().map(|started_at| OnCallPageStartMoment {
            started_at,
            start: OnCallPageStart::CheckReceived,
        })
    }

    /// Stores the current page start for `notification_id` in `cache` (best-effort).
    pub async fn remember_page_start_of(cache: &dyn CacheBackend, notification_id: &str) {
        ledger_timing::remember_page_start_of(cache, notification_id).await;
    }

    /// Reads and deletes the stored page start for `notification_id` (best-effort).
    pub async fn take_page_start_of(
        cache: &dyn CacheBackend,
        notification_id: &str,
    ) -> Option<OnCallPageStartMoment> {
        ledger_timing::take_page_start_of(cache, notification_id)
            .await
            .map(OnCallPageStartMoment::from)
    }

    /// Extracts when OneUptime received the monitor data from a monitor check payload
    /// (`OnCallPageTiming.getMonitorDataReceivedAt`): `None` for any check of absence
    /// (`onlyCheckForIncomingRequestReceivedAt`, `onlyCheckRequestReceivedAt`,
    /// `onlyCheckForIncomingEmailReceivedAt`); otherwise `incomingRequestReceivedAt` (when that
    /// key is present) or `dataReceivedAt`.
    pub fn monitor_data_received_at(check: &Value) -> Option<DateTime<Utc>> {
        let obj = check.as_object()?;
        if obj.get("onlyCheckForIncomingRequestReceivedAt") == Some(&Value::Bool(true))
            || obj.get("onlyCheckRequestReceivedAt") == Some(&Value::Bool(true))
            || obj.get("onlyCheckForIncomingEmailReceivedAt") == Some(&Value::Bool(true))
        {
            return None;
        }
        let field = if obj.contains_key("incomingRequestReceivedAt") {
            obj.get("incomingRequestReceivedAt")
        } else {
            obj.get("dataReceivedAt")
        }?;
        parse_iso_timestamp(field)
    }

    /// Stamps `dataReceivedAt` onto a monitor check payload from OneUptime's own ingestion
    /// timestamp (clamped `<= now`) and strips any sender-supplied `dataReceivedAt`
    /// (`OnCallPageTiming.stampMonitorDataReceivedAt`).
    pub fn stamp_monitor_data_received_at(
        check: &mut Value,
        stamp: Option<&Value>,
        now: DateTime<Utc>,
    ) {
        let Some(obj) = check.as_object_mut() else {
            return;
        };
        if let Some(dt) = stamp.and_then(parse_iso_timestamp) {
            let clamped = Self::get_due_moment(Some(dt), now);
            obj.insert(
                "dataReceivedAt".to_string(),
                Value::String(clamped.to_rfc3339()),
            );
        } else {
            obj.remove("dataReceivedAt");
        }
    }
}

fn parse_iso_timestamp(value: &Value) -> Option<DateTime<Utc>> {
    match value {
        Value::String(raw) => DateTime::parse_from_rfc3339(raw.trim())
            .ok()
            .map(|dt| dt.with_timezone(&Utc)),
        Value::Object(map)
            if matches!(
                map.get("_type").and_then(Value::as_str),
                Some("Date" | "DateTime")
            ) =>
        {
            map.get("value").and_then(parse_iso_timestamp)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;
    use ou_cache::LocalCacheBackend;

    /// In the words of Node's `TelemetryJudgedWindow`.
    #[test]
    fn a_window_is_named_in_utc_with_the_date_of_one_day_once() -> Result<(), chrono::ParseError> {
        for (starts_at, ends_at, includes_end, words) in [
            (
                "2026-11-27T10:00:07.250Z",
                "2026-11-27T10:01:07.250Z",
                Some(false),
                Some("2026-11-27 10:00:07 up to, but not including, 10:01:07 UTC"),
            ),
            (
                "2026-11-26T10:00:07Z",
                "2026-11-27T10:00:07Z",
                Some(false),
                Some("2026-11-26 10:00:07 up to, but not including, 2026-11-27 10:00:07 UTC"),
            ),
            (
                "2026-11-27T10:00:07Z",
                "2026-11-27T10:01:07Z",
                None,
                Some("2026-11-27 10:00:07 to 10:01:07 UTC"),
            ),
            (
                "2026-11-27T10:01:07Z",
                "2026-11-27T10:01:07Z",
                None,
                Some("2026-11-27 10:01:07 to 10:01:07 UTC"),
            ),
            ("2026-11-27T10:01:07Z", "2026-11-27T10:00:07Z", None, None),
        ] {
            let window = MonitorEvaluationWindow {
                starts_at: starts_at.parse()?,
                ends_at: ends_at.parse()?,
                includes_end,
            };
            assert_eq!(window.in_words().as_deref(), words, "{starts_at}");
        }
        Ok(())
    }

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
                    message_sentence: None,
                }],
                skipped: None,
                skip_reason: None,
                skip_cause: None,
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

    #[test]
    fn monitor_data_received_at_and_stamp_match_node_rules() {
        let now = Utc::now();
        let past = now - chrono::Duration::seconds(30);
        let future = now + chrono::Duration::seconds(60);

        // Absence checks return None even when timestamps are present.
        for flag in [
            "onlyCheckForIncomingRequestReceivedAt",
            "onlyCheckRequestReceivedAt",
            "onlyCheckForIncomingEmailReceivedAt",
        ] {
            let check = json!({
                flag: true,
                "incomingRequestReceivedAt": past.to_rfc3339(),
                "dataReceivedAt": past.to_rfc3339(),
            });
            assert_eq!(OnCallPageTiming::monitor_data_received_at(&check), None);
        }

        // incomingRequestReceivedAt wins when key is present; dataReceivedAt used otherwise.
        let req_check = json!({
            "incomingRequestReceivedAt": past.to_rfc3339(),
            "dataReceivedAt": now.to_rfc3339(),
        });
        assert_eq!(
            OnCallPageTiming::monitor_data_received_at(&req_check).map(|t| t.timestamp_millis()),
            Some(past.timestamp_millis())
        );

        // Stamping strips probe-supplied dataReceivedAt when ingestion stamp is missing,
        // and clamps future timestamps to `now`.
        let mut spoofed = json!({ "dataReceivedAt": past.to_rfc3339() });
        OnCallPageTiming::stamp_monitor_data_received_at(&mut spoofed, None, now);
        assert!(spoofed.get("dataReceivedAt").is_none());

        let mut future_check = json!({ "dataReceivedAt": past.to_rfc3339() });
        let future_val = json!(future.to_rfc3339());
        OnCallPageTiming::stamp_monitor_data_received_at(&mut future_check, Some(&future_val), now);
        assert_eq!(
            OnCallPageTiming::monitor_data_received_at(&future_check).map(|t| t.timestamp_millis()),
            Some(now.timestamp_millis())
        );
    }
}
