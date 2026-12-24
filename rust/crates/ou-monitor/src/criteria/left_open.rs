//! What a check leaves open without judging it.
//!
//! The first criteria that is met decides, and what those after it opened is over then. Not so
//! when the check says nothing of what they ask for: it did not read that, or it was made because
//! no request came, and they ask what the requests say.

use super::types::why_not_read;
use super::{check_on, stored_id, text_of, AsyncJudgeContext, StepVerdict};
use crate::active_hours::is_criteria_active;
use crate::evaluator::criteria_has_silence_filter;
use crate::incoming_request::INCOMING_REQUEST;
use crate::retry_hints::conditions_of;
use serde_json::{Map, Value};

/// Counts the criteria after the one that was met as undecided when the check says nothing of
/// what they ask for.
pub(super) fn leave_open_what_was_not_read(
    ctx: &AsyncJudgeContext<'_>,
    response: &Value,
    criteria: &[&Map<String, Value>],
    verdict: &mut StepVerdict,
) {
    let Some(met) = verdict.first_met.as_ref() else {
        return;
    };
    let monitor_type = ctx.monitor.monitor_type;
    let no_request_came = monitor_type == INCOMING_REQUEST
        && response.get("onlyCheckForIncomingRequestReceivedAt") == Some(&Value::Bool(true))
        && criteria_has_silence_filter(&met.criteria);
    let is_unread = |condition: &Map<String, Value>| {
        (no_request_came && text_of(condition, "checkOn") != check_on::INCOMING_REQUEST)
            || why_not_read(monitor_type, response, condition).is_some()
    };
    let id_of = |criteria: &Map<String, Value>| stored_id(criteria.get("id")).unwrap_or_default();
    let left: Vec<String> = criteria
        .iter()
        .skip_while(|one| id_of(one) != met.criteria_id)
        .skip(1)
        .filter(|one| one.get("isEnabled") != Some(&Value::Bool(false)))
        .filter(|one| is_criteria_active(one, ctx.monitor.now))
        .filter(|one| conditions_of(one).any(is_unread))
        .map(|one| id_of(one))
        .filter(|id| !verdict.undecided_criteria_ids.contains(id))
        .collect();
    verdict.undecided_criteria_ids.extend(left);
}
