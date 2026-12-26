//! Judging what a monitor watches part by part: every disk of a server, every port, optic and
//! table row of a network device, every series of a metric query and every group of a log or
//! trace search. Each part that meets a criteria opens a record of its own.
//!
//! - this file: what all of them share, and the disks of a server;
//! - `behind_status`: which of them a monitor keeps its status for;
//! - `device_parts`: the parts of a network device;
//! - `grouped`: the series and groups of a telemetry query;
//! - `left_out`: what a check does not carry of what its query found;
//! - `series_gone`: a metric query that found no series at all;
//! - `silent`: series that nothing is heard of any more, while others report;
//! - `standing`: what each series is to its monitor, when there are more than a check carries.
//!
//! Whether a monitor is judged so says its configuration, not what one check of it found: a
//! device whose ports could not be read is still judged on every criteria.

use super::recovery::{role_of, CriteriaRole};
use super::*;
use std::collections::HashMap;

mod behind_status;
mod device_parts;
mod grouped;
mod left_out;
mod series_gone;
mod silent;
mod standing;

use behind_status::{wait_for_series_behind_status, JudgedOn};
use device_parts::parts_of_device;
use grouped::judge_step_grouped_check;
pub(crate) use left_out::LeftOut;
use series_gone::NO_SERIES_MET_IT;
pub(crate) use series_gone::{
    counts_missing_series_as_zero, RESOURCE_STILL_REPORTS, SILENT_SERIES,
};
pub(crate) use silent::{series_found, SeriesFound};
pub(crate) use standing::{standing_of_each_series, SeriesStanding};

/// How many disks one criteria is judged on at most, and how many ports, how many optics and how
/// many rows of each table: every kind is counted on its own, so a switch with more ports than
/// this keeps its optics and power supplies watched
/// (`PerEntityCriteriaFanOut.MaxEntitiesPerCriteria`).
const MAX_PARTS_PER_CRITERIA: usize = 100;

/// How many series a check's evaluation keeps for its monitor's Series card, beside the number
/// of all of them (`MonitorSeriesTable.MAX_SERIES_TABLE_ROWS`).
const MAX_SERIES_TABLE_ROWS: usize = 50;

/// What the Series card shows of the series of a metric query (`MonitorEvaluationSeriesValueKind`).
const METRIC_VALUE_KIND: &str = "Metric";

