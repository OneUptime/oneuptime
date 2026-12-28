//! The earlier checks of all ports or disks of a monitor, read together.
//!
//! A filter that looks back over time is judged for each of them on its own checks. The database
//! finds those among the rows of all of them, so one statement answers for all at the price of
//! one. Read for each on its own, they would take time by the square of their number.

use super::checks::{CheckCondition, CheckQuery, CheckSummary, PreviousCheck};
use super::{
    part_key, HourBaseline, InterfaceHistoryQuery, MonitorSeriesReader, MonitorStepSeriesScope,
    SeriesSample, WindowAggregate, DISK_PATH_ATTRIBUTE, INTERFACE_NAME_ATTRIBUTE,
};
use crate::monitor_metrics::MonitorMetricPoint;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

/// The attributes that tell the parts of a monitor apart.
const PART_ATTRIBUTES: [&str; 2] = [INTERFACE_NAME_ATTRIBUTE, DISK_PATH_ATTRIBUTE];

/// What a store answers for every part, by its [`part_key`]; `None` when it can only read one at a
/// time.
pub(crate) type OfEachPart<T> = Result<Option<BTreeMap<String, T>>, String>;

/// The values of one part in a window.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WindowOfPart {
    pub values: WindowAggregate,
    /// Of the values in order, those at the place of the percentile that was asked for: the one
    /// before it, the one there and the one after. They say what one more value makes of it.
    pub at_percentile: Vec<f64>,
}

impl WindowOfPart {
    /// Takes in one more value, which `percentile` is asked for with the others.
    pub(super) fn add(&mut self, value: f64, percentile: Option<f64>) {
        let count = self.values.sample_count;
        let at_percentile = std::mem::take(&mut self.at_percentile);
        // A port that is listed twice has a second one, which its percentile is without.
        if count == 0 || !at_percentile.is_empty() {
            self.values.percentile_value = percentile
                .map(|percentile| with_one_more(&at_percentile, count, value, percentile));
        }
        let sum = self.values.sum.unwrap_or_default() + value;
        self.values.sample_count = count + 1;
        self.values.sum = Some(sum);
        self.values.avg = Some(sum / (count + 1) as f64);
        self.values.min = Some(self.values.min.map_or(value, |min| min.min(value)));
        self.values.max = Some(self.values.max.map_or(value, |max| max.max(value)));
    }
}

/// The percentile of `count` values and one more, between the two closest ranks.
/// `at_percentile` are those of the values that [`WindowOfPart::at_percentile`] keeps.
fn with_one_more(at_percentile: &[f64], count: u64, value: f64, percentile: f64) -> f64 {
    let rank = percentile / 100.0 * count as f64;
    let place = rank.floor() as usize;
    let first = place.saturating_sub(1);
    let kept = |at: usize| at_percentile.get(at.checked_sub(first)?).copied();
    // What is at a place once the new value is among the others: it moves those above it by one.
    let at = |place: usize| {
        let before = place.checked_sub(1).and_then(kept);
        let not_above = kept(place).map_or(value, |kept| kept.min(value));
        before.map_or(not_above, |before| before.max(not_above))
    };
    let lower = at(place);
    if rank.fract() == 0.0 {
        return lower;
    }
    lower + (at(place + 1) - lower) * rank.fract()
}

/// What is known of every part, by its key or its name.
type OfAll<T> = Result<Option<Arc<BTreeMap<String, T>>>, String>;

/// The answers to the questions that were asked, each once for all parts.
#[derive(Debug)]
struct Answers<T>(Mutex<HashMap<String, OfAll<T>>>);

impl<T> Default for Answers<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Clone> Answers<T> {
    /// What `question` came to for all parts: `Ok(None)` when it has to be asked for each alone.
    async fn of_all(&self, question: String, ask: impl Future<Output = OfEachPart<T>>) -> OfAll<T> {
        let mut known = self.0.lock().await;
        if let Some(answer) = known.get(&question) {
            return answer.clone();
        }
        let answer = ask.await.map(|parts| parts.map(Arc::new));
        known.insert(question, answer.clone());
        answer
    }

    /// What `question` came to for the part with this `key`.
    async fn of(
        &self,
        question: String,
        key: &str,
        ask: impl Future<Output = OfEachPart<T>>,
    ) -> Result<Option<Option<T>>, String> {
        let all = self.of_all(question, ask).await?;
        Ok(all.map(|parts| parts.get(key).cloned()))
    }
}

/// The checks a monitor is judged with, as its parts ask for them one after the other: what one
/// asks is asked for all of them, and the others get their answers from that.
#[derive(Debug)]
pub(crate) struct ReadTogether<'a> {
    kept: &'a dyn MonitorSeriesReader,
    /// The interfaces that the check measured the use of.
    interfaces: BTreeSet<&'a str>,
    windows: Answers<WindowOfPart>,
    summaries: Answers<CheckSummary>,
    previous: Answers<PreviousCheck>,
    baselines: Answers<HourBaseline>,
}

/// A question about one part, as it is asked for all.
struct OnePart<'a> {
    attribute: &'a str,
    key: String,
    /// What else the checks have.
    others: Vec<(String, String)>,
}

