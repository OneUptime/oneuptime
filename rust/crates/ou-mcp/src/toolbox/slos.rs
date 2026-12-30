//! Service level objectives: what each measures, how it did at its last evaluation, its rules and
//! its error budget policy (`Common/Server/Utils/AI/Toolbox/SloTools.ts`).

use std::collections::HashMap;

use ou_ai::read_widgets::{Column, ReadCard, ReadWidget, Shown};
use ou_ai::setup_actions::words::{
    percent, term, text as said, PluralTemplate, Sentence, SentenceValue,
};
use ou_db_pg::PgRow;
use ou_model_hooks::resource_defaults::compute_slo_recommended_burn_rate_rules;
use ou_model_hooks::service_hours::ServiceHours;
use ou_sandbox::js::utf16::utf16_len;
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{json, Map, Value};

use super::args::Args;
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::{
    contains, moment_text, number, object, plain, related, related_names, round2, text, value_of,
    Page, Reader,
};
use super::serialize::{serialize_rows, Row, Serialized, HIDE_ALL};
use super::shown::figure;
use super::ToolOutput;
use crate::caller::{js_trim, parse_node_uuid};

/// What an SLO's status can be (`SloStatus`).
const STATUSES: [&str; 6] = [
    "Healthy",
    "At Risk",
    "Budget Exhausted",
    "Waiting",
    "Misconfigured",
    "Paused",
];

/// What the figures on an SLO are: the last evaluation's, never worked out here.
const COMPLIANCE_NOTE: &str = "Note: compliance figures (currentSliPercentage, errorBudgetRemaining*, currentBurnRate, sloStatus) are the platform's persisted values from the last worker evaluation (see lastEvaluatedAt) \u{2014} not recomputed live. Rows without these fields have not been evaluated yet.\n";

/// An archived SLO is measured no more: its figures are those of the day it was archived.
const ARCHIVED_NOTE: &str = "Note: this SLO is archived \u{2014} it is hidden from the SLO list and is no longer evaluated, so its compliance figures are frozen as of its last evaluation before it was archived (see archivedAt). Unarchive it in the dashboard to resume measuring.\n";

const DEPLOYMENT_GATE_NOTE: &str = "Note: deploymentsAllowed on an SLO row is the deploy gate CI/CD pipelines read before they release: it is false while the SLO is in an error budget policy tier that freezes deployments (deploymentsFrozenAt says since when), and true otherwise - also for an SLO with no policy. A Paused or Misconfigured SLO keeps the answer it had.\n";

const POLICY_TIERS_NOTE: &str = "Note: errorBudgetPolicyTier rows are the SLO's error budget policy - what the team agreed to do as the budget runs down. A tier applies while the error budget left is at or below its threshold; the SLO is in the applying tier with the lowest threshold (currentErrorBudgetPolicyTier on the SLO row). It leaves a tier only once the budget is 5 points above its threshold (2% for a tier at 0%). whatWeDo is the team's agreement for that tier. freezesDeployments says whether being in the tier freezes deployments.\n";

/// Rows the caller may not read are said to be left out, not taken for rows there are not.
const MONITOR_RULES_NOT_VISIBLE_NOTE: &str = "Note: this SLO's monitor rules are left out because the current user does not have permission to read SLO Monitor Rules (ReadServiceLevelObjectiveMonitorRule). Do not conclude that the SLO has no monitor rules; say which permission is missing if the user asks about them.\n";
const BURN_RATE_RULES_NOT_VISIBLE_NOTE: &str = "Note: this SLO's burn-rate rules are left out because the current user does not have permission to read SLO Burn Rate Rules (ReadServiceLevelObjectiveBurnRateRule). Do not conclude that the SLO has no burn-rate rules; say which permission is missing if the user asks about them.\n";
const POLICY_TIERS_NOT_VISIBLE_NOTE: &str = "Note: this SLO's error budget policy tiers are left out because the current user does not have permission to read SLO Error Budget Policy Tiers (ReadServiceLevelObjectiveErrorBudgetPolicyTier). The SLO row still says which tier it is in. Do not conclude that the SLO has no error budget policy; say which permission is missing if the user asks about it.\n";

/// The most rules, and the most tiers, one SLO is read with.
const MAX_RULES: u32 = 25;

/// The most of what a tier's team agreed to do that is shown, in characters.
const MAX_WHAT_WE_DO: usize = 1000;

/// The most labels a monitor rule's words name; the rest are counted.
const MAX_LABELS_NAMED: usize = 10;

/// What a rule's criteria may hold (`RuleCriteria`): its keys, the most filters, the longest text
/// of one in UTF-16 units, and the most entries of its list.
const CRITERIA_KEYS: [&str; 4] = ["schemaVersion", "filterCondition", "filters", "isEnabled"];
const MAX_FILTERS: usize = 50;
const MAX_FILTER_TEXT: usize = 500;
const MAX_LISTED: usize = 100;

const NO_CRITERIA: &str = "No match criteria (matches no monitors)";
const INVALID_CRITERIA: &str = "Invalid match criteria (matches no monitors)";

fn flag(record: &Map<String, Value>, key: &str) -> Option<bool> {
    plain(record, key).and_then(Value::as_bool)
}

/// The window an SLO is measured over: `Rolling 30d`, `Calendar Month`, and `during service hours
/// (America/Detroit)` when only they count.
fn window_of(slo: &PgRow) -> String {
    let window = match text(slo, "windowType").as_deref() {
        Some("Calendar Month") => "Calendar Month".to_owned(),
        _ => format!(
            "Rolling {}d",
            number_to_js_string(number(slo, "windowDays").unwrap_or(30.0))
        ),
    };
    match ServiceHours::timezone_of(slo) {
        Some(timezone) => format!("{window} during service hours ({timezone})"),
        None => window,
    }
}

/// An SLO's status as the Dashboard names it, when it is one of its own.
fn status_shown(status: &str) -> Option<SentenceValue> {
    STATUSES
        .into_iter()
        .find(|known| *known == status)
        .map(term)
}

/// A decimal column's whole number, which can arrive as text.
fn whole(record: &PgRow, key: &str) -> Option<f64> {
    number(record, key).map(|count| (count + 0.5).floor())
}

