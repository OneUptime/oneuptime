//! The whole reason of what a check of metrics changes. What is known of its metrics is read when
//! a record of the whole monitor opens or the monitor leaves its normal status, once for both:
//! most checks change nothing. The records of a series say what was found for it alone.

use super::opening::ToOpen;
use super::*;
use crate::criteria_types::is_metric_backed_monitor_type;
use crate::root_cause::{Met, MonitorOfCheck, Reasons};
use tokio::sync::Mutex;

/// What met the criteria of a check, and the reasons that were written of it.
#[derive(Default)]
pub(super) struct ReasonsOfCheck<'a> {
    /// Which conditions of each criteria were met, by its id, when the check was judged as a whole.
    conditions_met: HashMap<String, Vec<bool>>,
    /// The series that met a criteria, when it was judged series by series.
    series: &'a [PerSeriesMatch],
    /// By the reasons that say only which conditions were met.
    written: Mutex<HashMap<String, String>>,
}

impl<'a> ReasonsOfCheck<'a> {
    pub(super) fn new(verdict: &'a StepVerdict, summary: &MonitorEvaluationSummary) -> Self {
        let results = summary.criteria_results.iter();
        let as_a_whole = results.filter(|_| !verdict.per_series_mode);
        Self {
            conditions_met: as_a_whole
                .filter_map(|one| Some((one.criteria_id.clone()?, one.conditions_met())))
                .collect(),
            series: &verdict.series_matches,
            written: Mutex::default(),
        }
    }

    /// The whole reason in place of one that says only which conditions were met, when it was
    /// written.
    pub(super) async fn whole(&self, root_cause: String) -> String {
        let written = self.written.lock().await;
        let whole = written.get(&root_cause).cloned();
        whole.unwrap_or(root_cause)
    }
}

impl PgMonitorEvaluator {
    /// Writes the reasons of a check; `None` for one of anything else than metrics.
    fn reasons_of<'a>(&'a self, judged: &'a Judged<'_>) -> Option<Reasons<'a>> {
        let monitor_type = judged.monitor.identity.monitor_type.as_str();
        is_metric_backed_monitor_type(monitor_type).then(|| {
            let project_id = judged.monitor.project_id;
            let monitor = MonitorOfCheck {
                project_id,
                monitor_type,
                step: judged.step,
            };
            let dashboard = self.records.dashboard.add_route(&format!("/{project_id}"));
            let clients = (&self.pool, self.records.clickhouse.as_ref());
            Reasons::new(clients, monitor, dashboard, judged.check, judged.now)
        })
    }

    /// Why a criteria was met, with what is known of the metrics it was met by.
    pub(super) async fn whole_reason(
        &self,
        judged: &Judged<'_>,
        criteria: &Map<String, Value>,
        root_cause: &str,
    ) -> String {
        let Some(reasons) = self.reasons_of(judged) else {
            return root_cause.to_string();
        };
        let mut written = judged.reasons.written.lock().await;
        if let Some(known) = written.get(root_cause) {
            return known.clone();
        }
        let id = stored_id(criteria.get("id")).unwrap_or_default();
        let conditions = judged.reasons.conditions_met.get(&id);
        let series = judged.reasons.series.iter();
        let series: Vec<&PerSeriesMatch> = series.filter(|one| one.criteria_id == id).collect();
        let met = Met {
            criteria,
            conditions: conditions.map_or(&[], Vec::as_slice),
            series: &series,
        };
        let whole = reasons.of_criteria(met, root_cause).await;
        let known = written.entry(root_cause.to_string());
        known.or_insert(whole).clone()
    }

    /// The same for a record of the whole monitor. `None` for the records of series, and of a
    /// check of anything else than metrics: each says already why it opens.
    pub(super) async fn whole_reason_of_record(
        &self,
        judged: &Judged<'_>,
        to_open: &ToOpen<'_>,
    ) -> Option<String> {
        let monitor_type = judged.monitor.identity.monitor_type.as_str();
        let is_of_series = !judged.reasons.series.is_empty();
        if is_of_series || !is_metric_backed_monitor_type(monitor_type) {
            return None;
        }
        let whole = self.whole_reason(judged, to_open.criteria, to_open.root_cause);
        Some(whole.await)
    }
}
