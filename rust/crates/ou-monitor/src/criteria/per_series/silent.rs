//! Series that a metric monitor acts on and that have gone silent: the check did not find them,
//! and what sends them was not heard of in its window ([`SilentSeries`]). A host may stop because
//! of what its incident is about, so its silence is not recovery: what is open for it stays open,
//! and the monitor keeps the status it has from it.
//!
//! A criteria that says what missing data means is asked all the same. One that counts it as 0 is
//! over, unless 0 meets it.

use super::behind_status::MAX_SERIES_BEHIND_STATUS;
use super::grouped::{grouped_check, identity_of, judge_each_series, GroupedCheck};
use super::*;
use crate::evaluation_summary::MonitorEvaluationEventType;
use crate::silent_series::{
    judges_silence, labels_of_resources, CannotRunWatch, SilentReason, SilentSeries, MAX_EXPECTED,
};

/// How many silent resources the evaluation names.
const RESOURCES_NAMED: usize = 10;

/// Set on a check when there are more resources than the monitor expects to hear from.
pub(crate) const HAS_MORE_RESOURCES: &str = "hasMoreResourcesThanExpected";

/// What the check of a grouped metric monitor says of its series.
#[derive(Debug)]
pub(crate) struct SeriesFound {
    /// Those it read anything of.
    pub(crate) read: Vec<SeriesOfCheck>,
    /// Those it does not carry although something is open for them, by fingerprint.
    pub(crate) left_out: Vec<String>,
}

/// `None` for any other check.
pub(crate) fn series_found(kind_of_monitor: &str, check: &Value) -> Option<SeriesFound> {
    let kind =
        grouped_check(kind_of_monitor, check).filter(|kind| *kind == GroupedCheck::Metric)?;
    let items = check.get(kind.list()).and_then(Value::as_array)?;
    Some(SeriesFound {
        read: kind.series_read(items),
        left_out: LeftOut::of(check).open,
    })
}

/// The series of the monitor that have gone silent.
fn silent_series<'a>(input: &PerSeriesStepInput<'a>) -> &'a [SilentSeries] {
    let in_effect = input.ctx.criteria_in_effect;
    in_effect.map_or(&[][..], CriteriaInEffect::silent_series)
}

/// The same by fingerprint, for what names them.
pub(super) fn silent_by_fingerprint(
    input: &PerSeriesStepInput<'_>,
) -> HashMap<String, SeriesOfCheck> {
    let named = silent_series(input).iter().map(|one| {
        let series = SeriesOfCheck {
            fingerprint: one.fingerprint.clone(),
            labels: one.labels.clone(),
            context: None,
        };
        (one.fingerprint.clone(), series)
    });
    named.collect()
}

