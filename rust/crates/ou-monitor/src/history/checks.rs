//! The checks of one series of a monitor, as the windows of its criteria read them: how many
//! met a condition and when they were made, and the one before the check being judged
//! (`MetricService.summarizeMonitorChecks`, `readPreviousMonitorChecks`).

use super::window_options::FilterWindow;
use super::{
    MonitorSeriesReader, MonitorStepSeriesScope, SeriesSample, CRITERIA_FILTER_KEY_ATTRIBUTE,
    DISK_PATH_ATTRIBUTE, PROBE_ID_ATTRIBUTE,
};
use crate::criteria::filter_type;
use crate::criteria::nearness::Nearness;
use crate::criteria_types::MetricOutcome;
use chrono::{DateTime, Utc};
use ou_model_hooks::monitoring_interval::interval_in_ms;
use ou_monitor_text::evaluation_sentence::EvaluationText;
use uuid::Uuid;

/// How much longer than usual a monitor's checks may be apart, or away from an end of a
/// window, for the window to count as covered (`WindowCoverage.TOLERANCE_FACTOR`).
const WINDOW_TOLERANCE_FACTOR: f64 = 1.5;

/// The check whose filters are judged: whose it is, and when it was made.
#[derive(Debug, Clone, Copy)]
pub(crate) struct JudgedCheck<'a> {
    pub(crate) reader: &'a dyn MonitorSeriesReader,
    pub(crate) project_id: Uuid,
    pub(crate) monitor_id: Uuid,
    /// The probe that made it. A server reports itself.
    pub(crate) probe_id: Option<Uuid>,
    pub(crate) step_scope: &'a MonitorStepSeriesScope,
    pub(crate) monitoring_interval: Option<&'a str>,
    /// Now: where every window ends.
    pub(crate) now: DateTime<Utc>,
    /// When the check was made.
    pub(crate) checked_at: DateTime<Utc>,
    /// Whether it was judged before and is only read back, for what its probe found: its
    /// matches are in their history already.
    pub(crate) is_stored: bool,
}

/// What the check being judged made of a filter that keeps a history of its matches.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CheckMatch<'a> {
    pub(crate) filter_key: &'a str,
    pub(crate) matched: bool,
}

/// What a filter makes of a check, or of a window of them (`CheckWindowJudgement`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CheckJudgement {
    pub(crate) is_met: bool,
    /// Why, for one that is met, and what says more than its values for one that is not.
    pub(crate) message: Option<EvaluationText>,
    /// How near its series is to meeting it, for a filter on a metric that is not met yet.
    pub(crate) nearness: Option<Nearness>,
    /// Whether what it is judged by, the check itself, the ones before it or the same hour of the
    /// earlier weeks, could not be read, or its expression did not get to its end. It is not met
    /// then, and nobody knows whether it should be.
    pub(crate) is_unread: bool,
}

impl From<Option<EvaluationText>> for CheckJudgement {
    /// What a filter found on a check alone: nothing when it is not met.
    fn from(finding: Option<EvaluationText>) -> Self {
        Self {
            is_met: finding.is_some(),
            message: finding,
            nearness: None,
            is_unread: false,
        }
    }
}

impl From<MetricOutcome> for CheckJudgement {
    fn from(outcome: MetricOutcome) -> Self {
        match outcome {
            MetricOutcome::Met(reason) => Some(reason).into(),
            MetricOutcome::NotMet => Self::not_found(),
            MetricOutcome::NotYet { nearness, why } => Self {
                nearness: Some(nearness),
                ..Self::not_met(why)
            },
        }
    }
}

impl CheckJudgement {
    pub(super) fn of(is_met: bool, message: String) -> Self {
        Self {
            is_met,
            message: Some(message.into()),
            nearness: None,
            is_unread: false,
        }
    }

    /// The judgement of a filter that is not met, and says no more of it.
    pub(crate) fn not_found() -> Self {
        None.into()
    }

    pub(super) fn met(message: String) -> Self {
        Self::of(true, message)
    }

    pub(crate) fn not_met(message: String) -> Self {
        Self::of(false, message)
    }

    /// What was found, when it is met.
    pub(crate) fn finding(self) -> Option<EvaluationText> {
        if self.is_met {
            self.message
        } else {
            None
        }
    }

    /// The judgement by what could not be read.
    pub(crate) fn unread(message: String) -> Self {
        Self {
            is_unread: true,
            ..Self::not_met(message)
        }
    }

