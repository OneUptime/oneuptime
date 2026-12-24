//! The checks that a monitor's criteria look back over, the one being judged among them. What a
//! check measured is written behind it (`ClickHouseClient::insert_behind`), so the database may
//! not have it yet when the windows of its own criteria are read. While ClickHouse takes none of
//! it, the checks of other servers wait too, and no window is read that lacks them (#18654).

use super::checks::{CheckCondition, CheckQuery, CheckSummary, PreviousCheck};
use super::{
    part_key, HourBaseline, InterfaceHistoryQuery, MonitorSeriesReader, MonitorStepSeriesScope,
    OfEachPart, SeriesSample, WindowAggregate, WindowOfPart, MAX_WINDOW_ROWS, PROBE_ID_ATTRIBUTE,
};
use crate::criteria_types::percentile_of;
use crate::monitor_metrics::MonitorMetricPoint;
use crate::receiving_coverage::ReceivingCoverage;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use std::collections::BTreeMap;
use uuid::Uuid;

/// The series of a monitor as the check being judged sees them: what it measured is in them once,
/// whether the database has it already or not.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WithThisCheck<'a> {
    kept: &'a dyn MonitorSeriesReader,
    measured: &'a [MonitorMetricPoint],
    /// Who knows, as of the time of the check, since when checks wait to be stored.
    coverage: Option<(&'a ReceivingCoverage, DateTime<Utc>)>,
}

impl<'a> WithThisCheck<'a> {
    pub(crate) fn new(
        kept: &'a dyn MonitorSeriesReader,
        measured: &'a [MonitorMetricPoint],
    ) -> Self {
        Self {
            kept,
            measured,
            coverage: None,
        }
    }

    /// The same, but for windows that lack checks at `now`, as `coverage` knows.
    pub(crate) fn when_stored(
        self,
        coverage: Option<&'a ReceivingCoverage>,
        now: DateTime<Utc>,
    ) -> Self {
        let coverage = coverage.map(|coverage| (coverage, now));
        Self { coverage, ..self }
    }

    /// An error when checks up to `to` still wait to be stored: what is kept of a window would
    /// say that they were not made.
    async fn are_stored(&self, to: DateTime<Utc>) -> Result<(), String> {
        let Some((coverage, now)) = self.coverage else {
            return Ok(());
        };
        let since = coverage.checks_wait_since(now).await;
        match since.map_err(|error| error.to_string())? {
            Some(since) if since < to => Err(format!(
                "what checks measured since {} waits to be stored",
                since.to_rfc3339()
            )),
            _ => Ok(()),
        }
    }

    /// What this check measured of the series `query` reads.
    fn measured_of(&self, query: &CheckQuery<'_>) -> Vec<&'a MonitorMetricPoint> {
        let is_asked_for = |point: &MonitorMetricPoint| {
            let step = point.monitor_step_id.as_deref().unwrap_or_default();
            let has = |name: &str, value: &str| {
                point.attributes.get(name).map_or("", String::as_str) == value
            };
            point.name == query.metric_name
                && point.primary_entity_id == query.monitor_id
                && point.value.is_finite()
                && (query.from..=query.to).contains(&point.time)
                && query
                    .step_scope
                    .is_none_or(|scope| scope.step_values().contains(&step))
                && query
                    .attributes
                    .iter()
                    .all(|(name, value)| has(name, value))
        };
        self.measured
            .iter()
            .filter(|point| is_asked_for(point))
            .collect()
    }
}

/// `query` up to the check that measured the first of `points`, when it measured any.
fn before<'q>(query: &CheckQuery<'q>, points: &[&MonitorMetricPoint]) -> CheckQuery<'q> {
    let first = points.first();
    CheckQuery {
        to: first.map_or(query.to, |point| just_before(point.time)),
        ..*query
    }
}

/// The part a point is of, by the attribute that tells them apart.
fn part_of(point: &MonitorMetricPoint, apart_by: &str) -> String {
    let name = point.attributes.get(apart_by).map_or("", String::as_str);
    part_key(apart_by, name)
}

/// The last moment before a check that was made at `at`.
fn just_before(at: DateTime<Utc>) -> DateTime<Utc> {
    at - ChronoDuration::nanoseconds(1)
}