/// A count as English writes one, grouped by thousands (`formatRequestCount`).
fn grouped(count: f64) -> String {
    let digits = format!("{:.0}", count.abs());
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// What is left of a budget counted in requests or events (`formatRequestBudgetForAssistant`):
/// "120 of 1,000 failed requests left", "50 slow requests over budget".
fn request_budget(slo: &PgRow) -> Option<String> {
    let remaining = whole(slo, "errorBudgetRemainingEvents")?;
    let (kind, one, many) = match text(slo, "sliType").as_deref() {
        // A Metric SLO's events are whatever its metric counts.
        Some("Metric") => ("bad", "event", "events"),
        Some("Request Latency") => ("slow", "request", "requests"),
        _ => ("failed", "request", "requests"),
    };
    let noun = |count: &str| if count == "1" { one } else { many };
    if remaining < 0.0 {
        let over = grouped(remaining);
        return Some(format!("{over} {kind} {} over budget", noun(&over)));
    }
    let total = grouped(whole(slo, "errorBudgetTotalEvents").unwrap_or(0.0));
    Some(format!(
        "{} of {total} {kind} {} left",
        grouped(remaining),
        noun(&total)
    ))
}

/// The rows of an SLO's table `table`, and whether the caller may read it at all: a role that
/// reads SLOs may not read their rules, and its SLO is answered without them. Anything else that
/// goes wrong fails the tool, so that it is never taken for an SLO without any.
async fn rows_if_permitted(
    read: Reader<'_>,
    table: &str,
    slo_id: &str,
    select: Value,
    sort: Value,
) -> Result<(Vec<PgRow>, bool), ToolError> {
    let found = read
        .records(
            table,
            json!({ "serviceLevelObjectiveId": slo_id }),
            select,
            sort,
            Page::first(MAX_RULES),
        )
        .await;
    match found {
        Ok(rows) => Ok((rows, true)),
        Err(error) if error.is_not_allowed() => Ok((Vec::new(), false)),
        Err(error) => Err(error),
    }
}

/// The ids of the labels a monitor rule names (`getSloMonitorRuleLabelIds`), each once.
fn rule_label_ids(rule: &PgRow) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let mut add = |id: &str| {
        let id = js_trim(id).to_owned();
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
    };
    if let Some(criteria) = plain(rule, "criteria") {
        for filter in filters_of(criteria).unwrap_or_default() {
            if filter.field == "monitorLabels" {
                if let FilterValue::Many(values) = filter.value {
                    values.iter().for_each(|id| add(id));
                }
            }
        }
        return ids;
    }
    for label in rule
        .get("monitorLabels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
    {
        if let Some(id) = text(label, "_id") {
            add(&id);
        }
    }
    ids
}

/// What a filter of a rule's criteria compares with: one text, or a list of them.
enum FilterValue {
    One(String),
    Many(Vec<String>),
}

/// A filter of a rule's criteria (`RuleCriteriaFilter`).
struct Filter {
    field: String,
    operator: String,
    value: FilterValue,
}

/// A criteria's filters; none when it is not one the engine reads (`isValidRuleCriteria`), which
/// matches nothing. What a saved pattern holds was checked when it was saved, and is not again.
fn filters_of(criteria: &Value) -> Option<Vec<Filter>> {
    let criteria = criteria.as_object()?;
    let has_shape = criteria.get("schemaVersion").and_then(Value::as_u64) == Some(1)
        && matches!(
            criteria.get("filterCondition").and_then(Value::as_str),
            Some("All" | "Any")
        )
        && criteria
            .keys()
            .all(|key| CRITERIA_KEYS.contains(&key.as_str()));
    let filters = criteria
        .get("filters")?
        .as_array()
        .filter(|filters| has_shape && filters.len() <= MAX_FILTERS)?;
    let is_text = |text: &str| !js_trim(text).is_empty() && utf16_len(text) <= MAX_FILTER_TEXT;
    filters
        .iter()
        .map(|filter| {
            let filter = filter.as_object().filter(|filter| filter.len() == 3)?;
            let of = |key: &str| filter.get(key).and_then(Value::as_str).map(str::to_owned);
            let operator = of("operator").filter(|operator| operator_words(operator).is_some())?;
            let value = match filter.get("value")? {
                Value::String(text) if is_text(text) => FilterValue::One(text.clone()),
                Value::Bool(flag) => FilterValue::One(flag.to_string()),
                Value::Number(number) => FilterValue::One(number_to_js_string(number.as_f64()?)),
                Value::Array(values) if (1..=MAX_LISTED).contains(&values.len()) => {
                    FilterValue::Many(
                        values
                            .iter()
                            .map(|value| {
                                let text = value.as_str().filter(|text| is_text(text))?;
                                Some(js_trim(text).to_owned())
                            })
                            .collect::<Option<_>>()?,
                    )
                }
                _ => return None,
            };
            // `has any of` takes a list, and nothing else does.
            let takes_a_list = operator.starts_with("Has");
            if takes_a_list != matches!(value, FilterValue::Many(_)) {
                return None;
            }
            Some(Filter {
                field: of("field").filter(|field| is_text(field))?,
                operator,
                value,
            })
        })
        .collect()
}

fn operator_words(operator: &str) -> Option<&'static str> {
    Some(match operator {
        "Equals" => "is",
        "NotEquals" => "is not",
        "Contains" => "contains",
        "DoesNotContain" => "does not contain",
        "StartsWith" => "starts with",
        "EndsWith" => "ends with",
        "MatchesPattern" => "matches pattern",
        "DoesNotMatchPattern" => "does not match pattern",
        "HasAnyOf" => "has any of",
        "HasAllOf" => "has all of",
        "HasNoneOf" => "has none of",
        _ => return None,
    })
}

fn field_words(field: &str) -> &str {
    match field {
        "monitorLabels" => "Labels",
        "monitorType" => "Type",
        "monitorNamePattern" => "Name",
        "monitorDescriptionPattern" => "Description",
        other => other,
    }
}

/// Labels by their names, as a sentence lists them: a label that is gone, or not the caller's to
/// see, still counts towards the rule.
fn label_words(ids: &[String], names: &HashMap<String, String>) -> String {
    let mut words: Vec<String> = ids
        .iter()
        .take(MAX_LABELS_NAMED)
        .map(|id| match names.get(&id.to_lowercase()) {
            Some(name) => format!("\"{name}\""),
            None => format!(
                "an unknown label ({})",
                id.chars().take(8).collect::<String>()
            ),
        })
        .collect();
    if ids.len() > words.len() {
        words.push(format!("{} more", ids.len() - words.len()));
    }
    match words.is_empty() {
        true => "no labels".to_owned(),
        false => words.join(", "),
    }
}

