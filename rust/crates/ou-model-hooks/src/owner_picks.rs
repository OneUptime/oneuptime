//! The owners a create form picks (`OwnerRuleAssignment.checkOwnersPickedOnCreate`): its misc
//! data's `ownerUsers` and `ownerTeams`, asked about before anything is saved. Each kind picked
//! is asked as if the caller added an owner row of that kind to the record about to be created:
//! the owner table's create permission first, then the reach of the caller's grants scoped to
//! Owned. The record, not saved yet, counts as theirs when its creator will own it.
//!
//! A pick the caller may not add refuses the whole create, as Node refuses it, rather than the
//! record being saved and the owners then failing to be added.

use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::{
    find_table, resolve_reference_ids, DbError, HookContext, InteractionProps, OwnerTableRegistry,
    PendingRecord, PgRow,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};
use uuid::Uuid;

/// A kind of record's owner tables, and the column their rows name the record by (Node's
/// `ownerUserService`, `ownerTeamService` and `resourceIdColumn`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerPicks<'a> {
    /// The table of the people who own one, e.g. `IncidentOwnerUser`.
    pub owner_user_table: &'a str,
    /// The table of the teams who own one, e.g. `IncidentOwnerTeam`.
    pub owner_team_table: &'a str,
    /// The column an owner row names the record by, e.g. `incidentId`.
    pub record_column: &'a str,
}

/// The record a create of `table` is about to save as `record`, for the checks of the rows that
/// will name it (Node's `PendingRecord`): under an id of its own until it has one, with the
/// labels it is created with, and its creator's when they become its owner.
pub fn pending_record(
    table: &'static PgTableDescriptor,
    record: &PgRow,
    props: &InteractionProps,
) -> PendingRecord {
    let label_ids = table
        .access_control_column
        .and_then(|column| record.get(column))
        .map(resolve_reference_ids)
        .unwrap_or_default();
    PendingRecord {
        table_name: table.table_name,
        id: Uuid::new_v4(),
        label_ids: label_ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect(),
        owned_by_creator: props.user_id.is_some()
            && OwnerTableRegistry::has_owner_tables(table.table_name),
    }
}

/// Node's `OwnerRuleAssignment.checkOwnersPickedOnCreate`, called from the `on_before_create`
/// of the table `ctx.table` names, where its Node service calls it.
///
/// `record` is the record as it will be saved. `misc_data_props` is the create's misc data, or
/// the owners picked as the service hands them (`OwnerRuleAssignment.getOwnersPicked`). Root and
/// master admin callers pass, as does a create that picks no owners.
pub async fn check_owners_picked_on_create(
    ctx: HookContext<'_>,
    picks: OwnerPicks<'_>,
    record: &PgRow,
    misc_data_props: &Map<String, Value>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let is_picked = |key: &str| matches!(misc_data_props.get(key), Some(Value::Array(picked)) if !picked.is_empty());
    let picked: Vec<(&str, &str)> = [
        (picks.owner_user_table, "userId", is_picked("ownerUsers")),
        (picks.owner_team_table, "teamId", is_picked("ownerTeams")),
    ]
    .into_iter()
    .filter(|&(_, _, picked)| picked)
    .map(|(owner_table, owner_column, _)| (owner_table, owner_column))
    .collect();
    if picked.is_empty() {
        return Ok(());
    }

    let table = ctx.table;
    let project_id = props.tenant_id.clone().or_else(|| {
        table
            .tenant_column
            .and_then(|column| record.get(column))
            .and_then(read_id)
    });
    let pending = pending_record(table, record, props);
    for (owner_table_name, owner_column) in picked {
        let owner_table = find_table(owner_table_name)
            .ok_or_else(|| DbError::Database(format!("No table is named {owner_table_name}.")))?;
        let mut owner = Map::new();
        owner.insert(
            picks.record_column.to_string(),
            Value::String(pending.id.to_string()),
        );
        // Any owner is asked the same: who it is is checked when it is added.
        owner.insert(
            owner_column.to_string(),
            Value::String(Uuid::new_v4().to_string()),
        );
        if let Some(project_id) = &project_id {
            owner.insert("projectId".to_string(), Value::String(project_id.clone()));
        }
        ctx.service
            .rbac()
            .check_create_permission(owner_table, &owner, props, Vec::new())?;
        ctx.service
            .check_create_scope_of(owner_table, &owner, props, Some(&pending))
            .await?;
    }
    Ok(())
}
