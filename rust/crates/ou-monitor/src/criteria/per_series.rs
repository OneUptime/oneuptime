//! Judging what a monitor watches part by part: every disk of a server, every port, optic and
//! table row of a network device, every series of a metric query and every group of a log or
//! trace search. Each part that meets a criteria opens a record of its own.
//!
//! - this file: what all of them share;
//! - `behind_status`: which of them a monitor keeps its status for;
//! - `parts`: the disks of a server and the parts of a network device, one at a time;
//! - `device_parts`: which parts a network device has;
//! - `grouped`: the series and groups of a telemetry query;
//! - `left_out`: what a check does not carry of what its query found;
//! - `reason`: what the alert and the incident of one of them open with;
//! - `series_gone`: a metric query that found no series at all;
//! - `silent`: series that nothing is heard of any more, while others report;
//! - `standing`: what each series is to its monitor, when there are more than a check carries.
//!
//! Whether a monitor is judged so says its configuration, not what one check of it found: a
//! device whose ports could not be read is still judged on every criteria.

use super::nearness::NearestSeries;
use super::recovery::{role_of, CriteriaRole};
use super::words::explained::name_of_series;
use super::*;
use std::collections::HashMap;

mod behind_status;
mod device_parts;
mod grouped;
mod left_out;
mod parts;
mod reason;
mod series_gone;
mod silent;
mod standing;

use behind_status::{wait_for_series_behind_status, JudgedOn};
use grouped::judge_step_grouped_check;
pub(crate) use left_out::LeftOut;
use parts::{judge_step_part_by_part, names_every_part, PartName};
use series_gone::NO_SERIES_MET_IT;
pub(crate) use series_gone::{
    counts_missing_series_as_zero, RESOURCE_STILL_REPORTS, SILENT_SERIES,
};
pub(crate) use silent::{cannot_run_event, series_found, SeriesFound, HAS_MORE_RESOURCES};
pub(crate) use standing::{standing_of_each_series, SeriesStanding};

/// How many series a check's evaluation keeps for its monitor's Series card, beside the number
/// of all of them (`MonitorSeriesTable.MAX_SERIES_TABLE_ROWS`).
const MAX_SERIES_TABLE_ROWS: usize = 50;

/// What the Series card shows of the series of a metric query (`MonitorEvaluationSeriesValueKind`).
const METRIC_VALUE_KIND: &str = "Metric";

pub(super) fn format_series_label_summary(labels: &Map<String, Value>) -> String {
    let mut keys: Vec<&String> = labels.keys().collect();
    keys.sort();
    let mut parts = Vec::with_capacity(keys.len());
    for k in keys {
        let display_k = k.strip_prefix("resource.").unwrap_or(k);
        let val = match labels.get(k) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
        };
        parts.push(format!("{display_k}={val}"));
    }
    parts.join(", ")
}

fn labels_to_btree(labels: &Map<String, Value>) -> BTreeMap<String, String> {
    labels
        .iter()
        .map(|(k, v)| {
            let val = match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            (k.clone(), val)
        })
        .collect()
}

/// One series as a criteria is judged on it.
struct JudgedSeries<'a> {
    /// The check as the series sees it.
    response: &'a Value,
    /// The criteria as it reads for the series.
    criteria: &'a Map<String, Value>,
    /// The criteria as stored.
    stored_criteria: &'a Map<String, Value>,
    fingerprint: &'a str,
}

/// Judges a criteria on one series. A criteria with a recovery condition of its own that is in
/// effect for the series stays met until that condition is.
async fn judge_criteria_with_recovery(
    input: &PerSeriesStepInput<'_>,
    series: &JudgedSeries<'_>,
) -> Result<JudgedCriteria, NotJudged> {
    let ctx = input.ctx;
    let in_effect = ctx.criteria_in_effect;
    let criteria_already_in_effect = in_effect.is_some_and(|in_effect| {
        in_effect.is_in_effect_for_series(series.stored_criteria, Some(series.fingerprint))
    });
    let mut judged = judge_criteria_async(
        ctx,
        &AsyncCriteriaEvalInput {
            step_id: input.step_id,
            step_scope: input.step_scope,
            check: input.check,
            response: series.response,
            criteria: series.criteria,
            criteria_already_in_effect,
        },
    )
    .await?;

    if judged.finding.is_none() && is_held(input, series.stored_criteria, series.fingerprint) {
        let recovery_criteria = to_recovery_criteria(series.criteria);
        let mut recovery = judge_criteria_async(
            ctx,
            &AsyncCriteriaEvalInput {
                step_id: input.step_id,
                step_scope: input.step_scope,
                check: input.check,
                response: series.response,
                criteria: &recovery_criteria,
                criteria_already_in_effect: false,
            },
        )
        .await?;

        explain(
            ctx,
            input.check,
            series.response,
            &recovery_criteria,
            &mut recovery.result,
        )
        .await;
        judged.take_in_recovery(&recovery);
    }

    Ok(judged)
}

