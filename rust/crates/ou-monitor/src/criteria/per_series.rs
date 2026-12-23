//! Judging what a monitor watches part by part: every disk of a server, every port, optic and
//! table row of a network device, every series of a metric query and every group of a log or
//! trace search. Each part that meets a criteria opens a record of its own.
//!
//! - this file: what all of them share, and the disks of a server;
//! - `device_parts`: the parts of a network device;
//! - `grouped`: the series and groups of a telemetry query.

use super::*;
use std::collections::HashMap;

mod device_parts;
mod grouped;

use device_parts::parts_of_device;
use grouped::judge_step_grouped_check;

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
    context: Option<Map<String, Value>>,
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
            context: None,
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
            context: None,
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

/// Judges a criteria on one series: what it found when it is met, and its row of the monitor's
/// log. A criteria with a recovery condition of its own that is in effect for the series stays
/// met until that condition is.
async fn judge_criteria_with_recovery(
    input: &PerSeriesStepInput<'_>,
    out: &mut PerSeriesStepOut<'_>,
    series: &JudgedSeries<'_>,
) -> Result<(Option<String>, MonitorEvaluationCriteriaResult), NotJudged> {
    let ctx = input.ctx;
    let criteria_already_in_effect = ctx.criteria_in_effect.is_some_and(|in_effect| {
        in_effect.is_in_effect_for_series(series.stored_criteria, Some(series.fingerprint))
    });
    let (mut filters_met, mut crit_result) = judge_criteria_async(
        ctx,
        &AsyncCriteriaEvalInput {
            step_id: input.step_id,
            step_scope: input.step_scope,
            response: series.response,
            criteria: series.criteria,
            criteria_already_in_effect,
        },
        out.match_history_checks,
        out.seen_history_keys,
    )
    .await?;

    if filters_met.is_none()
        && crate::retry_hints::has_recovery_condition(series.stored_criteria)
        && criteria_already_in_effect
    {
        let recovery_criteria = to_recovery_criteria(series.criteria);
        let (rec_met, rec_result) = judge_criteria_async(
            ctx,
            &AsyncCriteriaEvalInput {
                step_id: input.step_id,
                step_scope: input.step_scope,
                response: series.response,
                criteria: &recovery_criteria,
                criteria_already_in_effect: false,
            },
            out.match_history_checks,
            out.seen_history_keys,
        )
        .await?;

        if rec_met.is_none() {
            let (held_rc, held_msg) = describe_recovery_held(&rec_result);
            crit_result.met = true;
            crit_result.message = held_msg;
            filters_met = Some(held_rc);
        } else {
            crit_result.message = describe_recovered(&rec_result);
        }
    }

    Ok((filters_met, crit_result))
}

/// A series that met a criteria, and why.
struct SeriesHit {
    fingerprint: String,
    labels: Map<String, Value>,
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
    /// it, or of the first one judged when none did.
    result: Option<MonitorEvaluationCriteriaResult>,
    hits: Vec<SeriesHit>,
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
                result: (!is_active).then(|| skipped_inactive_criteria_result(criteria)),
                hits: Vec::new(),
            }
        })
        .collect()
}

impl CriteriaOverSeries<'_> {
    /// Takes down what the criteria made of one more series.
    fn add(&mut self, result: MonitorEvaluationCriteriaResult, hit: Option<SeriesHit>) {
        if self.result.is_none() || (hit.is_some() && self.hits.is_empty()) {
            self.result = Some(result);
        }
        self.hits.extend(hit);
    }

    /// Adds the criteria and the series that met it to the verdict. The criteria is copied once
    /// for all of them.
    fn write_down(self, verdict: &mut StepVerdict, summary: &mut MonitorEvaluationSummary) {
        if self.is_active && !self.id.is_empty() {
            verdict.evaluated_criteria_ids.push(self.id.clone());
        }
        summary.criteria_results.extend(self.result);
        let Some(first) = self.hits.first() else {
            return;
        };
        let met = MetCriteria {
            criteria_id: self.id.clone(),
            criteria: self.criteria.clone(),
            root_cause: first.root_cause.clone(),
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
        let matches = self.hits.into_iter().map(|hit| PerSeriesMatch {
            criteria_id: self.id.clone(),
            criteria: Arc::clone(&criteria),
            fingerprint: hit.fingerprint,
            labels: hit.labels,
            context: hit.context,
            root_cause: hit.root_cause,
        });
        verdict.series_matches.extend(matches);
    }
}