/// Which monitors a rule attaches, in a sentence (`describeSloMonitorRuleCriteria`), as the engine
/// reads it: its criteria when it has any, else the columns they replaced, all of them.
fn describe_monitor_rule(rule: &PgRow, names: &HashMap<String, String>) -> String {
    if let Some(criteria) = plain(rule, "criteria") {
        let Some(filters) = filters_of(criteria) else {
            return INVALID_CRITERIA.to_owned();
        };
        if filters.is_empty() {
            return NO_CRITERIA.to_owned();
        }
        let joined_by = match criteria.get("filterCondition").and_then(Value::as_str) {
            Some("Any") => " OR ",
            _ => " AND ",
        };
        return filters
            .iter()
            .map(|filter| {
                let operator = operator_words(&filter.operator).unwrap_or_default();
                let value = match &filter.value {
                    FilterValue::One(text) => format!("\"{text}\""),
                    FilterValue::Many(ids) => label_words(ids, names),
                };
                format!("{} {operator} {value}", field_words(&filter.field))
            })
            .collect::<Vec<_>>()
            .join(joined_by);
    }
    let labels = rule_label_ids(rule);
    let parts: Vec<String> = [
        (!labels.is_empty()).then(|| format!("Labels has any of {}", label_words(&labels, names))),
        text(rule, "monitorType").map(|kind| format!("Type is \"{kind}\"")),
        text(rule, "monitorNamePattern")
            .map(|pattern| format!("Name matches pattern \"{pattern}\"")),
        text(rule, "monitorDescriptionPattern")
            .map(|pattern| format!("Description matches pattern \"{pattern}\"")),
    ]
    .into_iter()
    .flatten()
    .collect();
    match parts.is_empty() {
        true => NO_CRITERIA.to_owned(),
        false => parts.join(" AND "),
    }
}

/// The names of the labels `rules` name, by id, of those the caller may read.
async fn label_names(read: Reader<'_>, rules: &[PgRow]) -> HashMap<String, String> {
    let mut ids: Vec<String> = rules
        .iter()
        .flat_map(rule_label_ids)
        .filter(|id| parse_node_uuid(id).is_some())
        .map(|id| id.to_lowercase())
        .collect();
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return HashMap::new();
    }
    let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    read.records(
        "Label",
        json!({ "_id": { "_type": "Includes", "value": ids } }),
        json!({ "_id": true, "name": true }),
        json!({}),
        Page::first(limit),
    )
    .await
    .unwrap_or_default()
    .iter()
    .filter_map(|label| Some((text(label, "_id")?.to_lowercase(), text(label, "name")?)))
    .collect()
}

/// The burn-rate rules OneUptime recommends that this SLO has not, and where they are added
/// (`getMissingRecommendedRulesNote`): said beside its rules, never as one of them.
fn missing_rules_note(slo: &PgRow, rules: &[PgRow]) -> String {
    let recommended = compute_slo_recommended_burn_rate_rules(
        text(slo, "windowType").as_deref(),
        number(slo, "windowDays"),
    );
    let missing: Vec<String> = recommended
        .iter()
        .filter(|wanted| {
            !rules.iter().any(|rule| {
                text(rule, "name")
                    .is_some_and(|name| js_trim(&name).eq_ignore_ascii_case(wanted.name))
                    || number(rule, "longWindowInMinutes")
                        == Some(wanted.long_window_in_minutes as f64)
            })
        })
        .map(|rule| {
            format!(
                "{} (burn rate {}x over {} minutes, confirmed over {} minutes; raises an alert at the project's {} severe alert severity and declares no incident; waits {} minutes after an alert resolves before raising another)",
                rule.name,
                number_to_js_string(rule.burn_rate_threshold),
                rule.long_window_in_minutes,
                rule.short_window_in_minutes,
                if rule.is_least_severe { "least" } else { "most" },
                rule.refire_suppression_minutes
                    .unwrap_or(rule.long_window_in_minutes),
            )
        })
        .collect();
    let is_one = match missing.len() {
        0 => return String::new(),
        count => count == 1,
    };
    let it = if is_one { "it" } else { "them" };
    let where_added = match flag(slo, "isArchived") {
        Some(true) => format!("This SLO is archived, so its rules never fire and neither its Burn Rate Rules page nor the SLO list offers {it}: unarchive the SLO first, then add {it} on its Burn Rate Rules page with Add recommended rules."),
        _ => format!("Anyone who can create SLO burn rate rules can add {it} on the SLO's Burn Rate Rules page with Add recommended rules, or add the missing recommended rules to many SLOs at once by selecting them on the SLO list and choosing Add recommended rules under Bulk Actions."),
    };
    format!(
        "Note: this SLO does not have {} OneUptime recommends for every SLO (Fast burn and Slow burn page someone; Slow leak is a low-severity ticket for a slow, steady burn), scaled to its window: {}. {} not set up and never fire. {where_added}\n",
        if is_one { "this burn-rate rule" } else { "these burn-rate rules" },
        missing.join("; "),
        if is_one { "It is" } else { "They are" },
    )
}