/// Whether a criteria that was met by a series still is until the series meets its recovery
/// condition.
fn is_held(
    input: &PerSeriesStepInput<'_>,
    criteria: &Map<String, Value>,
    fingerprint: &str,
) -> bool {
    let in_effect = input.ctx.criteria_in_effect;
    crate::retry_hints::has_recovery_condition(criteria)
        && in_effect.is_some_and(|in_effect| in_effect.holds_series(criteria, fingerprint))
}

/// A series that met a criteria.
struct SeriesHit {
    fingerprint: String,
    labels: Map<String, Value>,
    attributes: Option<Map<String, Value>>,
    context: Option<Map<String, Value>>,
    /// What was found for it. Its alert and its incident open with that.
    root_cause: String,
}

/// What the series of a check made of one criteria.
struct CriteriaOverSeries<'a> {
    criteria: &'a Map<String, Value>,
    id: String,
    /// `false` for one that is off or outside its active hours: it is only said to have been left
    /// out.
    is_active: bool,
    /// What the monitor's log says of the criteria: what it made of the first series that met
    /// it, or, when none did, of the first one it could not be judged on. Otherwise each filter
    /// tells of the first series that met that one, of the first that it says more of than its
    /// value, or of all of them.
    result: Option<MonitorEvaluationCriteriaResult>,
    /// The filters that `result` says more of than the value of a series, by their places.
    reasons: HashSet<usize>,
    /// The series that is nearest to meeting each filter on a metric, by the filter's place.
    nearest: BTreeMap<usize, NearestSeries>,
    hits: Vec<SeriesHit>,
    /// Which conditions each of these met, in their order.
    conditions_met: Vec<Vec<bool>>,
    /// The series it was in effect for until they met its recovery condition on this check.
    recovered: Vec<String>,
    /// The series that have gone silent and that it is not over for.
    silent: HashSet<String>,
    /// Why it is met, when it is, as the status of the monitor says it: by the first series that
    /// met it, or although the check has no series at all.
    root_cause: Option<String>,
    /// Which series it waits for, when it would bring the monitor back too soon: it is not met
    /// then, whatever the other series make of it.
    waits: Option<String>,
    /// Whether it might be met on a series whose earlier checks or weeks could not be read.
    is_undecided: bool,
    /// Whether a server or device meets what the criteria asks of it and not of one of its parts;
    /// `None` when that is nothing.
    is_met_by_itself: Option<bool>,
}

/// The criteria of the step, in their order.
fn criteria_of_step<'a>(input: &PerSeriesStepInput<'a>) -> Vec<CriteriaOverSeries<'a>> {
    input
        .instances
        .iter()
        .copied()
        .map(|criteria| {
            let why_not = why_left_out(criteria, input.ctx.monitor.now);
            CriteriaOverSeries {
                criteria,
                id: stored_id(criteria.get("id")).unwrap_or_default(),
                is_active: why_not.is_none(),
                result: why_not.map(|cause| left_out(criteria, cause)),
                reasons: HashSet::new(),
                nearest: BTreeMap::new(),
                hits: Vec::new(),
                conditions_met: Vec::new(),
                recovered: Vec::new(),
                silent: HashSet::new(),
                root_cause: None,
                waits: None,
                is_undecided: false,
                is_met_by_itself: None,
            }
        })
        .collect()
}

