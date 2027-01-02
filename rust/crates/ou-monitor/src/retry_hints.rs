//! What a step's criteria tell a probe about retrying (`MonitorStepRetryHints`,
//! `StatusCodeRanges`): which error status codes leave the monitor healthy, and
//! whether the criteria read the response time.

use crate::json::{id_of, integer, items, parse_int, truthy};
use serde_json::{Map, Value};

/// An inclusive range of HTTP status codes (`StatusCodeRange`).
pub type StatusCodeRange = [i64; 2];

const LOWEST_SUCCESS_STATUS_CODE: i64 = 200;
const LOWEST_ERROR_STATUS_CODE: i64 = 400;
/// The success status codes that criteria are judged by, and the error ones after them.
const SUCCESS_STATUS_CODES: usize = 200;
const STATUS_CODES: usize = SUCCESS_STATUS_CODES + 200;

/// Criteria `checkOn` values these hints read (`CheckOn`).
pub mod check_on {
    /// `CheckOn.IsOnline`.
    pub const IS_ONLINE: &str = "Is Online";
    /// `CheckOn.IsRequestTimeout`.
    pub const IS_REQUEST_TIMEOUT: &str = "Is Request Timeout";
    /// `CheckOn.ResponseStatusCode`.
    pub const RESPONSE_STATUS_CODE: &str = "Response Status Code";
    /// `CheckOn.ResponseTime`.
    pub const RESPONSE_TIME: &str = "Response Time (in ms)";
    /// `CheckOn.ResponseBody`.
    pub const RESPONSE_BODY: &str = "Response Body";
    /// `CheckOn.JavaScriptExpression`.
    pub const JAVASCRIPT_EXPRESSION: &str = "JavaScript Expression";
    /// `CheckOn.DnssecIsValid`.
    pub const DNSSEC_IS_VALID: &str = "DNSSEC Is Valid";
}

/// `codes` as the fewest sorted ranges (`StatusCodeRanges.fromCodes`).
pub fn ranges_from_codes(codes: &[i64]) -> Vec<StatusCodeRange> {
    let mut sorted = codes.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut ranges: Vec<StatusCodeRange> = Vec::new();
    for code in sorted {
        match ranges.last_mut() {
            Some(last) if code == last[1] + 1 => last[1] = code,
            _ => ranges.push([code, code]),
        }
    }
    ranges
}

/// Ranges as a step carries them, or `None` when `value` is not a list of
/// `[low, high]` whole-number pairs (`StatusCodeRanges.read`).
pub fn read_ranges(value: Option<&Value>) -> Option<Vec<StatusCodeRange>> {
    let list = value?.as_array()?;
    list.iter()
        .map(|range| {
            let pair = range.as_array().filter(|pair| pair.len() == 2)?;
            let low = integer(&pair[0])?;
            let high = integer(&pair[1])?;
            (low <= high).then_some([low, high])
        })
        .collect()
}

/// What a step's criteria tell its probe (`StepRetryHints`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StepRetryHints {
    /// Error status codes that leave the monitor in its default status.
    pub healthy_error_status_codes: Vec<StatusCodeRange>,
    /// Whether some success status code leaves it healthy.
    pub success_can_be_healthy: bool,
    /// Whether the criteria read the response time (or run a JavaScript expression).
    pub reads_response_time: bool,
}

