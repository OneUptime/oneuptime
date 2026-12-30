//! Nobody picks an archived value (Node's `ArchivedValueCheck`).
//!
//! A create or an update that a person, an API key, Terraform or an MCP client makes, and that
//! gives a record an archived state, severity, status, priority, label or incident role, is
//! refused with which value and where to unarchive it ([`archivable_values`]). Every reference
//! to those values is read from the schema, so a field or a list added later is covered too.
//!
//! What it leaves alone:
//!
//! - What a record has: an edit form sends every field back, and Terraform the whole resource.
//! - What OneUptime writes by itself and what a workflow's step writes: an automation keeps the
//!   values it was set up with, so archiving one never stops it.
//! - What a table's hooks fill in: only what the caller sent is read, before the hooks run.
//! - A value of another project: the project's own check refuses it and does not name it.
//!
//! An archived on-call policy pages nobody, so nothing that pages later takes one
//! ([`PAGES_LATER`]). An incident, an alert or an episode still does: it is worth more saved,
//! with an execution log that says the policy was not executed, than refused.

use crate::archivable_values::{
    archivable_value_of_table, archived_refusal, trimmed_name, ArchivableValueDefinition,
    ARCHIVED_COLUMN, ON_CALL_POLICY,
};
use crate::hooks::{CreateBy, FindBy, UpdateBy};
use crate::metadata::find_table;
use crate::named_records::id_column_of;
use crate::project_references::resolve_reference_ids;
use crate::props::{DbError, InteractionProps, UserType};
use crate::query::extract_uuid;
use crate::relation_id;
use crate::service::{unhooked_root, PgRow, PgService};
use ou_schema_ir::{pg_tables, PgRelationDescriptor, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;
use uuid::Uuid;

/// What pages by the on-call policies it names once something happens: the rules, templates,
/// budgets and services.
const PAGES_LATER: [&str; 14] = [
    "AlertEpisodeOnCallRule",
    "AlertGroupingRule",
    "AlertOnCallRule",
    "CloudBudget",
    "CloudCostSetting",
    "CloudTagSetting",
    "IncidentEpisodeOnCallRule",
    "IncidentGroupingRule",
    "IncidentOnCallRule",
    "IncidentTemplate",
    "OpenStackBudget",
    "Service",
    "ServiceLevelObjectiveBurnRateRule",
    "ServiceLevelObjectiveErrorBudgetPolicyTier",
];

/// A field or a list of a table that holds values which can be archived.
#[derive(Debug)]
struct PickingColumn {
    /// The list (`"labels"`) or the relation (`"incidentSeverity"`).
    column: &'static str,
    /// The relation's ID column (`"incidentSeverityId"`); none for a list.
    id_column: Option<&'static str>,
    values: &'static ArchivableValueDefinition,
}

/// A value a write picks, and where.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pick {
    column: &'static PickingColumn,
    id: Uuid,
}

/// A pick that turned out to be archived.
struct ArchivedPick {
    pick: Pick,
    /// The value's row: its name and its project.
    value: PgRow,
    project: Option<Uuid>,
}

/// Those fields and lists of every table that has any, read from the schema once.
static PICKING_COLUMNS: LazyLock<HashMap<&'static str, Vec<PickingColumn>>> = LazyLock::new(|| {
    pg_tables()
        .iter()
        .map(|table| {
            let columns: Vec<PickingColumn> = table
                .relations()
                .iter()
                .filter_map(|relation| picking_column(table, relation))
                .collect();
            (table.table_name, columns)
        })
        .filter(|(_, columns)| !columns.is_empty())
        .collect()
});

fn picking_column(
    table: &PgTableDescriptor,
    relation: &'static PgRelationDescriptor,
) -> Option<PickingColumn> {
    let is_policy = relation.target_table == ON_CALL_POLICY.table;
    let values = if is_policy && PAGES_LATER.contains(&table.table_name) {
        &ON_CALL_POLICY
    } else {
        archivable_value_of_table(relation.target_table)?
    };
    let is_list = relation.relation_type == "many-to-many";
    Some(PickingColumn {
        column: relation.property_name,
        id_column: if is_list {
            None
        } else {
            Some(id_column_of(table, relation)?)
        },
        values,
    })
}

