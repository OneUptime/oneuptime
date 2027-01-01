//! The query or formula that each condition on a metric compares, by the name it gives (#20119).
//!
//! A query could be deleted while a condition still named it. Every check compared the first
//! query then, and the form showed that one too, but nothing said so. Such a condition is not
//! saved any more, unless the monitor or its template holds it already: a client that sends the
//! steps whole can change anything else. What is stored is judged as before, and says so wherever
//! it is shown.
//!
//! The Dashboard's form has the same rule (`Common/Utils/Monitor/MetricConditionNames.ts`).

use super::rolling_time::SETTINGS_BY_TYPE;
use super::values::{describe_written, listed};
use super::{objects_in, read_steps, refused, FILTERS, RECOVERY_FILTERS};
use crate::js;
use crate::monitor_template_change::running_criteria_change;
use crate::saved_monitor_steps::steps_of_template;
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{Map, Value};

/// What a condition on a metric is about.
const METRIC_VALUE: &str = "Metric Value";
/// The id of the one query that a check of a PromQL expression has.
const PROMQL_QUERY: &str = "promql";

/// A name that a condition gives and that no query or formula has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownQuery {
    /// The name, without the `$` it may be written with.
    pub name: String,
    /// The one it is judged by instead: the first.
    pub judged_by: String,
    /// The names there are, that one first.
    known: Vec<String>,
}

/// A condition that names no query or formula of its step.
#[derive(Debug, Clone, PartialEq)]
pub struct ConditionWithoutQuery {
    /// The name of its criteria.
    pub criteria: String,
    /// Whether that criteria is on.
    pub is_on: bool,
    /// What it names.
    pub query: UnknownQuery,
    condition: Map<String, Value>,
}

impl ConditionWithoutQuery {
    /// Why steps with it are not saved.
    fn refusal(&self) -> String {
        let known: Vec<&str> = self.query.known.iter().map(String::as_str).collect();
        format!(
            "Criteria {} compares {}, but its step has no query or formula of that name. Choose {}.",
            describe_written(&Value::from(self.criteria.as_str())),
            describe_written(&Value::from(self.query.name.as_str())),
            listed(&known)
        )
    }

    /// Whether `other` compares the same query in the same way. A setting that is null is none,
    /// and a number may be written as its text.
    fn is_same(&self, other: &Self) -> bool {
        self.query
            .judged_by
            .eq_ignore_ascii_case(&other.query.judged_by)
            && settings_of(&self.condition) == settings_of(&other.condition)
    }
}

/// What a condition sets, to compare it with another.
fn settings_of(condition: &Map<String, Value>) -> Vec<(&str, String)> {
    let options = condition
        .get("metricMonitorOptions")
        .and_then(Value::as_object);
    let of_condition = condition
        .iter()
        .filter(|(key, _)| *key != "metricMonitorOptions");
    let set = of_condition.chain(options.into_iter().flatten());
    let set = set.filter(|(_, value)| !value.is_null());
    let mut settings: Vec<(&str, String)> = set
        .map(|(key, value)| match value {
            Value::Array(_) | Value::Object(_) => (key.as_str(), value.to_string()),
            _ => (key.as_str(), js::to_string(value)),
        })
        .collect();
    settings.sort_unstable();
    settings
}

/// The queries and formulas in `view`, in their order: the `metricViewConfig` of a step or of a
/// check of it.
fn compared_in(view: &Value) -> impl Iterator<Item = &Value> {
    ["queryConfigs", "formulaConfigs"]
        .into_iter()
        .filter_map(move |kind| view.get(kind)?.as_array())
        .flatten()
}

/// A name without the `$` that a formula may write it with.
fn plain(name: &str) -> &str {
    name.trim().trim_start_matches('$')
}

fn name_of(compared: &Value) -> Option<&str> {
    let name = compared.pointer("/metricAliasData/metricVariable")?;
    name.as_str().map(plain).filter(|name| !name.is_empty())
}

/// What `condition` names, when nothing in `view` has that name. None for a condition that names
/// nothing, which is about the first query, and where that one has no name itself.
pub fn unknown_query(view: &Value, condition: &Map<String, Value>) -> Option<UnknownQuery> {
    if condition.get("checkOn").and_then(Value::as_str) != Some(METRIC_VALUE) {
        return None;
    }
    let options = condition.get("metricMonitorOptions")?;
    let name = options.get("metricAlias")?.as_str().map(plain)?;
    let first = compared_in(view).next()?;
    let judged_by = name_of(first)?.to_string();
    if name.is_empty() || first.get("id").and_then(Value::as_str) == Some(PROMQL_QUERY) {
        return None;
    }
    let mut known: Vec<String> = Vec::new();
    for one in compared_in(view).filter_map(name_of) {
        if one.eq_ignore_ascii_case(name) {
            return None;
        }
        if !known.iter().any(|known| known == one) {
            known.push(one.to_string());
        }
    }
    Some(UnknownQuery {
        name: name.to_string(),
        judged_by,
        known,
    })
}

