//! When a monitor that is off its default status comes back to it (`GroupedMonitorRecovery.ts`).
//!
//! Two criteria leave a margin between them: one takes the monitor offline above 90%, the other
//! only brings it back, at or below 81%. While neither is met the monitor stays where it is, so a
//! value that hovers at the line does not turn it off and on. For a monitor that judges each of
//! its series on its own, `per_series::behind_status` says which of them it waits for.

use super::*;
use crate::records::name_of_series;
use crate::retry_hints::{has_recovery_condition, judged_criteria, opens_records};

/// How many series a sentence names before it says how many more there are
/// (`WAITING_SERIES_NAMED`, `SERIES_NAMED_WHEN_STATUS_KEPT`).
const SERIES_NAMED: usize = 3;

/// What stands for a server or device in a sentence that names its parts.
const ITSELF: &str = "the server or device itself";

/// What a criteria does to the status of its monitor (`GroupedMonitorRecovery.getRole`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CriteriaRole {
    /// It takes the monitor off its default status.
    Problem,
    /// It only brings the monitor back: it sets the default status and opens nothing.
    Recovery,
    /// It sets no status, or opens records as it sets the default one.
    Other,
}

pub(crate) fn role_of(criteria: &Map<String, Value>, default_status: Option<&str>) -> CriteriaRole {
    let is_on = criteria.get("isEnabled") != Some(&Value::Bool(false));
    let status = Some(criteria).filter(|criteria| is_on && changes_monitor_status(criteria));
    let status = status.and_then(|criteria| stored_id(criteria.get("monitorStatusId")));
    match status.zip(default_status) {
        None => CriteriaRole::Other,
        Some((status, default)) if !status.eq_ignore_ascii_case(default) => CriteriaRole::Problem,
        Some(_) if opens_records(criteria) => CriteriaRole::Other,
        Some(_) => CriteriaRole::Recovery,
    }
}

/// A series that a check read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SeriesOfCheck {
    pub fingerprint: String,
    /// None for one that is only remembered, and was not read.
    pub labels: Map<String, Value>,
    /// What else is known of it.
    pub context: Option<Map<String, Value>>,
}

impl SeriesOfCheck {
    pub(super) fn unread(fingerprint: &str) -> Self {
        Self {
            fingerprint: fingerprint.to_string(),
            ..Self::default()
        }
    }

    /// Whether a person knows it by a name: the check read it, or it is all of the server or
    /// device.
    pub(crate) fn has_name(&self) -> bool {
        !self.labels.is_empty() || self.fingerprint == WHOLE_MONITOR_FINGERPRINT
    }
}

/// Whether a monitor may have its status from some of its series: it judges each of them, and has
/// a criteria that brings it back, or one that says itself when it is over. A series of a metric
/// may go silent, and then it keeps the status without either.
pub(crate) fn may_wait_for_series(
    kind_of_monitor: &str,
    step: &Map<String, Value>,
    default_status: Option<&str>,
) -> bool {
    let reads_metrics = is_metric_backed_monitor_type(kind_of_monitor);
    let judges_series = reads_metrics
        || matches!(
            kind_of_monitor,
            monitor_type::SERVER
                | monitor_type::NETWORK_DEVICE
                | monitor_type::LOGS
                | monitor_type::TRACES
        );
    let waits = |criteria: &&Map<String, Value>| match role_of(criteria, default_status) {
        CriteriaRole::Recovery => true,
        CriteriaRole::Problem => reads_metrics || has_recovery_condition(criteria),
        CriteriaRole::Other => false,
    };
    judges_series && judged_criteria(step).iter().any(waits)
}

/// The first of the series as a person knows them, and how many more there are.
pub(crate) fn names_of_series(series: &[SeriesOfCheck]) -> String {
    match first_names(series) {
        (names, 0) => names,
        (names, more) => format!("{names} and {more} more"),
    }
}

/// The names of the first of the series, and how many more there are.
pub(crate) fn first_names(series: &[SeriesOfCheck]) -> (String, usize) {
    let names: Vec<String> = series
        .iter()
        .take(SERIES_NAMED)
        .map(|one| {
            if one.fingerprint == WHOLE_MONITOR_FINGERPRINT {
                return ITSELF.to_string();
            }
            let name = name_of_series(Some(&one.labels), one.context.as_ref());
            Some(name)
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| one.fingerprint.clone())
        })
        .collect();
    let more = series.len().saturating_sub(SERIES_NAMED);
    (names.join("; "), more)
}