/// The SLO's own row.
fn slo_row(slo: &PgRow) -> Row {
    let value = |key: &str| value_of(slo, key);
    let kind = text(slo, "sliType").unwrap_or_default();
    let mut row: Row = vec![
        ("record", json!("slo")),
        ("id", value("_id")),
        ("name", value("name")),
        ("description", value("description")),
        ("isEnabled", value("isEnabled")),
        ("isArchived", value("isArchived")),
        ("archivedAt", moment_text(slo, "archivedAt")),
        ("sliType", value("sliType")),
        ("multiMonitorMode", value("multiMonitorMode")),
        ("metricQueryConfig", value("metricQueryConfig")),
        ("targetPercentage", value("targetPercentage")),
        ("window", json!(window_of(slo))),
        ("timezone", value("timezone")),
        (
            "atRiskThresholdPercentage",
            value("atRiskThresholdPercentage"),
        ),
        ("sloStatus", value("sloStatus")),
        ("currentSliPercentage", value("currentSliPercentage")),
        (
            "errorBudgetRemainingPercentage",
            value("errorBudgetRemainingPercentage"),
        ),
        (
            "errorBudgetRemainingSeconds",
            value("errorBudgetRemainingSeconds"),
        ),
        ("errorBudgetTotalSeconds", value("errorBudgetTotalSeconds")),
    ];
    // An SLO of requests or events has a budget of bad ones, not of seconds.
    let is_metric = kind == "Metric";
    if is_metric || matches!(kind.as_str(), "Request Success" | "Request Latency") {
        let of_requests = |key: &str| match is_metric {
            true => Value::Null,
            false => value(key),
        };
        row.extend([
            ("services", json!(related_names(slo, "services"))),
            (
                "latencyThresholdInMilliseconds",
                of_requests("latencyThresholdInMilliseconds"),
            ),
            ("requestFilter", of_requests("requestFilter")),
            ("goodRequestCount", json!(whole(slo, "goodEventCount"))),
            ("totalRequestCount", json!(whole(slo, "totalEventCount"))),
            (
                "errorBudgetRemainingRequests",
                json!(whole(slo, "errorBudgetRemainingEvents")),
            ),
            (
                "errorBudgetTotalRequests",
                json!(whole(slo, "errorBudgetTotalEvents")),
            ),
            ("errorBudgetRemaining", json!(request_budget(slo))),
        ]);
    }
    // Only `false` freezes deployments: the column's default is `true`.
    let allowed = flag(slo, "deploymentsAllowed") != Some(false);
    row.extend([
        ("currentBurnRate", value("currentBurnRate")),
        (
            "currentErrorBudgetPolicyTier",
            value("currentErrorBudgetPolicyTierName"),
        ),
        (
            "currentErrorBudgetPolicyTierEnteredAt",
            moment_text(slo, "currentErrorBudgetPolicyTierEnteredAt"),
        ),
        ("deploymentsAllowed", json!(allowed)),
        (
            "deploymentsFrozenAt",
            match allowed {
                true => Value::Null,
                false => moment_text(slo, "deploymentsFrozenAt"),
            },
        ),
        ("lastEvaluatedAt", moment_text(slo, "lastEvaluatedAt")),
        ("monitors", json!(related_names(slo, "monitors"))),
        (
            "downtimeMonitorStatuses",
            json!(related_names(slo, "downtimeMonitorStatuses")),
        ),
        ("labels", json!(related_names(slo, "labels"))),
    ]);
    row
}

/// A burn-rate rule, with what each thing it makes is made with: the worker's own defaults, and
/// only for what it makes.
fn burn_rate_row(rule: &PgRow) -> Row {
    let value = |key: &str| value_of(rule, key);
    let alerts = flag(rule, "shouldCreateAlert") != Some(false);
    let declares = flag(rule, "shouldCreateIncident") == Some(true);
    let mut row: Row = vec![
        ("record", json!("burnRateRule")),
        ("id", value("_id")),
        ("name", value("name")),
        ("isEnabled", value("isEnabled")),
        ("burnRateThreshold", value("burnRateThreshold")),
        ("longWindowInMinutes", value("longWindowInMinutes")),
        ("shortWindowInMinutes", value("shortWindowInMinutes")),
        ("minimumSampleCount", value("minimumSampleCount")),
        (
            "refireSuppressionMinutes",
            value("refireSuppressionMinutes"),
        ),
        ("createsAlert", json!(alerts)),
        (
            "alertSeverity",
            json!(related(rule, "alertSeverity", "name")),
        ),
        ("createsIncident", json!(declares)),
        (
            "incidentSeverity",
            json!(related(rule, "incidentSeverity", "name")),
        ),
        (
            "lastAlertCreatedAt",
            moment_text(rule, "lastAlertCreatedAt"),
        ),
        (
            "lastAlertResolvedAt",
            moment_text(rule, "lastAlertResolvedAt"),
        ),
        (
            "lastIncidentCreatedAt",
            moment_text(rule, "lastIncidentCreatedAt"),
        ),
        (
            "lastIncidentResolvedAt",
            moment_text(rule, "lastIncidentResolvedAt"),
        ),
    ];
    // A blank template is none: the rule's default text is used.
    let has_template =
        |key: &str| json!(text(rule, key).is_some_and(|text| !js_trim(&text).is_empty()));
    let count = |key: &str| json!(rule.get(key).and_then(Value::as_array).map_or(0, Vec::len));
    let is_set = |key: &str| json!(flag(rule, key) == Some(true));
    let unless_unset = |key: &str| json!(flag(rule, key) != Some(false));
    if alerts {
        row.extend([
            ("hasAlertTitleTemplate", has_template("alertTitleTemplate")),
            (
                "hasAlertDescriptionTemplate",
                has_template("alertDescriptionTemplate"),
            ),
            ("alertLabelCount", count("alertLabels")),
            ("alertOwnerTeamCount", count("alertOwnerTeams")),
            ("alertOwnerUserCount", count("alertOwnerUsers")),
            ("isAlertPrivate", is_set("isAlertPrivate")),
            ("autoResolveAlert", unless_unset("autoResolveAlert")),
        ]);
    }
    if declares {
        row.extend([
            (
                "hasIncidentTitleTemplate",
                has_template("incidentTitleTemplate"),
            ),
            (
                "hasIncidentDescriptionTemplate",
                has_template("incidentDescriptionTemplate"),
            ),
            ("incidentLabelCount", count("incidentLabels")),
            ("incidentOwnerTeamCount", count("incidentOwnerTeams")),
            ("incidentOwnerUserCount", count("incidentOwnerUsers")),
            ("isIncidentPrivate", is_set("isIncidentPrivate")),
            ("autoResolveIncident", unless_unset("autoResolveIncident")),
        ]);
    }
    if alerts || declares {
        row.push(("addSloOwnersAsOwners", is_set("addSloOwnersAsOwners")));
    }
    row
}

/// A tier's threshold: a percentage of the budget, from 0 to 100 (`readSloPolicyTierThreshold`).
fn threshold_of(tier: &PgRow) -> Option<f64> {
    number(tier, "thresholdPercentage").filter(|threshold| (0.0..=100.0).contains(threshold))
}

