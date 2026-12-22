//! The rules that keep a status page's monitors and monitor groups, and an SLO's monitors, in
//! step with what they match (`StatusPageMonitorRuleEngineService`,
//! `StatusPageMonitorGroupRuleEngineService`, `ServiceLevelObjectiveMonitorRuleEngineService`).
//!
//! A record that starts matching is added, and one that stops is taken off again; what a person
//! added by hand is never touched. Membership changes from either side, so both sync it: a
//! rule's own create, edit and delete ([`status_pages`], [`slo_rule_hooks`]), and a change of
//! the monitor, the monitor group, the label or the SLO they are about ([`sides`]).
//!
//! A sync after a save never fails the save: what goes wrong is logged, and the next change
//! syncs again.

mod sides;
mod slo_criteria;
mod slo_rule_hooks;
pub mod slos;
pub mod status_pages;

use crate::feed::{columns, text_of};
use crate::service_references::table_named;
use crate::{rule_criteria, rule_patterns, ModelHookDeps};
use ou_db_pg::{
    relation_id, DbError, HookRegistryError, InteractionProps, PgHookRegistry, PgRow, PgService,
    UpdateBy,
};
use serde_json::{json, Map, Value};
use slos::SloMonitors;
use std::collections::HashSet;
use std::sync::Arc;

/// The most rows one read takes (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: u32 = 10_000;

/// Registers the rules' hooks, and those of what they match and fill.
pub(crate) fn register_monitor_rule_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
) -> Result<(), HookRegistryError> {
    let slos = SloMonitors::new(deps.postgres.clone(), deps.dashboard_url.clone());
    for pages in status_pages::PAGE_RULES {
        registry.register_additional(
            pages.table,
            Arc::new(status_pages::PageRuleHooks::new(pages)),
        )?;
    }
    registry.register_additional(
        "ServiceLevelObjectiveMonitorRule",
        Arc::new(slo_rule_hooks::SloMonitorRuleHooks::new(slos.clone())),
    )?;
    registry.register_additional("Monitor", Arc::new(sides::MonitorHooks::new(slos.clone())))?;
    registry.register_additional("MonitorGroup", Arc::new(sides::MonitorGroupHooks))?;
    registry.register_additional("Label", Arc::new(sides::LabelHooks::new(slos.clone())))?;
    registry.register_additional(
        "ServiceLevelObjective",
        Arc::new(sides::SloHooks::new(slos)),
    )
}

/// The columns a rule matches a record by.
struct MatchedBy {
    /// Its labels: the record has one of them.
    labels: &'static str,
    /// Its patterns, each with the text of the record it is matched against.
    patterns: &'static [(&'static str, &'static str)],
}

impl MatchedBy {
    /// Every one of the columns.
    fn columns(&self) -> Vec<&'static str> {
        std::iter::once(self.labels)
            .chain(self.patterns.iter().map(|(column, _)| *column))
            .collect()
    }

    /// The patterns `rule` has, each with the text it is matched against.
    fn patterns_of<'a>(
        &self,
        rule: &'a PgRow,
    ) -> impl Iterator<Item = (&'a str, &'static str)> + use<'a> {
        self.patterns
            .iter()
            .filter_map(|(column, text)| Some((filled_text(rule, column)?, *text)))
    }

    /// Whether the columns of `rule` ask anything of a record.
    fn ask(&self, rule: &PgRow) -> bool {
        is_filled_list(rule.get(self.labels)) || self.patterns_of(rule).next().is_some()
    }

    /// Whether `record` is what the columns of `rule` ask (`doesMonitorMatchLegacyRule`).
    fn are_met(&self, rule: &PgRow, record: &PgRow) -> bool {
        let labels = ids_of(rule.get(self.labels));
        let has_label = labels.is_empty()
            || ids_of(record.get("labels"))
                .iter()
                .any(|label| labels.contains(label));
        has_label
            && self
                .patterns_of(rule)
                .all(|(pattern, text)| rule_patterns::matches(text_of(record, text), Some(pattern)))
    }

    /// The labels of which a record must have one to match any of `rules`, or `None` when one
    /// of them may match a record without (`getLabelPrefilter`).
    fn labels_needed(&self, rules: &[PgRow]) -> Option<HashSet<String>> {
        let mut needed = HashSet::new();
        for rule in rules {
            let labels = ids_of(rule.get(self.labels));
            if has_conditions(rule) || labels.is_empty() {
                return None;
            }
            needed.extend(labels);
        }
        (!needed.is_empty()).then_some(needed)
    }
}

/// What a rule without a condition is refused with.
struct Unconditional {
    /// A list of conditions that is empty.
    no_condition: &'static str,
    /// Columns that ask nothing.
    no_criterion: &'static str,
}