/// What a monitor that is judged as a whole keeps its status for while no criteria of its step
/// sets one: the names of the criteria that only bring it back. `None` when it goes back to its
/// default status: it is there, no criteria brings it back, or the one that set its status says
/// itself when it is over (`GroupedMonitorRecovery.judgeWholeMonitor`).
pub(crate) fn waits_for_criteria(
    step: &Map<String, Value>,
    default_status: &str,
    current_status: &str,
    now: DateTime<Utc>,
) -> Option<Vec<String>> {
    if current_status.eq_ignore_ascii_case(default_status) {
        return None;
    }
    let mut waits_for = Vec::new();
    let mut is_status_of_a_problem = false;
    for criteria in judged_criteria(step) {
        // One outside its hours brings nothing back now.
        if !is_criteria_active(criteria, now) {
            continue;
        }
        match role_of(criteria, Some(default_status)) {
            CriteriaRole::Recovery => waits_for.push(text_of(criteria, "name").to_string()),
            CriteriaRole::Problem => {
                let status = stored_id(criteria.get("monitorStatusId")).unwrap_or_default();
                is_status_of_a_problem |= status.eq_ignore_ascii_case(current_status)
                    && !has_recovery_condition(criteria);
            }
            CriteriaRole::Other => {}
        }
    }
    (is_status_of_a_problem && !waits_for.is_empty()).then_some(waits_for)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UP: &str = "11111111-1111-4111-8111-111111111111";
    const DOWN: &str = "22222222-2222-4222-8222-222222222222";
    const SLOW: &str = "33333333-3333-4333-8333-333333333333";

    fn criteria(name: &str, status: &str) -> Value {
        json!({
            "id": name, "name": name, "isEnabled": true, "changeMonitorStatus": true,
            "monitorStatusId": status, "createIncidents": false, "createAlerts": false,
        })
    }

    fn with(mut criteria: Value, key: &str, value: Value) -> Value {
        criteria[key] = value;
        criteria
    }

    fn role(criteria: &Value, default_status: Option<&str>) -> CriteriaRole {
        let criteria = criteria.as_object().cloned().unwrap_or_default();
        role_of(&criteria, default_status)
    }

    /// The names a monitor in `status` waits for with these criteria.
    fn waits_for(criteria: &[Value], status: &str) -> Option<Vec<String>> {
        let criteria: Vec<Value> = criteria.iter().map(|one| json!({ "value": one })).collect();
        let step = json!({
            "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": criteria } },
        });
        // Midnight.
        waits_for_criteria(step.as_object()?, UP, status, DateTime::<Utc>::UNIX_EPOCH)
    }

    #[test]
    fn a_criteria_is_known_by_what_it_does() {
        let healthy = criteria("healthy", UP);
        let alerts = with(healthy.clone(), "createAlerts", json!(true));
        for (criteria, expected) in [
            (criteria("down", DOWN), CriteriaRole::Problem),
            (healthy.clone(), CriteriaRole::Recovery),
            // Set to open alerts, with none to open.
            (alerts.clone(), CriteriaRole::Recovery),
            (
                with(alerts, "alerts", json!([{ "title": "Back" }])),
                CriteriaRole::Other,
            ),
            (
                with(healthy.clone(), "isEnabled", json!(false)),
                CriteriaRole::Other,
            ),
            (
                with(healthy.clone(), "changeMonitorStatus", json!(false)),
                CriteriaRole::Other,
            ),
            (
                with(healthy.clone(), "monitorStatusId", Value::Null),
                CriteriaRole::Other,
            ),
        ] {
            assert_eq!(role(&criteria, Some(UP)), expected, "{criteria}");
        }
        assert_eq!(role(&healthy, None), CriteriaRole::Other);
    }

    #[test]
    fn a_monitor_waits_for_the_criteria_that_brings_it_back() {
        let down = criteria("down", DOWN);
        let slow = criteria("slow", SLOW);
        let healthy = criteria("healthy", UP);
        let names = |names: &[&str]| Some(names.iter().map(ToString::to_string).collect());
        let pair = [down.clone(), healthy.clone()];
        assert_eq!(waits_for(&pair, DOWN), names(&["healthy"]));
        assert_eq!(waits_for(&pair, UP), None);
        // Nobody knows who set this status.
        assert_eq!(waits_for(&pair, SLOW), None);
        assert_eq!(
            waits_for(&[slow, healthy.clone(), criteria("fast", UP)], SLOW),
            names(&["healthy", "fast"])
        );
        assert_eq!(waits_for(std::slice::from_ref(&down), DOWN), None);
        let by_day = json!({
            "restrictionType": "Daily",
            "dayRestrictionTimes": { "startTime": "08:00", "endTime": "18:00" },
        });
        for (key, value) in [("isEnabled", json!(false)), ("activeHours", by_day)] {
            let healthy = with(healthy.clone(), key, value);
            assert_eq!(waits_for(&[down.clone(), healthy], DOWN), None, "{key}");
        }
        // It says itself when it is over.
        let recovers = json!([{ "checkOn": "Is Online", "filterType": "True" }]);
        let down = with(down, "recoveryFilters", recovers);
        assert_eq!(waits_for(&[down, healthy], DOWN), None);
    }
}