impl CriteriaOverSeries<'_> {
    /// Has the filters say what they found in a series or a `part`, when the monitor's log keeps
    /// what the criteria made of it, and takes down how near it is to meeting each. `response` is
    /// the check as the series sees it; for a part, all of the check.
    async fn explain(
        &mut self,
        input: &PerSeriesStepInput<'_>,
        response: &Value,
        part: &PartName,
        judged: &mut JudgedCriteria,
    ) {
        let (ctx, check) = (input.ctx, input.check);
        let monitor_type = ctx.monitor.monitor_type;
        for (place, nearness) in &judged.nearness {
            let told = judged.result.filters.get(*place);
            let nearest = self.nearest.entry(*place).or_default();
            nearest.add(*nearness, || {
                let why = told.map_or("", |filter| &filter.message);
                let series = name_of_series(monitor_type, response);
                series.map_or(why.to_string(), |series| format!("{series} - {why}"))
            });
        }
        if !self.hits.is_empty() {
            return;
        }
        let is_undecided = judged.is_undecided && self.result.is_some();
        let filters = filters_of(self.criteria);
        if judged.finding.is_some() || (is_undecided && !self.is_undecided) {
            for (filter, told) in filters.zip(&mut judged.result.filters) {
                check.next_turn().await;
                let filter = part.as_asked_of(monitor_type, filter);
                explain_filter(ctx, response, &filter, told);
            }
            return;
        }
        if self.is_undecided {
            return;
        }
        let has_reason =
            |told: &MonitorEvaluationFilterResult| !told.met && !told.message.is_empty();
        let Some(kept) = &mut self.result else {
            let told = judged.result.filters.iter().enumerate();
            let reasons = told.filter(|(_, told)| has_reason(told));
            self.reasons = reasons.map(|(place, _)| place).collect();
            // One that is not met speaks of every part it is written for.
            for (filter, told) in filters.zip(&mut judged.result.filters) {
                check.next_turn().await;
                explain_filter(ctx, response, filter, told);
            }
            return;
        };
        let told = kept.filters.iter_mut().zip(&judged.result.filters);
        for (place, ((kept, told), filter)) in told.zip(filters).enumerate() {
            let is_first_reason = has_reason(told) && !self.reasons.contains(&place);
            if !kept.met && (told.met || is_first_reason) {
                check.next_turn().await;
                self.reasons.insert(place);
                kept.clone_from(told);
                explain_filter(ctx, response, filter, kept);
            }
        }
        // Each filter is met, and none of the series meets them all.
        if !kept.filters.is_empty() && kept.filters.iter().all(|filter| filter.met) {
            kept.message = NO_SERIES_MET_IT.to_string();
        }
    }

    /// Takes down what the criteria made of one more series: `hit` when the series met it.
    fn add(&mut self, judged: JudgedCriteria, hit: Option<SeriesHit>) {
        if hit.is_some() {
            self.conditions_met.push(judged.result.conditions_met());
        }
        let says_more = hit.is_some() || (judged.is_undecided && !self.is_undecided);
        if self.result.is_none() || (says_more && self.hits.is_empty()) {
            self.result = Some(judged.result);
        }
        self.hits.extend(hit);
        self.is_undecided |= judged.is_undecided;
    }

    /// Whether a series met it, or the check did that has none.
    fn is_met(&self) -> bool {
        self.root_cause.is_some()
    }

    /// Whether it is met and waits for no other series.
    fn stands(&self) -> bool {
        self.is_met() && self.waits.is_none()
    }

    /// Adds the criteria and the series that met it to the verdict. The criteria is copied once
    /// for all of them.
    fn write_down(self, verdict: &mut StepVerdict, summary: &mut MonitorEvaluationSummary) {
        if self.is_active && !self.id.is_empty() {
            verdict.evaluated_criteria_ids.push(self.id.clone());
        }
        if self.is_undecided {
            verdict.undecided_criteria_ids.push(self.id.clone());
        }
        if !self.silent.is_empty() {
            let silent = verdict.silent_series.entry(self.id.clone());
            silent.or_default().extend(self.silent);
        }
        let result = self.result;
        let mut result = result.unwrap_or_else(|| not_met_result(self.criteria, NO_SERIES_MET_IT));
        let is_waiting = self.waits.is_some();
        if let Some(waits) = self.waits {
            (result.met, result.message) = (false, waits);
        } else if !result.met {
            for (place, nearest) in self.nearest {
                let filter = result.filters.get_mut(place).filter(|filter| !filter.met);
                if let Some((filter, told)) = filter.zip(nearest.told()) {
                    (filter.message, filter.message_sentence) = (told, None);
                }
            }
        }
        if self.is_active {
            summary.push_event(judged_event(&result, summary.evaluated_at));
        }
        summary.criteria_results.push(result);
        // One that waits for other series is not met, whatever these make of it.
        if is_waiting {
            return;
        }
        let Some(root_cause) = self.root_cause else {
            return;
        };
        let met = MetCriteria {
            criteria_id: self.id.clone(),
            criteria: self.criteria.clone(),
            root_cause,
        };
        if verdict.first_met.is_none() {
            verdict.first_met = Some(met.clone());
        }
        if verdict.status_met.is_none() && changes_monitor_status(self.criteria) {
            verdict.status_met = Some(met.clone());
        }
        if !verdict.met.iter().any(|m| m.criteria_id == self.id) {
            verdict.met.push(met);
        }
        let criteria = Arc::new(self.criteria.clone());
        let hits = self.hits.into_iter().zip(self.conditions_met);
        let matches = hits.map(|(hit, conditions_met)| PerSeriesMatch {
            criteria_id: self.id.clone(),
            criteria: Arc::clone(&criteria),
            fingerprint: hit.fingerprint,
            labels: hit.labels,
            attributes: hit.attributes,
            context: hit.context,
            root_cause: hit.root_cause,
            conditions_met,
        });
        verdict.series_matches.extend(matches);
    }
}

