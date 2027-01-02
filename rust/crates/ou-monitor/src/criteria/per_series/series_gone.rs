//! A grouped metric monitor whose check read no series at all (`GroupedSeriesGone.ts`).
//!
//! A state that a label tells, such as `status = red`, has a series only while something is in
//! it: the last red host that turns green leaves none, not a 0. A criteria that brings such a
//! monitor back counts what is missing as 0, and is met then. One that opens incidents or alerts
//! is not, whatever it makes of missing data: there is no series to open them for.
//!
//! A window without a series looks the same when the agent that sends them has stopped, and
//! silence is not recovery. So the resource of an infrastructure monitor has to have sent its
//! heartbeat in the same window.
//!
//! A monitor grouped by host, cluster or database knows who should have reported. When all of
//! them are silent - the only host of a project is down - each is judged as one that is silent
//! beside others is, and one record tells of all (`OwnRecords::AllAreSilent`). Node finds no
//! series to alert on then, and tells nobody.

use super::grouped::{judge_each_series, name_rows, GroupedCheck};
use super::silent::hold_silent_series;
use super::*;
use crate::criteria::types::is_infrastructure_monitor_type;
use crate::retry_hints::opens_records;

/// What a check without any series says of its resource: whether its heartbeat arrived in the
/// window (`MetricMonitorResponse.resourceStillReporting`).
pub(crate) const RESOURCE_STILL_REPORTS: &str = "resourceStillReporting";

/// The series, all without data, of the hosts, clusters and so on that should have reported when
/// none of them did.
pub(crate) const SILENT_SERIES: &str = "silentSeries";

const COUNTED_AS_ZERO: &str =
    "No series has data in this window, so each missing series counts as 0.";
const RESOURCE_IS_SILENT: &str = "Criteria was not met: no series has data in this window, and nothing shows the resource still reports, so a missing series does not count as 0. Silence is not recovery.";
/// What the monitor's log says of a criteria no series met, when it names none.
pub(super) const NO_SERIES_MET_IT: &str = "Criteria was not met: no single series satisfied it. This monitor raises one alert per series, so a criteria that only holds across different series combined does not fire.";

/// Whether a criteria opens nothing, and counts a missing series as 0.
pub(crate) fn counts_missing_series_as_zero(criteria: &Map<String, Value>) -> bool {
    let counts_as_zero = |filter: &Value| {
        let policy = filter.pointer("/metricMonitorOptions/onNoDataPolicy");
        filter.get("checkOn").and_then(Value::as_str) == Some(extra_check_on::METRIC_VALUE)
            && policy.and_then(Value::as_str) == Some("Treat As Zero")
    };
    let filters = criteria.get("filters").and_then(Value::as_array);
    !opens_records(criteria) && filters.is_some_and(|filters| filters.iter().any(counts_as_zero))
}

/// Whether the check read nothing: not one data point of any query.
fn has_no_data(response: &Value) -> bool {
    let results = response.get("metricResult").and_then(Value::as_array);
    results.is_some_and(|results| {
        results.iter().all(|result| {
            let points = result.get("data").and_then(Value::as_array);
            points.is_none_or(Vec::is_empty)
        })
    })
}

/// Judges the criteria of a grouped monitor on a check without a series: on each one that is known
/// to be silent, and one that counts what is missing as 0, or all of them when none is known, on
/// the check as a whole.
pub(super) async fn judge_step_without_series(
    input: &PerSeriesStepInput<'_>,
    out: &mut PerSeriesStepOut<'_>,
) -> Result<(), NotJudged> {
    let is_empty = has_no_data(input.response);
    let is_silence_a_recovery = !is_infrastructure_monitor_type(input.ctx.monitor.monitor_type)
        || input.response.get(RESOURCE_STILL_REPORTS) == Some(&Value::Bool(true));
    let context = request_context(input.ctx.monitor, input.step, input.response);
    let silent = input.response.get(SILENT_SERIES).and_then(Value::as_array);
    let silent = silent.map_or(&[][..], Vec::as_slice);
    let mut criteria = criteria_of_step(input);
    let (of_the_check, of_the_silent): (Vec<_>, Vec<_>) = criteria
        .iter_mut()
        .filter(|judged| judged.is_active)
        .partition(|judged| silent.is_empty() || counts_missing_series_as_zero(judged.criteria));
    for judged in of_the_check {
        let mut on_check = judge_criteria_async(
            input.ctx,
            &AsyncCriteriaEvalInput {
                step_id: input.step_id,
                step_scope: input.step_scope,
                check: input.check,
                response: input.response,
                criteria: judged.criteria,
                criteria_already_in_effect: false,
            },
        )
        .await?;
        if let Some(finding) = on_check.finding.take() {
            let counts_as_zero = is_empty && counts_missing_series_as_zero(judged.criteria);
            if counts_as_zero && is_silence_a_recovery {
                let message = &mut on_check.result.message;
                *message = format!("{message} {COUNTED_AS_ZERO}");
                let root_cause =
                    render_root_cause(judged.criteria, &finding, context.as_ref(), None);
                let root_cause = format!("{root_cause}\n**Series**: {COUNTED_AS_ZERO}\n");
                judged.root_cause = Some(root_cause);
            } else {
                on_check.result.met = false;
                on_check.result.message = if counts_as_zero {
                    RESOURCE_IS_SILENT.to_string()
                } else {
                    NO_SERIES_MET_IT.to_string()
                };
            }
        }
        let whole = &PartName::Whole;
        judged
            .explain(input, input.response, whole, &mut on_check)
            .await;
        judged.add(on_check, None);
    }
    let rows = judge_each_series(input, GroupedCheck::Metric, silent, of_the_silent).await?;
    hold_silent_series(input, &mut criteria).await?;
    // The silent ones are known by name, and were not read.
    let judged_on = |_: &Map<String, Value>| Some(Vec::new());
    write_down_series(
        input,
        out,
        criteria,
        Some(rows),
        &judged_on,
        LeftOut::default(),
    );
    name_rows(out.summary, silent);
    Ok(())
}
