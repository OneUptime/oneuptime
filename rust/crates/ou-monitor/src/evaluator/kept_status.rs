//! What a monitor that is off its default status keeps that status for while no criteria sets one
//! (`MonitorResource.keepStatusForSeriesBehindIt`, `keepStatusUntilRecovered`), and where the
//! series behind the status are kept between two checks (`SeriesBehindStatus.ts`).

use super::*;
use crate::criteria::recovery::{names_of_series, waits_for_criteria};

/// Where they are kept, as Node keeps them: a key for each step of a monitor, with their
/// fingerprints as a JSON array.
const NAMESPACE: &str = "monitor-series-behind-status";

/// Every check that finds a series behind the status keeps them again: they are lost only once
/// the monitor is not checked for this long.
const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// What a monitor keeps its status for.
#[derive(Debug)]
pub(super) enum KeptFor {
    /// Series that have not met a criteria that brings the monitor back yet, by name; `None` when
    /// the check read none of them.
    Series(Option<String>),
    /// The criteria that only bring it back, by name.
    Criteria(Vec<String>),
}

impl KeptFor {
    /// Why the records resolve that no criteria holds any more.
    pub(super) const fn root_cause(&self) -> &'static str {
        match self {
            Self::Series(_) => no_criteria_root_causes::KEPT_FOR_SERIES,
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
        let message = match self {
            Self::Series(Some(series)) => format!(
                "The monitor keeps its status: it waits for {series} to meet a criteria that brings it back."
            ),
            Self::Series(None) => {
                "The monitor keeps its status: this check read none of the series it waits for."
                    .to_string()
            }
            Self::Criteria(names) => {
                let what = if is_met {
                    "no criteria that changes the status matched"
                } else {
                    "no criteria matched"
                };
                let named = names.iter().filter(|name| !name.is_empty());
                let named: Vec<&str> = named.map(String::as_str).collect();
                let awaited = if named.is_empty() {
                    "a criteria that brings it back".to_string()
                } else {
                    format!("\"{}\"", named.join("\", \""))
                };
                format!("The monitor keeps its status: {what}, and it comes back only when {awaited} is met.")
            }
        };
        summary.push_event(MonitorEvaluationEvent {
            event_type: "monitor-status-kept".to_string(),
            title: "Monitor status kept".to_string(),
            message: Some(message),
            at: Some(now),
            related_status_id: None,
            related_incident_id: None,
            related_alert_id: None,
            series_fingerprint: None,
            not_evaluated_reason: None,
        });
    }
}

impl Judged<'_> {
    /// What the monitor keeps its status for while no criteria sets one; `None` when it goes back
    /// to its default status.
    pub(super) fn keeps_status_for(&self) -> Option<KeptFor> {
        let default = self.default_status.as_deref()?;
        let current = self.current.as_deref()?;
        if self.hold_status || same_id(Some(current), default) {
            return None;
        }
        match self.keeping_status {
            Some([]) => None,
            Some(series) => {
                let named = series.iter().filter(|one| one.has_name()).cloned();
                let named: Vec<SeriesOfCheck> = named.collect();
                let names = (!named.is_empty()).then(|| names_of_series(&named));
                Some(KeptFor::Series(names))
            }
            None => {
                waits_for_criteria(self.step, default, current, self.now).map(KeptFor::Criteria)
            }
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
        let Some(key) = key_of(monitor_id, step) else {
            return Ok(HashSet::new());
        };
        let kept = self.series_behind_status.get(&key).await;
        let kept = kept.map_err(|error| {
            EvaluationError::Telemetry(format!("the series behind its status: {error}"))
        })?;
        let Some(kept) = kept else {
            return Ok(HashSet::new());
        };
        let kept: Vec<Value> = serde_json::from_str(&kept).unwrap_or_else(|error| {
            tracing::warn!(%monitor_id, %error, "the series behind a monitor's status are not a list");
            Vec::new()
        });
        let kept = kept.iter().filter_map(Value::as_str);
        Ok(kept
            .filter(|one| !one.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// Keeps the series behind the status of a monitor for its next check. The check is acted on
    /// by now, so what cannot be kept is only logged.
    pub(super) async fn keep_series_behind_status(
        &self,
        monitor_id: Uuid,
        step: &Map<String, Value>,
        series: &[String],
    ) {
        let Some(key) = key_of(monitor_id, step) else {
            return;
        };
        let kept = if series.is_empty() {
            self.series_behind_status.delete(&key).await
        } else {
            let series = json!(series).to_string();
            self.series_behind_status.set(&key, series, KEPT_FOR).await
        };
        if let Err(error) = kept {
            tracing::warn!(%monitor_id, %error, "the series behind a monitor's status could not be kept");
        }
    }
}
