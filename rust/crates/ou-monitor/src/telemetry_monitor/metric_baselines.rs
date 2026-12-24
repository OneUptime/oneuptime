//! What is normal for the data points of a metric step, as far as the anomaly conditions of the
//! step ask: each point is judged by the hour of the week it is in
//! (`MetricMonitorCriteria.evaluateAnomaly`).

use super::TelemetryMonitorEvaluator;
use crate::anomaly::hour_baseline::{BaselineWindow, JudgedHour};
use crate::anomaly::metric_history::{HistoryQuery, MetricHistory};
use crate::anomaly::payload::{Normal, QueryBaseline};
use crate::anomaly::settings::{anomaly_conditions, AnomalySettings};
use crate::criteria_types::{extra_check_on, query_of_condition};
use crate::grouping::WHOLE_MONITOR_FINGERPRINT;
use crate::infra_scoping::convert_value_for_legend;
use crate::metric_formula::MetricPoint;
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// How far back the anomaly conditions of a step look, by the place of the query they are about.
#[derive(Debug, Default)]
pub(super) struct BaselinesAsked(BTreeMap<usize, Vec<BaselineWindow>>);

impl BaselinesAsked {
    pub(super) fn by_step(step: &Map<String, Value>, view_config: Option<&Value>) -> Self {
        let check = json!({ "metricViewConfig": view_config });
        let mut asked = Self::default();
        for condition in anomaly_conditions(step, extra_check_on::METRIC_VALUE) {
            let Some(query) = query_of_condition(&check, condition) else {
                continue;
            };
            let window = BaselineWindow::of(&AnomalySettings::of(condition));
            let windows = asked.0.entry(query).or_default();
            if !windows.contains(&window) {
                windows.push(window);
            }
        }
        asked
    }

    pub(super) fn of_query(&self, query: usize) -> &[BaselineWindow] {
        self.0.get(&query).map_or(&[], Vec::as_slice)
    }
}

/// What is normal for the queries of a step, by the fingerprint of the series: the only one of a
/// query that is not grouped is the whole monitor's.
#[derive(Debug, Default)]
pub(super) struct StepBaselines(HashMap<String, Vec<QueryBaseline>>);

impl StepBaselines {
    /// The ones a series is judged by, those of the queries it shares with the others included.
    pub(super) fn of_series(&self, fingerprint: &str) -> Vec<QueryBaseline> {
        let own = Some(fingerprint).filter(|series| *series != WHOLE_MONITOR_FINGERPRINT);
        [Some(WHOLE_MONITOR_FINGERPRINT), own]
            .into_iter()
            .flatten()
            .filter_map(|series| self.0.get(series))
            .flatten()
            .copied()
            .collect()
    }
}

/// The data points of a query, and how its history is read.
pub(super) struct JudgedQuery<'a> {
    /// The query's place among those of the step.
    pub(super) place: usize,
    pub(super) history: HistoryQuery<'a>,
    /// The hours its data points are in, and the series that have one there.
    pub(super) hours: BTreeMap<JudgedHour, BTreeSet<String>>,
    pub(super) native_unit: Option<&'a str>,
    /// The unit its data points were converted to, if they were.
    pub(super) legend_unit: Option<&'a str>,
}

/// The hours the data points of a query are in, each with the series that have one there.
pub(super) fn hours_of(
    points: &[MetricPoint],
    fingerprint_of: impl Fn(&MetricPoint) -> String,
) -> BTreeMap<JudgedHour, BTreeSet<String>> {
    let mut hours: BTreeMap<JudgedHour, BTreeSet<String>> = BTreeMap::new();
    for point in points {
        if let Ok(time) = DateTime::parse_from_rfc3339(&point.timestamp) {
            let hour = JudgedHour::of(time.with_timezone(&Utc));
            hours.entry(hour).or_default().insert(fingerprint_of(point));
        }
    }
    hours
}

impl TelemetryMonitorEvaluator {
    /// Adds what is normal for a query in the hours of its data points, the newest hour first.
    /// After an hour whose earlier weeks cannot be read, those before it are not asked for and
    /// count as unread too: a history that cannot be read in time would hold up every check.
    pub(super) async fn read_query_baselines(
        &self,
        query: &JudgedQuery<'_>,
        windows: &[BaselineWindow],
        found: &mut StepBaselines,
    ) {
        let reader = MetricHistory {
            clickhouse: &self.clickhouse,
            kept: &self.kept_baselines,
        };
        let in_unit = |value| convert_value_for_legend(value, query.native_unit, query.legend_unit);
        for window in windows {
            let mut has_failed = false;
            for (hour, series) in query.hours.iter().rev() {
                let baselines = if has_failed {
                    None
                } else {
                    let read = reader.read(&query.history, *hour, *window).await;
                    read.inspect_err(|error| {
                        tracing::warn!(
                            project_id = %query.history.project_id,
                            metric = query.history.metric_name,
                            %error,
                            "what is normal for a metric could not be read"
                        );
                    })
                    .ok()
                };
                has_failed = baselines.as_ref().is_none_or(|read| read.has_failed);
                for fingerprint in series {
                    let normal = match &baselines {
                        Some(baselines) => baselines.of_series(fingerprint),
                        None => Some(Normal::Unread),
                    };
                    let baseline = normal.map(|normal| QueryBaseline {
                        query: query.place,
                        window: *window,
                        hour: *hour,
                        normal: match normal {
                            Normal::Known(normal) => Normal::Known(normal.in_unit(in_unit)),
                            Normal::StillLearned | Normal::Unread => normal,
                        },
                    });
                    let of_series = found.0.entry(fingerprint.clone()).or_default();
                    of_series.extend(baseline);
                }
            }
        }
    }
}
