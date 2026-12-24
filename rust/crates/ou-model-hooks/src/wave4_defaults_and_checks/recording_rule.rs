//! The metric a recording rule writes: made from the rule's name when none is given, and never one
//! another recording rule of the project has (#18721). Metric, log and trace recording rules write
//! into one store, so the numbers of two rules with one name would mix in every chart.
//!
//! Rules that shared a name before this was checked keep running and can be edited in everything
//! else: a name is checked when a rule gets it, or when the rule is switched on.

use super::key_from_name::KeyFormat;
use super::{extract_str, RECORDING_RULE_TABLES};
use crate::js;
use crate::service_references::{projects_of, rows_of_update};
use async_trait::async_trait;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, UpdateBy,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};
use std::collections::HashSet;

/// `RECORDING_RULE_OUTPUT_METRIC_NAME_FORMAT` (`RecordingRuleOutputMetricName.ts`).
const OUTPUT_METRIC_NAME: KeyFormat = KeyFormat {
    separator: '_',
    max_length: 64,
    fallback: "recording_rule",
};

/// What is read of a rule, beside its id.
const COLUMNS: &[&str] = &["name", "outputMetricName", "isEnabled"];

/// A recording rule of a project, of any of the three kinds.
#[derive(Clone)]
struct Rule {
    table: &'static PgTableDescriptor,
    id: String,
    name: String,
    /// The metric it writes, as the store has it: trimmed, and with its capital letters.
    metric: String,
    is_enabled: bool,
}

impl Rule {
    fn read(table: &'static PgTableDescriptor, row: &PgRow) -> Self {
        let id = row.get("_id").and_then(Value::as_str).unwrap_or_default();
        let name = extract_str(row.get("name")).unwrap_or_default();
        Self {
            table,
            id: id.to_string(),
            name: js::trim(&name).to_string(),
            metric: metric_named(row).unwrap_or_default(),
            is_enabled: row.get("isEnabled").and_then(Value::as_bool) == Some(true),
        }
    }

    /// The rule as an update with `data` leaves it.
    fn updated(&self, data: &PgRow) -> Self {
        let mut rule = self.clone();
        if let Some(metric) = metric_named(data) {
            rule.metric = metric;
        }
        if let Some(is_enabled) = data.get("isEnabled").and_then(Value::as_bool) {
            rule.is_enabled = is_enabled;
        }
        rule
    }

    /// Whether the rule has another name than it had, or is switched on.
    fn is_changed(&self, before: &Self) -> bool {
        self.metric != before.metric || self.is_enabled && !before.is_enabled
    }
}

/// The output metric name `row` gives, when it gives one.
fn metric_named(row: &PgRow) -> Option<String> {
    extract_str(row.get("outputMetricName"))
        .map(|name| js::trim(&name).to_string())
        .filter(|name| !name.is_empty())
}

#[derive(Debug, Default)]
pub(super) struct RecordingRuleHooks;