impl StepRetryHints {
    /// Whether the step is only healthy on an error status (`expectsErrorStatus`).
    pub fn expects_error_status(&self) -> bool {
        !self.healthy_error_status_codes.is_empty() && !self.success_can_be_healthy
    }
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

/// The criteria instances of a step's data that are judged: those with data
/// and not switched off (`getJudgedCriteria`).
pub fn judged_criteria(step: &Map<String, Value>) -> Vec<&Map<String, Value>> {
    let criteria = step
        .get("monitorCriteria")
        .and_then(|criteria| criteria.get("value"))
        .and_then(|value| value.get("monitorCriteriaInstanceArray"));
    items(criteria)
        .iter()
        .filter_map(|instance| instance.get("value").and_then(Value::as_object))
        .filter(|instance| instance.get("isEnabled") != Some(&Value::Bool(false)))
        .collect()
}

/// The conditions of a criteria, the ones that say when it has recovered included.
pub(crate) fn conditions_of(
    criteria: &Map<String, Value>,
) -> impl Iterator<Item = &Map<String, Value>> {
    [criteria.get("filters"), criteria.get("recoveryFilters")]
        .into_iter()
        .flat_map(items)
        .filter_map(Value::as_object)
}

/// The conditions of every criteria that is judged.
pub(crate) fn judged_conditions(step: &Map<String, Value>) -> Vec<&Map<String, Value>> {
    judged_criteria(step)
        .into_iter()
        .flat_map(conditions_of)
        .collect()
}

/// Whether the criteria has a recovery condition (`hasRecoveryCondition`).
pub fn has_recovery_condition(instance: &Map<String, Value>) -> bool {
    !items(instance.get("recoveryFilters")).is_empty()
}

/// Whether meeting the criteria opens incidents or alerts (`opensRecords`).
pub fn opens_records(instance: &Map<String, Value>) -> bool {
    (truthy(instance.get("createIncidents")) && !items(instance.get("incidents")).is_empty())
        || (truthy(instance.get("createAlerts")) && !items(instance.get("alerts")).is_empty())
}

/// Whether meeting the criteria changes the monitor's status (`changesMonitorStatus`).
pub fn changes_monitor_status(instance: &Map<String, Value>) -> bool {
    truthy(instance.get("changeMonitorStatus")) && truthy(instance.get("monitorStatusId"))
}

/// Whether the criteria is only judged in some hours (`hasActiveHours`).
pub fn has_active_hours(instance: &Map<String, Value>) -> bool {
    truthy(instance.get("activeHours"))
}

/// The hints of one step (`MonitorStepRetryHints.of`), for a monitor whose default status is
/// `default_status_id` ([`id_of`]).
pub(crate) fn retry_hints_of(
    step: &Map<String, Value>,
    default_status_id: Option<&str>,
) -> StepRetryHints {
    let criteria = judged_criteria(step);
    let mut hints = StepRetryHints {
        reads_response_time: reads_response_time(&criteria),
        ..StepRetryHints::default()
    };

    let Some(default_status_id) = default_status_id else {
        return hints;
    };
    if criteria
        .iter()
        .any(|instance| has_recovery_condition(instance))
    {
        return hints;
    }

    let healthy = healthy_status_codes(&criteria, default_status_id);
    let (successes, errors) = healthy.split_at(SUCCESS_STATUS_CODES);
    hints.success_can_be_healthy = successes.contains(&true);
    let errors: Vec<i64> = (LOWEST_ERROR_STATUS_CODE..)
        .zip(errors)
        .filter_map(|(code, is_healthy)| is_healthy.then_some(code))
        .collect();
    hints.healthy_error_status_codes = ranges_from_codes(&errors);
    hints
}

fn reads_response_time(criteria: &[&Map<String, Value>]) -> bool {
    criteria.iter().any(|instance| {
        items(instance.get("filters"))
            .iter()
            .chain(items(instance.get("recoveryFilters")))
            .any(|filter| {
                matches!(
                    filter.get("checkOn").and_then(Value::as_str),
                    Some(check_on::RESPONSE_TIME | check_on::JAVASCRIPT_EXPRESSION)
                )
            })
    })
}

/// How a filter judges a status code. What it says is read once for all of them: it may be long.
#[derive(Debug, Clone, Copy)]
enum StatusFilter {
    /// Every one alike.
    Every(Judgement),
    /// By comparing it with a number.
    Compared(fn(&f64, &f64) -> bool, f64),
}

impl StatusFilter {
    fn of(filter: &Value) -> Self {
        if filter.is_null() || truthy(filter.get("evaluateOverTime")) {
            return Self::Every(Judgement::NotKnown);
        }
        let filter_type = filter.get("filterType").and_then(Value::as_str);
        match filter.get("checkOn").and_then(Value::as_str) {
            Some(check_on::IS_ONLINE) => return Self::Every(judge_boolean(filter_type, true)),
            Some(check_on::IS_REQUEST_TIMEOUT) => {
                return Self::Every(judge_boolean(filter_type, false))
            }
            Some(check_on::RESPONSE_STATUS_CODE) => {}
            _ => return Self::Every(Judgement::NotKnown),
        }

        let is_met: fn(&f64, &f64) -> bool = match filter_type {
            Some("Equal To") => f64::eq,
            Some("Not Equal To") => f64::ne,
            Some("Greater Than") => f64::gt,
            Some("Less Than") => f64::lt,
            Some("Greater Than Or Equal To") => f64::ge,
            Some("Less Than Or Equal To") => f64::le,
            _ => return Self::Every(Judgement::NotKnown),
        };
        // A number compares as itself; text as `parseInt` reads it.
        let threshold = match filter.get("value") {
            Some(Value::String(text)) => parse_int(text).map(|n| n as f64),
            Some(value @ Value::Number(_)) => value.as_f64(),
            _ => None,
        };
        threshold.map_or(Self::Every(Judgement::NotKnown), |threshold| {
            Self::Compared(is_met, threshold)
        })
    }