/// Whether meeting the criteria changes the status to another than the monitor's default one
/// (`GroupedMonitorRecovery.getRole`: a problem).
pub(crate) fn sets_a_problem_status(
    criteria: &Map<String, Value>,
    default_status: Option<&str>,
) -> bool {
    changes_monitor_status(criteria)
        && default_status.is_some_and(|default| {
            stored_id(criteria.get("monitorStatusId")).is_some_and(|status| status != default)
        })
}

/// The status the monitor has while none of its criteria is met.
fn default_status(input: &PerSeriesStepInput<'_>) -> Option<String> {
    let steps = input.ctx.monitor_steps;
    stored_id(steps.pointer("/value/defaultMonitorStatusId"))
}

/// The series of a check as its evaluation keeps them for the Series card
/// (`MonitorSeriesTable.build`): those that met a criteria that sets a problem status or keep the
/// monitor's status first, then those that met another criteria, then the rest, each in the
/// check's order, and the number of all.
fn series_card(
    mut rows: Vec<MonitorEvaluationSeriesRow>,
    judged: &[CriteriaOverSeries<'_>],
    default_status: Option<&str>,
    keeping_status: &[SeriesOfCheck],
) -> MonitorEvaluationSeries {
    let keeping: HashSet<&str> = keeping_status
        .iter()
        .map(|series| series.fingerprint.as_str())
        .collect();
    // By fingerprint: whether the series met a problem's criteria, and all the criteria it met.
    let mut met: HashMap<&str, (bool, Vec<String>)> = HashMap::new();
    for criteria in judged {
        let is_problem = role_of(criteria.criteria, default_status) == CriteriaRole::Problem;
        for hit in &criteria.hits {
            let (has_problem, ids) = met.entry(&hit.fingerprint).or_default();
            *has_problem |= is_problem;
            ids.push(criteria.id.clone());
        }
    }
    let keeps_status =
        |row: &MonitorEvaluationSeriesRow| keeping.contains(row.fingerprint.as_str());
    // A series that stopped reporting read nothing: it is listed only when it met a criteria, as
    // one that fires on silence does, or keeps the status.
    rows.retain(|row| {
        row.value.is_some()
            || row.value_kind != METRIC_VALUE_KIND
            || met.contains_key(row.fingerprint.as_str())
            || keeps_status(row)
    });
    let count = rows.len();
    rows.sort_by_key(|row| match met.get(row.fingerprint.as_str()) {
        _ if keeps_status(row) => 0,
        Some((true, _)) => 0,
        Some((false, _)) => 1,
        None => 2,
    });
    rows.truncate(MAX_SERIES_TABLE_ROWS);
    for row in &mut rows {
        if let Some((_, ids)) = met.get(row.fingerprint.as_str()) {
            row.met_criteria_ids.clone_from(ids);
        }
        row.is_keeping_status = keeps_status(row).then_some(true);
    }
    MonitorEvaluationSeries { count, rows }
}

/// A step whose check is judged part by part.
pub(super) struct PerSeriesStepInput<'a> {
    pub(super) ctx: &'a AsyncJudgeContext<'a>,
    pub(super) step: &'a Map<String, Value>,
    pub(super) step_id: &'a str,
    pub(super) step_scope: &'a MonitorStepSeriesScope,
    pub(super) check: &'a StepCheck,
    pub(super) instances: &'a [&'a Map<String, Value>],
    pub(super) response: &'a Value,
}

