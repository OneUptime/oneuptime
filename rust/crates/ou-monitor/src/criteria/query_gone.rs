//! What a check says of a condition that names a query or formula its monitor does not have. It
//! is judged by the first query, as the monitor's form showed it for as long as such a condition
//! could be saved (#20119).

use super::async_eval::why_left_out;
use super::types::unknown_query_of;
use super::{is_metric_backed_monitor_type, stored_id, AsyncJudgeContext};
use crate::evaluation_summary::{MonitorEvaluationEvent, MonitorEvaluationEventType};
use crate::retry_hints::conditions_of;
use ou_monitor_text::evaluation_sentence::EvaluationSentence;
use serde_json::{Map, Value};

// The Dashboard words both in the reader's language (`MetricConditionNames.ts`).
const TITLE: &str = "A condition names a query that is gone";
const TEXT: &str = "Criteria \"{{criteria}}\" compares \"{{name}}\", but the monitor has no query \
                    or formula of that name. It is judged by \"{{judgedBy}}\" instead. Edit the \
                    criteria and choose what it compares.";

/// Says it of the criteria that `check` is judged by, once for each name.
pub(super) fn events(
    ctx: &AsyncJudgeContext<'_>,
    check: &Value,
    criteria: &[&Map<String, Value>],
) -> Vec<MonitorEvaluationEvent> {
    let mut said = Vec::new();
    if !is_metric_backed_monitor_type(ctx.monitor.monitor_type) {
        return said;
    }
    let now = ctx.monitor.now;
    let judged = criteria
        .iter()
        .filter(|one| why_left_out(one, now).is_none());
    for criteria in judged {
        let name = criteria.get("name").and_then(Value::as_str);
        let mut named: Vec<String> = Vec::new();
        for query in conditions_of(criteria).filter_map(|one| unknown_query_of(check, one)) {
            if named
                .iter()
                .any(|said| said.eq_ignore_ascii_case(&query.name))
            {
                continue;
            }
            let text = EvaluationSentence::new(TEXT)
                .with("criteria", name.unwrap_or_default().trim().to_string())
                .with("name", query.name.clone())
                .with("judgedBy", query.judged_by);
            let kind = MonitorEvaluationEventType::QueryGone;
            let mut event =
                MonitorEvaluationEvent::new(kind, EvaluationSentence::new(TITLE), text, now);
            event.related_criteria_id = stored_id(criteria.get("id"));
            said.push(event);
            named.push(query.name);
        }
    }
    said
}

#[cfg(test)]
mod tests;