#[async_trait]
impl MonitorSeriesReader for WithThisCheck<'_> {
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
        self.are_stored(window_end).await?;
        let query = CheckQuery {
            project_id,
            monitor_id,
            metric_name,
            from: window_start,
            to: window_end,
            step_scope,
            attributes: extra_attributes,
        };
        let measured = self.measured_of(&query);
        let end = measured
            .first()
            .map_or(window_end, |point| just_before(point.time));
        let kept = self
            .kept
            .read_window_aggregate(
                project_id,
                monitor_id,
                metric_name,
                window_start,
                end,
                step_scope,
                percentile,
                extra_attributes,
            )
            .await?;
        if measured.is_empty() {
            return Ok(kept);
        }
        let values = || measured.iter().map(|point| point.value);
        // Of more checks than are read one by one, one more says nothing new.
        let percentile_value = if percentile.is_some() && kept.sample_count < MAX_WINDOW_ROWS as u64
        {
            let samples = self
                .kept
                .read_window_samples(
                    project_id,
                    monitor_id,
                    metric_name,
                    window_start,
                    end,
                    step_scope,
                    extra_attributes,
                )
                .await?;
            let all: Vec<f64> = samples
                .iter()
                .map(|sample| sample.value)
                .chain(values())
                .collect();
            percentile_of(&all, percentile)
        } else {
            kept.percentile_value
        };
        let sample_count = kept.sample_count + measured.len() as u64;
        let sum = kept.sum.unwrap_or_default() + values().sum::<f64>();
        Ok(WindowAggregate {
            sample_count,
            avg: Some(sum / sample_count as f64),
            sum: Some(sum),
            min: values().chain(kept.min).reduce(f64::min),
            max: values().chain(kept.max).reduce(f64::max),
            percentile_value,
        })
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
        self.read_checks(&CheckQuery {
            project_id,
            monitor_id,
            metric_name,
            from: window_start,
            to: window_end,
            step_scope,
            attributes: extra_attributes,
        })
        .await
    }

    async fn read_checks(&self, query: &CheckQuery<'_>) -> Result<Vec<SeriesSample>, String> {
        self.are_stored(query.to).await?;
        let measured = self.measured_of(query);
        let to = measured
            .first()
            .map_or(query.to, |point| just_before(point.time));
        let mut checks = self.kept.read_checks(&CheckQuery { to, ..*query }).await?;
        checks.extend(measured.iter().map(|point| SeriesSample {
            time: point.time,
            value: point.value,
            probe_id: point.attributes.get(PROBE_ID_ATTRIBUTE).cloned(),
        }));
        Ok(checks)
    }

    async fn summarize_checks(
        &self,
        query: &CheckQuery<'_>,
        condition: &CheckCondition,
    ) -> Result<CheckSummary, String> {
        self.are_stored(query.to).await?;
        let measured = self.measured_of(query);
        let to = measured
            .first()
            .map_or(query.to, |point| just_before(point.time));
        let before = CheckQuery { to, ..*query };
        let mut checks = self.kept.summarize_checks(&before, condition).await?;
        for point in measured {
            checks.add(point.time, condition.is_met(point.value));
            checks.read([point.value], condition);
        }
        Ok(checks)
    }

    async fn read_window_of_each(
        &self,
        query: &CheckQuery<'_>,
        apart_by: &str,
        percentile: Option<f64>,
    ) -> OfEachPart<WindowOfPart> {
        self.are_stored(query.to).await?;
        let measured = self.measured_of(query);
        let kept = before(query, &measured);
        let kept = self.kept.read_window_of_each(&kept, apart_by, percentile);
        let Some(mut windows) = kept.await? else {
            return Ok(None);
        };
        for point in measured {
            let window = windows.entry(part_of(point, apart_by)).or_default();
            window.add(point.value, percentile);
        }
        Ok(Some(windows))
    }

    async fn summarize_checks_of_each(
        &self,
        query: &CheckQuery<'_>,
        apart_by: &str,
        condition: &CheckCondition,
    ) -> OfEachPart<CheckSummary> {
        self.are_stored(query.to).await?;
        let measured = self.measured_of(query);
        let kept = before(query, &measured);
        let kept = self
            .kept
            .summarize_checks_of_each(&kept, apart_by, condition);
        let Some(mut summaries) = kept.await? else {
            return Ok(None);
        };
        for point in measured {
            let checks = summaries.entry(part_of(point, apart_by)).or_default();
            checks.add(point.time, condition.is_met(point.value));
            checks.read([point.value], condition);
        }
        Ok(Some(summaries))
    }

    async fn read_previous_check_of_each(
        &self,
        query: &CheckQuery<'_>,
        apart_by: &str,
    ) -> OfEachPart<PreviousCheck> {
        self.are_stored(query.to).await?;
        self.kept.read_previous_check_of_each(query, apart_by).await
    }

    async fn read_previous_check(
        &self,
        query: &CheckQuery<'_>,
    ) -> Result<Option<PreviousCheck>, String> {
        self.are_stored(query.to).await?;
        self.kept.read_previous_check(query).await
    }

    async fn read_interface_baselines(
        &self,
        query: &InterfaceHistoryQuery<'_>,
    ) -> Result<BTreeMap<String, HourBaseline>, String> {
        self.kept.read_interface_baselines(query).await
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