pub(super) struct PerSeriesStepOut<'a> {
    pub(super) verdict: &'a mut StepVerdict,
    pub(super) summary: &'a mut MonitorEvaluationSummary,
}

/// `false` when the monitor is not judged part by part: nothing is judged then.
pub(super) async fn judge_step_per_series(
    input: &PerSeriesStepInput<'_>,
    out: &mut PerSeriesStepOut<'_>,
) -> Result<bool, NotJudged> {
    let PerSeriesStepInput { ctx, response, .. } = *input;
    let is_set = |key: &str| response.get(key) == Some(&Value::Bool(true));
    let monitor_type = ctx.monitor.monitor_type;
    let has_parts = match monitor_type {
        monitor_type::SERVER => !is_set("onlyCheckRequestReceivedAt"),
        monitor_type::NETWORK_DEVICE => {
            let is_trap = response
                .get("snmpTrapResponse")
                .is_some_and(|trap| !trap.is_null());
            !is_trap && !is_set("isStalePoll")
        }
        _ => return judge_step_grouped_check(input, out).await,
    };
    let mut criteria = input.instances.iter();
    if !criteria.any(|criteria| names_every_part(monitor_type, criteria)) {
        return Ok(false);
    }
    let found = if has_parts { response } else { &Value::Null };
    judge_step_part_by_part(input, out, found).await?;
    Ok(true)
}

/// A finding with the part or series it is about on a line of its own above it.
fn named_finding(heading: &str, name: &str, finding: &str) -> String {
    if name.is_empty() {
        return finding.to_string();
    }
    let named = FeedMarkdown::template(
        &["**", "**: `", "`\n"],
        &[MarkdownArg::Text(heading), MarkdownArg::Text(name)],
    );
    format!("{}{finding}", named.as_str())
}

/// Puts what was judged series by series in the verdict and in the summary of the evaluation.
/// `rows` are those of the Series card; `None` for a check that has nothing to show there.
/// `left_out` are the series that the check does not carry.
fn write_down_series(
    input: &PerSeriesStepInput<'_>,
    out: &mut PerSeriesStepOut<'_>,
    mut criteria: Vec<CriteriaOverSeries<'_>>,
    rows: Option<Vec<MonitorEvaluationSeriesRow>>,
    judged_on: JudgedOn<'_>,
    left_out: LeftOut,
) {
    let behind = wait_for_series_behind_status(input, &mut criteria, judged_on);
    let after = behind.after.as_deref().unwrap_or_default();
    out.verdict.resources_of_series = silent::resources_to_keep(input, &criteria, after);
    out.summary.events.extend(silent::event(input, &criteria));
    let default_status = default_status(input);
    out.verdict.per_series_mode = true;
    let carried = rows.as_ref().map(Vec::len);
    let beside = left_out.judged_beside(carried.unwrap_or(0));
    out.summary.series_judged = carried.map(|carried| carried + beside);
    out.summary.series = rows.map(|rows| {
        let default_status = default_status.as_deref();
        let card = series_card(rows, &criteria, default_status, &behind.keeping);
        MonitorEvaluationSeries {
            count: card.count + beside,
            ..card
        }
    });
    out.verdict.series_not_judged = left_out.open;
    out.verdict.series_keeping_status = behind.keeping;
    out.verdict.series_behind_status = behind.after;
    for judged in criteria {
        judged.write_down(out.verdict, out.summary);
    }
}

#[cfg(test)]
mod tests;
