//! Judging each series of a grouped check on its own: the series of a metric query, and the
//! groups of a log or trace search. All of them are judged, however many there are.

use super::reason::reason_of_series;
use super::series_gone::judge_step_without_series;
use super::silent::{hold_silent_series, not_all_expected};
use super::*;
use crate::anomaly::payload::METRIC_BASELINES;
use crate::criteria_types::{compared_result, ComparedResult};
use crate::packed_series::{fingerprint_of, has_data, size_unpacked, unpacked, who_it_is};
use ou_runtime::turns::out_of_the_way;

/// How many series are judged before other work of the server gets its turn.
const SERIES_BETWEEN_TURNS: usize = 64;

/// What a grouped check found, as its series are read from the response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GroupedCheck {
    /// The series of a metric query.
    Metric,
    /// The groups of a log search, each with how many logs it has.
    Logs,
    /// The groups of a trace search, each with how many spans it has.
    Spans,
}

impl GroupedCheck {
    /// The key of the response that lists the series.
    pub(super) const fn list(self) -> &'static str {
        match self {
            Self::Metric => "seriesBreakdown",
            Self::Logs | Self::Spans => "groupBreakdown",
        }
    }

    /// What a series is called before its name in a finding.
    const fn heading(self) -> &'static str {
        match self {
            Self::Metric => "Series",
            Self::Logs | Self::Spans => "Group",
        }
    }

    /// What the Series card shows of a series (`MonitorEvaluationSeriesValueKind`).
    const fn value_kind(self) -> &'static str {
        match self {
            Self::Metric => METRIC_VALUE_KIND,
            Self::Logs => "Logs",
            Self::Spans => "Spans",
        }
    }

    /// The keys of the response a series has a value of its own for.
    const fn own_keys(self) -> &'static [&'static str] {
        match self {
            Self::Metric => &[
                "metricResult",
                "metricResultArrivals",
                METRIC_BASELINES,
                "seriesLabels",
            ],
            Self::Logs => &["logCount", "seriesLabels", "groupContext"],
            Self::Spans => &["spanCount", "seriesLabels", "groupContext"],
        }
    }

    /// The value a series has of its own for one of [`Self::own_keys`].
    fn own_value(self, series: &CheckedSeries<'_>, key: &str) -> Option<Value> {
        let own = |key: &str| series.item.get(key).cloned();
        match key {
            "seriesLabels" => Some(Value::Object(series.labels.clone())),
            "groupContext" => series.context.clone().map(Value::Object),
            "logCount" | "spanCount" => Some(json!(series.value.unwrap_or(0.0))),
            "metricResult" => own("aggregatedResults").or_else(|| own("metricResult")),
            "metricResultArrivals" => own("arrivals"),
            _ => own(key),
        }
    }

    /// Whether a criteria is judged on what a series read (`isJudgedPerSeries`): one on a metric
    /// names a value of it.
    fn judges_series(self, criteria: &Map<String, Value>) -> bool {
        let filters = criteria.get("filters").and_then(Value::as_array);
        self != Self::Metric
            || filters.is_some_and(|filters| {
                filters.iter().any(|filter| {
                    filter.get("checkOn").and_then(Value::as_str)
                        == Some(extra_check_on::METRIC_VALUE)
                })
            })
    }

    /// Those of `items` that the check read anything of.
    pub(super) fn series_read(self, items: &[Value]) -> Vec<SeriesOfCheck> {
        let is_read = |item: &&Value| self != Self::Metric || has_data(item);
        let read = items.iter().filter(is_read).map(who_it_is);
        read.map(|item| {
            let (fingerprint, labels) = identity_of(&item);
            SeriesOfCheck {
                fingerprint,
                labels,
                context: item.get("context").and_then(Value::as_object).cloned(),
            }
        })
        .collect()
    }

    /// The value of a series the Series card shows: the newest one of what is compared, or how
    /// many it counts.
    fn value_of(self, item: &Value, compared: &ComparedResult) -> Option<f64> {
        match self {
            Self::Metric => {
                let results = item
                    .get("aggregatedResults")
                    .or_else(|| item.get("metricResult"));
                let results = results.and_then(Value::as_array)?;
                let named = compared.index.and_then(|index| results.get(index));
                let result = named.or_else(|| results.last())?;
                let points = result.get("data").and_then(Value::as_array)?;
                let mut newest_first = points.iter().rev();
                newest_first.find_map(|point| point.get("value")?.as_f64())
            }
            Self::Logs | Self::Spans => {
                Some(item.get("count").and_then(Value::as_f64).unwrap_or(0.0))
            }
        }
    }
}

