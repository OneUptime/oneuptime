//! What a monitor that is off its default status keeps that status for while no criteria sets one
//! (`MonitorResource.keepStatusForSeriesBehindIt`, `keepStatusUntilRecovered`), and where the
//! series behind the status are kept between two checks (`SeriesBehindStatus.ts`).

use super::*;
use crate::criteria::recovery::{first_names, role_of, waits_for_criteria, CriteriaRole};
use crate::evaluation_events::{status_kept, StatusKeptFor};
use crate::retry_hints::judged_criteria;

/// Where they are kept, as Node keeps them: a key for each step of a monitor, with their
/// fingerprints as a JSON array. Beyond Node an object may stand behind them, with the labels
/// that name the resource of each series the check acted on; Node reads over it.
pub(super) const NAMESPACE: &str = "monitor-series-behind-status";

/// Every check that finds a series behind the status keeps them again: they are lost only once
/// the monitor is not checked for this long.
const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// What a monitor keeps its status for.
#[derive(Debug)]
pub(super) enum KeptFor {
    /// Series that have not met a criteria that brings the monitor back yet: the names of the
    /// first, and how many more there are. `None` when the check read none of them.
    Series(Option<(String, usize)>),
    /// Series that have gone silent, named the same way, when no criteria brings the monitor back.
    Silent(String, usize),
    /// The criteria that only bring it back, by name.
    Criteria(Vec<String>),
}

impl KeptFor {
    /// Why the records resolve that no criteria holds any more.
    pub(super) const fn root_cause(&self) -> &'static str {
        match self {
            Self::Series(_) | Self::Silent(..) => no_criteria_root_causes::KEPT_FOR_SERIES,
            Self::Criteria(_) => no_criteria_root_causes::KEPT_FOR_CRITERIA,
        }
    }

    /// Says in the evaluation that the monitor keeps its status, and for what. `is_met`: whether
    /// a criteria was met that sets no status.
    pub(super) fn record(
        &self,
        summary: &mut MonitorEvaluationSummary,
        is_met: bool,
        now: DateTime<Utc>,
    ) {
        let named: Vec<&str>;
        let kept_for = match self {
            Self::Series(Some((names, more))) => StatusKeptFor::Series { names, more: *more },
            Self::Series(None) => StatusKeptFor::UnreadSeries,
            Self::Silent(names, more) => StatusKeptFor::SilentSeries { names, more: *more },
            Self::Criteria(names) => {
                let names = names.iter().map(String::as_str);
                named = names.filter(|name| !name.is_empty()).collect();
                StatusKeptFor::Criteria {
                    names: &named,
                    is_met,
                }
            }
        };
        summary.push_event(status_kept(kept_for, now));
    }
}

impl Judged<'_> {
    /// What the monitor keeps its status for while no criteria sets one; `None` when it goes back
    /// to its default status. Of several steps each waits for what it led to itself.
    pub(super) fn keeps_status_for(&self) -> Option<KeptFor> {
        let default = self.default_status.as_deref()?;
        let of_step = self.status_of_steps.of_judged_step();
        let current = of_step.or(self.current.as_deref())?;
        if self.hold_status || same_id(Some(current), default) {
            return None;
        }
        let kept_for = match self.keeping_status {
            Some([]) => None,
            Some(series) => {
                let named = series.iter().filter(|one| one.has_name()).cloned();
                let named: Vec<SeriesOfCheck> = named.collect();
                let names = (!named.is_empty()).then(|| first_names(&named));
                Some(KeptFor::Series(names))
            }
            None => {
                waits_for_criteria(self.step, default, current, self.now).map(KeptFor::Criteria)
            }
        };
        let is_brought_back = || {
            let mut judged = judged_criteria(self.step).into_iter();
            judged.any(|criteria| role_of(criteria, Some(default)) == CriteriaRole::Recovery)
        };
        match kept_for {
            Some(KeptFor::Series(Some((names, more)))) if !is_brought_back() => {
                Some(KeptFor::Silent(names, more))
            }
            kept_for => kept_for,
        }
    }
}

/// The key of a step's series; `None` for a step without an id.
fn key_of(monitor_id: Uuid, step: &Map<String, Value>) -> Option<String> {
    let step_id = stored_id(step.get("id"))?.to_lowercase();
    Some(format!("{NAMESPACE}-{monitor_id}-{step_id}"))
}

impl PgMonitorEvaluator {
    /// The series behind the status of a monitor. A read that fails fails the check, and it is
    /// tried again: without them the monitor would come back on any series.
    pub(crate) async fn read_series_behind_status(
        &self,
        monitor_id: Uuid,
        step: &Map<String, Value>,
    ) -> Result<HashSet<String>, EvaluationError> {
        let kept = self.read_what_is_kept(monitor_id, step).await?;
        let kept = kept.iter().filter_map(Value::as_str);
        Ok(kept
            .filter(|one| !one.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// The labels that name the resource of each series that the last check acted on, by
    /// fingerprint.
    pub(super) async fn read_resources_of_series(
        &self,
        monitor_id: Uuid,
        step: &Map<String, Value>,
    ) -> Result<Map<String, Value>, EvaluationError> {
        let mut kept = self.read_what_is_kept(monitor_id, step).await?;
        Ok(match kept.pop() {
            Some(Value::Object(resources)) => resources,
            _ => Map::new(),
        })
    }

    async fn read_what_is_kept(
        &self,
        monitor_id: Uuid,
        step: &Map<String, Value>,
    ) -> Result<Vec<Value>, EvaluationError> {
        let Some(key) = key_of(monitor_id, step) else {
            return Ok(Vec::new());
        };
        let kept = self.series_behind_status.get(&key).await;
        let kept = kept.map_err(|error| {
            EvaluationError::Telemetry(format!("the series behind its status: {error}"))
        })?;
        let Some(kept) = kept else {
            return Ok(Vec::new());
        };
        Ok(serde_json::from_str(&kept).unwrap_or_else(|error| {
            tracing::warn!(%monitor_id, %error, "the series behind a monitor's status are not a list");
            Vec::new()
        }))
    }

    /// Keeps the series behind the status of a monitor for its next check, and who sends those
    /// that this one acted on. The check is acted on by now, so what cannot be kept is only
    /// logged.
    pub(super) async fn keep_series_behind_status(
        &self,
        monitor_id: Uuid,
        step: &Map<String, Value>,
        series: &[String],
        resources: &Map<String, Value>,
    ) {
        let Some(key) = key_of(monitor_id, step) else {
            return;
        };
        let mut kept: Vec<Value> = series.iter().map(|one| json!(one)).collect();
        if !resources.is_empty() {
            kept.push(Value::Object(resources.clone()));
        }
        let kept = if kept.is_empty() {
            self.series_behind_status.delete(&key).await
        } else {
            let kept = Value::Array(kept).to_string();
            self.series_behind_status.set(&key, kept, KEPT_FOR).await
        };
        if let Err(error) = kept {
            tracing::warn!(%monitor_id, %error, "the series behind a monitor's status could not be kept");
        }
    }
}