#[async_trait]
impl ModelHooks for RecordingRuleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id());
        let rules = match project_id {
            Some(project_id) => rules_of_project(ctx, &project_id).await?,
            None => Vec::new(),
        };
        if let Some(metric) = metric_named(&create_by.data) {
            if let Some(holder) = rules.iter().find(|rule| rule.metric == metric) {
                return Err(name_taken(ctx, holder, &create_by.props).await);
            }
        } else {
            let name = extract_str(create_by.data.get("name")).unwrap_or_default();
            let taken = rules.into_iter().map(|rule| rule.metric).collect();
            create_by.data.insert(
                "outputMetricName".to_string(),
                Value::String(OUTPUT_METRIC_NAME.unused_key_from(&name, &taken)),
            );
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &update_by.data;
        if !data.contains_key("outputMetricName") && !data.contains_key("isEnabled") {
            return Ok(OnUpdate::new(update_by));
        }
        let rows = rows_of_update(ctx, &mut update_by, COLUMNS, &[]).await?;
        let written: Vec<Rule> = rows.iter().map(|row| Rule::read(ctx.table, row)).collect();
        let data = &update_by.data;
        if !written
            .iter()
            .any(|rule| rule.updated(data).is_changed(rule))
        {
            return Ok(OnUpdate::new(update_by));
        }
        let ids: HashSet<&str> = written.iter().map(|rule| rule.id.as_str()).collect();
        for project_id in projects_of(&rows, &update_by.props) {
            let before = rules_of_project(ctx, &project_id).await?;
            // As the update leaves them all: it gives no two of the rules it writes one name.
            let after: Vec<Rule> = before
                .iter()
                .map(|rule| {
                    let is_written = rule.table.table_name == ctx.table.table_name
                        && ids.contains(rule.id.as_str());
                    if is_written {
                        rule.updated(data)
                    } else {
                        rule.clone()
                    }
                })
                .collect();
            for (index, (rule, before)) in after.iter().zip(&before).enumerate() {
                if !rule.is_changed(before) {
                    continue;
                }
                // A rule that only starts to run mixes its numbers with those of rules that run.
                let is_renamed = rule.metric != before.metric;
                let holder = after.iter().enumerate().find(|(other, holder)| {
                    *other != index
                        && holder.metric == rule.metric
                        && (is_renamed || holder.is_enabled)
                });
                if let Some((_, holder)) = holder {
                    return Err(name_taken(ctx, holder, &update_by.props).await);
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// The recording rules of a project, of all three kinds, read as OneUptime: a rule that whoever
/// writes this one may not see has its name too.
async fn rules_of_project(ctx: HookContext<'_>, project_id: &str) -> Result<Vec<Rule>, DbError> {
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let select: Map<String, Value> = COLUMNS
        .iter()
        .chain(&["_id"])
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect();
    let mut rules = Vec::new();
    for table in RECORDING_RULE_TABLES.iter().copied().filter_map(find_table) {
        let query = Map::from_iter([("projectId".to_string(), Value::from(project_id))]);
        let found = ctx
            .service
            .find_by(table, query, Some(&select), None, 0, 10_000, &root, false)
            .await?;
        rules.extend(found.rows.iter().map(|row| Rule::read(table, row)));
    }
    Ok(rules)
}

/// Why a rule may not have the metric of `holder`, which is named to whoever may read it.
async fn name_taken(ctx: HookContext<'_>, holder: &Rule, props: &InteractionProps) -> DbError {
    let seen = ctx
        .service
        .taken_by(holder.table, Some(&holder.id), false, props)
        .await;
    let kind = holder.table.singular_name.to_lowercase();
    let named = seen.id.map(|_| (kind.as_str(), holder.name.as_str()));
    DbError::BadData(name_taken_refusal(named, &holder.metric))
}

/// The two sentences of `RecordingRuleOutputMetricName.ts`, which the Dashboard says in its
/// reader's language.
fn name_taken_refusal(holder: Option<(&str, &str)>, metric: &str) -> String {
    let holder = holder.map_or_else(
        || "Another recording rule of this project".to_string(),
        |(kind, name)| format!("The {kind} \"{name}\""),
    );
    format!("{holder} already has the output metric name {metric}. Give this rule another one, so that the numbers of the two rules do not mix.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    /// The Dashboard reads the names back out of the sentence, to say it in the reader's language.
    #[test]
    fn a_taken_name_is_refused_in_the_words_the_dashboard_translates(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let shared = "../../../packages/Common/Types/Metrics/RecordingRuleOutputMetricName.ts";
        let shared = Path::new(env!("CARGO_MANIFEST_DIR")).join(shared);
        let shared = std::fs::read_to_string(shared)?;
        let translated: BTreeSet<String> = shared
            .split("translationKey(")
            .skip(1)
            .filter_map(|rest| {
                let rest = rest.trim_start();
                let quote = rest.chars().next().filter(|first| "'\"".contains(*first))?;
                rest.split(quote).nth(1).map(str::to_string)
            })
            .collect();
        let said = [Some(("{{kind}}", "{{rule}}")), None]
            .map(|holder| name_taken_refusal(holder, "{{metric}}"));
        assert_eq!(BTreeSet::from(said), translated);
        Ok(())
    }
}