fn criteria_has_wildcard_disk(criteria: &Map<String, Value>) -> bool {
    let check_arr = |key: &str| {
        criteria
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .any(|f| {
                text_of(f, "checkOn") == extra_check_on::DISK_USAGE_PERCENT
                    && f.get("serverMonitorOptions")
                        .and_then(|v| v.get("diskPath"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        == Some("*")
            })
    };
    check_arr("filters") || check_arr("recoveryFilters")
}

fn narrow_wildcard_disk_criteria(
    criteria: &Map<String, Value>,
    disk_path: &str,
) -> Map<String, Value> {
    let mut copy = criteria.clone();
    for arr_key in ["filters", "recoveryFilters"] {
        if let Some(Value::Array(arr)) = copy.get_mut(arr_key) {
            for item in arr.iter_mut() {
                if let Some(fobj) = item.as_object_mut() {
                    if text_of(fobj, "checkOn") == extra_check_on::DISK_USAGE_PERCENT {
                        if let Some(Value::Object(opts)) = fobj.get_mut("serverMonitorOptions") {
                            if opts.get("diskPath").and_then(Value::as_str).map(str::trim)
                                == Some("*")
                            {
                                opts.insert(
                                    "diskPath".to_string(),
                                    Value::String(disk_path.to_string()),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    copy
}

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

/// One part of what a monitor watches - a disk, a port, a row of an SNMP table - that a criteria
/// written for every one of them ("*") is judged on.
struct CheckedPart {
    /// What kind of part it is, before its name in the finding.
    heading: &'static str,
    /// Empty for the monitor as a whole.
    name: String,
    fingerprint: String,
    labels: Map<String, Value>,
    /// The criteria as it reads for this part alone.
    criteria: Map<String, Value>,
    /// The part's row of the Series card.
    row: Option<MonitorEvaluationSeriesRow>,
}

/// How the Series card shows a kind of part.
struct PartWords {
    heading: &'static str,
    value_kind: &'static str,
    unit: Option<&'static str>,
}

impl CheckedPart {
    /// A part known by its labels, with the criteria narrowed to it. `measure` is what the
    /// Series card says was read of it.
    fn new(
        words: &PartWords,
        name: String,
        measure: String,
        labels: Map<String, Value>,
        criteria: Map<String, Value>,
    ) -> Self {
        let fingerprint = compute_series_fingerprint(&labels);
        Self {
            heading: words.heading,
            name,
            row: Some(MonitorEvaluationSeriesRow {
                fingerprint: fingerprint.clone(),
                labels: labels_to_btree(&labels),
                value_kind: words.value_kind.to_string(),
                value: None,
                unit: words.unit.map(str::to_string),
                metric_name: Some(measure),
                met_criteria_ids: Vec::new(),
                is_keeping_status: None,
            }),
            fingerprint,
            labels,
            criteria,
        }
    }

    /// The monitor as a whole, for a criteria that names no "*".
    fn whole_monitor(criteria: &Map<String, Value>) -> Self {
        Self {
            heading: "",
            name: String::new(),
            fingerprint: WHOLE_MONITOR_FINGERPRINT.to_string(),
            labels: Map::new(),
            criteria: criteria.clone(),
            row: None,
        }
    }
}

/// The disks a criteria on every disk is judged on, each as the agent named it; `None` for a
/// criteria that names no "every disk", which judges the server as a whole.
fn disks_of_server(criteria: &Map<String, Value>, response: &Value) -> Option<Vec<CheckedPart>> {
    if !criteria_has_wildcard_disk(criteria) {
        return None;
    }
    let mut seen = HashSet::new();
    let paths: Vec<&str> = response
        .pointer("/basicInfrastructureMetrics/diskMetrics")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|disk| disk.get("diskPath").and_then(Value::as_str))
        .map(str::trim)
        .filter(|path| !path.is_empty() && seen.insert(*path))
        .collect();
    let words = PartWords {
        heading: "Disk",
        value_kind: "disk",
        unit: Some("%"),
    };
    let disk = |path: &&str| {
        let path = path.to_string();
        let labels = Map::from_iter([("diskPath".to_string(), Value::String(path.clone()))]);
        let criteria = narrow_wildcard_disk_criteria(criteria, &path);
        CheckedPart::new(
            &words,
            path,
            "Disk Usage (in %)".to_string(),
            labels,
            criteria,
        )
    };
    let judged = first_parts(criteria, "disks", &paths);
    Some(judged.iter().map(disk).collect())
}

/// The parts of one kind a criteria is judged on: the first [`MAX_PARTS_PER_CRITERIA`]. That
/// the others are not is logged, so a monitor that watches a part of its device does not read as
/// one that watches all of it.
fn first_parts<'p, T>(criteria: &Map<String, Value>, kind: &str, parts: &'p [T]) -> &'p [T] {
    let judged = &parts[..parts.len().min(MAX_PARTS_PER_CRITERIA)];
    if judged.len() < parts.len() {
        tracing::warn!(
            criteria = text_of(criteria, "name"),
            kind,
            reported = parts.len(),
            judged = judged.len(),
            "a criteria on every part of a monitor's target is judged on the first of them only"
        );
    }
    judged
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
    let holds_series = || {
        in_effect.is_some_and(|in_effect| {
            in_effect.holds_series(series.stored_criteria, series.fingerprint)
        })
    };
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

    if judged.finding.is_none()
        && crate::retry_hints::has_recovery_condition(series.stored_criteria)
        && holds_series()
    {
        let recovery_criteria = to_recovery_criteria(series.criteria);
        let recovery = judge_criteria_async(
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

        judged.take_in_recovery(&recovery);
    }

    Ok(judged)
}

/// A series that met a criteria, and why.
struct SeriesHit {
    fingerprint: String,
    labels: Map<String, Value>,
    attributes: Option<Map<String, Value>>,
    context: Option<Map<String, Value>>,
    root_cause: String,
}

/// What the series of a check made of one criteria.
struct CriteriaOverSeries<'a> {
    criteria: &'a Map<String, Value>,
    id: String,
    /// `false` outside the criteria's active hours: it is only said to have been left out.
    is_active: bool,
    /// What the monitor's log says of the criteria: what it made of the first series that met
    /// it, or, when none did, of the first one it could not be judged on, of the first one that
    /// it says why it is not met by, or of the first.
    result: Option<MonitorEvaluationCriteriaResult>,
    hits: Vec<SeriesHit>,
    /// Which conditions each of these met, in their order.
    conditions_met: Vec<Vec<bool>>,
    /// The series it was in effect for until they met its recovery condition on this check.
    recovered: Vec<String>,
    /// The series that have gone silent and that it is not over for.
    silent: HashSet<String>,
    /// Why it is met although the check has no series at all, when it is.
    met_without_series: Option<String>,
    /// Which series it waits for, when it would bring the monitor back too soon: it is not met
    /// then, whatever the other series make of it.
    waits: Option<String>,
    /// Whether it might be met on a series whose earlier checks or weeks could not be read.
    is_undecided: bool,
}

/// The criteria of the step that are on, in their order.
fn criteria_of_step<'a>(input: &PerSeriesStepInput<'a>) -> Vec<CriteriaOverSeries<'a>> {
    input
        .instances
        .iter()
        .copied()
        .filter(|criteria| criteria.get("isEnabled") != Some(&Value::Bool(false)))
        .map(|criteria| {
            let is_active = is_criteria_active(criteria, input.ctx.monitor.now);
            CriteriaOverSeries {
                criteria,
                id: stored_id(criteria.get("id")).unwrap_or_default(),
                is_active,
                result: (!is_active)
                    .then(|| not_met_result(criteria, "Skipped: outside configured active hours.")),
                hits: Vec::new(),
                conditions_met: Vec::new(),
                recovered: Vec::new(),
                silent: HashSet::new(),
                met_without_series: None,
                waits: None,
                is_undecided: false,
            }
        })
        .collect()
}

impl CriteriaOverSeries<'_> {
    /// Takes down what the criteria made of one more series: `hit` when the series met it.
    fn add(&mut self, judged: JudgedCriteria, hit: Option<SeriesHit>) {
        if hit.is_some() {
            self.conditions_met.push(judged.result.conditions_met());
        }
        let says_more = hit.is_some() || (judged.is_undecided && !self.is_undecided);
        let says_more = says_more || self.is_first_reason(&judged.result);
        if self.result.is_none() || (says_more && self.hits.is_empty()) {
            self.result = Some(judged.result);
        }
        self.hits.extend(hit);
        self.is_undecided |= judged.is_undecided;
    }

    /// Whether `result` is the first that tells why a condition is not met.
    fn is_first_reason(&self, result: &MonitorEvaluationCriteriaResult) -> bool {
        let tells = |result: &MonitorEvaluationCriteriaResult| {
            let mut filters = result.filters.iter();
            filters.any(|filter| !filter.met && !filter.message.is_empty())
        };
        !self.is_undecided && tells(result) && !self.result.as_ref().is_some_and(tells)
    }

    /// Whether a series met it, or the check did that has none.
    fn is_met(&self) -> bool {
        !self.hits.is_empty() || self.met_without_series.is_some()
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
        if let Some(waits) = self.waits {
            result.met = false;
            result.message = waits;
            summary.criteria_results.push(result);
            return;
        }
        summary.criteria_results.push(result);
        let first = self.hits.first().map(|hit| hit.root_cause.clone());
        let Some(root_cause) = first.or(self.met_without_series) else {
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

/// What the monitor's log says of a criteria that was not judged on anything, and why.
fn not_met_result(criteria: &Map<String, Value>, why: &str) -> MonitorEvaluationCriteriaResult {
    MonitorEvaluationCriteriaResult {
        criteria_id: stored_id(criteria.get("id")),
        criteria_name: criteria
            .get("name")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        filter_condition: match text_of(criteria, "filterCondition") {
            "Any" => "Any".to_string(),
            _ => "All".to_string(),
        },
        met: false,
        message: why.to_string(),
        filters: Vec::new(),
    }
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

/// The parts a criteria names with "*" in what a check found; `None` for a criteria that names
/// none, whatever the check found.
type PartsOf = fn(&Map<String, Value>, &Value) -> Option<Vec<CheckedPart>>;

/// `false` when the monitor is not judged part by part: nothing is judged then.
pub(super) async fn judge_step_per_series(
    input: &PerSeriesStepInput<'_>,
    out: &mut PerSeriesStepOut<'_>,
) -> Result<bool, NotJudged> {
    let PerSeriesStepInput { ctx, response, .. } = *input;
    let is_set = |key: &str| response.get(key) == Some(&Value::Bool(true));
    let (parts_of, has_parts): (PartsOf, bool) = match ctx.monitor.monitor_type {
        monitor_type::SERVER => (disks_of_server, !is_set("onlyCheckRequestReceivedAt")),
        monitor_type::NETWORK_DEVICE => {
            let is_trap = response
                .get("snmpTrapResponse")
                .is_some_and(|trap| !trap.is_null());
            (parts_of_device, !is_trap && !is_set("isStalePoll"))
        }
        _ => return judge_step_grouped_check(input, out).await,
    };
    let nothing = Value::Null;
    let names_every_part = |criteria: &&Map<String, Value>| parts_of(criteria, &nothing).is_some();
    if !input.instances.iter().any(names_every_part) {
        return Ok(false);
    }
    let found = if has_parts { response } else { &nothing };
    judge_step_part_by_part(input, out, |criteria| parts_of(criteria, found)).await?;
    Ok(true)
}

/// Judges each criteria on every part it names with "*", and on the monitor as a whole when it
/// names none or the check found none: of a device that is offline no port is listed, and "a port
/// is down, or the device is offline" is met all the same.
async fn judge_step_part_by_part(
    input: &PerSeriesStepInput<'_>,
    out: &mut PerSeriesStepOut<'_>,
    parts_of: impl Fn(&Map<String, Value>) -> Option<Vec<CheckedPart>>,
) -> Result<(), NotJudged> {
    let mut criteria = criteria_of_step(input);
    let parts: Vec<Option<Vec<CheckedPart>>> = criteria
        .iter()
        .map(|judged| parts_of(judged.criteria).filter(|_| judged.is_active))
        .collect();

    let rows = Some(rows_of_parts(&parts)).filter(|rows| !rows.is_empty());
    let context = request_context(input.ctx.monitor, input.step, input.response);
    let failure_cause = input.response.get("failureCause").and_then(Value::as_str);
    for (judged, parts) in criteria.iter_mut().zip(parts) {
        if !judged.is_active {
            continue;
        }
        let has_no_part = parts.as_ref().is_some_and(Vec::is_empty);
        let parts = parts.filter(|parts| !parts.is_empty());
        for part in parts.unwrap_or_else(|| vec![CheckedPart::whole_monitor(judged.criteria)]) {
            let series = JudgedSeries {
                response: input.response,
                criteria: &part.criteria,
                stored_criteria: judged.criteria,
                fingerprint: &part.fingerprint,
            };
            let on_series = judge_criteria_with_recovery(input, &series).await?;
            if on_series.has_recovered {
                judged.recovered.push(part.fingerprint.clone());
            }
            let root_cause = on_series.finding.as_ref().map(|finding| {
                let finding = named_finding(part.heading, &part.name, finding);
                render_root_cause(judged.criteria, &finding, context.as_ref(), failure_cause)
            });
            let hit = root_cause.map(|root_cause| SeriesHit {
                fingerprint: part.fingerprint,
                labels: part.labels,
                attributes: None,
                context: None,
                root_cause,
            });
            judged.add(on_series, hit);
        }
        // Met by something else that it asks for, it says nothing of the parts whose records are
        // open.
        judged.is_undecided |=
            has_no_part && !judged.hits.is_empty() && could_not_read_parts(input, judged.criteria);
    }
    let judged_on = |criteria: &Map<String, Value>| {
        let parts = parts_of(criteria)?.into_iter();
        let series = parts.map(|part| SeriesOfCheck {
            fingerprint: part.fingerprint,
            labels: part.labels,
            context: None,
        });
        Some(series.collect())
    };
    write_down_series(input, out, criteria, rows, &judged_on, LeftOut::default());
    Ok(())
}

/// Whether a poll of a network device could not read something that the criteria asks for.
fn could_not_read_parts(input: &PerSeriesStepInput<'_>, criteria: &Map<String, Value>) -> bool {
    let filters = criteria.get("filters").and_then(Value::as_array);
    let mut filters = filters.into_iter().flatten().filter_map(Value::as_object);
    input.ctx.monitor.monitor_type == monitor_type::NETWORK_DEVICE
        && filters.any(|filter| why_not_read(input.response, filter).is_some())
}

/// The parts' rows of the Series card, each part once: a port and the optic in it are one series.
fn rows_of_parts(parts: &[Option<Vec<CheckedPart>>]) -> Vec<MonitorEvaluationSeriesRow> {
    let mut listed: HashSet<&str> = HashSet::new();
    let parts = parts.iter().flatten().flatten();
    parts
        .filter(|part| listed.insert(&part.fingerprint))
        .filter_map(|part| part.row.clone())
        .collect()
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