fn picking_columns(table: &PgTableDescriptor) -> &'static [PickingColumn] {
    PICKING_COLUMNS
        .get(table.table_name)
        .map_or(&[], Vec::as_slice)
}

/// What `data`, as the caller sent it, picks in `table`: each value once in each place. An ID
/// that is none is left to the checks that refuse it. OneUptime's own writes and a workflow's
/// pick nothing.
pub(crate) fn picks_of(
    table: &PgTableDescriptor,
    data: &Map<String, Value>,
    props: &InteractionProps,
) -> Vec<Pick> {
    if props.is_root || props.user_type == UserType::Workflow {
        return Vec::new();
    }
    let mut picks = Vec::new();
    for column in picking_columns(table) {
        let ids = ids_in(data, column);
        picks.extend(ids.into_iter().map(|id| Pick { column, id }));
    }
    picks
}

/// The IDs that `row`, a record or what a write sends of one, has in `column`, each once.
fn ids_in(row: &Map<String, Value>, column: &PickingColumn) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    [Some(column.column), column.id_column]
        .into_iter()
        .flatten()
        .filter_map(|name| row.get(name))
        .flat_map(resolve_reference_ids)
        .filter_map(|id| Uuid::parse_str(id.trim()).ok())
        .filter(|id| seen.insert(*id))
        .collect()
}