    fn judge(self, status_code: f64) -> Judgement {
        match self {
            Self::Every(judgement) => judgement,
            Self::Compared(is_met, threshold) if is_met(&status_code, &threshold) => Judgement::Met,
            Self::Compared(..) => Judgement::NotMet,
        }
    }
}

fn judge_boolean(filter_type: Option<&str>, value: bool) -> Judgement {
    match (filter_type, value) {
        (Some("True"), true) | (Some("False"), false) => Judgement::Met,
        (Some("True"), false) | (Some("False"), true) => Judgement::NotMet,
        _ => Judgement::NotKnown,
    }
}

/// Whether each status code meets a criteria, the lowest first.
fn matches_of(instance: &Map<String, Value>) -> [CriteriaMatch; STATUS_CODES] {
    let filters = items(instance.get("filters"));
    if filters.is_empty() {
        return [CriteriaMatch::Never; STATUS_CODES];
    }
    let mut not_known = false;
    let mut met = [false; STATUS_CODES];
    let mut not_met = [false; STATUS_CODES];
    for filter in filters.iter().map(StatusFilter::of) {
        if matches!(filter, StatusFilter::Every(Judgement::NotKnown)) {
            not_known = true;
            continue;
        }
        let mut status_code = LOWEST_SUCCESS_STATUS_CODE as f64;
        for (met, not_met) in met.iter_mut().zip(&mut not_met) {
            match filter.judge(status_code) {
                Judgement::Met => *met = true,
                Judgement::NotMet => *not_met = true,
                Judgement::NotKnown => not_known = true,
            }
            status_code += 1.0;
        }
    }

    let condition = instance
        .get("filterCondition")
        .and_then(Value::as_str)
        .filter(|condition| !condition.is_empty())
        .unwrap_or("All");
    let always = if has_active_hours(instance) {
        CriteriaMatch::Maybe
    } else {
        CriteriaMatch::Always
    };
    std::array::from_fn(|at| match condition {
        "All" if not_met[at] => CriteriaMatch::Never,
        "All" if not_known => CriteriaMatch::Maybe,
        "All" => always,
        "Any" if met[at] => always,
        "Any" if not_known => CriteriaMatch::Maybe,
        "Any" => CriteriaMatch::Never,
        _ => CriteriaMatch::Maybe,
    })
}

/// Whether each status code leaves the monitor healthy, the lowest first: whether the first
/// criteria that decides it does (`isHealthy`).
fn healthy_status_codes(
    criteria: &[&Map<String, Value>],
    default_status_id: &str,
) -> [bool; STATUS_CODES] {
    let mut healthy: [Option<bool>; STATUS_CODES] = [None; STATUS_CODES];
    for instance in criteria {
        let opens_records = opens_records(instance);
        if !opens_records && !changes_monitor_status(instance) {
            continue;
        }
        let is_to_default = !opens_records
            && id_of(instance.get("monitorStatusId")).as_deref() == Some(default_status_id);
        for (healthy, matched) in healthy.iter_mut().zip(matches_of(instance)) {
            if healthy.is_some() || matched == CriteriaMatch::Never {
                continue;
            }
            if !is_to_default {
                *healthy = Some(false);
            } else if matched == CriteriaMatch::Always {
                *healthy = Some(true);
            }
        }
    }
    healthy.map(|healthy| healthy.unwrap_or(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::criteria::types::monitor_type;
    use crate::criteria::{filter_type, judge_request_filter, NotJudged};
    use serde_json::json;

    fn step(instances: Value) -> Map<String, Value> {
        let value = json!({
            "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": {"monitorCriteriaInstanceArray": instances}
            }
        });
        value.as_object().cloned().unwrap_or_default()
    }

    fn instance(value: Value) -> Value {
        json!({"_type": "MonitorCriteriaInstance", "value": value})
    }

    fn judge_filter(filter: &Value, code: i32) -> Judgement {
        StatusFilter::of(filter).judge(f64::from(code))
    }

    fn match_of(criteria: &Map<String, Value>, code: usize) -> CriteriaMatch {
        matches_of(criteria)[code - 200]
    }

    #[test]
    fn makes_and_reads_ranges() {
        assert_eq!(
            ranges_from_codes(&[404, 400, 401, 402, 500, 404]),
            vec![[400, 402], [404, 404], [500, 500]]
        );
        assert_eq!(
            read_ranges(Some(&json!([[400, 402], [404.0, 404]]))),
            Some(vec![[400, 402], [404, 404]])
        );
        assert_eq!(read_ranges(Some(&json!([[402, 400]]))), None);
        assert_eq!(read_ranges(Some(&json!([[400]]))), None);
        assert_eq!(read_ranges(Some(&json!([[400, "x"]]))), None);
        assert_eq!(read_ranges(Some(&json!([["x", 400]]))), None);
        assert_eq!(read_ranges(Some(&json!(["x"]))), None);
        assert_eq!(read_ranges(Some(&json!({}))), None);
        assert_eq!(read_ranges(None), None);
    }

    #[test]
    fn hints_nothing_without_a_default_status() {
        let hints = retry_hints_of(&step(json!([])), None);
        assert_eq!(hints, StepRetryHints::default());
        assert!(!hints.expects_error_status());
    }

    #[test]
    fn hints_nothing_when_a_criteria_has_a_recovery_condition() {
        let hints = retry_hints_of(
            &step(json!([instance(json!({
                "filters": [{"checkOn": "Response Status Code", "filterType": "Equal To", "value": 404}],
                "recoveryFilters": [{"checkOn": "Response Time (in ms)", "filterType": "Less Than", "value": 10}],
                "changeMonitorStatus": true, "monitorStatusId": "online"
            }))])),
            Some("online"),
        );
        assert!(hints.reads_response_time);
        assert!(hints.healthy_error_status_codes.is_empty());
    }

    #[test]
    fn finds_the_error_codes_a_step_expects() {
        // Healthy (the default status) on 404 only; every other code opens an incident.
        let hints = retry_hints_of(
            &step(json!([
                instance(json!({
                    "filterCondition": "All",
                    "filters": [{"checkOn": "Response Status Code", "filterType": "Equal To", "value": "404"}],
                    "changeMonitorStatus": true, "monitorStatusId": {"_type": "ObjectID", "value": "ONLINE"}
                })),
                instance(json!({
                    "filterCondition": "Any",
                    "filters": [
                        {"checkOn": "Response Status Code", "filterType": "Not Equal To", "value": 404},
                        {"checkOn": "Is Online", "filterType": "False"}
                    ],
                    "createIncidents": true, "incidents": [{"title": "down"}],
                    "changeMonitorStatus": true, "monitorStatusId": "offline"
                })),
                instance(json!({"isEnabled": false, "filters": []})),
            ])),
            Some("online"),
        );
        assert_eq!(hints.healthy_error_status_codes, vec![[404, 404]]);
        assert!(!hints.success_can_be_healthy);
        assert!(hints.expects_error_status());
        assert!(!hints.reads_response_time);

        // A criteria that neither changes the status nor opens records says
        // nothing about health: the next one decides.
        let hints = retry_hints_of(
            &step(json!([
                instance(json!({
                    "filterCondition": "All",
                    "filters": [{"checkOn": "Response Status Code", "filterType": "Equal To", "value": 404}]
                })),
                instance(json!({
                    "filterCondition": "Any",
                    "filters": [{"checkOn": "Response Status Code", "filterType": "Equal To", "value": 404}],
                    "changeMonitorStatus": true, "monitorStatusId": "online"
                })),
            ])),
            Some("online"),
        );
        // Nothing says any error code is unhealthy, so all of them are healthy.
        assert_eq!(hints.healthy_error_status_codes, vec![[400, 599]]);

        // A criteria that sets another status makes its codes unhealthy, even
        // when it opens nothing.
        let hints = retry_hints_of(
            &step(json!([instance(json!({
                "filters": [{"checkOn": "Response Status Code", "filterType": "Greater Than Or Equal To", "value": 500}],
                "changeMonitorStatus": true, "monitorStatusId": "degraded"
            }))])),
            Some("online"),
        );
        assert_eq!(hints.healthy_error_status_codes, vec![[400, 499]]);
        assert!(hints.success_can_be_healthy);
    }

    #[test]
    fn judges_each_filter_kind() {
        let judge = |filter: Value, code: i32| judge_filter(&filter, code);
        assert_eq!(judge(json!(null), 200), Judgement::NotKnown);
        assert_eq!(
            judge(
                json!({"checkOn": "Response Status Code", "filterType": "Equal To", "value": 200, "evaluateOverTime": true}),
                200
            ),
            Judgement::NotKnown
        );
        assert_eq!(
            judge(json!({"checkOn": "Is Online", "filterType": "True"}), 500),
            Judgement::Met
        );
        assert_eq!(
            judge(json!({"checkOn": "Is Online", "filterType": "False"}), 500),
            Judgement::NotMet
        );
        assert_eq!(
            judge(
                json!({"checkOn": "Is Online", "filterType": "Equal To"}),
                500
            ),
            Judgement::NotKnown
        );
        assert_eq!(
            judge(
                json!({"checkOn": "Is Request Timeout", "filterType": "True"}),
                500
            ),
            Judgement::NotMet
        );
        assert_eq!(
            judge(
                json!({"checkOn": "Is Request Timeout", "filterType": "False"}),
                500
            ),
            Judgement::Met
        );
        assert_eq!(
            judge(
                json!({"checkOn": "Response Body", "filterType": "Contains"}),
                500
            ),
            Judgement::NotKnown
        );
        assert_eq!(
            judge(
                json!({"checkOn": "Response Status Code", "filterType": "Equal To", "value": "abc"}),
                500
            ),
            Judgement::NotKnown
        );
        assert_eq!(
            judge(
                json!({"checkOn": "Response Status Code", "filterType": "Equal To", "value": true}),
                500
            ),
            Judgement::NotKnown
        );
        assert_eq!(
            judge(
                json!({"checkOn": "Response Status Code", "filterType": "Contains", "value": 500}),
                500
            ),
            Judgement::NotKnown
        );
        let status = |filter_type: &str, value: i64, code: i32| {
            judge(
                json!({"checkOn": "Response Status Code", "filterType": filter_type, "value": value}),
                code,
            )
        };
        assert_eq!(status("Not Equal To", 500, 404), Judgement::Met);
        assert_eq!(status("Greater Than", 499, 500), Judgement::Met);
        assert_eq!(status("Less Than", 499, 500), Judgement::NotMet);
        assert_eq!(status("Greater Than Or Equal To", 500, 500), Judgement::Met);
        assert_eq!(status("Less Than Or Equal To", 499, 500), Judgement::NotMet);
    }

    /// Where a condition is said to be met or not by a status alone, the criteria judge an answer
    /// with that status the same way: no status that opens an incident is taken as healthy.
    #[test]
    fn a_condition_is_read_as_the_criteria_judge_it() -> Result<(), NotJudged> {
        let numbers = [
            json!(404),
            json!("404"),
            json!(" 404 Not Found"),
            json!(404.5),
        ];
        let others = [
            json!("4xx"),
            json!("0x194"),
            json!("1e3"),
            json!("-1"),
            json!("404.5"),
            json!("none"),
            json!(""),
            json!([404]),
            Value::Null,
        ];
        let numeric = [
            filter_type::EQUAL_TO,
            filter_type::NOT_EQUAL_TO,
            filter_type::GREATER_THAN,
            filter_type::GREATER_THAN_OR_EQUAL_TO,
            filter_type::LESS_THAN,
            filter_type::LESS_THAN_OR_EQUAL_TO,
        ];
        let types = numeric.into_iter().chain([
            filter_type::TRUE,
            filter_type::FALSE,
            filter_type::CONTAINS,
            filter_type::NOT_CONTAINS,
            "Is Empty",
            "",
        ]);
        for filter_type in types {
            for (check_on, value) in [
                (check_on::IS_ONLINE, &Value::Null),
                (check_on::IS_REQUEST_TIMEOUT, &Value::Null),
            ]
            .into_iter()
            .chain(
                numbers
                    .iter()
                    .map(|value| (check_on::RESPONSE_STATUS_CODE, value)),
            )
            .chain(
                others
                    .iter()
                    .map(|value| (check_on::RESPONSE_STATUS_CODE, value)),
            ) {
                let filter =
                    json!({ "checkOn": check_on, "filterType": filter_type, "value": value });
                let condition = filter.as_object().cloned().unwrap_or_default();
                for code in 200..600 {
                    let answer = json!({ "isOnline": true, "isTimeout": false,
                        "responseCode": code });
                    let is_met =
                        judge_request_filter(monitor_type::API, &answer, &condition)?.is_some();
                    let read = judge_filter(&filter, code);
                    let agrees = match read {
                        Judgement::Met => is_met,
                        Judgement::NotMet => !is_met,
                        Judgement::NotKnown => {
                            !(numeric.contains(&filter_type) && numbers.contains(value))
                        }
                    };
                    assert!(agrees, "{read:?} of {code} by {filter}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn matches_criteria_by_condition() {
        let filters = json!([
            {"checkOn": "Response Status Code", "filterType": "Equal To", "value": 404},
            {"checkOn": "Response Body", "filterType": "Contains", "value": "x"}
        ]);
        let of = |condition: Value, code: usize| {
            let value = json!({"filterCondition": condition, "filters": filters.clone()});
            match_of(value.as_object().unwrap_or(&Map::new()), code)
        };
        assert_eq!(of(json!("All"), 404), CriteriaMatch::Maybe);
        assert_eq!(of(json!("All"), 500), CriteriaMatch::Never);
        assert_eq!(of(json!("Any"), 404), CriteriaMatch::Always);
        assert_eq!(of(json!("Any"), 500), CriteriaMatch::Maybe);
        assert_eq!(of(json!(""), 500), CriteriaMatch::Never);
        assert_eq!(of(json!("Some"), 404), CriteriaMatch::Maybe);

        let single = json!({"filterCondition": "Any", "filters": [{"checkOn": "Response Status Code", "filterType": "Equal To", "value": 404}]});
        let single = single.as_object().cloned().unwrap_or_default();
        assert_eq!(match_of(&single, 500), CriteriaMatch::Never);
        let mut timed = single.clone();
        timed.insert("activeHours".to_string(), json!({"days": [1]}));
        assert_eq!(match_of(&timed, 404), CriteriaMatch::Maybe);
        assert_eq!(match_of(&Map::new(), 404), CriteriaMatch::Never);
    }

    #[test]
    fn a_maybe_match_keeps_looking() {
        // A criteria that may move the monitor to its default status is no answer yet;
        // a later one that opens alerts on the same code makes it unhealthy.
        let criteria_step = step(json!([
            instance(json!({
                "filterCondition": "All",
                "filters": [
                    {"checkOn": "Response Status Code", "filterType": "Equal To", "value": 418},
                    {"checkOn": "Response Body", "filterType": "Contains", "value": "tea"}
                ],
                "changeMonitorStatus": true, "monitorStatusId": "online"
            })),
            instance(json!({
                "filters": [{"checkOn": "Response Status Code", "filterType": "Equal To", "value": 418}],
                "createAlerts": true, "alerts": [{"title": "teapot"}]
            })),
        ]));
        let hints = retry_hints_of(&criteria_step, Some("online"));
        let is_healthy = |code| {
            let ranges = &hints.healthy_error_status_codes;
            ranges
                .iter()
                .any(|[from, to]| (*from..=*to).contains(&code))
        };
        assert!(!is_healthy(418));
        assert!(is_healthy(404));
        assert!(hints.success_can_be_healthy);
    }
}