/// The queries and formulas of a step. None for one that is written in PromQL: each of its
/// conditions compares its one expression.
pub(super) fn view_of<'a>(
    monitor_type: Option<&str>,
    step: &'a Map<String, Value>,
) -> Option<&'a Value> {
    let (_, key) = SETTINGS_BY_TYPE
        .iter()
        .find(|(name, _)| Some(*name) == monitor_type)?;
    let settings = step.get(*key);
    let language = settings.and_then(|settings| settings.get("queryLanguage")?.as_str());
    if language == Some("PromQL") {
        return None;
    }
    let view = settings.and_then(|settings| settings.get("metricViewConfig"));
    view.or_else(|| step.get("metricViewConfig"))
}

/// The conditions of a criteria, and those it recovers by.
fn conditions_of(criteria: &Map<String, Value>) -> impl Iterator<Item = &Map<String, Value>> {
    [FILTERS, RECOVERY_FILTERS]
        .into_iter()
        .filter_map(move |list| criteria.get(list)?.as_array())
        .flatten()
        .filter_map(Value::as_object)
}

/// The conditions in the steps of a monitor that name no query or formula of their step.
pub fn conditions_without_query(
    monitor_type: Option<&str>,
    steps: &Value,
) -> Vec<ConditionWithoutQuery> {
    let mut found = Vec::new();
    for step in objects_in(steps, "monitorStepsInstanceArray") {
        let criteria = step.get("monitorCriteria");
        let Some((view, criteria)) = view_of(monitor_type, step).zip(criteria) else {
            continue;
        };
        for criteria in objects_in(criteria, "monitorCriteriaInstanceArray") {
            let name = criteria.get("name").and_then(Value::as_str);
            let is_on = criteria.get("isEnabled") != Some(&Value::Bool(false));
            found.extend(conditions_of(criteria).filter_map(|condition| {
                Some(ConditionWithoutQuery {
                    criteria: name.unwrap_or_default().trim().to_string(),
                    is_on,
                    query: unknown_query(view, condition)?,
                    condition: condition.clone(),
                })
            }));
        }
    }
    found
}

/// The conditions in steps that are `held` already that name nothing, as a write of the same
/// steps would hold them.
fn held_without_query(monitor_type: Option<&str>, held: &Value) -> Vec<ConditionWithoutQuery> {
    let mut held = held.clone();
    if read_steps(&mut held).is_err() {
        tracing::debug!("the stored steps of a monitor are compared as they are");
    }
    conditions_without_query(monitor_type, &held)
}

/// Why `steps` are not saved: the first condition in them that names no query or formula of its
/// step, unless one of the steps `held` already has the same one and lacks its query too.
pub(super) fn problem(
    monitor_type: Option<&str>,
    steps: &Value,
    held: &[&Value],
) -> Option<String> {
    let written = conditions_without_query(monitor_type, steps);
    if written.is_empty() {
        return None;
    }
    let before: Vec<ConditionWithoutQuery> = held
        .iter()
        .flat_map(|held| held_without_query(monitor_type, held))
        .collect();
    written
        .iter()
        .find(|one| !before.iter().any(|old| old.is_same(one)))
        .map(ConditionWithoutQuery::refusal)
}

/// Whether a write is refused for such a condition. What OneUptime writes by itself is not, nor
/// the change of a template: its criteria may meet a monitor that keeps queries of its own.
fn is_asked(props: &InteractionProps) -> bool {
    !props.is_root && running_criteria_change().is_none()
}

/// Refuses `steps` that a monitor or a template would get a condition with that names no query
/// or formula. What the monitor's template holds is read only for steps that would be refused
/// without it.
pub(super) async fn check(
    service: &PgService,
    monitor_type: Option<&str>,
    steps: &Value,
    stored: Option<&Value>,
    template_id: Option<&str>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let held: Vec<&Value> = stored.into_iter().collect();
    let Some(refusal) = problem(monitor_type, steps, &held).filter(|_| is_asked(props)) else {
        return Ok(());
    };
    let of_template = match template_id {
        Some(template_id) => steps_of_template(service, template_id).await?,
        None => None,
    };
    let held: Vec<&Value> = stored.into_iter().chain(&of_template).collect();
    match problem(monitor_type, steps, &held) {
        Some(_) => Err(refused(refusal)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