/// A tier of the error budget policy, and whether the SLO is in it.
fn tier_row(tier: &PgRow, current: Option<&str>) -> Row {
    let value = |key: &str| value_of(tier, key);
    let is_set = |key: &str| json!(flag(tier, key) == Some(true));
    let id = text(tier, "_id");
    let is_current = id
        .as_deref()
        .zip(current)
        .is_some_and(|(id, current)| id.eq_ignore_ascii_case(current));
    let what_we_do =
        text(tier, "whatWeDo").map(|words| match words.char_indices().nth(MAX_WHAT_WE_DO) {
            Some((end, _)) => format!("{}\u{2026}", &words[..end]),
            None => words,
        });
    vec![
        ("record", json!("errorBudgetPolicyTier")),
        ("id", json!(id)),
        ("name", value("name")),
        ("isEnabled", json!(flag(tier, "isEnabled") != Some(false))),
        ("thresholdPercentage", value("thresholdPercentage")),
        (
            "appliesWhen",
            json!(format!(
                "error budget left at or below {}%",
                number_to_js_string(round2(threshold_of(tier).unwrap_or(0.0)))
            )),
        ),
        ("isCurrentTier", json!(is_current)),
        ("whatWeDo", json!(what_we_do)),
        ("freezesDeployments", is_set("freezesDeployments")),
        ("createsAlert", is_set("shouldCreateAlert")),
        ("createsIncident", is_set("shouldCreateIncident")),
        (
            "lastAlertCreatedAt",
            moment_text(tier, "lastAlertCreatedAt"),
        ),
        (
            "lastAlertResolvedAt",
            moment_text(tier, "lastAlertResolvedAt"),
        ),
        (
            "lastIncidentCreatedAt",
            moment_text(tier, "lastIncidentCreatedAt"),
        ),
        (
            "lastIncidentResolvedAt",
            moment_text(tier, "lastIncidentResolvedAt"),
        ),
    ]
}

/// What was read of an SLO's rules and its policy: none of what its reader may not read.
struct Rules<'a> {
    monitor: Option<&'a [PgRow]>,
    burn_rate: Option<&'a [PgRow]>,
    tiers: Option<&'a [PgRow]>,
}

/// An SLO's card (`getSloCardWords`): its figures are those of its last evaluation, and what its
/// reader may not read of its rules is said to be so, not to be none.
fn card(slo: &PgRow, name: &str, rules: &Rules<'_>) -> ReadCard {
    let unread = || term("Not visible to you").into();
    let share = |key: &str| -> Shown {
        match number(slo, key) {
            Some(share) => percent(round2(share)).into(),
            None => term("Not evaluated yet").into(),
        }
    };
    let status: Option<Shown> = if flag(slo, "isArchived") == Some(true) {
        Some(term("Archived").into())
    } else if flag(slo, "isEnabled") == Some(false) {
        Some(term("Disabled").into())
    } else {
        text(slo, "sloStatus").map(|status| match status_shown(&status) {
            Some(known) => known.into(),
            None => json!(status).into(),
        })
    };
    let window: Shown = match text(slo, "windowType").as_deref() {
        Some("Calendar Month") => term("Calendar Month").into(),
        _ => Sentence::counting(
            PluralTemplate {
                one: "Rolling {{count}}-day window",
                other: "Rolling {{count}}-day window",
            },
            number(slo, "windowDays")
                .filter(|days| *days > 0.0)
                .unwrap_or(30.0) as i64,
            Vec::new(),
        )
        .into(),
    };
    let measures: Shown = match text(slo, "sliType").as_deref() {
        None | Some("Monitor Uptime") => term("Monitor uptime").into(),
        Some("Metric") => term("Metric").into(),
        Some(other) => json!(other).into(),
    };
    let monitor_rules: Shown = match rules.monitor {
        None => unread(),
        Some([]) => term("None - monitors are picked by hand").into(),
        Some(rules) => {
            let enabled = rules
                .iter()
                .filter(|rule| flag(rule, "isEnabled") != Some(false))
                .count();
            Sentence::counting(
                PluralTemplate {
                    one: "{{enabled}} of {{count}} enabled",
                    other: "{{enabled}} of {{count}} enabled",
                },
                i64::try_from(rules.len()).unwrap_or(i64::MAX),
                vec![("enabled", figure(enabled))],
            )
            .into()
        }
    };
    let tier: Shown = match (text(slo, "currentErrorBudgetPolicyTierName"), rules.tiers) {
        (Some(tier), _) => json!(tier).into(),
        (None, None) => unread(),
        (None, Some([])) => term("No error budget policy").into(),
        (None, Some(_)) => term("None - the budget is above every tier").into(),
    };
    let mut facts: Vec<(Shown, Shown)> = vec![
        (term("Target").into(), share("targetPercentage")),
        (term("Window").into(), window),
        (term("SLI type").into(), measures),
    ];
    facts.extend(status.map(|status| (term("Status").into(), status)));
    facts.extend([
        (term("Current SLI").into(), share("currentSliPercentage")),
        (
            term("Error budget left").into(),
            share("errorBudgetRemainingPercentage"),
        ),
        (
            term("Burn rate").into(),
            match number(slo, "currentBurnRate") {
                Some(rate) => SentenceValue::Decimal(round2(rate)).into(),
                None => term("Not evaluated yet").into(),
            },
        ),
        (
            term("Monitors").into(),
            match related_names(slo, "monitors") {
                Some(names) => json!(names).into(),
                None => term("None").into(),
            },
        ),
        (term("Monitor rules").into(), monitor_rules),
        (
            term("Burn-rate rules").into(),
            match rules.burn_rate {
                Some(rules) => figure(rules.len()).into(),
                None => unread(),
            },
        ),
        (term("Error budget policy tier").into(), tier),
        (
            term("Deployments").into(),
            match flag(slo, "deploymentsAllowed") {
                Some(false) => term("Frozen by the error budget policy").into(),
                _ => term("Allowed").into(),
            },
        ),
    ]);
    ReadCard {
        title: format!("SLO {name}"),
        heading: name.to_owned(),
        kind: "SLO",
        line: text(slo, "description")
            .map(|words| json!(words).into())
            .into_iter()
            .collect(),
        facts,
        status_color: None,
    }
}

/// The table of the SLOs listed: each with its figures of its last evaluation.
fn table(title: &Sentence, slos: &[PgRow]) -> Option<ReadWidget> {
    let cells = slos
        .iter()
        .map(|slo| {
            let measured = |key: &str| Shown::Data(json!(number(slo, key)));
            let window: Shown = match text(slo, "windowType").as_deref() {
                Some("Calendar Month") => term("Calendar Month").into(),
                _ => {
                    let days = number(slo, "windowDays").unwrap_or(30.0) as i64;
                    Sentence::of("Rolling {{days}}d", vec![("days", figure(days))]).into()
                }
            };
            let status = text(slo, "sloStatus").as_deref().and_then(status_shown);
            vec![
                value_of(slo, "name").into(),
                measured("targetPercentage"),
                window,
                measured("currentSliPercentage"),
                measured("errorBudgetRemainingPercentage"),
                measured("currentBurnRate"),
                status.map_or_else(|| value_of(slo, "sloStatus").into(), Shown::from),
            ]
        })
        .collect();
    let columns = [
        Column::text("name", "Name"),
        Column::number("targetPercentage", "Target %"),
        Column::text("window", "Window"),
        Column::number("currentSliPercentage", "Current SLI %"),
        Column::number("errorBudgetRemainingPercentage", "Budget left %"),
        Column::number("currentBurnRate", "Burn rate"),
        Column::text("sloStatus", "Status"),
    ];
    (!slos.is_empty()).then(|| {
        ReadWidget::table(title, &columns, cells).saying(&Sentence::plain(
            "Compliance columns are as of each SLO's last evaluation.",
        ))
    })
}

