//! What each series of a query is to its monitor, for an answer of more series than one check
//! carries: every one of them is judged, and the check carries those that matter first.

use super::grouped::{grouped_check, identity_of, judge_each_series};
use super::*;
use crate::retry_hints::judged_criteria;

/// What a series is to its monitor, the most urgent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SeriesStanding {
    /// It meets a criteria that does more than to bring the monitor back.
    Failing,
    /// It meets none, and may be what the monitor keeps its status for.
    Between,
    /// All it meets brings the monitor back.
    Healthy,
}

/// The standing of each series of a grouped check, in the check's order. Nothing is kept of it,
/// and nothing comes of it.
pub(crate) async fn standing_of_each_series(
    ctx: &AsyncJudgeContext<'_>,
    step: &Map<String, Value>,
    response: &Value,
) -> Result<Vec<SeriesStanding>, NotJudged> {
    let kind = grouped_check(ctx.monitor.monitor_type, response)
        .ok_or_else(|| NotJudged("The check lists no series.".to_string()))?;
    let step_id = stored_id(step.get("id")).unwrap_or_else(|| "default".to_string());
    let step_scope = MonitorStepSeriesScope::for_step(&step_id, ctx.monitor_steps);
    let check = StepCheck::read_back(ctx, response);
    let instances = judged_criteria(step);
    let input = PerSeriesStepInput {
        ctx,
        step,
        step_id: &step_id,
        step_scope: &step_scope,
        check: &check,
        instances: &instances,
        response,
    };
    let series = response.get(kind.list()).and_then(Value::as_array);
    let series = series.map_or(&[][..], Vec::as_slice);
    let mut criteria = criteria_of_step(&input);
    let judged = criteria.iter_mut().filter(|criteria| criteria.is_active);
    judge_each_series(&input, kind, series, judged.collect()).await?;

    let default_status = default_status(&input);
    let mut standing: HashMap<String, SeriesStanding> = HashMap::new();
    for judged in criteria {
        let by_this = match role_of(judged.criteria, default_status.as_deref()) {
            CriteriaRole::Recovery => SeriesStanding::Healthy,
            CriteriaRole::Problem | CriteriaRole::Other => SeriesStanding::Failing,
        };
        for hit in judged.hits {
            let known = standing.entry(hit.fingerprint).or_insert(by_this);
            *known = by_this.min(*known);
        }
    }
    let standing_of = |one: &Value| {
        let (fingerprint, _) = identity_of(one);
        let known = standing.get(&fingerprint).copied();
        known.unwrap_or(SeriesStanding::Between)
    };
    Ok(series.iter().map(standing_of).collect())
}