impl<'a> OnePart<'a> {
    /// The part whose checks have `attributes`, when they are a part's.
    fn of(attributes: &'a [(String, String)]) -> Option<Self> {
        let is_name =
            |(attribute, _): &&(String, String)| PART_ATTRIBUTES.contains(&attribute.as_str());
        let (attribute, name) = attributes.iter().find(is_name)?;
        let others = attributes.iter().filter(|other| !is_name(other)).cloned();
        Some(Self {
            attribute,
            key: part_key(attribute, name),
            others: others.collect(),
        })
    }
}

impl<'a> ReadTogether<'a> {
    pub(crate) fn new(kept: &'a dyn MonitorSeriesReader, interfaces: BTreeSet<&'a str>) -> Self {
        Self {
            kept,
            interfaces,
            windows: Answers::default(),
            summaries: Answers::default(),
            previous: Answers::default(),
            baselines: Answers::default(),
        }
    }
}

#[async_trait]
impl MonitorSeriesReader for ReadTogether<'_> {
    async fn read_window_aggregate(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        metric_name: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        step_scope: Option<&MonitorStepSeriesScope>,
        percentile: Option<f64>,
        extra_attributes: &[(String, String)],
    ) -> Result<WindowAggregate, String> {
        if let Some(part) = OnePart::of(extra_attributes) {
            let query = CheckQuery {
                project_id,
                monitor_id,
                metric_name,
                from: window_start,
                to: window_end,
                step_scope,
                attributes: &part.others,
            };
            let question = format!("{query:?} {} {percentile:?}", part.attribute);
            let ask = self
                .kept
                .read_window_of_each(&query, part.attribute, percentile);
            if let Some(window) = self.windows.of(question, &part.key, ask).await? {
                return Ok(window.unwrap_or_default().values);
            }
        }
        self.kept
            .read_window_aggregate(
                project_id,
                monitor_id,
                metric_name,
                window_start,
                window_end,
                step_scope,
                percentile,
                extra_attributes,
            )
            .await
    }

    async fn read_window_samples(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        metric_name: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        step_scope: Option<&MonitorStepSeriesScope>,
        extra_attributes: &[(String, String)],
    ) -> Result<Vec<SeriesSample>, String> {
        self.kept
            .read_window_samples(
                project_id,
                monitor_id,
                metric_name,
                window_start,
                window_end,
                step_scope,
                extra_attributes,
            )
            .await
    }

    async fn read_checks(&self, query: &CheckQuery<'_>) -> Result<Vec<SeriesSample>, String> {
        self.kept.read_checks(query).await
    }

    async fn summarize_checks(
        &self,
        query: &CheckQuery<'_>,
        condition: &CheckCondition,
    ) -> Result<CheckSummary, String> {
        if let Some(part) = OnePart::of(query.attributes) {
            let of_all = CheckQuery {
                attributes: &part.others,
                ..*query
            };
            let question = format!("{of_all:?} {} {condition:?}", part.attribute);
            let ask = self
                .kept
                .summarize_checks_of_each(&of_all, part.attribute, condition);
            if let Some(summary) = self.summaries.of(question, &part.key, ask).await? {
                return Ok(summary.unwrap_or_default());
            }
        }
        self.kept.summarize_checks(query, condition).await
    }

    async fn read_previous_check(
        &self,
        query: &CheckQuery<'_>,
    ) -> Result<Option<PreviousCheck>, String> {
        if let Some(part) = OnePart::of(query.attributes) {
            let of_all = CheckQuery {
                attributes: &part.others,
                ..*query
            };
            let question = format!("{of_all:?} {}", part.attribute);
            let ask = self
                .kept
                .read_previous_check_of_each(&of_all, part.attribute);
            if let Some(previous) = self.previous.of(question, &part.key, ask).await? {
                return Ok(previous);
            }
        }
        self.kept.read_previous_check(query).await
    }

    async fn read_interface_baselines(
        &self,
        query: &InterfaceHistoryQuery<'_>,
    ) -> Result<BTreeMap<String, HourBaseline>, String> {
        let of_all = InterfaceHistoryQuery {
            interfaces: &self.interfaces,
            ..*query
        };
        // The check has one monitor, step and time: only these two differ from filter to filter.
        let question = format!("{} {}", query.window_days, query.min_samples);
        let ask = async { self.kept.read_interface_baselines(&of_all).await.map(Some) };
        let normal = self.baselines.of_all(question, ask).await?;
        let normal = normal.unwrap_or_default();
        let named = query.interfaces.iter();
        let named = named.filter_map(|name| Some(((*name).to_string(), *normal.get(*name)?)));
        Ok(named.collect())
    }

    async fn record_match_history(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        probe_id: Option<Uuid>,
        step_id: Option<&str>,
        checks: &[(String, bool, DateTime<Utc>)],
    ) -> Result<(), String> {
        self.kept
            .record_match_history(project_id, monitor_id, probe_id, step_id, checks)
            .await
    }

    async fn write_monitor_metrics(&self, points: &[MonitorMetricPoint]) -> Result<(), String> {
        self.kept.write_monitor_metrics(points).await
    }
}

#[cfg(test)]
mod tests;