/// Whether meeting the criteria changes the status to another than the monitor's default one
/// (`GroupedMonitorRecovery.getRole`: a problem).
fn sets_a_problem_status(criteria: &Map<String, Value>, default_status: Option<&str>) -> bool {
    changes_monitor_status(criteria)
        && default_status.is_some_and(|default| {
            stored_id(criteria.get("monitorStatusId")).is_some_and(|status| status != default)
        })
}

/// The series of a check as its evaluation keeps them for the Series card
/// (`MonitorSeriesTable.build`): those that met a criteria that sets a problem status first, then
/// those that met another one, then the rest, each in the check's order, and the number of all.
fn series_card(
    mut rows: Vec<MonitorEvaluationSeriesRow>,
    judged: &[CriteriaOverSeries<'_>],
    default_status: Option<&str>,
) -> MonitorEvaluationSeries {
    // By fingerprint: whether the series met a problem's criteria, and all the criteria it met.
    let mut met: HashMap<&str, (bool, Vec<String>)> = HashMap::new();
    for criteria in judged {
        let is_problem = sets_a_problem_status(criteria.criteria, default_status);
        for hit in &criteria.hits {
            let (has_problem, ids) = met.entry(&hit.fingerprint).or_default();
            *has_problem |= is_problem;
            ids.push(criteria.id.clone());
        }
    }
    // A series that stopped reporting read nothing: it is listed only when it met a criteria, as
    // one that fires on silence does.
    rows.retain(|row| {
        row.value.is_some()
            || row.value_kind != METRIC_VALUE_KIND
            || met.contains_key(row.fingerprint.as_str())
    });
    let count = rows.len();
    rows.sort_by_key(|row| match met.get(row.fingerprint.as_str()) {
        Some((true, _)) => 0,
        Some((false, _)) => 1,
        None => 2,
    });
    rows.truncate(MAX_SERIES_TABLE_ROWS);
    for row in &mut rows {
        if let Some((_, ids)) = met.get(row.fingerprint.as_str()) {
            row.met_criteria_ids.clone_from(ids);
        }
    }
    MonitorEvaluationSeries { count, rows }
}

fn skipped_inactive_criteria_result(
    criteria: &Map<String, Value>,
) -> MonitorEvaluationCriteriaResult {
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
        message: "Skipped: outside configured active hours.".to_string(),
        filters: Vec::new(),
    }
}

struct PerSeriesStepInput<'a> {
    ctx: &'a AsyncJudgeContext<'a>,
    step: &'a Map<String, Value>,
    step_id: &'a str,
    step_scope: &'a MonitorStepSeriesScope,
    instances: &'a [&'a Map<String, Value>],
    response: &'a Value,
}

