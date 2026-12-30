//! Inline retry-hints and HEAD-request derivation from a monitor step's criteria
//! (`MonitorStepRetryHints`, `MonitorUtil.getRetryHints`, `MonitorUtil.isHeadRequest`).
//!
//! Scheduled checks from `/monitor/list` carry precomputed `useHeadRequest`,
//! `healthyErrorStatusCodes`, and `retrySlowResponses` hints from `ou-monitor`.
//! Test Monitor runs and older payloads carry inline `monitorCriteria` instead; this
//! module derives identical hints directly on the probe.

use crate::monitors::website_api::StatusCodeRange;
use serde_json::{Map, Value};

const LOWEST_SUCCESS_STATUS_CODE: u16 = 200;
const LOWEST_ERROR_STATUS_CODE: u16 = 400;
const HIGHEST_ERROR_STATUS_CODE: u16 = 599;

/// Derived retry & method hints computed from a step's inline `monitorCriteria`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct StepRetryHints {
    /// Error status codes (`400..=599`) that leave the monitor in its default status.
    pub(crate) healthy_error_status_codes: Vec<StatusCodeRange>,
    /// Whether any `200..=399` status code leaves the monitor healthy.
    pub(crate) success_can_be_healthy: bool,
    /// Whether the criteria inspect `Response Time (in ms)` or run a `JavaScript Expression`.
    pub(crate) reads_response_time: bool,
}

impl StepRetryHints {
    /// True when the step is only healthy on an error status (`MonitorStepRetryHints.expectsErrorStatus`).
    pub(crate) fn expects_error_status(&self) -> bool {
        !self.healthy_error_status_codes.is_empty() && !self.success_can_be_healthy
    }
}