/// One SLO in full: its definition, its monitor rules, its burn-rate rules and its policy.
async fn one_slo(read: Reader<'_>, id: &str) -> Result<ToolOutput, ToolError> {
    let name = json!({ "name": true });
    let slo = read
        .records(
            "ServiceLevelObjective",
            json!({ "_id": id }),
            json!({
                "_id": true, "name": true, "description": true, "isEnabled": true,
                "isArchived": true, "archivedAt": true, "sliType": true,
                "multiMonitorMode": true, "metricQueryConfig": true, "targetPercentage": true,
                "windowType": true, "windowDays": true, "timezone": true,
                "serviceHours": true, "serviceHoursTimezone": true,
                "atRiskThresholdPercentage": true, "sloStatus": true,
                "currentSliPercentage": true, "errorBudgetRemainingPercentage": true,
                "errorBudgetRemainingSeconds": true, "errorBudgetTotalSeconds": true,
                "errorBudgetRemainingEvents": true, "errorBudgetTotalEvents": true,
                "goodEventCount": true, "totalEventCount": true,
                "latencyThresholdInMilliseconds": true, "requestFilter": true, "services": name,
                "currentBurnRate": true, "currentErrorBudgetPolicyTierId": true,
                "currentErrorBudgetPolicyTierName": true,
                "currentErrorBudgetPolicyTierEnteredAt": true, "deploymentsAllowed": true,
                "deploymentsFrozenAt": true, "lastEvaluatedAt": true, "monitors": name,
                "downtimeMonitorStatuses": name, "labels": name,
            }),
            json!({}),
            Page::first(1),
        )
        .await?
        .into_iter()
        .next();
    let target = CitationTarget::page("SloView").with("sloId", id);
    let Some(slo) = slo else {
        // Nor its rules, which belong to an SLO the caller does not read.
        let nothing: [Row; 0] = [];
        return Ok(ToolOutput::of(
            serialize_rows(&nothing, HIDE_ALL),
            Sentence::of("SLO {{name}}", vec![("name", said(id))]),
            target,
        ));
    };

    let (monitor_rules, reads_monitor_rules) = rows_if_permitted(
        read,
        "ServiceLevelObjectiveMonitorRule",
        id,
        json!({
            "_id": true, "name": true, "isEnabled": true,
            "monitorLabels": { "_id": true, "name": true }, "monitorType": true,
            "monitorNamePattern": true, "monitorDescriptionPattern": true, "criteria": true,
        }),
        json!({ "name": "ASC" }),
    )
    .await?;
    let ids = json!({ "_id": true });
    let (burn_rules, reads_burn_rules) = rows_if_permitted(
        read,
        "ServiceLevelObjectiveBurnRateRule",
        id,
        json!({
            "_id": true, "name": true, "isEnabled": true, "burnRateThreshold": true,
            "longWindowInMinutes": true, "shortWindowInMinutes": true,
            "minimumSampleCount": true, "refireSuppressionMinutes": true,
            "shouldCreateAlert": true, "alertSeverity": name, "shouldCreateIncident": true,
            "incidentSeverity": name, "alertTitleTemplate": true,
            "alertDescriptionTemplate": true, "isAlertPrivate": true, "autoResolveAlert": true,
            "alertLabels": ids, "alertOwnerTeams": ids, "alertOwnerUsers": ids,
            "incidentTitleTemplate": true, "incidentDescriptionTemplate": true,
            "isIncidentPrivate": true, "autoResolveIncident": true, "incidentLabels": ids,
            "incidentOwnerTeams": ids, "incidentOwnerUsers": ids, "addSloOwnersAsOwners": true,
            "lastAlertCreatedAt": true, "lastAlertResolvedAt": true,
            "lastIncidentCreatedAt": true, "lastIncidentResolvedAt": true,
        }),
        json!({ "burnRateThreshold": "DESC" }),
    )
    .await?;
    let (mut tiers, reads_tiers) = rows_if_permitted(
        read,
        "ServiceLevelObjectiveErrorBudgetPolicyTier",
        id,
        json!({
            "_id": true, "name": true, "isEnabled": true, "thresholdPercentage": true,
            "whatWeDo": true, "freezesDeployments": true, "shouldCreateAlert": true,
            "shouldCreateIncident": true, "lastAlertCreatedAt": true,
            "lastAlertResolvedAt": true, "lastIncidentCreatedAt": true,
            "lastIncidentResolvedAt": true,
        }),
        json!({}),
    )
    .await?;
    // The most budget left first: the order the budget reaches them in.
    tiers.retain(|tier| threshold_of(tier).is_some());
    tiers.sort_by(|a, b| {
        let key = |tier: &PgRow| threshold_of(tier).unwrap_or(0.0);
        key(b)
            .total_cmp(&key(a))
            .then_with(|| text(b, "_id").cmp(&text(a, "_id")))
    });

    let labels = label_names(read, &monitor_rules).await;
    let current_tier = text(&slo, "currentErrorBudgetPolicyTierId");
    let mut rows = vec![slo_row(&slo)];
    rows.extend(monitor_rules.iter().map(|rule| {
        vec![
            ("record", json!("monitorRule")),
            ("id", value_of(rule, "_id")),
            ("name", value_of(rule, "name")),
            ("isEnabled", json!(flag(rule, "isEnabled") != Some(false))),
            ("matches", json!(describe_monitor_rule(rule, &labels))),
        ]
    }));
    rows.extend(burn_rules.iter().map(burn_rate_row));
    rows.extend(
        tiers
            .iter()
            .map(|tier| tier_row(tier, current_tier.as_deref())),
    );

    let mut result = serialize_rows(&rows, HIDE_ALL);
    let unless = |said: bool, note: &'static str| if said { "" } else { note };
    // Worked out of every rule it has: from a read cut short, one that is there would be missed.
    let missing = match reads_burn_rules && burn_rules.len() < MAX_RULES as usize {
        true => missing_rules_note(&slo, &burn_rules),
        false => String::new(),
    };
    result.text = [
        unless(flag(&slo, "isArchived") != Some(true), ARCHIVED_NOTE),
        unless(reads_monitor_rules, MONITOR_RULES_NOT_VISIBLE_NOTE),
        unless(reads_burn_rules, BURN_RATE_RULES_NOT_VISIBLE_NOTE),
        unless(reads_tiers, POLICY_TIERS_NOT_VISIBLE_NOTE),
        unless(tiers.is_empty(), POLICY_TIERS_NOTE),
        DEPLOYMENT_GATE_NOTE,
        &missing,
        COMPLIANCE_NOTE,
        &result.text,
    ]
    .concat();
    let name = text(&slo, "name").unwrap_or_else(|| id.to_owned());
    let rules = Rules {
        monitor: reads_monitor_rules.then_some(monitor_rules.as_slice()),
        burn_rate: reads_burn_rules.then_some(burn_rules.as_slice()),
        tiers: reads_tiers.then_some(tiers.as_slice()),
    };
    let shown = card(&slo, &name, &rules);
    let label = Sentence::of("SLO {{name}}", vec![("name", said(name))]);
    Ok(ToolOutput::of(result, label, target).showing(Some(shown.into())))
}