/// Asks each criteria which of the silent series it is not over for: every one of them, unless it
/// says itself what missing data means.
pub(super) async fn hold_silent_series(
    input: &PerSeriesStepInput<'_>,
    criteria: &mut [CriteriaOverSeries<'_>],
) -> Result<(), NotJudged> {
    let silent = silent_series(input);
    if silent.is_empty() {
        return Ok(());
    }
    let says_itself =
        |judged: &CriteriaOverSeries<'_>| judged.is_active && judges_silence(judged.criteria);
    let mut on_silence = criteria_of_step(input);
    if on_silence.iter().any(says_itself) {
        let without_data = |one: &SilentSeries| {
            json!({
                "fingerprint": one.fingerprint,
                "labels": one.labels,
                "aggregatedResults": [],
            })
        };
        let items: Vec<Value> = silent.iter().map(without_data).collect();
        let asked = on_silence.iter_mut().filter(|judged| says_itself(judged));
        judge_each_series(input, GroupedCheck::Metric, &items, asked.collect()).await?;
    }
    for (criteria, on_silence) in criteria.iter_mut().zip(on_silence) {
        let is_told = says_itself(&on_silence) && !on_silence.is_undecided;
        criteria.silent = if is_told {
            let met = on_silence.hits.into_iter().map(|hit| hit.fingerprint);
            met.collect()
        } else {
            silent.iter().map(|one| one.fingerprint.clone()).collect()
        };
    }
    Ok(())
}

/// The silent series that the monitor has its status from: something is open for them by a
/// criteria that takes it off its default status, or they are known to be behind it.
pub(super) fn silent_behind_status(
    input: &PerSeriesStepInput<'_>,
    criteria: &[CriteriaOverSeries<'_>],
) -> HashSet<String> {
    let default = default_status(input);
    let default = default.as_deref();
    let in_effect = input.ctx.criteria_in_effect;
    let Some(in_effect) = in_effect.filter(|in_effect| in_effect.is_off(default)) else {
        return HashSet::new();
    };
    let is_problem = |judged: &&CriteriaOverSeries<'_>| {
        role_of(judged.criteria, default) == CriteriaRole::Problem
    };
    let problems: Vec<&CriteriaOverSeries<'_>> = criteria.iter().filter(is_problem).collect();
    let sets_it = |judged: &CriteriaOverSeries<'_>| in_effect.is_status_of(judged.criteria);
    let is_it_known_who = problems.iter().any(|judged| sets_it(judged));
    let is_behind = |one: &&SilentSeries| {
        let holds = |judged: &CriteriaOverSeries<'_>| judged.silent.contains(&one.fingerprint);
        let opened = |judged: &CriteriaOverSeries<'_>| one.open_for.contains(&judged.id);
        if problems.iter().any(|judged| opened(judged)) {
            return problems
                .iter()
                .any(|judged| opened(judged) && holds(judged));
        }
        let mut may_have_set_it = problems
            .iter()
            .filter(|judged| !is_it_known_who || sets_it(judged));
        in_effect.series_behind_status().contains(&one.fingerprint)
            && may_have_set_it.any(|judged| holds(judged))
    };
    let behind = silent_series(input).iter().filter(is_behind);
    behind.map(|one| one.fingerprint.clone()).collect()
}

/// What the evaluation says where there are more resources than the monitor expects to hear from.
pub(super) fn not_all_expected(
    check: &Value,
    now: DateTime<Utc>,
) -> Option<MonitorEvaluationEvent> {
    if check.get(HAS_MORE_RESOURCES) != Some(&Value::Bool(true)) {
        return None;
    }
    let title = EvaluationSentence::new("Some resources can go silent unnoticed");
    let message = EvaluationSentence::new(
        "A monitor expects at most {{limit}} resources to report: the first ones by name. There \
         are more here, so one of the others can stop reporting without an incident or alert.",
    )
    .with("limit", MAX_EXPECTED.to_string());
    let kind = MonitorEvaluationEventType::SeriesLeftOut;
    Some(MonitorEvaluationEvent::new(kind, title, message, now))
}

/// Describes data checks or reconciliations that could not run, so open incidents/alerts and the
/// monitor's status are kept until they can run again.
pub(crate) fn cannot_run_event(
    watches: &[CannotRunWatch],
    now: DateTime<Utc>,
) -> Option<MonitorEvaluationEvent> {
    let mut unique: Vec<&CannotRunWatch> = Vec::new();
    for watch in watches {
        if !unique
            .iter()
            .any(|seen| seen.kind == watch.kind && seen.name == watch.name)
        {
            unique.push(watch);
        }
    }
    let first = *unique.first()?;
    let (title, message) = if unique.len() == 1 {
        let title = if first.kind == "Data reconciliation" {
            "Data reconciliation could not run"
        } else {
            "Data check could not run"
        };
        let because = match first.reason.as_deref() {
            Some(reason) => format!(" ({reason})"),
            None => String::new(),
        };
        let message = EvaluationSentence::new(
            "{{kind}} \"{{name}}\" could not run{{because}}, so nobody knows whether it has \
             recovered. What is open for it stays open, and the monitor keeps its status until it \
             runs again.",
        )
        .with("kind", first.kind)
        .with("name", first.name.as_str())
        .with("because", because);
        (title, message)
    } else {
        let mut named: Vec<String> = unique
            .iter()
            .take(RESOURCES_NAMED)
            .map(|watch| match watch.reason.as_deref() {
                Some(reason) => format!("{} \"{}\" ({reason})", watch.kind, watch.name),
                None => format!("{} \"{}\"", watch.kind, watch.name),
            })
            .collect();
        let unnamed = unique.len().saturating_sub(RESOURCES_NAMED);
        if unnamed > 0 {
            named.push(format!("{unnamed} more"));
        }
        let message = EvaluationSentence::new(
            "{{count}} data checks could not run, so nobody knows whether they have recovered: \
             {{checks}}. What is open for them stays open, and the monitor keeps its status until \
             they run again.",
        )
        .with("count", unique.len().to_string())
        .with("checks", named.join("; "));
        ("Data checks could not run", message)
    };
    Some(MonitorEvaluationEvent::new(
        MonitorEvaluationEventType::SeriesSilent,
        EvaluationSentence::new(title),
        message,
        now,
    ))
}

/// What the evaluation says of the resources or data checks that something is kept for because
/// they are silent or could not run.
pub(super) fn event(
    input: &PerSeriesStepInput<'_>,
    criteria: &[CriteriaOverSeries<'_>],
) -> Vec<MonitorEvaluationEvent> {
    let behind_status = silent_behind_status(input, criteria);
    let is_kept_for = |one: &&SilentSeries| {
        behind_status.contains(&one.fingerprint)
            || criteria.iter().any(|judged| {
                one.open_for.contains(&judged.id) && judged.silent.contains(&one.fingerprint)
            })
    };
    let mut resources: BTreeMap<&str, DateTime<Utc>> = BTreeMap::new();
    let mut cannot_run: Vec<CannotRunWatch> = Vec::new();
    for one in silent_series(input).iter().filter(is_kept_for) {
        match &one.reason {
            SilentReason::ResourceSilent {
                resource,
                last_heard_at,
            } => {
                resources.insert(resource.as_str(), *last_heard_at);
            }
            SilentReason::CannotRun(watch) => cannot_run.push(watch.clone()),
        }
    }
    let now = input.ctx.monitor.now;
    let mut out = Vec::new();
    let since = |at: &DateTime<Utc>| at.format("%Y-%m-%d %H:%M:%S UTC").to_string();
    if let Some((resource, first_at)) = resources.first_key_value() {
        let message = match resources.len() {
            1 => EvaluationSentence::new(
                "Nothing has been heard of {{resource}} since {{since}}, so nobody knows whether it \
                 has recovered. What is open for it stays open, and the monitor keeps a status that it \
                 has from it, until it reports again, is archived, or has been silent for 24 hours.",
            )
            .with("resource", *resource)
            .with("since", since(first_at)),
            count => {
                let named = resources.iter().take(RESOURCES_NAMED);
                let mut named: Vec<String> = named
                    .map(|(resource, at)| format!("{resource} since {}", since(at)))
                    .collect();
                let unnamed = count.saturating_sub(RESOURCES_NAMED);
                if unnamed > 0 {
                    named.push(format!("{unnamed} more"));
                }
                EvaluationSentence::new(
                    "Nothing has been heard of {{count}} resources, so nobody knows whether they have \
                     recovered: {{resources}}. What is open for them stays open, and the monitor keeps \
                     a status that it has from them, until they report again, are archived, or have \
                     been silent for 24 hours.",
                )
                .with("count", count.to_string())
                .with("resources", named.join("; "))
            }
        };
        let title = EvaluationSentence::new("Series gone silent");
        let kind = MonitorEvaluationEventType::SeriesSilent;
        out.push(MonitorEvaluationEvent::new(kind, title, message, now));
    }
    if let Some(event) = cannot_run_event(&cannot_run, now) {
        out.push(event);
    }
    out
}

/// Who sends the series that this check acted on and those that stay behind the status (`after`):
/// for each the labels that name a resource, by fingerprint. The one record of many series and
/// the list of those behind a status know no more of them than that.
pub(super) fn resources_to_keep(
    input: &PerSeriesStepInput<'_>,
    criteria: &[CriteriaOverSeries<'_>],
    after: &[String],
) -> Map<String, Value> {
    let kind_of_monitor = input.ctx.monitor.monitor_type;
    if !is_metric_backed_monitor_type(kind_of_monitor) {
        return Map::new();
    }
    let named = |(fingerprint, labels): (&String, &Map<String, Value>)| {
        let labels = labels_of_resources(kind_of_monitor, labels);
        (!labels.is_empty()).then(|| (fingerprint.clone(), Value::Object(labels)))
    };
    let default = default_status(input);
    let acted_on = criteria
        .iter()
        .filter(|judged| role_of(judged.criteria, default.as_deref()) != CriteriaRole::Recovery)
        .flat_map(|judged| &judged.hits)
        .map(|hit| (&hit.fingerprint, &hit.labels));
    let silent = silent_series(input).iter();
    let silent = silent.map(|one| (&one.fingerprint, &one.labels));
    let mut resources: Map<String, Value> = acted_on
        .chain(silent)
        .filter_map(named)
        .take(MAX_SERIES_BEHIND_STATUS)
        .collect();

    // Those that met nothing on this check, and were read by it.
    let others: HashSet<&String> = after
        .iter()
        .filter(|one| !resources.contains_key(*one))
        .collect();
    if !others.is_empty() {
        let items = input.response.get(GroupedCheck::Metric.list());
        let items = items.and_then(Value::as_array).into_iter().flatten();
        let read = items
            .map(identity_of)
            .filter(|(fingerprint, _)| others.contains(fingerprint));
        let read: Vec<(String, Value)> = read
            .filter_map(|(fingerprint, labels)| named((&fingerprint, &labels)))
            .collect();
        resources.extend(read);
    }
    resources
}