    /// The judgement of one of several disks.
    pub(crate) fn of_disk(self, disk_path: &str) -> Self {
        let message = self.message.map(|message| match message {
            // A sentence names its disk by itself.
            EvaluationText::Sentence(_) => message,
            EvaluationText::English(_) => format!("Disk {disk_path} - {message}").into(),
        });
        Self { message, ..self }
    }
}

impl<'a> JudgedCheck<'a> {
    /// How often the monitor is checked, when it has a schedule.
    pub(super) fn scheduled_interval_ms(&self) -> Option<i64> {
        interval_in_ms(self.monitoring_interval?, self.now)
    }

    /// The checks of the step in `window`, whichever probe made them.
    pub(super) fn query<'q>(
        &self,
        metric_name: &'q str,
        window: FilterWindow,
        attributes: &'q [(String, String)],
    ) -> CheckQuery<'q>
    where
        'a: 'q,
    {
        CheckQuery {
            project_id: self.project_id,
            monitor_id: self.monitor_id,
            metric_name,
            from: self.now - window.length(),
            to: self.now,
            step_scope: Some(self.step_scope),
            attributes,
        }
    }

    /// What tells the checks of this one's probe from another's: its probe, the filter whose
    /// matches they are, and the disk.
    pub(super) fn attributes_of(
        &self,
        matched: Option<CheckMatch<'_>>,
        disk_path: Option<&str>,
    ) -> Vec<(String, String)> {
        let probe_id = self.probe_id.map(|id| id.to_string()).unwrap_or_default();
        let filter_key = matched.map(|matched| matched.filter_key.to_string());
        [
            Some((PROBE_ID_ATTRIBUTE, probe_id)),
            filter_key.map(|key| (CRITERIA_FILTER_KEY_ATTRIBUTE, key)),
            disk_path.map(|path| (DISK_PATH_ATTRIBUTE, path.to_string())),
        ]
        .into_iter()
        .flatten()
        .map(|(name, value)| (name.to_string(), value))
        .collect()
    }

    /// Logs that the checks a filter needs could not be read.
    pub(super) fn warn_unread(&self, metric_name: &str, error: &str) {
        tracing::warn!(
            project_id = %self.project_id,
            monitor_id = %self.monitor_id,
            metric_name,
            error,
            "the checks a monitor's criteria looks back over could not be read"
        );
    }
}

/// The checks to read: one series of a monitor between two times.
#[derive(Debug, Clone, Copy)]
pub struct CheckQuery<'a> {
    pub project_id: Uuid,
    pub monitor_id: Uuid,
    pub metric_name: &'a str,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    /// The step whose checks they are, or every step's.
    pub step_scope: Option<&'a MonitorStepSeriesScope>,
    /// What else the checks have: the probe that made them, a disk. "" is a check without the
    /// attribute.
    pub attributes: &'a [(String, String)],
}

/// How a check's value is compared (`MonitorCheckComparison`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckComparison {
    GreaterThan,
    GreaterThanOrEqualTo,
    LessThan,
    LessThanOrEqualTo,
    EqualTo,
    NotEqualTo,
}

impl CheckComparison {
    /// The comparison a filter type stands for, if it compares numbers.
    pub(crate) fn of_filter_type(filter_type: &str) -> Option<Self> {
        Some(match filter_type {
            filter_type::GREATER_THAN => Self::GreaterThan,
            filter_type::GREATER_THAN_OR_EQUAL_TO => Self::GreaterThanOrEqualTo,
            filter_type::LESS_THAN => Self::LessThan,
            filter_type::LESS_THAN_OR_EQUAL_TO => Self::LessThanOrEqualTo,
            filter_type::EQUAL_TO => Self::EqualTo,
            filter_type::NOT_EQUAL_TO => Self::NotEqualTo,
            _ => return None,
        })
    }

    pub(crate) fn is_met(self, value: f64, threshold: f64) -> bool {
        match self {
            Self::GreaterThan => value > threshold,
            Self::GreaterThanOrEqualTo => value >= threshold,
            Self::LessThan => value < threshold,
            Self::LessThanOrEqualTo => value <= threshold,
            Self::EqualTo => value == threshold,
            Self::NotEqualTo => value != threshold,
        }
    }

    /// The operator ClickHouse compares with.
    fn operator(self) -> &'static str {
        match self {
            Self::GreaterThan => ">",
            Self::GreaterThanOrEqualTo => ">=",
            Self::LessThan => "<",
            Self::LessThanOrEqualTo => "<=",
            Self::EqualTo => "=",
            Self::NotEqualTo => "!=",
        }
    }
}