/// Refuses a rule that asks nothing: an empty form is far more likely an unfinished one than a
/// wish for every monitor there is (`assertHasMatchCriteria`).
fn assert_asks_something(
    rule: &PgRow,
    columns_ask: bool,
    refusals: &Unconditional,
) -> Result<(), DbError> {
    let Some(criteria) = rule.get("criteria").filter(|criteria| !criteria.is_null()) else {
        return if columns_ask {
            Ok(())
        } else {
            Err(bad(refusals.no_criterion))
        };
    };
    if let Some(problem) = rule_criteria::validation_error(criteria) {
        return Err(bad(problem));
    }
    if is_filled_list(criteria.get("filters")) {
        Ok(())
    } else {
        Err(bad(refusals.no_condition))
    }
}

/// Whether `rule` has conditions, and is not matched by its columns.
fn has_conditions(rule: &PgRow) -> bool {
    rule.get("criteria")
        .is_some_and(|criteria| !criteria.is_null())
}

/// Whether `update_by` writes one of `columns`, or adds to or takes from the list one names.
fn writes_any(update_by: &UpdateBy, columns: &[&str]) -> bool {
    columns.iter().any(|column| {
        update_by.data.contains_key(*column)
            || update_by
                .list_changes
                .as_ref()
                .is_some_and(|changes| changes.contains_key(*column))
    })
}

/// `row` as `update_by` leaves it, with the list `list` as its changes make it.
fn after(row: &PgRow, update_by: &UpdateBy, list: &str) -> PgRow {
    let mut after = row.clone();
    after.extend(update_by.data.clone());
    let change = update_by
        .list_changes
        .as_ref()
        .and_then(|changes| changes.get(list));
    if let Some(change) = change {
        let mut ids = ids_of(after.get(list));
        ids.extend(change.add.iter().map(ToString::to_string));
        ids.retain(|id| !change.remove.iter().any(|gone| gone.to_string() == *id));
        ids.sort();
        ids.dedup();
        after.insert(list.to_string(), records_of(ids));
    }
    after
}

/// The records of `ids`, as a list relation is written.
fn records_of(ids: impl IntoIterator<Item = String>) -> Value {
    ids.into_iter().map(|id| json!({ "_id": id })).collect()
}

/// The ids of the records a list holds, in lower case.
fn ids_of(list: Option<&Value>) -> Vec<String> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(id_in)
        .collect()
}

/// The id `row` holds under `column`, in lower case.
fn id_of(row: &PgRow, column: &str) -> Option<String> {
    row.get(column).and_then(id_in)
}

fn id_in(value: &Value) -> Option<String> {
    relation_id::read(value)
        .map(|id| id.trim().to_lowercase())
        .filter(|id| !id.is_empty())
}

/// The text `row` holds under `column`, unless it is empty.
fn filled_text<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    text_of(row, column).filter(|text| !text.is_empty())
}

fn is_filled_list(list: Option<&Value>) -> bool {
    list.and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty())
}

fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// A select of `fields`, and of the ids of the records in each of `lists`.
fn select(fields: &[&str], lists: &[&str]) -> Map<String, Value> {
    let mut select = columns(fields);
    for list in lists {
        select.insert((*list).to_string(), json!({ "_id": true }));
    }
    select
}

/// The rows of `table` that `query` names, read as OneUptime.
async fn rows(
    service: &PgService,
    table: &str,
    query: Value,
    select: &Map<String, Value>,
) -> Result<Vec<PgRow>, DbError> {
    let query = query.as_object().cloned().unwrap_or_default();
    let found = service
        .find_by(
            table_named(table)?,
            query,
            Some(select),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    if found.rows.len() >= LIMIT_PER_PROJECT as usize {
        tracing::warn!(
            table,
            "a monitor rule sync reads {LIMIT_PER_PROJECT} rows at most: the rest are left out"
        );
    }
    Ok(found.rows)
}

/// The row `id` of `table`, read as OneUptime.
async fn row(
    service: &PgService,
    table: &str,
    id: &str,
    select: &Map<String, Value>,
) -> Result<Option<PgRow>, DbError> {
    let found = rows(service, table, json!({ "_id": id }), select).await?;
    Ok(found.into_iter().next())
}

/// The records of `table` in `project` that any of `rules` may match, with what they match by.
async fn candidates(
    service: &PgService,
    table: &str,
    project: &str,
    matched_by: &MatchedBy,
    rules: &[PgRow],
    texts: &[&str],
) -> Result<Vec<PgRow>, DbError> {
    let mut query = json!({ "projectId": project });
    if let Some(labels) = matched_by.labels_needed(rules) {
        query["labels"] = json!({ "_type": "Includes", "value": labels });
    }
    let fields: Vec<&str> = std::iter::once("_id")
        .chain(texts.iter().copied())
        .collect();
    rows(service, table, query, &select(&fields, &["labels"])).await
}
