//! What the alert and the incident of one series open with: what was found for it, and nothing of
//! the criteria or of the rest of the check, which the status of the monitor says
//! (`MonitorCriteriaEvaluator.collectPerSeriesMatches`).

use super::*;
use crate::criteria::words::lengths::length_of;
use crate::criteria_types::{extra_filter_type, is_forecast_filter_type, lag_of_series};

/// Why a series met `criteria`, when it did. `response` is the check as the series sees it, and
/// `item` what the check lists of it.
pub(super) fn reason_of_series(
    monitor_type: &str,
    (response, item): (&Value, &Value),
    criteria: &Map<String, Value>,
    judged: &JudgedCriteria,
) -> Option<String> {
    let finding = judged.finding.as_ref()?;
    if judged.is_held {
        return Some(finding.clone());
    }
    let name = name_of_series(monitor_type, response).unwrap_or_default();
    let filters = filters_of(criteria).zip(&judged.result.filters);
    let met = filters.filter(|(_, told)| told.met);
    if is_metric_backed_monitor_type(monitor_type) {
        let lines: Vec<String> = met
            .map(|(filter, told)| line_of_metric(&name, response, filter, &told.message))
            .collect();
        return Some(lines.join("\n"));
    }
    let is_quiet = item.get("isQuiet") == Some(&Value::Bool(true));
    let quiet = if is_quiet {
        ", which sent no span in the window"
    } else {
        ""
    };
    let of_group: Vec<String> = met
        .map(|(_, told)| format!("For {name}{quiet}: {}", told.message))
        .collect();
    let of_group: Vec<&str> = of_group.iter().map(String::as_str).collect();
    told_by_filters(text_of(criteria, "filterCondition"), &of_group)
}

/// One condition on a metric that a series meets. One on whether there is data, or on where the
/// metric is headed, says which series that is, as a metric's name alone says little then.
fn line_of_metric(
    name: &str,
    response: &Value,
    filter: &Map<String, Value>,
    found: &str,
) -> String {
    let filter_type = text_of(filter, "filterType");
    let names_series = is_forecast_filter_type(filter_type)
        || matches!(
            filter_type,
            extra_filter_type::IS_EMPTY | extra_filter_type::IS_NOT_EMPTY
        );
    let mut said = if names_series && !name.is_empty() {
        format!("{name} - {found}")
    } else {
        found.to_string()
    };
    if let Some(lag) = lag_of_series(response, filter) {
        let lag = length_of(lag);
        said.push_str(&format!(" Its data arrives about {lag} late."));
    }
    let line = FeedMarkdown::template(&["- ", ""], &[MarkdownArg::Text(&said)]);
    line.into_string()
}

#[cfg(test)]
mod tests;