/// Refuses `archived`, naming each value once, in one sentence for each kind.
fn refuse<'a>(archived: impl IntoIterator<Item = &'a ArchivedPick>) -> Result<(), DbError> {
    let mut kinds: Vec<(&'static ArchivableValueDefinition, Vec<&str>)> = Vec::new();
    for ArchivedPick { pick, value, .. } in archived {
        let values = pick.column.values;
        let name = trimmed_name(value).unwrap_or_default();
        match kinds
            .iter_mut()
            .find(|(kind, _)| kind.table == values.table)
        {
            Some((_, names)) => names.push(name),
            None => kinds.push((values, vec![name])),
        }
    }
    if kinds.is_empty() {
        return Ok(());
    }
    let sentences: Vec<String> = kinds
        .iter()
        .map(|(kind, names)| archived_refusal(kind, names))
        .collect();
    Err(DbError::BadData(sentences.join(" ")))
}

impl PgService {
    /// Refuses a create that picks an archived value of the project its record goes into: the
    /// request's, or the one the record names.
    pub(crate) async fn refuse_archived_picks_of_create(
        &self,
        table: &PgTableDescriptor,
        picks: &[Pick],
        create_by: &CreateBy,
    ) -> Result<(), DbError> {
        let CreateBy { data, props, .. } = create_by;
        let project = project_of(table, data, props.tenant_id.as_deref());
        let (Some(project), false) = (project, picks.is_empty()) else {
            return Ok(());
        };
        let archived = self.archived_among(picks).await?;
        refuse(archived.iter().filter(|pick| pick.project == Some(project)))
    }

    /// Refuses an update that picks an archived value which a row it writes does not have. Its
    /// rows are read only when a value is archived at all, and the update is held to them.
    pub(crate) async fn refuse_archived_picks_of_update(
        &self,
        table: &'static PgTableDescriptor,
        picks: &[Pick],
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let (Some(tenant), false) = (table.tenant_column, picks.is_empty()) else {
            return Ok(());
        };
        let archived = self.archived_among(picks).await?;
        if archived.is_empty() {
            return Ok(());
        }
        let mut select = Map::from_iter([("_id".to_string(), json!(true))]);
        select.insert(tenant.to_string(), json!(true));
        for ArchivedPick { pick, .. } in &archived {
            match pick.column.id_column {
                Some(id_column) => select.insert(id_column.to_string(), json!(true)),
                None => select.insert(pick.column.column.to_string(), json!({ "_id": true })),
            };
        }
        let rows = self
            .find_rows_and_hold_update_to_them(table, update_by, &select)
            .await?;
        refuse(
            archived
                .iter()
                .filter(|ArchivedPick { pick, project, .. }| {
                    rows.iter().any(|row| {
                        project.is_some()
                            && project_of(table, row, None) == *project
                            && !ids_in(row, pick.column).contains(&pick.id)
                    })
                }),
        )
    }

    /// Those of `picks` that are archived: one read for each kind of value.
    async fn archived_among(&self, picks: &[Pick]) -> Result<Vec<ArchivedPick>, DbError> {
        let mut ids_by_table: BTreeMap<&'static str, Vec<Uuid>> = BTreeMap::new();
        for pick in picks {
            ids_by_table
                .entry(pick.column.values.table)
                .or_default()
                .push(pick.id);
        }
        let mut archived: HashMap<Uuid, PgRow> = HashMap::new();
        for (table, ids) in ids_by_table {
            let Some(values) = find_table(table) else {
                continue;
            };
            let query = Map::from_iter([
                (
                    "_id".to_string(),
                    json!({ "_type": "Includes", "value": ids }),
                ),
                (ARCHIVED_COLUMN.to_string(), json!(true)),
            ]);
            let mut find = FindBy::new(query, unhooked_root());
            let select = ["_id", "name", "projectId"].map(|name| (name.to_string(), json!(true)));
            find.select = Some(Map::from_iter(select));
            for row in self.find_with(values, find).await?.rows {
                if let Some(id) = row.get("_id").and_then(|id| extract_uuid(id).ok()) {
                    archived.insert(id, row);
                }
            }
        }
        Ok(picks
            .iter()
            .filter_map(|pick| {
                let value = archived.get(&pick.id)?.clone();
                let project = value.get("projectId").and_then(|id| extract_uuid(id).ok());
                Some(ArchivedPick {
                    pick: *pick,
                    value,
                    project,
                })
            })
            .collect())
    }
}

/// The project a record of `table` is in: the one the request names, else the record's own.
fn project_of(
    table: &PgTableDescriptor,
    record: &Map<String, Value>,
    requested: Option<&str>,
) -> Option<Uuid> {
    match requested {
        Some(project) => Uuid::parse_str(project.trim()).ok(),
        None => {
            let project = record.get(table.tenant_column?)?;
            Uuid::parse_str(relation_id::read(project)?.trim()).ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns_of(table: &str) -> Vec<(&'static str, Option<&'static str>, &'static str)> {
        find_table(table)
            .map(picking_columns)
            .unwrap_or_default()
            .iter()
            .map(|column| (column.column, column.id_column, column.values.table))
            .collect()
    }

    #[test]
    fn what_a_record_picks_is_read_from_the_schema() {
        assert_eq!(
            columns_of("Incident"),
            [
                (
                    "changeMonitorStatusTo",
                    Some("changeMonitorStatusToId"),
                    "MonitorStatus"
                ),
                (
                    "currentIncidentState",
                    Some("currentIncidentStateId"),
                    "IncidentState"
                ),
                (
                    "incidentSeverity",
                    Some("incidentSeverityId"),
                    "IncidentSeverity"
                ),
                ("labels", None, "Label"),
                (
                    "postmortemStatus",
                    Some("postmortemStatusId"),
                    "IncidentPostmortemStatus"
                ),
            ]
        );
        assert_eq!(
            columns_of("Service"),
            [
                (
                    "defaultOnCallDutyPolicy",
                    Some("defaultOnCallDutyPolicyId"),
                    "OnCallDutyPolicy"
                ),
                ("labels", None, "Label"),
            ]
        );
        assert!(columns_of("Label").is_empty());
    }

    /// Whether a table may be given an archived on-call policy is decided for each that names
    /// one: it pages by it later, or it pages at once, or it is a part or a log of the policy.
    #[test]
    fn every_table_that_names_an_on_call_policy_is_decided() {
        let pages_at_once = ["Alert", "AlertEpisode", "Incident", "IncidentEpisode"];
        let mut later = HashSet::new();
        for table in pg_tables() {
            let name = table.table_name;
            let names_one = table
                .relations()
                .iter()
                .any(|relation| relation.target_table == ON_CALL_POLICY.table);
            if !names_one {
                continue;
            }
            if columns_of(name)
                .iter()
                .any(|(_, _, values)| *values == ON_CALL_POLICY.table)
            {
                later.insert(name);
                continue;
            }
            let is_part_or_log = name.starts_with("OnCallDutyPolicy")
                || name.starts_with("UserOnCallLog")
                || name.ends_with("Log");
            assert!(is_part_or_log || pages_at_once.contains(&name), "{name}");
        }
        assert_eq!(later, HashSet::from(PAGES_LATER));
    }
}
