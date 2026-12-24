//! The whole reason of what a check of metrics changes. What is known of its metrics is read when
//! a record opens or the monitor leaves its normal status, once for both: most checks change
//! nothing.

use super::opening::ToOpen;
use super::*;
use crate::criteria_types::is_metric_backed_monitor_type;
use crate::records::RecordToOpen;
use crate::root_cause::{Met, MonitorOfCheck, Reasons};
use tokio::sync::Mutex;

/// What met the criteria of a check, and the reasons that were written of it.
#[derive(Default)]
pub(super) struct ReasonsOfCheck<'a> {
    /// Which conditions of each criteria were met, by its id, when the check was judged as a whole.
    conditions_met: HashMap<String, Vec<bool>>,
    /// The series that met a criteria, when it was judged series by series.
    series: &'a [PerSeriesMatch],
    written: Mutex<WrittenReasons>,
}

#[derive(Default)]
struct WrittenReasons {
    /// Of a criteria as a whole, by the reason that says only which conditions were met.
    of_criteria: HashMap<String, String>,
    /// Of one series, by its place among those that met a criteria.
    of_series: HashMap<usize, String>,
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
        let whole = written.of_criteria.get(&root_cause).cloned();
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
        if let Some(known) = written.of_criteria.get(root_cause) {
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
        let known = written.of_criteria.entry(root_cause.to_string());
        known.or_insert(whole).clone()
    }

    /// The same for each record that a criteria opens. One that stands for many series keeps the
    /// reason it has.
    pub(super) async fn whole_reasons(
        &self,
        judged: &Judged<'_>,
        to_open: &ToOpen<'_>,
        records: &[RecordToOpen<'_>],
    ) -> Vec<Option<String>> {
        let Some(reasons) = self.reasons_of(judged) else {
            return vec![None; records.len()];
        };
        let criteria = to_open.criteria;
        let matches = judged.reasons.series;
        if matches.is_empty() {
            let whole = self.whole_reason(judged, criteria, to_open.root_cause);
            return vec![Some(whole.await); records.len()];
        }
        let id = stored_id(criteria.get("id")).unwrap_or_default();
        let place_of = |record: &RecordToOpen<'_>| {
            let own = record.series_fingerprint()?;
            let mut matches = matches.iter();
            matches.position(|one| one.criteria_id == id && one.fingerprint == own)
        };
        let places: Vec<Option<usize>> = records.iter().map(place_of).collect();
        let mut written = judged.reasons.written.lock().await;
        let mut missing: Vec<usize> = places.iter().copied().flatten().collect();
        missing.retain(|place| !written.of_series.contains_key(place));
        missing.sort_unstable();
        missing.dedup();
        if !missing.is_empty() {
            let series: Vec<&PerSeriesMatch> = missing
                .iter()
                .filter_map(|place| matches.get(*place))
                .collect();
            let met = Met {
                criteria,
                conditions: &[],
                series: &series,
            };
            let of_series = reasons.of_each_series(met).await;
            written.of_series.extend(missing.into_iter().zip(of_series));
        }
        let of_place = |place: Option<usize>| written.of_series.get(&place?).cloned();
        places.into_iter().map(of_place).collect()
    }
}
