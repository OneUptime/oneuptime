//! What a rule of each kind of signal can match on (`Types/AI/AiRuleCriteria.ts`). One table
//! holds them all, told apart by `triggerEntityType`, and a condition on another signal's - an
//! alert's severity on an incident rule - is never true. Such a rule is refused, not saved as one
//! that never matches: rules narrow what is investigated and fixed, so it would quietly stop both.

use super::{given, join_with_or, refused};
use crate::js;
use ou_db_pg::{DbError, PgRow};
use serde_json::Value;

/// A pattern that never matches: the Dashboard writes it in a rule's own pattern column beside its
/// conditions, and it says nothing.
const NEVER_MATCHES: &str = "(?!)";

/// The conditions that are a pattern on a text; every other one is a list.
const PATTERNS: [&str; 3] = ["titlePattern", "descriptionPattern", "serviceNamePattern"];

const TELEMETRY: &[&str] = &["services", "serviceLabels", "serviceNamePattern"];

/// One kind of signal a rule can be for.
struct Signal {
    trigger: &'static str,
    /// What its rules are called.
    rules: &'static str,
    /// What they can match on.
    conditions: &'static [&'static str],
}

const fn telemetry(trigger: &'static str, rules: &'static str) -> Signal {
    Signal {
        trigger,
        rules,
        conditions: TELEMETRY,
    }
}

const SIGNALS: [Signal; 9] = [
    Signal {
        trigger: "Incident",
        rules: "incident AI rules",
        conditions: &[
            "monitors",
            "incidentSeverities",
            "labels",
            "monitorLabels",
            "titlePattern",
            "descriptionPattern",
        ],
    },
    Signal {
        trigger: "Alert",
        rules: "alert AI rules",
        conditions: &[
            "monitors",
            "alertSeverities",
            "labels",
            "monitorLabels",
            "titlePattern",
            "descriptionPattern",
        ],
    },
    telemetry("Profile", "profile AI rules"),
    telemetry("Trace", "trace AI rules"),
    telemetry("Exception", "exception AI rules"),
    telemetry("Log", "log AI rules"),
    telemetry("Metric", "metric AI rules"),
    Signal {
        trigger: super::data_security::SIGNAL,
        rules: "Data Security AI rules",
        conditions: &[
            "dataSecurityChecks",
            "dataSecurityCheckGroups",
            "dataSecuritySeverities",
            "dataStoreSensitivities",
            "dataStoreKinds",
            "dataStoreProviders",
            "dataStoreEnvironments",
            "dataStoreLabels",
            "dataCategories",
            // A store that is a service's telemetry is that service's.
            "services",
            "serviceLabels",
            "serviceNamePattern",
        ],
    },
    Signal {
        trigger: super::savings::SIGNAL,
        rules: "savings AI rules",
        conditions: &[
            "cloudSavingActionGroups",
            "cloudSavingEnvironments",
            "cloudSavingProviders",
        ],
    },
];

/// What a refusal calls a condition: its column's title in the API docs.
pub(super) fn title(condition: &str) -> &str {
    match condition {
        "monitors" => "Monitors",
        "incidentSeverities" => "Incident Severities",
        "alertSeverities" => "Alert Severities",
        "labels" => "Labels",
        "monitorLabels" => "Monitor Labels",
        "titlePattern" => "Title Pattern",
        "descriptionPattern" => "Description Pattern",
        "services" => "Services",
        "serviceLabels" => "Service Labels",
        "serviceNamePattern" => "Service Name Pattern",
        "dataSecurityChecks" => "Data Security Checks",
        "dataSecurityCheckGroups" => "Data Security Check Groups",
        "dataSecuritySeverities" => "Data Security Severities",
        "dataStoreSensitivities" => "Data Store Sensitivities",
        "dataStoreKinds" => "Data Store Kinds",
        "dataStoreProviders" => "Data Store Providers",
        "dataStoreEnvironments" => "Data Store Environments",
        "dataStoreLabels" => "Data Store Labels",
        "dataCategories" => "Data Categories",
        "cloudSavingActionGroups" => "Cloud Saving: Changes",
        "cloudSavingEnvironments" => "Cloud Saving: Environments",
        "cloudSavingProviders" => "Cloud Saving: Clouds",
        other => other,
    }
}

/// The filters of a rule's versioned conditions, when it has them.
pub(super) fn filters(written: &PgRow) -> Option<&Vec<Value>> {
    written.get("criteria")?.get("filters")?.as_array()
}

/// Whether a write gives a condition's column a value (`hasAiRuleCriterionValue`).
fn has_value(written: &PgRow, condition: &str) -> bool {
    let Some(value) = given(written, condition) else {
        return false;
    };
    if PATTERNS.contains(&condition) {
        let pattern = value.as_str().map(js::trim);
        return pattern.is_some_and(|pattern| !pattern.is_empty() && pattern != NEVER_MATCHES);
    }
    value.as_array().is_some_and(|list| !list.is_empty())
}

/// The conditions whose columns a write gives a value.
fn in_columns(written: &PgRow) -> impl Iterator<Item = &str> {
    let conditions = SIGNALS.iter().flat_map(|signal| signal.conditions).copied();
    conditions.filter(|condition| has_value(written, condition))
}

/// Whether an update writes a rule's conditions (`doesUpdateChangeCriteria`).
pub(super) fn are_written(written: &PgRow) -> bool {
    given(written, "criteria").is_some() || in_columns(written).next().is_some()
}

/// Refuses a condition another kind of signal has (`getAiRuleCriteriaProblem`), whether it is one
/// of the rule's versioned conditions or in the condition's own column. One no signal has is the
/// conditions' own check's to refuse.
pub(super) fn check(signal: Option<&str>, written: &PgRow) -> Result<(), DbError> {
    let Some(signal) = SIGNALS.iter().find(|known| Some(known.trigger) == signal) else {
        let known: Vec<&str> = SIGNALS.iter().map(|signal| signal.trigger).collect();
        return Err(refused(format!(
            "Trigger Entity Type must be one of {}.",
            known.join(", ")
        )));
    };
    let filters = filters(written).into_iter().flatten();
    let mut matched_on: Vec<&str> = filters
        .filter_map(|filter| filter.get("field")?.as_str())
        .collect();
    matched_on.extend(in_columns(written));
    for condition in matched_on {
        let has_it = |signal: &&Signal| signal.conditions.contains(&condition);
        if has_it(&signal) {
            continue;
        }
        let owners: Vec<&str> = SIGNALS.iter().filter(has_it).map(|s| s.rules).collect();
        if !owners.is_empty() {
            return Err(refused(format!(
                "{} can only be used by {}.",
                title(condition),
                join_with_or(&owners)
            )));
        }
    }
    Ok(())
}