/// `query_slos`: the project's SLOs by name, or one of them in full.
pub(super) async fn query_slos(read: Reader<'_>, args: Args<'_>) -> Result<ToolOutput, ToolError> {
    if let Some(id) = args.string("sloId") {
        return one_slo(read, id).await;
    }
    let status = match args.string("sloStatus") {
        None => None,
        Some(asked) => {
            let known = STATUSES
                .into_iter()
                .find(|status| status.to_lowercase() == asked.to_lowercase());
            // A status there is none of would match nothing, which reads as "all clear".
            let Some(known) = known else {
                return Ok(ToolOutput {
                    result: Serialized {
                        text: format!(
                            "Error: sloStatus \"{asked}\" is not a valid SLO status. Valid values: {}.",
                            STATUSES.join(", ")
                        ),
                        row_count: 0,
                        redaction_count: 0,
                        is_truncated: false,
                    },
                    label: Sentence::plain("SLOs (invalid status filter)").into(),
                    target: None,
                    widget: None,
                });
            };
            Some(known)
        }
    };
    let page = Page::asked(&args, 10, 25);
    let mut query = Map::new();
    if args.boolean("includeArchived") != Some(true) {
        query.insert("isArchived".to_owned(), json!(false));
    }
    if let Some(status) = status {
        query.insert("sloStatus".to_owned(), json!(status));
    }
    if let Some(words) = args.string("nameSearch") {
        query.insert("name".to_owned(), contains(words));
    }
    let query = Value::Object(query);
    let slos = read
        .records(
            "ServiceLevelObjective",
            query.clone(),
            json!({
                "_id": true, "name": true, "isEnabled": true, "isArchived": true,
                "sliType": true, "targetPercentage": true, "windowType": true,
                "windowDays": true, "serviceHours": true, "serviceHoursTimezone": true,
                "sloStatus": true, "currentSliPercentage": true,
                "errorBudgetRemainingPercentage": true, "currentBurnRate": true,
                "currentErrorBudgetPolicyTierName": true, "deploymentsAllowed": true,
                "lastEvaluatedAt": true, "monitors": { "name": true },
            }),
            json!({ "name": "ASC" }),
            page,
        )
        .await?;
    let total = read.count("ServiceLevelObjective", object(query)).await?;

    let rows: Vec<Row> = slos
        .iter()
        .map(|slo| {
            let value = |key: &str| value_of(slo, key);
            vec![
                ("id", value("_id")),
                ("name", value("name")),
                ("isEnabled", value("isEnabled")),
                (
                    "isArchived",
                    json!((flag(slo, "isArchived") == Some(true)).then_some(true)),
                ),
                ("sliType", value("sliType")),
                ("targetPercentage", value("targetPercentage")),
                ("window", json!(window_of(slo))),
                ("monitors", json!(related_names(slo, "monitors"))),
                ("sloStatus", value("sloStatus")),
                ("currentSliPercentage", value("currentSliPercentage")),
                (
                    "errorBudgetRemainingPercentage",
                    value("errorBudgetRemainingPercentage"),
                ),
                ("currentBurnRate", value("currentBurnRate")),
                (
                    "currentErrorBudgetPolicyTier",
                    value("currentErrorBudgetPolicyTierName"),
                ),
                (
                    "deploymentsAllowed",
                    json!(flag(slo, "deploymentsAllowed") != Some(false)),
                ),
                ("lastEvaluatedAt", moment_text(slo, "lastEvaluatedAt")),
            ]
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    if !rows.is_empty() {
        result.text = format!("{DEPLOYMENT_GATE_NOTE}{COMPLIANCE_NOTE}{}", result.text);
    }
    result.text = page.saying_which_rows(rows.len(), total, &result.text);
    let mut values = vec![("count", figure(total))];
    let (title, label) = match status {
        Some(status) => {
            values.push(("status", term(status)));
            (
                "{{status}} SLOs ({{count}})",
                "{{status}} SLOs ({{count}} found)",
            )
        }
        None => ("SLOs ({{count}})", "SLOs ({{count}} found)"),
    };
    let listed = table(&Sentence::of(title, values.clone()), &slos);
    Ok(ToolOutput::of(
        result,
        Sentence::of(label, values),
        CitationTarget::page("Slos"),
    )
    .showing(listed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_budget_counted_in_requests_is_said_in_requests() {
        for (slo, wanted) in [
            (
                json!({ "sliType": "Request Success", "errorBudgetRemainingEvents": "120.4", "errorBudgetTotalEvents": "1000" }),
                Some("120 of 1,000 failed requests left"),
            ),
            (
                json!({ "sliType": "Request Latency", "errorBudgetRemainingEvents": -50.2 }),
                Some("50 slow requests over budget"),
            ),
            (
                json!({ "sliType": "Metric", "errorBudgetRemainingEvents": -1 }),
                Some("1 bad event over budget"),
            ),
            (json!({ "sliType": "Request Success" }), None),
        ] {
            assert_eq!(request_budget(&object(slo)).as_deref(), wanted);
        }
        assert_eq!(grouped(1_234_567.0), "1,234,567");
        assert_eq!(grouped(0.0), "0");
    }

    #[test]
    fn a_monitor_rule_says_what_the_engine_matches() {
        let names = HashMap::from([("a1".to_owned(), "Payments".to_owned())]);
        for (rule, wanted) in [
            (
                json!({ "criteria": { "schemaVersion": 1, "filterCondition": "Any", "filters": [
                    { "field": "monitorLabels", "operator": "HasNoneOf", "value": ["A1", "b2345678-0000"] },
                    { "field": "monitorNamePattern", "operator": "StartsWith", "value": "api" },
                ] }, "monitorNamePattern": "(?!)" }),
                "Labels has none of \"Payments\", an unknown label (b2345678) OR Name starts with \"api\"",
            ),
            (
                json!({ "criteria": { "schemaVersion": 1, "filterCondition": "All", "filters": [] } }),
                NO_CRITERIA,
            ),
            (json!({ "criteria": { "filters": "all" } }), INVALID_CRITERIA),
            // A list compared as one text is.
            (
                json!({ "criteria": { "schemaVersion": 1, "filterCondition": "All", "filters": [
                    { "field": "monitorLabels", "operator": "Equals", "value": ["a1"] },
                ] } }),
                INVALID_CRITERIA,
            ),
            (
                json!({ "monitorLabels": [{ "_id": "a1", "name": "Payments" }], "monitorType": "API" }),
                "Labels has any of \"Payments\" AND Type is \"API\"",
            ),
            (json!({}), NO_CRITERIA),
        ] {
            assert_eq!(describe_monitor_rule(&object(rule), &names), wanted);
        }
    }

    #[test]
    fn an_slo_is_told_the_recommended_rules_it_has_not() {
        let slo = object(json!({ "windowType": "Rolling", "windowDays": 30 }));
        let rules = [
            object(json!({ "name": " fast burn " })),
            object(json!({ "name": "Ours", "longWindowInMinutes": 360 })),
        ];
        let note = missing_rules_note(&slo, &rules);
        assert!(
            note.starts_with(
                "Note: this SLO does not have this burn-rate rule OneUptime recommends"
            ),
            "{note}"
        );
        assert!(
            note.contains("Slow leak (burn rate 1x over 4320 minutes"),
            "{note}"
        );
        assert!(!note.contains("Fast burn (burn rate"), "{note}");
        let archived = object(json!({ "windowType": "Calendar Month", "isArchived": true }));
        let note = missing_rules_note(&archived, &[]);
        assert!(
            note.contains("unarchive the SLO first, then add them"),
            "{note}"
        );
    }

    #[test]
    fn operator_words_slo_row_and_card_cover_metric_request_and_visibility_branches() {
        for (op, words) in [
            ("Equals", Some("is")),
            ("NotEquals", Some("is not")),
            ("Contains", Some("contains")),
            ("DoesNotContain", Some("does not contain")),
            ("StartsWith", Some("starts with")),
            ("EndsWith", Some("ends with")),
            ("MatchesPattern", Some("matches pattern")),
            ("DoesNotMatchPattern", Some("does not match pattern")),
            ("HasAnyOf", Some("has any of")),
            ("HasAllOf", Some("has all of")),
            ("HasNoneOf", Some("has none of")),
            ("Unknown", None),
        ] {
            assert_eq!(operator_words(op), words, "{op}");
        }

        // Request Latency SLO row populates request counts and frozen deployment timestamp.
        let req_slo = object(json!({
            "_id": "slo-1",
            "name": "API Latency",
            "description": "p95 under 200ms",
            "isEnabled": true,
            "isArchived": false,
            "sliType": "Request Latency",
            "targetPercentage": 99.9,
            "windowType": "Calendar Month",
            "sloStatus": "Healthy",
            "currentSliPercentage": 99.95,
            "errorBudgetRemainingPercentage": 50.0,
            "currentBurnRate": 0.5,
            "latencyThresholdInMilliseconds": 200,
            "requestFilter": { "service": "api" },
            "goodEventCount": 995,
            "totalEventCount": 1000,
            "errorBudgetRemainingEvents": 5,
            "errorBudgetTotalEvents": 10,
            "deploymentsAllowed": false,
            "deploymentsFrozenAt": "2026-06-01T12:00:00Z",
            "services": [{ "name": "api" }],
            "monitors": [{ "name": "health" }],
        }));
        let req_row = slo_row(&req_slo);
        assert!(req_row
            .iter()
            .any(|(k, v)| *k == "latencyThresholdInMilliseconds" && *v == json!(200)));
        assert!(req_row
            .iter()
            .any(|(k, v)| *k == "goodRequestCount" && *v == json!(995.0)));
        assert!(req_row
            .iter()
            .any(|(k, v)| *k == "deploymentsAllowed" && *v == json!(false)));
        assert!(req_row
            .iter()
            .any(|(k, v)| *k == "deploymentsFrozenAt" && !v.is_null()));

        // Metric SLO row leaves request-specific fields null.
        let metric_slo = object(json!({
            "_id": "slo-2",
            "name": "Queue Depth",
            "isEnabled": false,
            "sliType": "Metric",
            "targetPercentage": 99.0,
            "windowType": "Rolling",
            "windowDays": 14,
            "latencyThresholdInMilliseconds": 200,
            "deploymentsAllowed": true,
        }));
        let metric_row = slo_row(&metric_slo);
        assert!(metric_row
            .iter()
            .any(|(k, v)| *k == "latencyThresholdInMilliseconds" && v.is_null()));
        assert!(metric_row
            .iter()
            .any(|(k, v)| *k == "requestFilter" && v.is_null()));

        // Card renders all monitor-rule, tier, status, window, and deployment variants.
        let enabled_rule = object(json!({ "isEnabled": true }));
        let disabled_rule = object(json!({ "isEnabled": false }));
        let rules_all = [enabled_rule, disabled_rule];
        let tier_row = object(json!({ "name": "Warning" }));
        let c1 = card(
            &req_slo,
            "API Latency",
            &Rules {
                monitor: Some(&rules_all),
                burn_rate: Some(&[]),
                tiers: Some(std::slice::from_ref(&tier_row)),
            },
        );
        assert_eq!(c1.heading, "API Latency");
        assert!(!c1.facts.is_empty());

        let c2 = card(
            &metric_slo,
            "Queue Depth",
            &Rules {
                monitor: None,
                burn_rate: None,
                tiers: None,
            },
        );
        assert_eq!(c2.heading, "Queue Depth");

        let archived = object(json!({
            "isArchived": true,
            "currentErrorBudgetPolicyTierName": "Freeze",
        }));
        let c3 = card(
            &archived,
            "Old SLO",
            &Rules {
                monitor: Some(&[]),
                burn_rate: Some(&[]),
                tiers: Some(&[]),
            },
        );
        assert_eq!(c3.heading, "Old SLO");
    }
}