/// Resolved retry hints for a Website or API step (`MonitorUtil.getRetryHints`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ResolvedRetryHints {
    pub(crate) healthy_error_status_codes: Option<Vec<StatusCodeRange>>,
    pub(crate) retry_slow_responses: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Judgement {
    Met,
    NotMet,
    NotKnown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CriteriaMatch {
    Never,
    Always,
    Maybe,
}

/// Returns the raw `monitorCriteriaInstanceArray` slice if present and non-empty.
pub(crate) fn criteria_array(step: &Value) -> Option<&[Value]> {
    step.pointer("/monitorCriteria/value/monitorCriteriaInstanceArray")
        .or_else(|| step.pointer("/monitorCriteria/monitorCriteriaInstanceArray"))
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .map(Vec::as_slice)
}

/// Resolves retry hints for a Website/API step (`MonitorUtil.getRetryHints`):
/// prefers server-precomputed `healthyErrorStatusCodes` / `retrySlowResponses`, falling back
/// to deriving them from inline `monitorCriteria` when present (Test Monitor runs).
pub(crate) fn resolve_step_retry_hints(
    step: &Value,
    default_monitor_status_id: Option<&str>,
) -> ResolvedRetryHints {
    let precomputed_codes =
        super::parse_healthy_error_status_codes(step.get("healthyErrorStatusCodes"));
    let precomputed_slow = step.get("retrySlowResponses").and_then(Value::as_bool);

    let has_criteria = criteria_array(step).is_some();
    let computed = (has_criteria && (precomputed_codes.is_none() || precomputed_slow.is_none()))
        .then(|| retry_hints_of(step, default_monitor_status_id));

    let healthy_error_status_codes = match precomputed_codes {
        Some(ranges) => Some(ranges),
        None => computed
            .as_ref()
            .map(|h| h.healthy_error_status_codes.clone()),
    };
    let retry_slow_responses = match precomputed_slow {
        Some(flag) => Some(flag),
        None => computed.as_ref().map(|h| h.reads_response_time),
    };

    ResolvedRetryHints {
        healthy_error_status_codes,
        retry_slow_responses,
    }
}

/// Computes `StepRetryHints` from a step's inline `monitorCriteria` (`MonitorStepRetryHints.of`).
pub(crate) fn retry_hints_of(
    step: &Value,
    default_monitor_status_id: Option<&str>,
) -> StepRetryHints {
    let criteria = judged_criteria(step);
    let mut hints = StepRetryHints {
        reads_response_time: reads_response_time(&criteria),
        ..StepRetryHints::default()
    };

    let Some(default_status_id) = default_monitor_status_id.filter(|s| !s.is_empty()) else {
        return hints;
    };
    if criteria.iter().any(|inst| has_recovery_condition(inst)) {
        return hints;
    }

    hints.success_can_be_healthy = (LOWEST_SUCCESS_STATUS_CODE..LOWEST_ERROR_STATUS_CODE)
        .any(|code| is_healthy(&criteria, default_status_id, code));

    let healthy: Vec<u16> = (LOWEST_ERROR_STATUS_CODE..=HIGHEST_ERROR_STATUS_CODE)
        .filter(|code| is_healthy(&criteria, default_status_id, *code))
        .collect();
    hints.healthy_error_status_codes = ranges_from_codes(&healthy);
    hints
}

fn ranges_from_codes(codes: &[u16]) -> Vec<StatusCodeRange> {
    let mut sorted = codes.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut ranges: Vec<StatusCodeRange> = Vec::new();
    for code in sorted {
        match ranges.last_mut() {
            Some(last) if code == last.max.saturating_add(1) => last.max = code,
            _ => ranges.push(StatusCodeRange {
                min: code,
                max: code,
            }),
        }
    }
    ranges
}

fn judged_criteria(step: &Value) -> Vec<&Map<String, Value>> {
    criteria_array(step)
        .unwrap_or(&[])
        .iter()
        .filter_map(|instance| instance.get("value").unwrap_or(instance).as_object())
        .filter(|instance| instance.get("isEnabled") != Some(&Value::Bool(false)))
        .collect()
}

fn array_items(value: Option<&Value>) -> &[Value] {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn js_truthy_value(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0 && !v.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

fn has_recovery_condition(instance: &Map<String, Value>) -> bool {
    !array_items(instance.get("recoveryFilters")).is_empty()
}

fn opens_records(instance: &Map<String, Value>) -> bool {
    (js_truthy_value(instance.get("createIncidents"))
        && !array_items(instance.get("incidents")).is_empty())
        || (js_truthy_value(instance.get("createAlerts"))
            && !array_items(instance.get("alerts")).is_empty())
}

fn changes_monitor_status(instance: &Map<String, Value>) -> bool {
    js_truthy_value(instance.get("changeMonitorStatus"))
        && js_truthy_value(instance.get("monitorStatusId"))
}

fn has_active_hours(instance: &Map<String, Value>) -> bool {
    js_truthy_value(instance.get("activeHours"))
}

fn reads_response_time(criteria: &[&Map<String, Value>]) -> bool {
    criteria.iter().any(|instance| {
        array_items(instance.get("filters"))
            .iter()
            .chain(array_items(instance.get("recoveryFilters")))
            .any(|filter| {
                matches!(
                    filter.get("checkOn").and_then(Value::as_str),
                    Some("Response Time (in ms)" | "JavaScript Expression")
                )
            })
    })
}

fn parse_js_int(raw: &str) -> Option<i64> {
    let trimmed = raw.trim_start();
    let (sign, rest) = if let Some(r) = trimmed.strip_prefix('-') {
        (-1i64, r)
    } else if let Some(r) = trimmed.strip_prefix('+') {
        (1i64, r)
    } else {
        (1i64, trimmed)
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<i64>().ok().map(|n| n.saturating_mul(sign))
}

fn judge_boolean(filter_type: Option<&str>, value: bool) -> Judgement {
    match (filter_type, value) {
        (Some("True"), true) | (Some("False"), false) => Judgement::Met,
        (Some("True"), false) | (Some("False"), true) => Judgement::NotMet,
        _ => Judgement::NotKnown,
    }
}

fn judge_filter(filter: &Value, status_code: u16) -> Judgement {
    if filter.is_null() || js_truthy_value(filter.get("evaluateOverTime")) {
        return Judgement::NotKnown;
    }
    let filter_type = filter.get("filterType").and_then(Value::as_str);
    match filter.get("checkOn").and_then(Value::as_str) {
        Some("Is Online") => return judge_boolean(filter_type, true),
        Some("Is Request Timeout") => return judge_boolean(filter_type, false),
        Some("Response Status Code") => {}
        _ => return Judgement::NotKnown,
    }

    let threshold = match filter.get("value") {
        Some(Value::String(text)) => parse_js_int(text).map(|n| n as f64),
        Some(value @ Value::Number(_)) => value.as_f64(),
        _ => None,
    };
    let Some(threshold) = threshold else {
        return Judgement::NotKnown;
    };
    let code = f64::from(status_code);

    let is_met = match filter_type {
        Some("Equal To") => code == threshold,
        Some("Not Equal To") => code != threshold,
        Some("Greater Than") => code > threshold,
        Some("Less Than") => code < threshold,
        Some("Greater Than Or Equal To") => code >= threshold,
        Some("Less Than Or Equal To") => code <= threshold,
        _ => return Judgement::NotKnown,
    };
    if is_met {
        Judgement::Met
    } else {
        Judgement::NotMet
    }
}

fn match_of(instance: &Map<String, Value>, status_code: u16) -> CriteriaMatch {
    let filters = array_items(instance.get("filters"));
    if filters.is_empty() {
        return CriteriaMatch::Never;
    }
    let judgements: Vec<Judgement> = filters
        .iter()
        .map(|filter| judge_filter(filter, status_code))
        .collect();
    let some_are = |j: Judgement| judgements.contains(&j);

    let condition = instance
        .get("filterCondition")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty())
        .unwrap_or("All");
    let matched = match condition {
        "All" if some_are(Judgement::NotMet) => CriteriaMatch::Never,
        "All" if some_are(Judgement::NotKnown) => CriteriaMatch::Maybe,
        "All" => CriteriaMatch::Always,
        "Any" if some_are(Judgement::Met) => CriteriaMatch::Always,
        "Any" if some_are(Judgement::NotKnown) => CriteriaMatch::Maybe,
        "Any" => CriteriaMatch::Never,
        _ => CriteriaMatch::Maybe,
    };

    if matched == CriteriaMatch::Always && has_active_hours(instance) {
        return CriteriaMatch::Maybe;
    }
    matched
}

fn is_healthy(criteria: &[&Map<String, Value>], default_status_id: &str, status_code: u16) -> bool {
    for instance in criteria {
        let matched = match_of(instance, status_code);
        if matched == CriteriaMatch::Never {
            continue;
        }
        if opens_records(instance) {
            return false;
        }
        if changes_monitor_status(instance) {
            if super::extract_id(instance.get("monitorStatusId")).as_deref()
                != Some(default_status_id)
            {
                return false;
            }
            if matched == CriteriaMatch::Always {
                return true;
            }
        }
    }
    true
}