/// One series of a grouped check.
struct CheckedSeries<'a> {
    item: &'a Value,
    fingerprint: String,
    labels: Map<String, Value>,
    context: Option<Map<String, Value>>,
    value: Option<f64>,
}

/// The fingerprint that the query gave a series.
fn given_fingerprint(item: &Value) -> Option<&str> {
    let given = fingerprint_of(item).map(str::trim);
    given.filter(|given| !given.is_empty())
}

/// The labels of a series, and the fingerprint its records carry: the one the query gave it, else
/// the one of its labels.
pub(super) fn identity_of(item: &Value) -> (String, Map<String, Value>) {
    let who = who_it_is(item);
    let labels = who.get("labels").and_then(Value::as_object).cloned();
    let labels = labels.unwrap_or_default();
    let fingerprint =
        given_fingerprint(item).map_or_else(|| compute_series_fingerprint(&labels), str::to_string);
    (fingerprint, labels)
}

/// The response as one series sees it. What the series share is there once for all of them: to
/// show the next one, only its own values are put in the place of the last one's.
pub(super) struct SeriesView {
    view: Value,
    /// What the response itself says for each key a series may have a value of its own for.
    shared: Vec<(&'static str, Option<Value>)>,
}

impl SeriesView {
    pub(super) fn new(shared: Map<String, Value>, own_keys: &[&'static str]) -> Self {
        Self {
            shared: own_keys
                .iter()
                .map(|key| (*key, shared.get(*key).cloned()))
                .collect(),
            view: Value::Object(shared),
        }
    }

    pub(super) fn of(&mut self, own: impl Fn(&str) -> Option<Value>) -> &Value {
        if let Value::Object(view) = &mut self.view {
            for (key, shared) in &self.shared {
                match own(key).or_else(|| shared.clone()) {
                    Some(value) => view.insert((*key).to_string(), value),
                    None => view.remove(*key),
                };
            }
        }
        &self.view
    }
}

/// What the series of a check share of its response: all of it but the lists of the series, and
/// of a metric query's data points only how often they come and how far they reach.
fn shared_view(check: GroupedCheck, response: &Value) -> Map<String, Value> {
    let is_of_series = |key: &str| match check {
        GroupedCheck::Metric => {
            matches!(
                key,
                "metricResult" | "metricResultArrivals" | "seriesBreakdown" | SILENT_SERIES
            )
        }
        GroupedCheck::Logs | GroupedCheck::Spans => {
            matches!(key, "groupBreakdown" | "resolvedGroups")
        }
    };
    let mut view: Map<String, Value> = response
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, _)| !is_of_series(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    if check == GroupedCheck::Metric {
        view.insert(
            EVERY_SERIES_TIMES.to_string(),
            json!(every_series_times(response)),
        );
    }
    view
}

/// The groups a log or trace search says are resolved, when the monitor asks for them: only
/// their records resolve then.
fn resolved_groups(response: &Value) -> Option<Vec<String>> {
    if response.get("hasResolvedByAttributes") != Some(&Value::Bool(true)) {
        return None;
    }
    let mut seen = HashSet::new();
    let groups = response.get("resolvedGroups").and_then(Value::as_array);
    Some(
        groups
            .into_iter()
            .flatten()
            .map(|item| identity_of(item).0)
            .filter(|fingerprint| seen.insert(fingerprint.clone()))
            .collect(),
    )
}

/// Which grouped check the response is, when it is one. The check of a grouped monitor lists its
/// series also when it found none.
pub(super) fn grouped_check(kind_of_monitor: &str, response: &Value) -> Option<GroupedCheck> {
    if is_metric_backed_monitor_type(kind_of_monitor) {
        let is_grouped = response
            .get(GroupedCheck::Metric.list())
            .is_some_and(Value::is_array);
        return is_grouped.then_some(GroupedCheck::Metric);
    }
    let check = match kind_of_monitor {
        monitor_type::LOGS => GroupedCheck::Logs,
        monitor_type::TRACES => GroupedCheck::Spans,
        _ => return None,
    };
    let is_grouped = response.get("groupBreakdown").is_some()
        || response.get("hasResolvedByAttributes") == Some(&Value::Bool(true));
    is_grouped.then_some(check)
}

/// Judges every criteria on every series of a grouped check. `false` when the check is not one.
pub(super) async fn judge_step_grouped_check(
    input: &PerSeriesStepInput<'_>,
    out: &mut PerSeriesStepOut<'_>,
) -> Result<bool, NotJudged> {
    let monitor = input.ctx.monitor;
    let Some(check) = grouped_check(monitor.monitor_type, input.response) else {
        return Ok(false);
    };
    let unnoticed = not_all_expected(input.response, monitor.now);
    out.summary.events.extend(unnoticed);
    let items = input.response.get(check.list()).and_then(Value::as_array);
    if check != GroupedCheck::Metric {
        out.verdict.explicit_resolved_fingerprints = resolved_groups(input.response);
    } else if items.is_none_or(Vec::is_empty) {
        judge_step_without_series(input, out).await?;
        return Ok(true);
    }

    let mut criteria = criteria_of_step(input);
    let judged = criteria.iter_mut().filter(|criteria| criteria.is_active);
    let items = items.map_or(&[][..], Vec::as_slice);
    let rows = judge_each_series(input, check, items, judged.collect()).await?;
    if check == GroupedCheck::Metric {
        hold_silent_series(input, &mut criteria).await?;
    }
    if items.is_empty() {
        let without_group = |judged: &&mut CriteriaOverSeries<'_>| judged.is_active;
        for judged in criteria.iter_mut().filter(without_group) {
            judged.result = Some(no_group_result(input, judged.criteria).await);
        }
    }
    let judged_on = |criteria: &Map<String, Value>| {
        check
            .judges_series(criteria)
            .then(|| check.series_read(items))
    };
    let left_out = LeftOut::of(input.response);
    let said = left_out.event(check, monitor.now);
    out.summary.events.extend(said);
    write_down_series(input, out, criteria, Some(rows), &judged_on, left_out);
    name_rows(out.summary, items);
    Ok(true)
}

/// Gives the rows of the Series card the labels of their series. A check has up to 100,000 series
/// and shows few of them, so [`judge_each_series`] leaves them out.
pub(super) fn name_rows(summary: &mut MonitorEvaluationSummary, items: &[Value]) {
    let rows = summary
        .series
        .iter_mut()
        .flat_map(|series| &mut series.rows);
    let rows: Vec<&mut MonitorEvaluationSeriesRow> = rows.collect();
    let shown: HashSet<String> = rows.iter().map(|row| row.fingerprint.clone()).collect();
    let may_be_shown = |item: &&Value| {
        let given = given_fingerprint(item);
        given.is_none_or(|given| shown.contains(given))
    };
    let named = items.iter().filter(may_be_shown).map(identity_of);
    let named: HashMap<String, Map<String, Value>> = named.collect();
    for row in rows {
        let labels = named.get(&row.fingerprint);
        row.labels = labels.map(labels_to_btree).unwrap_or_default();
    }
}

/// What the monitor's log says of a criteria of a grouped search that found no group.
async fn no_group_result(
    input: &PerSeriesStepInput<'_>,
    criteria: &Map<String, Value>,
) -> MonitorEvaluationCriteriaResult {
    let filters = filters_of(criteria).map(|filter| MonitorEvaluationFilterResult {
        check_on: text_of(filter, "checkOn").to_string(),
        filter_type: text_of(filter, "filterType").to_string(),
        value: filter.get("value").cloned(),
        met: false,
        message: String::new(),
        message_sentence: None,
    });
    let mut result = MonitorEvaluationCriteriaResult {
        filters: filters.collect(),
        ..not_met_result(criteria, not_enough_met(criteria))
    };
    explain(
        input.ctx,
        input.check,
        input.response,
        criteria,
        &mut result,
    )
    .await;
    result
}

/// What the Series card shows of each series of a metric query: the query or formula the first
/// criteria that sets a problem status compares, else the first one that any of them does. While
/// none compares a metric it is the last result of the series, a formula's when there is one
/// (`MonitorSeriesTable.getComparedResult`).
fn result_on_the_card(input: &PerSeriesStepInput<'_>, check: GroupedCheck) -> ComparedResult {
    if check != GroupedCheck::Metric {
        return ComparedResult::default();
    }
    let default_status = default_status(input);
    let enabled = input.instances.iter().copied();
    let enabled = enabled.filter(|criteria| criteria.get("isEnabled") != Some(&Value::Bool(false)));
    let of_problems = enabled
        .clone()
        .filter(|criteria| sets_a_problem_status(criteria, default_status.as_deref()));
    let mut compared = of_problems
        .chain(enabled)
        .filter_map(|criteria| compared_result(input.response, criteria));
    compared.next().unwrap_or_default()
}

/// Judges the criteria on each of the series: their rows of the Series card, still without the
/// labels ([`name_rows`]).
pub(super) async fn judge_each_series(
    input: &PerSeriesStepInput<'_>,
    check: GroupedCheck,
    items: &[Value],
    mut criteria: Vec<&mut CriteriaOverSeries<'_>>,
) -> Result<Vec<MonitorEvaluationSeriesRow>, NotJudged> {
    let compared = result_on_the_card(input, check);
    let bytes = items.iter().filter_map(size_unpacked).sum();
    let shared = out_of_the_way(bytes, || shared_view(check, input.response)).await;
    let mut view = SeriesView::new(shared, check.own_keys());
    let mut rows: Vec<MonitorEvaluationSeriesRow> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if index > 0 && index % SERIES_BETWEEN_TURNS == 0 {
            tokio::task::yield_now().await;
        }
        let item = unpacked(item);
        let item = item.as_ref();
        let (fingerprint, labels) = identity_of(item);
        let series = CheckedSeries {
            item,
            fingerprint,
            labels,
            context: item.get("context").and_then(Value::as_object).cloned(),
            value: check.value_of(item, &compared),
        };
        judge_series(input, check, &series, &mut view, &mut criteria).await?;
        rows.push(MonitorEvaluationSeriesRow {
            fingerprint: series.fingerprint,
            labels: BTreeMap::new(),
            value_kind: check.value_kind().to_string(),
            value: series.value,
            unit: compared.unit.clone(),
            metric_name: compared.metric_name.clone(),
            met_criteria_ids: Vec::new(),
            is_keeping_status: None,
        });
    }
    Ok(rows)
}

/// Judges the criteria on one series.
async fn judge_series(
    input: &PerSeriesStepInput<'_>,
    check: GroupedCheck,
    series: &CheckedSeries<'_>,
    view: &mut SeriesView,
    criteria: &mut [&mut CriteriaOverSeries<'_>],
) -> Result<(), NotJudged> {
    let monitor = input.ctx.monitor;
    let response = view.of(|key| check.own_value(series, key));
    let failure_cause = response.get("failureCause").and_then(Value::as_str);
    for judged in criteria {
        let judged_series = JudgedSeries {
            response,
            criteria: judged.criteria,
            stored_criteria: judged.criteria,
            fingerprint: &series.fingerprint,
        };
        let mut on_series = judge_criteria_with_recovery(input, &judged_series).await?;
        let seen = (response, series.item);
        let reason = reason_of_series(monitor.monitor_type, seen, judged.criteria, &on_series);
        let whole = &PartName::Whole;
        judged.explain(input, response, whole, &mut on_series).await;
        if on_series.has_recovered {
            judged.recovered.push(series.fingerprint.clone());
        }
        if judged.root_cause.is_none() {
            judged.root_cause = on_series.finding.as_deref().map(|finding| {
                let name = format_series_label_summary(&series.labels);
                let finding = named_finding(check.heading(), &name, finding);
                let context = request_context(monitor, input.step, response);
                render_root_cause(judged.criteria, &finding, context.as_ref(), failure_cause)
            });
        }
        let attributes = series.item.pointer("/labelAttributes/attributes");
        let hit = reason.map(|root_cause| SeriesHit {
            fingerprint: series.fingerprint.clone(),
            labels: series.labels.clone(),
            attributes: attributes.and_then(Value::as_object).cloned(),
            context: series.context.clone(),
            root_cause,
        });
        judged.add(on_series, hit);
    }
    Ok(())
}