struct PerSeriesStepOut<'a> {
    verdict: &'a mut StepVerdict,
    summary: &'a mut MonitorEvaluationSummary,
    match_history_checks: &'a mut Vec<(String, bool, DateTime<Utc>)>,
    seen_history_keys: &'a mut HashSet<String>,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn judge_step_per_series(
    ctx: &AsyncJudgeContext<'_>,
    step: &Map<String, Value>,
    step_id: &str,
    step_scope: &MonitorStepSeriesScope,
    instances: &[&Map<String, Value>],
    response: &Value,
    verdict: &mut StepVerdict,
    summary: &mut MonitorEvaluationSummary,
    match_history_checks: &mut Vec<(String, bool, DateTime<Utc>)>,
    seen_history_keys: &mut HashSet<String>,
) -> Result<bool, NotJudged> {
    let input = PerSeriesStepInput {
        ctx,
        step,
        step_id,
        step_scope,
        instances,
        response,
    };
    let mut out = PerSeriesStepOut {
        verdict,
        summary,
        match_history_checks,
        seen_history_keys,
    };

    let is_server = ctx.monitor.monitor_type == monitor_type::SERVER
        && response.get("onlyCheckRequestReceivedAt") != Some(&Value::Bool(true));
    if is_server && judge_step_part_by_part(&input, &mut out, disks_of_server).await? {
        return Ok(true);
    }

    let is_walk_of_device = ctx.monitor.monitor_type == monitor_type::NETWORK_DEVICE
        && response.get("snmpTrapResponse").is_none_or(Value::is_null)
        && response.get("isStalePoll") != Some(&Value::Bool(true));
    if is_walk_of_device && judge_step_part_by_part(&input, &mut out, parts_of_device).await? {
        return Ok(true);
    }

    judge_step_grouped_check(&input, &mut out).await
}

/// Judges each criteria on every part it names with "*", and on the monitor as a whole when it
/// names none. `false` when no part was reported that a criteria names: nothing is judged then.
async fn judge_step_part_by_part(
    input: &PerSeriesStepInput<'_>,
    out: &mut PerSeriesStepOut<'_>,
    parts_of: fn(&Map<String, Value>, &Value) -> Option<Vec<CheckedPart>>,
) -> Result<bool, NotJudged> {
    let mut criteria = criteria_of_step(input);
    let parts: Vec<Option<Vec<CheckedPart>>> = criteria
        .iter()
        .map(|judged| {
            let parts = judged
                .is_active
                .then(|| parts_of(judged.criteria, input.response));
            parts.flatten()
        })
        .collect();
    if parts.iter().flatten().all(Vec::is_empty) {
        return Ok(false);
    }

    let rows = rows_of_parts(&parts);
    let context = request_context(input.ctx.monitor, input.step, input.response);
    let failure_cause = input.response.get("failureCause").and_then(Value::as_str);
    for (judged, parts) in criteria.iter_mut().zip(parts) {
        if !judged.is_active {
            continue;
        }
        for part in parts.unwrap_or_else(|| vec![CheckedPart::whole_monitor(judged.criteria)]) {
            let series = JudgedSeries {
                response: input.response,
                criteria: &part.criteria,
                stored_criteria: judged.criteria,
                fingerprint: &part.fingerprint,
            };
            let (finding, result) = judge_criteria_with_recovery(input, out, &series).await?;
            let root_cause = finding.map(|finding| {
                let finding = named_finding(part.heading, &part.name, &finding);
                render_root_cause(judged.criteria, &finding, context.as_ref(), failure_cause)
            });
            let hit = root_cause.map(|root_cause| SeriesHit {
                fingerprint: part.fingerprint,
                labels: part.labels,
                context: part.context,
                root_cause,
            });
            judged.add(result, hit);
        }
    }
    write_down_series(input, out, criteria, rows);
    Ok(true)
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
fn write_down_series(
    input: &PerSeriesStepInput<'_>,
    out: &mut PerSeriesStepOut<'_>,
    criteria: Vec<CriteriaOverSeries<'_>>,
    rows: Vec<MonitorEvaluationSeriesRow>,
) {
    let default_status = stored_id(
        input
            .ctx
            .monitor_steps
            .pointer("/value/defaultMonitorStatusId"),
    );
    out.verdict.per_series_mode = true;
    out.summary.series_judged = Some(rows.len());
    out.summary.series = Some(series_card(rows, &criteria, default_status.as_deref()));
    for judged in criteria {
        judged.write_down(out.verdict, out.summary);
    }
}

#[cfg(test)]
mod tests;