/// What a check's value has to be for the check to count as matching.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CheckCondition {
    pub comparison: CheckComparison,
    pub threshold: f64,
    /// How many of the threshold's units one of the value's is: 24 for hours of a value kept
    /// in days.
    pub units: f64,
}

impl CheckCondition {
    pub fn is_met(&self, value: f64) -> bool {
        self.comparison.is_met(value * self.units, self.threshold)
    }

    /// The condition on the rows' `value`, for ClickHouse.
    pub(super) fn sql(&self) -> String {
        format!(
            "assumeNotNull(value) * {} {} {}",
            sql_number(self.units),
            self.comparison.operator(),
            sql_number(self.threshold),
        )
    }
}

/// A number in a ClickHouse statement, exactly.
fn sql_number(number: f64) -> String {
    format!("toFloat64('{number:?}')")
}

/// What the checks of a window say of one condition.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CheckSummary {
    pub check_count: u64,
    /// How many of them met the condition.
    pub match_count: u64,
    /// How many met it and the one before did not, or the other way round.
    pub change_count: u64,
    pub first_at: Option<DateTime<Utc>>,
    pub last_at: Option<DateTime<Utc>>,
    /// Whether the newest of them met it.
    pub last_matched: bool,
    /// The longest time between two of them, in ms: 0 with fewer than two.
    pub widest_gap_ms: i64,
    /// The lowest and the highest value of those that met it.
    pub lowest: Option<f64>,
    pub highest: Option<f64>,
}

impl CheckSummary {
    /// The summary of checks given in the order they were made, each with whether it met the
    /// condition.
    pub(crate) fn of_checks(checks: impl IntoIterator<Item = (DateTime<Utc>, bool)>) -> Self {
        let mut summary = Self::default();
        for (at, matched) in checks {
            summary.add(at, matched);
        }
        summary
    }

    /// One more check, made after all the others (`CheckWindowCounts.addCheck`).
    pub(super) fn add(&mut self, at: DateTime<Utc>, matched: bool) {
        if let Some(last_at) = self.last_at {
            self.change_count += u64::from(self.last_matched != matched);
            self.widest_gap_ms = self.widest_gap_ms.max((at - last_at).num_milliseconds());
        }
        self.check_count += 1;
        self.match_count += u64::from(matched);
        self.first_at = self.first_at.or(Some(at));
        self.last_at = Some(at);
        self.last_matched = matched;
    }

    /// The lowest and the highest of `values` that meet `condition`, beside those read before.
    pub(super) fn read(
        &mut self,
        values: impl IntoIterator<Item = f64>,
        condition: &CheckCondition,
    ) {
        for value in values.into_iter().filter(|value| condition.is_met(*value)) {
            self.lowest = Some(self.lowest.map_or(value, |lowest| lowest.min(value)));
            self.highest = Some(self.highest.map_or(value, |highest| highest.max(value)));
        }
    }

    /// How far apart the checks are on average, in ms, when they are at all.
    pub(super) fn typical_gap_ms(&self) -> Option<f64> {
        let span_ms = (self.last_at? - self.first_at?).num_milliseconds();
        (self.check_count >= 2 && span_ms > 0)
            .then(|| span_ms as f64 / (self.check_count - 1) as f64)
    }

    /// Whether the checks reach from one end of a window to the other, as far as those of a
    /// monitor checked every `interval_ms` can (`WindowCoverage.judge`).
    pub(super) fn reach_across(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        interval_ms: f64,
    ) -> bool {
        let allowed_ms = interval_ms * WINDOW_TOLERANCE_FACTOR;
        let (Some(first_at), Some(last_at)) = (self.first_at, self.last_at) else {
            return false;
        };
        (first_at - from).num_milliseconds() as f64 <= allowed_ms
            && (to - last_at).num_milliseconds() as f64 <= allowed_ms
    }
}

/// The check before the one being judged.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviousCheck {
    pub at: DateTime<Utc>,
    pub value: f64,
    /// What its value stands for, in words, when that was asked for and kept.
    pub text: Option<String>,
}

impl PreviousCheck {
    /// The newest of `samples` made before `before`.
    pub(super) fn newest_before(
        samples: impl IntoIterator<Item = SeriesSample>,
        before: DateTime<Utc>,
    ) -> Option<Self> {
        samples
            .into_iter()
            .filter(|sample| sample.time < before)
            .max_by_key(|sample| sample.time)
            .map(|sample| Self {
                at: sample.time,
                value: sample.value,
                text: None,
            })
    }
}
